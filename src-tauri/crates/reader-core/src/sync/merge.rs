use std::collections::{BTreeMap, BTreeSet};

use serde::{de::DeserializeOwned, Serialize};
use serde_json::Value;

use super::{
    MergePlan, SyncAlias, SyncConflictRecord, SyncReaderSettings, SyncSnapshot,
    SYNC_SCHEMA_VERSION_V1,
};

pub fn merge_snapshots(base: Option<&SyncSnapshot>, local: &SyncSnapshot, remote: &SyncSnapshot) -> MergePlan {
    merge_with_conflicts(base, local, remote, &[])
}

pub(super) fn merge_with_conflicts(
    base: Option<&SyncSnapshot>, local: &SyncSnapshot, remote: &SyncSnapshot,
    unresolved: &[SyncConflictRecord],
) -> MergePlan {
    let empty = SyncSnapshot::default();
    let base = base.unwrap_or(&empty);
    let mut local = local.clone();
    let mut remote = remote.clone();
    local.normalize_deletions();
    remote.normalize_deletions();
    let aliases = reconcile(base, &local, &remote);
    remap(&mut local, &aliases);
    remap(&mut remote, &aliases);
    let mut plan = MergePlan { snapshot: SyncSnapshot::default(), conflicts: Vec::new(), aliases };
    plan.snapshot.schema_version = local.schema_version.max(remote.schema_version);
    for (device, seq) in base.device_seqs.iter().chain(&local.device_seqs).chain(&remote.device_seqs) {
        let entry = plan.snapshot.device_seqs.entry(device.clone()).or_default();
        *entry = (*entry).max(*seq);
    }
    plan.snapshot.reader_settings = if plan.snapshot.schema_version == SYNC_SCHEMA_VERSION_V1 {
        None
    } else {
        merge_reader_settings(
            base.reader_settings.as_ref(),
            local.reader_settings.as_ref(),
            remote.reader_settings.as_ref(),
        )
    };
    let mut first_sync_fields = BTreeMap::<_, BTreeSet<_>>::new();
    for conflict in unresolved.iter().filter(|conflict| conflict.base.is_none()) {
        first_sync_fields.entry((conflict.entity_kind.as_str(), conflict.entity_key.as_str()))
            .or_default().insert(conflict.field.as_str());
    }
    plan.snapshot.works = merge_map("work", &base.works, &local.works, &remote.works, &first_sync_fields, &mut plan.conflicts);
    plan.snapshot.editions = merge_map("edition", &base.editions, &local.editions, &remote.editions, &first_sync_fields, &mut plan.conflicts);
    plan.snapshot.sources = merge_map("source", &base.sources, &local.sources, &remote.sources, &first_sync_fields, &mut plan.conflicts);
    plan.snapshot.positions = merge_map("position", &base.positions, &local.positions, &remote.positions, &first_sync_fields, &mut plan.conflicts);

    // A move changes a source's parent graph. A concurrent progress update must be
    // resolved with that move so choosing either side preserves its complete source.
    for (id, original) in &base.sources {
        let l = local.sources.get(id);
        let r = remote.sources.get(id);
        let lp = local.positions.get(id);
        let rp = remote.positions.get(id);
        let bp = base.positions.get(id);
        let moved = |source: Option<&super::SyncSource>| source
            .is_none_or(|source| source.edition_id != original.edition_id || source.work_id != original.work_id);
        let same_binding = match (l, r) {
            (Some(l), Some(r)) => l.work_id == r.work_id && l.edition_id == r.edition_id,
            (None, None) => true,
            _ => false,
        };
        if !same_binding && ((moved(l) && (moved(r) || rp != bp || r != Some(original)))
            || (moved(r) && (lp != bp || l != Some(original))))
        {
            plan.conflicts.retain(|item| !(item.entity_key == *id
                && matches!(item.entity_kind.as_str(), "source" | "position")));
            conflict(&mut plan.conflicts, "source", id, "binding",
                Some(source_binding(base, id)), source_binding(&local, id), source_binding(&remote, id));
            replace(&mut plan.snapshot.sources, id, l);
            replace(&mut plan.snapshot.positions, id, lp);
        }
    }
    for (kind, ids) in base.tombstones.iter().chain(&local.tombstones).chain(&remote.tombstones) {
        plan.snapshot.tombstones.entry(kind.clone()).or_default().extend(ids.iter().cloned());
    }
    // A replica with no baseline can still learn about deletions. Once both
    // replicas have a baseline, the ordinary three-way comparison takes over.
    for (kind, ids) in &plan.snapshot.tombstones {
        for id in ids {
            let prior = base.tombstones.get(kind).is_some_and(|ids| ids.contains(id));
            if prior { continue; }
            match kind.as_str() {
                "work" if !base.works.contains_key(id) => { plan.snapshot.works.remove(id); }
                "edition" if !base.editions.contains_key(id) => { plan.snapshot.editions.remove(id); }
                "source" if !base.sources.contains_key(id) => { plan.snapshot.sources.remove(id); }
                "position" if !base.positions.contains_key(id) => { plan.snapshot.positions.remove(id); }
                _ => {},
            }
        }
    }
    for (kind, old, new) in [
        ("work", base.works.keys().collect::<BTreeSet<_>>(), plan.snapshot.works.keys().collect::<BTreeSet<_>>()),
        ("edition", base.editions.keys().collect(), plan.snapshot.editions.keys().collect()),
        ("source", base.sources.keys().collect(), plan.snapshot.sources.keys().collect()),
        ("position", base.positions.keys().collect(), plan.snapshot.positions.keys().collect()),
    ] {
        for id in old.difference(&new) {
            plan.snapshot.tombstones.entry(kind.into()).or_default().insert((*id).clone());
        }
    }
    let removed = |kind: &str, id: &str| plan.snapshot.tombstones.get(kind)
        .is_some_and(|ids| ids.contains(id));
    plan.snapshot.sources.retain(|_, source| {
        (plan.snapshot.editions.contains_key(&source.edition_id) || !removed("edition", &source.edition_id)
            || base.editions.contains_key(&source.edition_id))
            && (plan.snapshot.works.contains_key(&source.work_id) || !removed("work", &source.work_id)
                || base.works.contains_key(&source.work_id))
    });
    plan.snapshot.editions.retain(|_, edition| plan.snapshot.works.contains_key(&edition.work_id)
        || !removed("work", &edition.work_id) || base.works.contains_key(&edition.work_id));
    plan.snapshot.positions.retain(|id, _| plan.snapshot.sources.contains_key(id));
    for source in plan.snapshot.sources.values() {
        if let Some(edition) = local.editions.get(&source.edition_id).or_else(|| remote.editions.get(&source.edition_id)) {
            plan.snapshot.editions.entry(source.edition_id.clone()).or_insert_with(|| edition.clone());
        }
    }
    for edition in plan.snapshot.editions.values().filter(|edition| !edition.deleted) {
        if let Some(work) = local.works.get(&edition.work_id).or_else(|| remote.works.get(&edition.work_id)) {
            plan.snapshot.works.entry(edition.work_id.clone()).or_insert_with(|| work.clone());
        }
    }
    for (kind, ids) in &mut plan.snapshot.tombstones {
        ids.retain(|id| match kind.as_str() {
            "work" => !plan.snapshot.works.contains_key(id),
            "edition" => !plan.snapshot.editions.contains_key(id),
            "source" => !plan.snapshot.sources.contains_key(id),
            "position" => !plan.snapshot.positions.contains_key(id),
            _ => false,
        });
    }
    plan.snapshot.tombstones.retain(|_, ids| !ids.is_empty());
    plan
}

pub(super) fn source_binding(snapshot: &SyncSnapshot, id: &str) -> Value {
    let source = snapshot.sources.get(id);
    let edition = source.and_then(|source| snapshot.editions.get(&source.edition_id));
    let work = source.and_then(|source| snapshot.works.get(&source.work_id));
    serde_json::json!({
        "source": source, "position": snapshot.positions.get(id),
        "edition": edition, "work": work,
    })
}

fn merge_reader_settings(
    base: Option<&SyncReaderSettings>,
    local: Option<&SyncReaderSettings>,
    remote: Option<&SyncReaderSettings>,
) -> Option<SyncReaderSettings> {
    if local == remote {
        return local.cloned();
    }
    if local == base {
        return remote.cloned();
    }
    if remote == base {
        return local.cloned();
    }
    match (local, remote) {
        (Some(l), Some(r)) => {
            if r.updated_at > l.updated_at {
                Some(r.clone())
            } else if l.updated_at > r.updated_at {
                Some(l.clone())
            } else {
                // Deterministic tie-break when timestamps match to the millisecond.
                let lj = serde_json::to_string(l).unwrap_or_default();
                let rj = serde_json::to_string(r).unwrap_or_default();
                if rj >= lj { Some(r.clone()) } else { Some(l.clone()) }
            }
        }
        (Some(l), None) => Some(l.clone()),
        (None, Some(r)) => Some(r.clone()),
        (None, None) => None,
    }
}

fn replace<T: Clone>(map: &mut BTreeMap<String, T>, id: &str, value: Option<&T>) {
    if let Some(value) = value { map.insert(id.to_owned(), value.clone()); }
    else { map.remove(id); }
}

fn merge_map<T: Clone + PartialEq + Serialize + DeserializeOwned>(
    kind: &str, base: &BTreeMap<String, T>, local: &BTreeMap<String, T>, remote: &BTreeMap<String, T>,
    first_sync_fields: &BTreeMap<(&str, &str), BTreeSet<&str>>,
    conflicts: &mut Vec<SyncConflictRecord>,
) -> BTreeMap<String, T> {
    let ids: BTreeSet<_> = base.keys().chain(local.keys()).chain(remote.keys()).collect();
    let mut merged = BTreeMap::new();
    for id in ids {
        let (b, l, r) = (base.get(id), local.get(id), remote.get(id));
        let unresolved = first_sync_fields.get(&(kind, id.as_str()));
        let compare_fields = unresolved.is_some() && l.is_some() && r.is_some();
        let value = if l == r || (r == b && !compare_fields) {
            l.cloned()
        } else if l == b && !compare_fields {
            r.cloned()
        } else if let (Some(l), Some(r)) = (l, r) {
            if kind == "position" {
                let mut left = json(l);
                let mut right = json(r);
                let left_time = left.as_object_mut().and_then(|value| value.remove("updatedAt"));
                let right_time = right.as_object_mut().and_then(|value| value.remove("updatedAt"));
                if left == right {
                    Some(if left_time.as_ref().and_then(Value::as_str) >= right_time.as_ref().and_then(Value::as_str) {
                        l.clone()
                    } else {
                        r.clone()
                    })
                } else {
                    conflict(conflicts, kind, id, "position", b.map(json), json(l), json(r));
                    Some(l.clone())
                }
            } else {
                let mut left = json(l);
                let right = json(r);
                let base = b.map(json);
                let fields: BTreeSet<_> = [left.as_object(), right.as_object(), base.as_ref().and_then(Value::as_object)]
                    .into_iter().flatten().flat_map(|object| object.keys().cloned()).collect();
                for field in fields {
                    let value = left.as_object_mut().expect("sync entity object")
                        .entry(field.clone()).or_insert(Value::Null);
                    let right_value = right.get(&field).unwrap_or(&Value::Null);
                    let base_value = base.as_ref().and_then(|value| value.get(&field)).unwrap_or(&Value::Null);
                    if field == "updatedAt" {
                        if right_value.as_str() > value.as_str() { *value = right_value.clone(); }
                    } else if kind == "work" && field == "status" && b.is_none() {
                        // First sync keeps the furthest status: read > reading > unread.
                        let rank = |value: &Value| match value.as_str() {
                            Some("read") => 2, Some("reading") => 1, _ => 0,
                        };
                        if rank(right_value) > rank(value) { *value = right_value.clone(); }
                    } else if b.is_none() || unresolved.is_some_and(|fields| fields.contains(field.as_str())) {
                        let empty = |value: &Value| value.is_null() || value.as_str().is_some_and(str::is_empty);
                        if empty(value) {
                            *value = right_value.clone();
                        } else if value != right_value && !empty(right_value) {
                            conflict(conflicts, kind, id, &field, None, value.clone(), right_value.clone());
                        }
                    } else if &*value == base_value {
                        *value = right_value.clone();
                    } else if value != right_value && right_value != base_value {
                        conflict(conflicts, kind, id, &field, Some(base_value.clone()), value.clone(), right_value.clone());
                    }
                }
                Some(serde_json::from_value(left).expect("merged fields retain their types"))
            }
        } else {
            conflict(conflicts, kind, id, "entity", b.map(json), json(l), json(r));
            l.cloned()
        };
        if let Some(value) = value { merged.insert(id.clone(), value); }
    }
    merged
}

fn json(value: impl Serialize) -> Value {
    serde_json::to_value(value).expect("sync types serialize")
}

fn conflict(conflicts: &mut Vec<SyncConflictRecord>, kind: &str, id: &str, field: &str,
            base: Option<Value>, local: Value, remote: Value) {
    conflicts.push(SyncConflictRecord {
        conflict_id: String::new(), target_id: String::new(), entity_key: id.into(),
        entity_kind: kind.into(), label: id.into(), field: field.into(),
        base, local, remote, revision: String::new(), created_at: String::new(),
    });
}

fn reconcile(base: &SyncSnapshot, local: &SyncSnapshot, remote: &SyncSnapshot) -> Vec<SyncAlias> {
    let mut aliases = Vec::new();
    let mut used = BTreeSet::new();
    for (local_id, l) in &local.sources {
        if base.sources.contains_key(local_id) || remote.sources.contains_key(local_id) { continue; }
        let mut candidates = remote.sources.iter().filter(|(id, r)| {
            !base.sources.contains_key(*id) && !local.sources.contains_key(*id)
                && l.provider_id == r.provider_id && l.language == r.language
                && l.edition_label == r.edition_label
                && local.editions.get(&l.edition_id).map(|edition| &edition.label)
                    == remote.editions.get(&r.edition_id).map(|edition| &edition.label)
                && ((!l.identity_key.is_empty() && l.identity_key == r.identity_key
                    && !l.identity_key.contains(":sha256:")
                    && !super::portable_identity(&l.identity_key).is_empty())
                    || l.file_hash.as_deref().is_some_and(|hash| hash.len() == 64
                        && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
                        && r.file_hash.as_deref().is_some_and(|other| hash.eq_ignore_ascii_case(other))))
        });
        let Some((remote_id, r)) = candidates.next() else { continue };
        if candidates.next().is_some() || !used.insert(remote_id) { continue; }
        for (kind, left, right) in [("work", &l.work_id, &r.work_id),
            ("edition", &l.edition_id, &r.edition_id), ("source", local_id, remote_id)]
        {
            if left == right { continue; }
            // Keep the published IDs so the remote replica can keep its file bindings.
            if !aliases.iter().any(|alias: &SyncAlias| alias.kind == kind && alias.alias_id == *left) {
                aliases.push(SyncAlias { kind: kind.into(), alias_id: left.clone(), canonical_id: right.clone() });
            }
        }
    }
    aliases
}

pub(super) fn remap(snapshot: &mut SyncSnapshot, aliases: &[SyncAlias]) {
    let canonical = |kind: &str, id: &str| aliases.iter()
        .find(|alias| alias.kind == kind && alias.alias_id == id)
        .map_or_else(|| id.to_owned(), |alias| alias.canonical_id.clone());
    for alias in aliases {
        match alias.kind.as_str() {
            "work" => if let Some(value) = snapshot.works.remove(&alias.alias_id) {
                snapshot.works.entry(alias.canonical_id.clone()).or_insert(value);
            },
            "edition" => if let Some(value) = snapshot.editions.remove(&alias.alias_id) {
                snapshot.editions.entry(alias.canonical_id.clone()).or_insert(value);
            },
            "source" => {
                if let Some(value) = snapshot.sources.remove(&alias.alias_id) {
                    snapshot.sources.entry(alias.canonical_id.clone()).or_insert(value);
                }
                if let Some(value) = snapshot.positions.remove(&alias.alias_id) {
                    snapshot.positions.entry(alias.canonical_id.clone()).or_insert(value);
                }
            }
            _ => {},
        }
    }
    for edition in snapshot.editions.values_mut() {
        edition.work_id = canonical("work", &edition.work_id);
    }
    for source in snapshot.sources.values_mut() {
        source.work_id = canonical("work", &source.work_id);
        source.edition_id = canonical("edition", &source.edition_id);
    }
    for (kind, ids) in &mut snapshot.tombstones {
        *ids = ids.iter().map(|id| canonical(if kind == "position" { "source" } else { kind }, id)).collect();
    }
}

