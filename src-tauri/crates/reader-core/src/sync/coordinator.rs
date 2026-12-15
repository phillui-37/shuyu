use std::fs::{self, File, OpenOptions, TryLockError};

use rusqlite::{params, OptionalExtension, Transaction};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::Value;
use uuid::Uuid;

use super::merge::{merge_with_conflicts, remap, source_binding};
use super::projection::{apply, capture, TagDestinations};
use super::{
    digest, merge_snapshots, ConflictChoice, ExpectedRevision, ProgressSyncAdapter, SyncAlias,
    SyncConflictRecord, SyncOutcome, SyncSnapshot, SyncStateSummary, UpgradeMigrationOutcome,
    VersionedSnapshot, SYNC_SCHEMA_VERSION_V1, SYNC_SCHEMA_VERSION_V2,
};
use crate::file_lock::try_lock_exclusive;
use crate::store::now_utc_iso;
use crate::{CoreError, ReaderStore};

type Baseline = (String, SyncSnapshot, String);

enum BaselineUpdate<'a> {
    Published(&'a str),
    Observed {
        revision: &'a str,
        remote: &'a SyncSnapshot,
        previous: &'a SyncSnapshot,
    },
}

struct SyncAttempt {
    hash: String,
    payload: String,
    captured: Option<String>,
    aliases: Option<String>,
    operation_id: Option<String>,
    device_id: Option<String>,
    device_seq: Option<u64>,
}

fn lock_sync(store: &ReaderStore) -> Result<Option<File>, CoreError> {
    let Some(path) = store.conn.path().filter(|path| !path.is_empty()) else {
        return Ok(None);
    };
    // Serialize journal and baseline writers across connections without holding
    // a SQLite transaction during network I/O.
    let file = OpenOptions::new().read(true).write(true).create(true).truncate(false)
        .open(format!("{path}.sync.lock"))?;
    match try_lock_exclusive(&file) {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Err(CoreError::SyncInProgress),
        Err(TryLockError::Error(error)) => Err(error.into()),
    }
}

fn baseline(store: &ReaderStore, target: &str) -> Result<Option<Baseline>, CoreError> {
    let row: Option<(String, String, String)> = store.conn.query_row(
        "SELECT revision,snapshot_json,synced_at FROM sync_baselines WHERE target_id=?1",
        [target], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).optional()?;
    row.map(|(revision, json, timestamp)| Ok((revision, serde_json::from_str(&json)?, timestamp))).transpose()
}

fn save_baseline(tx: &Transaction<'_>, target: &str, revision: &str, snapshot: &SyncSnapshot) -> Result<(), CoreError> {
    tx.execute(
        "INSERT INTO sync_baselines VALUES(?1,?2,?3,?4)
         ON CONFLICT(target_id) DO UPDATE SET revision=excluded.revision,
           snapshot_json=excluded.snapshot_json,synced_at=excluded.synced_at",
        params![target, revision, serde_json::to_string(snapshot)?, now_utc_iso()],
    )?;
    Ok(())
}

fn load_conflicts(store: &ReaderStore, target: &str) -> Result<Vec<SyncConflictRecord>, CoreError> {
    let mut stmt = store.conn.prepare(
        "SELECT conflict_id,entity_key,entity_kind,field,label,base_json,local_json,remote_json,revision,created_at
         FROM sync_conflicts WHERE target_id=?1 ORDER BY entity_kind,entity_key,field",
    )?;
    let mut rows = stmt.query([target])?;
    let mut result = Vec::new();
    while let Some(row) = rows.next()? {
        result.push(SyncConflictRecord {
            conflict_id: row.get(0)?, target_id: target.into(), entity_key: row.get(1)?,
            entity_kind: row.get(2)?, field: row.get(3)?, label: row.get(4)?,
            base: row.get::<_, Option<String>>(5)?.map(|json| serde_json::from_str(&json)).transpose()?,
            local: serde_json::from_str(&row.get::<_, String>(6)?)?,
            remote: serde_json::from_str(&row.get::<_, String>(7)?)?,
            revision: row.get(8)?, created_at: row.get(9)?,
        });
    }
    Ok(result)
}

fn save_aliases(tx: &Transaction<'_>, target: &str, aliases: &[SyncAlias]) -> Result<(), CoreError> {
    for alias in aliases {
        tx.execute(
            "UPDATE sync_aliases SET canonical_id=?4 WHERE target_id=?1 AND kind=?2 AND canonical_id=?3",
            params![target, alias.kind, alias.alias_id, alias.canonical_id],
        )?;
        tx.execute(
            "INSERT INTO sync_aliases VALUES(?1,?2,?3,?4)
             ON CONFLICT(target_id,kind,alias_id) DO UPDATE SET canonical_id=excluded.canonical_id",
            params![target, alias.kind, alias.alias_id, alias.canonical_id],
        )?;
    }
    Ok(())
}

fn aliases(store: &ReaderStore, target: &str) -> Result<Vec<SyncAlias>, CoreError> {
    let mut stmt = store.conn.prepare("SELECT kind,alias_id,canonical_id FROM sync_aliases WHERE target_id=?1")?;
    let rows = stmt.query_map([target], |row| Ok(SyncAlias {
        kind: row.get(0)?, alias_id: row.get(1)?, canonical_id: row.get(2)?,
    }))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

fn describe_conflicts(
    conflicts: &mut [SyncConflictRecord], target: &str, revision: &str, local: &SyncSnapshot,
) {
    for conflict in conflicts {
        conflict.conflict_id = Uuid::new_v4().to_string();
        conflict.target_id = target.into();
        conflict.revision = revision.into();
        conflict.created_at = now_utc_iso();
        conflict.label = local.works.get(&conflict.entity_key).map(|value| value.title.clone())
            .or_else(|| local.sources.get(&conflict.entity_key).map(|value| value.title.clone()))
            .unwrap_or_else(|| conflict.entity_key.clone());
    }
}

fn pending_tag_destinations(tx: &Transaction<'_>, target: &str) -> Result<TagDestinations, CoreError> {
    let mut stmt = tx.prepare(
        "SELECT COALESCE(d.origin_work_id, c.entity_key), d.destination FROM sync_conflicts c
         JOIN conflict_tag_destinations d USING(conflict_id) WHERE c.target_id=?1",
    )?;
    let mut destinations = TagDestinations::new();
    let mut rows = stmt.query([target])?;
    while let Some(row) = rows.next()? {
        destinations.entry(row.get(0)?).or_default().insert(row.get(1)?);
    }
    Ok(destinations)
}

fn save_tag_destinations(
    tx: &Transaction<'_>, conflict: &SyncConflictRecord, destinations: &TagDestinations,
) -> Result<(), CoreError> {
    let work_id = match (conflict.entity_kind.as_str(), conflict.field.as_str()) {
        ("work", "entity") if conflict.remote.is_null() => Some(conflict.entity_key.as_str()),
        ("source", "binding") => conflict.local["source"]["workId"].as_str(),
        _ => None,
    };
    let Some(id) = work_id else { return Ok(()) };
    if let Some(targets) = destinations.get(id) {
        for destination in targets {
            tx.execute(
                "INSERT INTO conflict_tag_destinations (conflict_id, destination, origin_work_id)
                 VALUES (?1, ?2, ?3)",
                params![conflict.conflict_id, destination, id],
            )?;
        }
    }
    Ok(())
}

fn commit(
    store: &ReaderStore, target: &str, captured: &SyncSnapshot, merged: &SyncSnapshot,
    baseline: BaselineUpdate<'_>, mut conflicts: Vec<SyncConflictRecord>, mappings: &[SyncAlias],
) -> Result<Vec<SyncConflictRecord>, CoreError> {
    // Acquire the SQLite writer slot before projecting post-capture edits.
    let tx = Transaction::new_unchecked(&store.conn, rusqlite::TransactionBehavior::Immediate)?;
    let current = capture(store)?;
    let mut aligned_current = current.clone();
    let mut aligned_capture = captured.clone();
    remap(&mut aligned_current, mappings);
    remap(&mut aligned_capture, mappings);
    let mut pending = merge_snapshots(Some(&aligned_capture), &aligned_current, merged);
    let mut mappings = mappings.to_vec();
    mappings.append(&mut pending.aliases);
    remap(&mut aligned_capture, &mappings);
    remap(&mut aligned_current, &mappings);
    let revision = match baseline {
        BaselineUpdate::Published(revision) | BaselineUpdate::Observed { revision, .. } => revision,
    };
    describe_conflicts(&mut pending.conflicts, target, revision, &aligned_current);
    let mut destinations = pending_tag_destinations(&tx, target)?;
    let deleted_covers = apply(&tx, &current, &pending.snapshot, &mappings, &mut destinations)?;
    save_aliases(&tx, target, &mappings)?;
    match baseline {
        BaselineUpdate::Published(_) => {
            let mut confirmed = merged.clone();
            remap(&mut confirmed, &mappings);
            for conflict in &pending.conflicts {
                restore_conflict_base(&mut confirmed, &aligned_capture, conflict)?;
            }
            save_baseline(&tx, target, revision, &confirmed)?;
            tx.execute("DELETE FROM sync_attempts WHERE target_id=?1", [target])?;
        }
        BaselineUpdate::Observed { remote, previous, .. } => {
            let mut partial = remote.clone();
            partial.normalize_deletions();
            remap(&mut partial, &mappings);
            let mut previous = previous.clone();
            remap(&mut previous, &mappings);
            for conflict in &conflicts {
                restore_conflict_base(&mut partial, &previous, conflict)?;
            }
            for conflict in &mut pending.conflicts {
                if !conflicts.iter().any(|existing| same_field(existing, conflict)) {
                    // These edits raced with the download. Their captured value
                    // may contain unpublished local changes.
                    conflict.base = if has_entity(&previous, conflict) {
                        Some(current_conflict_value(&previous, conflict)?)
                    } else {
                        None
                    };
                    restore_conflict_base(&mut partial, &previous, conflict)?;
                }
            }
            save_baseline(&tx, target, revision, &partial)?;
        }
    }
    for conflict in pending.conflicts {
        if let Some(existing) = conflicts.iter_mut().find(|item| same_field(item, &conflict))
        {
            existing.local = conflict.local;
        } else {
            conflicts.push(conflict);
        }
    }
    tx.execute("DELETE FROM sync_conflicts WHERE target_id=?1", [target])?;
    for conflict in &conflicts {
        tx.execute(
            "INSERT INTO sync_conflicts(conflict_id,target_id,entity_key,entity_kind,field,label,base_json,
               local_json,remote_json,revision,created_at,remote_revision)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?10)",
            params![conflict.conflict_id, target, conflict.entity_key, conflict.entity_kind,
                conflict.field, conflict.label, conflict.base.as_ref().map(serde_json::to_string).transpose()?,
                serde_json::to_string(&conflict.local)?, serde_json::to_string(&conflict.remote)?,
                conflict.revision, conflict.created_at],
        )?;
        save_tag_destinations(&tx, conflict, &destinations)?;
    }
    tx.commit()?;
    for cover_path in deleted_covers {
        store.cleanup_unused_cover(Some(&cover_path));
    }
    Ok(conflicts)
}

fn same_field(left: &SyncConflictRecord, right: &SyncConflictRecord) -> bool {
    left.entity_kind == right.entity_kind && left.entity_key == right.entity_key
        && left.field == right.field
}

fn restore_conflict_base(
    snapshot: &mut SyncSnapshot, captured: &SyncSnapshot, conflict: &SyncConflictRecord,
) -> Result<(), CoreError> {
    if conflict.base.is_none() && !matches!(conflict.field.as_str(), "entity" | "position") {
        // Keep the observed entity as the seed for resolution. The conflict
        // record marks this field as having no common value yet.
        return Ok(());
    }
    set_conflict_value(snapshot, conflict, conflict.base.as_ref().unwrap_or(&Value::Null))?;
    let kinds: &[&str] = if conflict.field == "binding" {
        &["source", "position"]
    } else {
        &[&conflict.entity_kind]
    };
    for &kind in kinds {
        if captured.tombstones.get(kind).is_some_and(|ids| ids.contains(&conflict.entity_key)) {
            snapshot.tombstones.entry(kind.into()).or_default().insert(conflict.entity_key.clone());
        } else if let Some(ids) = snapshot.tombstones.get_mut(kind) {
            ids.remove(&conflict.entity_key);
            if ids.is_empty() {
                snapshot.tombstones.remove(kind);
            }
        }
    }
    Ok(())
}

fn outcome(revision: Option<String>, conflicts: Vec<SyncConflictRecord>) -> SyncOutcome {
    let status = if conflicts.is_empty() { "synced" } else { "conflict" };
    SyncOutcome { status: status.into(), conflicts, revision }
}

fn confirmed(remote: &Option<VersionedSnapshot>, hash: &str) -> Result<bool, CoreError> {
    remote.as_ref().map(|value| Ok(digest(&value.snapshot.canonical_bytes()?) == hash))
        .transpose().map(|value| value.unwrap_or(false))
}

/// Use a stable device ID that is unique to this replica for the sync target.
pub fn sync_with_adapter(
    store: &ReaderStore, adapter: &dyn ProgressSyncAdapter, device_id: &str,
) -> Result<SyncOutcome, CoreError> {
    if store.sync_offline()? { return Err(CoreError::Offline); }
    let _lock = lock_sync(store)?;
    let target = adapter.target_id();
    let attempt = store.conn.query_row(
        "SELECT payload_hash,payload_json,captured_json,aliases_json,operation_id,device_id,device_seq FROM sync_attempts WHERE target_id=?1",
        [target], |row| Ok(SyncAttempt {
            hash: row.get(0)?, payload: row.get(1)?, captured: row.get(2)?,
            aliases: row.get(3)?, operation_id: row.get(4)?,
            device_id: row.get(5)?, device_seq: row.get(6)?,
        }),
    ).optional()?;
    if let Some(attempt) = attempt {
        let remote = adapter.read()?;
        let exact = confirmed(&remote, &attempt.hash)?;
        let landed = remote.as_ref().filter(|remote| {
            let snapshot = &remote.snapshot;
            exact || attempt.device_id.as_ref().zip(attempt.device_seq).is_some_and(|(device, seq)|
                snapshot.device_seqs.get(device).is_some_and(|remote_seq| *remote_seq >= seq))
                || attempt.operation_id.as_ref().is_some_and(|id|
                    snapshot.operation_id.as_ref() == Some(id) || snapshot.ancestor_operation_ids.contains(id))
        });
        if let Some(remote) = landed {
            let captured = match attempt.captured {
                Some(json) => serde_json::from_str(&json)?,
                None => capture(store)?,
            };
            let mappings: Vec<SyncAlias> = attempt.aliases.map(|json| serde_json::from_str(&json))
                .transpose()?.unwrap_or_default();
            let written = SyncSnapshot::from_bytes(attempt.payload.as_bytes())?;
            // Commit the written state as the merge base, including when the remote advanced.
            let conflicts = commit(store, target, &captured, &written,
                BaselineUpdate::Published(&remote.revision), Vec::new(), &mappings)?;
            if !conflicts.is_empty() {
                return Ok(outcome(Some(remote.revision.clone()), conflicts));
            }
        } else {
            store.conn.execute("DELETE FROM sync_attempts WHERE target_id=?1", [target])?;
        }
    }

    for _ in 0..4 {
        if store.sync_offline()? { return Err(CoreError::Offline); }
        let tx = store.conn.unchecked_transaction()?;
        let captured = capture(store)?;
        let base = baseline(store, target)?;
        let known = aliases(store, target)?;
        let unresolved = load_conflicts(store, target)?;
        tx.commit()?;

        let remote = adapter.read()?;
        let mut captured = captured;
        if let Some(remote_val) = &remote {
            if remote_val.snapshot.schema_version >= SYNC_SCHEMA_VERSION_V2
                && captured.schema_version < SYNC_SCHEMA_VERSION_V2
            {
                store.set_sync_schema_version(SYNC_SCHEMA_VERSION_V2)?;
                captured = capture(store)?;
            }
        }
        let empty = SyncSnapshot {
            schema_version: captured.schema_version,
            ..SyncSnapshot::default()
        };
        // A missing sync file has no entity-level deletion information.
        let previous_snapshot = base.as_ref().map(|(_, snapshot, _)| snapshot);
        let remote_snapshot = remote.as_ref().map_or(previous_snapshot.unwrap_or(&empty), |value| &value.snapshot);
        let mut local = captured.clone();
        remap(&mut local, &known);
        let mut aligned_remote = remote_snapshot.clone();
        remap(&mut aligned_remote, &known);
        let mut aligned_base = previous_snapshot.cloned();
        if let Some(base) = &mut aligned_base {
            remap(base, &known);
        }
        let mut plan = merge_with_conflicts(aligned_base.as_ref(), &local, &aligned_remote, &unresolved);
        let mut mappings = known;
        mappings.append(&mut plan.aliases);
        let revision = remote.as_ref().map(|value| value.revision.clone());

        if let Some(remote_val) = &remote {
            if remote_val.snapshot.schema_version == SYNC_SCHEMA_VERSION_V1
                && plan.snapshot.schema_version >= SYNC_SCHEMA_VERSION_V2
            {
                let _ = write_v1_backup(store, &remote_val.snapshot);
            }
        }

        if !plan.conflicts.is_empty() {
            let observed_revision = revision.as_deref().or_else(|| base.as_ref().map(|(revision, _, _)| revision.as_str()))
                .ok_or(CoreError::InvalidSnapshot)?;
            describe_conflicts(&mut plan.conflicts, target, observed_revision, &local);
            let conflicts = commit(store, target, &captured, &plan.snapshot,
                BaselineUpdate::Observed {
                    revision: observed_revision,
                    remote: &aligned_remote,
                    previous: aligned_base.as_ref().unwrap_or(&empty),
                }, plan.conflicts, &mappings)?;
            return Ok(outcome(Some(observed_revision.to_owned()), conflicts));
        }

        plan.snapshot.operation_id.clone_from(&remote_snapshot.operation_id);
        plan.snapshot.ancestor_operation_ids.clone_from(&remote_snapshot.ancestor_operation_ids);
        let revision = match revision {
            Some(revision) if plan.snapshot == *remote_snapshot => revision,
            previous => {
                let expected = previous.clone().map_or(ExpectedRevision::Missing, ExpectedRevision::Exact);
                if let Some(previous_id) = &remote_snapshot.operation_id {
                    plan.snapshot.ancestor_operation_ids.push(previous_id.clone());
                }
                let ancestors = &mut plan.snapshot.ancestor_operation_ids;
                ancestors.drain(..ancestors.len().saturating_sub(64));
                plan.snapshot.operation_id = Some(Uuid::new_v4().to_string());
                let seq = plan.snapshot.device_seqs.entry(device_id.into()).or_default();
                *seq = seq.checked_add(1).ok_or(CoreError::InvalidSnapshot)?;
                let device_seq = *seq;
                let payload = plan.snapshot.canonical_bytes()?;
                let hash = digest(&payload);
                store.conn.execute(
                    "INSERT INTO sync_attempts(target_id,expected_revision,payload_hash,payload_json,created_at,captured_json,aliases_json,operation_id,device_id,device_seq)
                     VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)
                     ON CONFLICT(target_id) DO UPDATE SET expected_revision=excluded.expected_revision,
                       payload_hash=excluded.payload_hash,payload_json=excluded.payload_json,created_at=excluded.created_at,
                       captured_json=excluded.captured_json,aliases_json=excluded.aliases_json,operation_id=excluded.operation_id,
                       device_id=excluded.device_id,device_seq=excluded.device_seq",
                    params![target, previous, hash, String::from_utf8_lossy(&payload), now_utc_iso(),
                        serde_json::to_string(&captured)?, serde_json::to_string(&mappings)?,
                        plan.snapshot.operation_id, device_id, device_seq],
                )?;
                match adapter.compare_and_swap(&expected, &plan.snapshot) {
                    Ok(revision) => revision,
                    Err(CoreError::PreconditionFailed) => {
                        store.conn.execute("DELETE FROM sync_attempts WHERE target_id=?1 AND payload_hash=?2", params![target, hash])?;
                        continue;
                    }
                    Err(error) => {
                        match adapter.read() {
                            Ok(readback) if confirmed(&readback, &hash)? =>
                                readback.ok_or(CoreError::InvalidSnapshot)?.revision,
                            _ => return Err(error),
                        }
                    }
                }
            }
        };
        let conflicts = commit(store, target, &captured, &plan.snapshot,
            BaselineUpdate::Published(&revision), Vec::new(), &mappings)?;
        return Ok(outcome(Some(revision), conflicts));
    }
    Err(CoreError::PreconditionFailed)
}

fn write_v1_backup(store: &ReaderStore, snapshot: &SyncSnapshot) -> Result<Option<(String, String)>, CoreError> {
    let Some(data_dir) = store.data_dir() else {
        return Ok(None);
    };
    let bytes = snapshot.canonical_bytes()?;
    let sha256 = digest(&bytes);
    let suffix = format!("-{}.json", &sha256[..12]);
    if let Some(existing) = store.last_sync_backup_path()? {
        if existing.ends_with(&suffix) && std::path::Path::new(&existing).exists() {
            return Ok(Some((existing, sha256)));
        }
    }
    let backups_dir = data_dir.join("sync-backups");
    fs::create_dir_all(&backups_dir)?;
    let ts = now_utc_iso().replace([':', '.'], "-");
    let file_name = format!("progress-v1-{ts}{suffix}");
    let path = backups_dir.join(file_name);
    fs::write(&path, &bytes)?;
    let path_str = path.to_string_lossy().into_owned();
    let _ = store.set_last_sync_backup_path(&path_str);
    Ok(Some((path_str, sha256)))
}

pub fn upgrade_sync_schema_v2(
    store: &ReaderStore,
    adapter: &dyn ProgressSyncAdapter,
    device_id: &str,
) -> Result<UpgradeMigrationOutcome, CoreError> {
    if store.sync_offline()? {
        return Err(CoreError::Offline);
    }
    let prior_remote = adapter.read()?;
    let prior_baseline = baseline(store, adapter.target_id())?;
    let migrated_from_version = prior_remote
        .as_ref()
        .map(|v| v.snapshot.schema_version)
        .or_else(|| prior_baseline.as_ref().map(|(_, s, _)| s.schema_version));
    let mut backup_path = None;
    let mut backup_sha256 = None;
    if let Some(v1_snap) = prior_remote
        .as_ref()
        .map(|v| &v.snapshot)
        .filter(|s| s.schema_version == SYNC_SCHEMA_VERSION_V1)
        .or_else(|| {
            prior_baseline
                .as_ref()
                .map(|(_, s, _)| s)
                .filter(|s| s.schema_version == SYNC_SCHEMA_VERSION_V1)
        })
    {
        if let Some((path, sha)) = write_v1_backup(store, v1_snap)? {
            backup_path = Some(path);
            backup_sha256 = Some(sha);
        }
    }
    store.set_sync_schema_version(SYNC_SCHEMA_VERSION_V2)?;
    let outcome = sync_with_adapter(store, adapter, device_id)?;
    Ok(UpgradeMigrationOutcome {
        outcome,
        backup_path,
        backup_sha256,
        migrated_from_version,
        schema_version: store.sync_schema_version()?,
    })
}

pub fn get_sync_state(store: &ReaderStore, target_id: &str) -> Result<SyncStateSummary, CoreError> {
    let tx = store.conn.unchecked_transaction()?;
    let schema_version = store.sync_schema_version()?;
    let current = capture(store)?;
    let base = baseline(store, target_id)?;
    let baseline_schema_version = base.as_ref().map(|(_, snapshot, _)| snapshot.schema_version);
    let empty = SyncSnapshot {
        schema_version,
        ..SyncSnapshot::default()
    };
    let previous = base.as_ref().map_or(&empty, |(_, snapshot, _)| snapshot);
    let changed_in = |kind: &str| (current.tombstones.get(kind), previous.tombstones.get(kind));
    let settings_changed = usize::from(
        schema_version >= SYNC_SCHEMA_VERSION_V2 && current.reader_settings != previous.reader_settings,
    );
    let version_upgrade_pending = usize::from(
        schema_version >= SYNC_SCHEMA_VERSION_V2 && baseline_schema_version == Some(SYNC_SCHEMA_VERSION_V1),
    );
    let pending_changes_count = changed(&current.works, &previous.works, changed_in("work"))
        + changed(&current.editions, &previous.editions, changed_in("edition"))
        + changed(&current.sources, &previous.sources, changed_in("source"))
        + changed(&current.positions, &previous.positions, changed_in("position"))
        + settings_changed
        + version_upgrade_pending;
    let needs_v2_migration = schema_version < SYNC_SCHEMA_VERSION_V2
        || baseline_schema_version == Some(SYNC_SCHEMA_VERSION_V1);
    let last_backup_path = store.last_sync_backup_path()?;
    let summary = SyncStateSummary {
        pending_changes_count,
        offline: store.sync_offline()?,
        last_synced_at: base.as_ref().map(|(_, _, timestamp)| timestamp.clone()),
        last_revision: base.map(|(revision, _, _)| revision),
        conflicts: load_conflicts(store, target_id)?,
        schema_version,
        baseline_schema_version,
        needs_v2_migration,
        last_backup_path,
    };
    tx.commit()?;
    Ok(summary)
}

fn changed<T: PartialEq>(
    a: &std::collections::BTreeMap<String, T>, b: &std::collections::BTreeMap<String, T>,
    (at, bt): (Option<&std::collections::BTreeSet<String>>, Option<&std::collections::BTreeSet<String>>),
) -> usize {
    let keys: std::collections::BTreeSet<_> = a.keys().chain(b.keys())
        .chain(at.into_iter().flatten()).chain(bt.into_iter().flatten()).collect();
    keys.into_iter().filter(|key| a.get(*key) != b.get(*key)
        || at.is_some_and(|ids| ids.contains(*key)) != bt.is_some_and(|ids| ids.contains(*key))).count()
}

pub fn resolve_sync_conflict(
    store: &ReaderStore, target_id: &str, conflict_id: &str, revision: &str, choice: ConflictChoice,
) -> Result<Vec<SyncConflictRecord>, CoreError> {
    let _lock = lock_sync(store)?;
    let tx = Transaction::new_unchecked(&store.conn, rusqlite::TransactionBehavior::Immediate)?;
    let conflicts = load_conflicts(store, target_id)?;
    let conflict = conflicts.iter().find(|item| item.conflict_id == conflict_id).cloned()
        .filter(|item| item.revision == revision).ok_or(CoreError::ConflictRevisionMismatch)?;
    let before = capture(store)?;
    let mut local = before.clone();
    remap(&mut local, &aliases(store, target_id)?);
    let current = current_conflict_value(&local, &conflict)?;
    if current != conflict.local {
        tx.execute(
            "UPDATE sync_conflicts SET local_json=?2,revision=?3,
                 remote_revision=COALESCE(remote_revision,revision) WHERE conflict_id=?1",
            params![conflict_id, serde_json::to_string(&current)?, Uuid::new_v4().to_string()],
        )?;
        tx.commit()?;
        return Err(CoreError::ConflictRevisionMismatch);
    }
    let remote_revision: String = tx.query_row(
        "SELECT COALESCE(remote_revision, revision) FROM sync_conflicts WHERE conflict_id=?1", [conflict_id],
        |row| row.get(0),
    )?;
    let mut after = before.clone();
    let mut previous = baseline(store, target_id)?.map(|(_, snapshot, _)| snapshot).unwrap_or_default();
    if !matches!(conflict.field.as_str(), "entity" | "position" | "binding")
        && !has_entity(&previous, &conflict)
    {
        // Older conflict rows can predate the observed entity. A fresh sync
        // must recreate the conflict with the remote baseline before resolution.
        return Err(CoreError::ConflictRevisionMismatch);
    }
    set_conflict_value(&mut previous, &conflict, &conflict.remote)?;
    let mut deleted_covers = Vec::new();
    let mut destinations = pending_tag_destinations(&tx, target_id)?;
    // The binding resolution removes the old work when its last source moves.
    // Keep the parent (and its local tags) while that choice is outstanding.
    let awaiting_binding = conflict.entity_kind == "work" && conflict.field == "entity"
        && conflict.remote.is_null() && conflicts.iter().any(|other| {
            other.field == "binding"
                && before.sources.get(&other.entity_key).is_some_and(|s| s.work_id == conflict.entity_key)
        });
    if choice == ConflictChoice::Remote && !awaiting_binding {
        set_conflict_value(&mut after, &conflict, &conflict.remote)?;
        deleted_covers = apply(&tx, &before, &after, &[], &mut destinations)?;
    }
    save_baseline(&tx, target_id, &remote_revision, &previous)?;
    tx.execute("DELETE FROM sync_conflicts WHERE conflict_id=?1", [conflict_id])?;
    let remaining = load_conflicts(store, target_id)?;
    for conflict in &remaining {
        tx.execute("DELETE FROM conflict_tag_destinations WHERE conflict_id=?1", [&conflict.conflict_id])?;
        save_tag_destinations(&tx, conflict, &destinations)?;
    }
    tx.commit()?;
    for cover_path in deleted_covers {
        store.cleanup_unused_cover(Some(&cover_path));
    }
    Ok(remaining)
}

fn has_entity(snapshot: &SyncSnapshot, conflict: &SyncConflictRecord) -> bool {
    let id = &conflict.entity_key;
    match conflict.entity_kind.as_str() {
        "work" => snapshot.works.contains_key(id),
        "edition" => snapshot.editions.contains_key(id),
        "source" => snapshot.sources.contains_key(id),
        "position" => snapshot.positions.contains_key(id),
        _ => false,
    }
}

fn current_conflict_value(snapshot: &SyncSnapshot, conflict: &SyncConflictRecord) -> Result<Value, CoreError> {
    let id = &conflict.entity_key;
    if conflict.field == "binding" {
        return Ok(source_binding(snapshot, id));
    }
    let entity = match conflict.entity_kind.as_str() {
        "work" => serde_json::to_value(snapshot.works.get(id))?,
        "edition" => serde_json::to_value(snapshot.editions.get(id))?,
        "source" => serde_json::to_value(snapshot.sources.get(id))?,
        "position" => return Ok(serde_json::to_value(snapshot.positions.get(id))?),
        _ => return Err(CoreError::InvalidSnapshot),
    };
    Ok(if conflict.field == "entity" { entity } else { entity[&conflict.field].clone() })
}

fn set_conflict_value(snapshot: &mut SyncSnapshot, conflict: &SyncConflictRecord, value: &Value) -> Result<(), CoreError> {
    let id = &conflict.entity_key;
    if conflict.field == "binding" {
        let old = snapshot.sources.get(id).cloned();
        set_value(&mut snapshot.sources, id, "entity", &value["source"])?;
        set_value(&mut snapshot.positions, id, "entity", &value["position"])?;
        if let Some(source) = snapshot.sources.get(id) {
            snapshot.editions.entry(source.edition_id.clone()).or_insert(serde_json::from_value(value["edition"].clone())?);
            snapshot.works.entry(source.work_id.clone()).or_insert(serde_json::from_value(value["work"].clone())?);
        }
        if let Some(old) = old {
            if !snapshot.sources.values().any(|source| source.edition_id == old.edition_id) {
                snapshot.editions.remove(&old.edition_id);
            }
            if !snapshot.editions.values().any(|edition| edition.work_id == old.work_id) {
                snapshot.works.remove(&old.work_id);
            }
        }
        return Ok(());
    }
    match conflict.entity_kind.as_str() {
        "work" => set_value(&mut snapshot.works, id, &conflict.field, value),
        "edition" => set_value(&mut snapshot.editions, id, &conflict.field, value),
        "source" => set_value(&mut snapshot.sources, id, &conflict.field, value),
        "position" => set_value(&mut snapshot.positions, id, "entity", value),
        _ => Err(CoreError::InvalidSnapshot),
    }
}

fn set_value<T: Serialize + DeserializeOwned>(
    map: &mut std::collections::BTreeMap<String, T>, id: &str, field: &str, value: &Value,
) -> Result<(), CoreError> {
    if field == "entity" {
        if value.is_null() { map.remove(id); }
        else { map.insert(id.into(), serde_json::from_value(value.clone())?); }
    } else {
        let mut entity = serde_json::to_value(map.get(id).ok_or(CoreError::InvalidSnapshot)?)?;
        entity[field] = value.clone();
        map.insert(id.into(), serde_json::from_value(entity)?);
    }
    Ok(())
}

