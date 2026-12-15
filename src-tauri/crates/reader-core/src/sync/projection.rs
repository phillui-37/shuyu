use std::collections::BTreeSet;

use rusqlite::{params, OptionalExtension, Transaction};

use super::{
    SyncAlias, SyncEdition, SyncReaderSettings, SyncSnapshot, SyncSource, SyncWork,
    SYNC_SCHEMA_VERSION_V1, SYNC_SCHEMA_VERSION_V2,
};
use crate::store::{
    merge_work_tags_tx, now_utc_iso, save_reader_settings_with_timestamp_tx, upsert_position_tx,
};
use crate::types::PageTurnDirection;
use crate::{CoreError, ReaderStore};

pub(super) fn capture(store: &ReaderStore) -> Result<SyncSnapshot, CoreError> {
    let schema_version = store.sync_schema_version()?;
    let mut snapshot = SyncSnapshot {
        schema_version,
        ..SyncSnapshot::default()
    };
    if schema_version >= SYNC_SCHEMA_VERSION_V2 {
        if let Some((settings, updated_at)) = store.get_reader_settings_with_updated_at()? {
            snapshot.reader_settings = Some(SyncReaderSettings::from_reader_settings(
                settings, updated_at,
            ));
        }
    }
    let mut works = store.conn.prepare(
        "SELECT work_id,title,author,status,series_name,volume_number,updated_at FROM works",
    )?;
    for row in works.query_map([], |row| Ok((
        row.get::<_, String>(0)?, row.get::<_, String>(3)?,
        SyncWork {
            title: row.get(1)?, author: row.get(2)?, status: crate::WorkStatus::Unread,
            series_name: row.get(4)?, volume_number: row.get(5)?,
            updated_at: row.get(6)?, deleted: false,
        },
    )))? {
        let (id, status, mut work) = row?;
        work.status = status.parse()?;
        snapshot.works.insert(id, work);
    }
    let mut editions = store.conn.prepare("SELECT edition_id,work_id,label,created_at FROM editions")?;
    for row in editions.query_map([], |row| Ok((row.get::<_, String>(0)?, SyncEdition {
        work_id: row.get(1)?, label: row.get(2)?, updated_at: row.get(3)?, deleted: false,
    })))? {
        let (id, edition) = row?;
        snapshot.editions.insert(id, edition);
    }
    let mut sources = store.conn.prepare("SELECT source_id FROM sources")?;
    for row in sources.query_map([], |row| row.get::<_, String>(0))? {
        let id = row?;
        let source = store.get_source(&id)?.ok_or(CoreError::InvalidSnapshot)?;
        snapshot.sources.insert(id.clone(), SyncSource {
            identity_key: source.identity_key, provider_id: source.provider_id,
            edition_id: source.edition_id, work_id: source.work_id, title: source.title,
            author: source.author, language: source.language, file_hash: source.file_hash,
            file_size: source.file_size, edition_label: source.edition_label,
            detected_direction: source.detected_direction, direction_pref: source.direction_pref,
            page_turn_direction: if schema_version >= SYNC_SCHEMA_VERSION_V2 {
                source.page_turn_direction.to_non_auto()
            } else {
                None
            },
            dav_href: source.dav_href, url: Some(source.url),
        });
        if let Some(position) = source.position {
            snapshot.positions.insert(id, position);
        }
    }
    let mut deleted = store.conn.prepare("SELECT entity_kind,entity_id FROM deleted_entities")?;
    for row in deleted.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))? {
        let (kind, id) = row?;
        let present = match kind.as_str() {
            "work" => snapshot.works.contains_key(&id),
            "edition" => snapshot.editions.contains_key(&id),
            "source" => snapshot.sources.contains_key(&id),
            "position" => snapshot.positions.contains_key(&id),
            _ => return Err(CoreError::InvalidSnapshot),
        };
        if !present {
            snapshot.tombstones.entry(kind).or_default().insert(id);
        }
    }
    snapshot.sanitize();
    Ok(snapshot)
}

pub(super) fn apply(
    tx: &Transaction<'_>, before: &SyncSnapshot, after: &SyncSnapshot, aliases: &[SyncAlias],
) -> Result<Vec<String>, CoreError> {
    let now = now_utc_iso();
    let mut changed_activity = BTreeSet::new();
    let mut deleted_covers = Vec::new();
    for (id, work) in &after.works {
        if work.deleted || before.works.get(id) == Some(work) { continue; }
        let cover = aliases.iter().find(|alias| alias.kind == "work" && alias.canonical_id == *id
            && before.works.contains_key(&alias.alias_id))
            .map(|alias| alias.alias_id.as_str());
        tx.execute(
            "INSERT INTO works(work_id,title,author,status,series_name,volume_number,created_at,updated_at,
                cover_path,cover_sha256,cover_mime,cover_updated_at)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?7,
                (SELECT cover_path FROM works WHERE work_id=?8),
                (SELECT cover_sha256 FROM works WHERE work_id=?8),
                (SELECT cover_mime FROM works WHERE work_id=?8),
                (SELECT cover_updated_at FROM works WHERE work_id=?8))
             ON CONFLICT(work_id) DO UPDATE SET title=excluded.title,author=excluded.author,status=excluded.status,
               series_name=excluded.series_name,volume_number=excluded.volume_number,updated_at=excluded.updated_at,
               cover_path=COALESCE(works.cover_path,excluded.cover_path),
               cover_sha256=COALESCE(works.cover_sha256,excluded.cover_sha256),
               cover_mime=COALESCE(works.cover_mime,excluded.cover_mime),
               cover_updated_at=COALESCE(works.cover_updated_at,excluded.cover_updated_at)",
            params![id, work.title, work.author, work.status.as_str(), work.series_name, work.volume_number,
                work.updated_at, cover],
        )?;
        let prev_series = before.works.get(id).and_then(|w| w.series_name.as_deref());
        if before.works.contains_key(id) && prev_series != work.series_name.as_deref() {
            // Defer series_id re-binding to the shelf-tags sidecar sync so cross-device
            // series renames do not create spurious series IDs or tombstones.
            tx.execute(
                "UPDATE works SET series_id = NULL, series_updated_at = NULL WHERE work_id = ?1",
                [id],
            )?;
        }
    }
    // Preserve volume tags when reconciliation replaces a work ID.
    for alias in aliases.iter().filter(|alias| alias.kind == "work"
        && before.works.contains_key(&alias.alias_id)
        && after.works.get(&alias.canonical_id).is_some_and(|work| !work.deleted))
    {
        merge_work_tags_tx(tx, &alias.alias_id, &alias.canonical_id, &now)?;
    }
    for (id, edition) in &after.editions {
        if edition.deleted || before.editions.get(id) == Some(edition) { continue; }
        let language = after.sources.values().find(|source| source.edition_id == *id)
            .and_then(|source| source.language.as_deref());
        tx.execute(
            "INSERT INTO editions(edition_id,work_id,label,created_at,language) VALUES(?1,?2,?3,?4,?5)
             ON CONFLICT(edition_id) DO UPDATE SET work_id=excluded.work_id,label=excluded.label,
               created_at=excluded.created_at",
            params![id, edition.work_id, edition.label, edition.updated_at, language],
        )?;
    }
    for (id, source) in &after.sources {
        if before.sources.get(id) == Some(source) { continue; }
        if let Some(old) = before.sources.get(id).filter(|old| old.work_id != source.work_id) {
            changed_activity.insert(old.work_id.as_str());
            changed_activity.insert(source.work_id.as_str());
        }
        let old_id = if before.sources.contains_key(id) {
            id.as_str()
        } else {
            aliases.iter().find(|alias| alias.kind == "source" && alias.canonical_id == *id
                && before.sources.contains_key(&alias.alias_id))
                .map_or(id.as_str(), |alias| alias.alias_id.as_str())
        };
        let private = tx.query_row(
            "SELECT url,dav_account_id,content_missing,identity_key,file_hash,metadata_placeholder,page_turn_direction FROM sources WHERE source_id=?1",
            [old_id],
            |row| Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, bool>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, bool>(5)?,
                row.get::<_, String>(6)?,
            )),
        ).optional()?;
        let local = source.provider_id.starts_with("local-");
        let old_url = private.as_ref().map(|record| record.0.as_str());
        let url = if local || old_url.and_then(super::web_url).as_ref() == source.url.as_ref() {
            old_url.unwrap_or_default()
        } else {
            source.url.as_deref().unwrap_or_default()
        };
        let identity = private.as_ref().map(|record| record.3.as_str())
            .filter(|identity| super::portable_identity(identity) == source.identity_key)
            .unwrap_or(&source.identity_key);
        let account = private.as_ref().and_then(|record| record.1.as_deref());
        let page_turn_direction = if after.schema_version == SYNC_SCHEMA_VERSION_V1 {
            private
                .as_ref()
                .and_then(|record| record.6.parse::<PageTurnDirection>().ok())
                .unwrap_or_default()
        } else {
            source.page_turn_direction.unwrap_or_default()
        };
        let missing = local && private.as_ref().is_none_or(|record| {
            let different_file = record.4.as_deref().zip(source.file_hash.as_deref())
                .is_some_and(|(local, synced)| !local.eq_ignore_ascii_case(synced));
            record.2 || url.is_empty() || different_file
        });
        let placeholder = missing
            && source.file_hash.is_none()
            && (private.as_ref().is_some_and(|record| record.5)
                || (identity.is_empty() && source.dav_href.is_some()));
        tx.execute(
            "INSERT INTO sources(source_id,edition_id,work_id,provider_id,identity_key,title,author,url,language,
              direction_pref,page_turn_direction,created_at,updated_at,file_hash,file_size,edition_label,detected_direction,
              dav_account_id,dav_href,content_missing,metadata_placeholder)
             VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?12,?13,?14,?15,?16,?17,?18,?19,?20)
             ON CONFLICT(source_id) DO UPDATE SET edition_id=excluded.edition_id,work_id=excluded.work_id,
               provider_id=excluded.provider_id,identity_key=excluded.identity_key,title=excluded.title,
               author=excluded.author,url=excluded.url,language=excluded.language,direction_pref=excluded.direction_pref,
               page_turn_direction=excluded.page_turn_direction,
               file_hash=excluded.file_hash,file_size=excluded.file_size,edition_label=excluded.edition_label,
               detected_direction=excluded.detected_direction,dav_href=excluded.dav_href,
               dav_account_id=excluded.dav_account_id,content_missing=excluded.content_missing,
               metadata_placeholder=excluded.metadata_placeholder",
            params![id, source.edition_id, source.work_id, source.provider_id, identity, source.title,
                source.author, url, source.language, source.direction_pref.as_str(),
                page_turn_direction.as_str(), now, source.file_hash,
                source.file_size, source.edition_label, source.detected_direction.map(|d| d.as_str()),
                account, source.dav_href, missing, placeholder],
        )?;
        for alias in aliases.iter().filter(|a| a.kind == "source" && a.canonical_id == *id && a.alias_id != *id) {
            tx.execute(
                "UPDATE dav_source_aliases SET source_id=?1 WHERE source_id=?2",
                params![id, alias.alias_id],
            )?;
        }
    }
    for (id, position) in &after.positions {
        if before.positions.get(id) == Some(position) { continue; }
        let source = after.sources.get(id).ok_or(CoreError::InvalidSnapshot)?;
        changed_activity.insert(source.work_id.as_str());
        let mut position = position.clone();
        if source.provider_id.starts_with("local-") {
            let local_url: String = tx.query_row("SELECT url FROM sources WHERE source_id=?1", [id], |row| row.get(0))?;
            position.url = (!local_url.is_empty()).then_some(local_url);
        }
        upsert_position_tx(tx, id, &source.work_id, &position, &now)?;
    }

    for id in before.positions.keys().filter(|id| !after.positions.contains_key(*id)) {
        if let Some(source) = before.sources.get(id) {
            changed_activity.insert(source.work_id.as_str());
        }
        tx.execute("DELETE FROM source_positions WHERE source_id=?1", [id])?;
    }
    for id in before.sources.keys().filter(|id| !after.sources.contains_key(*id)) {
        changed_activity.insert(before.sources[id].work_id.as_str());
        tx.execute("DELETE FROM source_positions WHERE source_id=?1", [id])?;
        tx.execute("DELETE FROM sources WHERE source_id=?1", [id])?;
    }
    for id in before.editions.keys().filter(|id| after.editions.get(*id).is_none_or(|edition| edition.deleted)) {
        tx.execute("DELETE FROM editions WHERE edition_id=?1", [id])?;
    }
    for id in before.works.keys().filter(|id| after.works.get(*id).is_none_or(|work| work.deleted)) {
        // When an already-synced work is deleted because all its sources were relocated into
        // one surviving destination work (producing no reconciliation alias), carry its volume tags over.
        let mut destinations = BTreeSet::<&str>::new();
        for (src_id, _prev_src) in before.sources.iter().filter(|(_, s)| s.work_id == *id) {
            let resolved_src_id = aliases
                .iter()
                .find(|a| a.kind == "source" && a.alias_id == *src_id)
                .map_or(src_id.as_str(), |a| a.canonical_id.as_str());
            if let Some(next_src) = after.sources.get(resolved_src_id) {
                if next_src.work_id != *id
                    && after.works.get(&next_src.work_id).is_some_and(|w| !w.deleted)
                {
                    destinations.insert(next_src.work_id.as_str());
                }
            }
        }
        if destinations.len() == 1 {
            if let Some(&dest_work_id) = destinations.iter().next() {
                merge_work_tags_tx(tx, id, dest_work_id, &now)?;
            }
        }
        if let Some(cover_path) = tx
            .query_row("SELECT cover_path FROM works WHERE work_id=?1", [id], |row| row.get::<_, Option<String>>(0))
            .optional()?
            .flatten()
        {
            deleted_covers.push(cover_path);
        }
        tx.execute("DELETE FROM works WHERE work_id=?1", [id])?;
    }
    for id in changed_activity {
        let Some(work) = after.works.get(id).filter(|work| !work.deleted) else { continue };
        tx.execute(
            "UPDATE works SET updated_at=?2,
                 last_read_source_id=(SELECT s.source_id FROM sources s JOIN source_positions p USING(source_id)
                    WHERE s.work_id=?1 ORDER BY p.updated_at DESC,s.source_id LIMIT 1),
                 last_read_at=(SELECT MAX(p.updated_at) FROM sources s JOIN source_positions p USING(source_id)
                    WHERE s.work_id=?1)
             WHERE work_id=?1",
            params![id, work.updated_at],
        )?;
    }
    for (kind, ids) in &after.tombstones {
        for id in ids {
            tx.execute("INSERT OR IGNORE INTO deleted_entities VALUES(?1,?2,?3)", params![kind, id, now])?;
        }
    }
    for (kind, ids) in [("work", after.works.keys().collect::<Vec<_>>()),
        ("edition", after.editions.keys().collect()), ("source", after.sources.keys().collect()),
        ("position", after.positions.keys().collect())]
    {
        for id in ids {
            tx.execute("DELETE FROM deleted_entities WHERE entity_kind=?1 AND entity_id=?2", params![kind,id])?;
        }
    }
    if after.schema_version >= SYNC_SCHEMA_VERSION_V2 && after.reader_settings != before.reader_settings {
        if let Some(settings) = &after.reader_settings {
            save_reader_settings_with_timestamp_tx(
                tx,
                settings.to_reader_settings(),
                &settings.updated_at,
            )?;
        }
    }
    Ok(deleted_covers)
}

