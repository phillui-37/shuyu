#[path = "support/dav_server.rs"]
mod dav_server;

use dav_server::{client, DavServer};
use reader_core::sync::{
    debug_feedback_webdav_href, get_sync_state, manual_checks_webdav_href, resolve_sync_conflict,
    sync_debug_feedback_with_adapter, sync_manual_checks_with_adapter, sync_with_adapter,
    ConflictChoice, DebugFeedbackSyncAdapter, DirectoryDebugFeedbackAdapter,
    DirectoryManualChecksAdapter, DirectorySyncAdapter, ExpectedRevision, ManualChecksSnapshot,
    ManualChecksSyncAdapter, ProgressSyncAdapter, SyncRevision, SyncSnapshot, VersionedSnapshot,
    WebDavDebugFeedbackAdapter, WebDavManualChecksAdapter, WebDavSyncAdapter,
};
use reader_core::types::{DavAccountInput, DavAccountPurpose, DavPreset};
use reader_core::{
    CheckStatus, CoreError, PositionPrecision, ReaderStore, ReadingDirection, SourcePosition,
    SourceRelation, SpreadMode, Stage1Capability, UpsertSourceInput, WorkStatus,
};
use tempfile::tempdir;

fn position(page: u32) -> SourcePosition {
    SourcePosition {
        chapter_id: None, chapter_title: None, url: Some(r"Z:\private\local-book.pdf".into()),
        paragraph_index: None, char_offset: None, first_line_snippet: None, kindle_location: None,
        epub_cfi: None, page_number: Some(page), page_ratio: None, content_hash: None,
        precision: PositionPrecision::PdfPage, direction: ReadingDirection::HorizontalTb,
        spread_mode: SpreadMode::Single, updated_at: format!("2026-12-02T00:00:{page:02}Z"),
    }
}

fn import(store: &mut ReaderStore, id: &str, hash: char, work: Option<String>) {
    import_edition(store, id, hash, work, "", "en");
}

fn import_edition(
    store: &mut ReaderStore, id: &str, hash: char, work: Option<String>, identity: &str, language: &str,
) {
    store.upsert_source_and_position(UpsertSourceInput {
        source_id: Some(id.into()), target_work_id: work.clone(),
        relation: work.map(|_| SourceRelation::SameEdition), provider_id: "local-pdf".into(),
        identity_key: identity.into(), title: "Book".into(), author: "Author".into(),
        url: r"Z:\private\local-book.pdf".into(), language: Some(language.into()),
        file_hash: Some(hash.to_string().repeat(64)), file_size: Some(123), edition_label: None,
        detected_direction: None, direction_pref: None, page_turn_direction: None, position: None,
        series_name: None, volume_number: None, cover_data_url: None,
    }).unwrap();
}

fn sync(store: &ReaderStore, adapter: &dyn ProgressSyncAdapter) {
    let result = sync_with_adapter(store, adapter, "device").unwrap();
    assert_eq!(result.status, "synced", "{:?}", result.conflicts);
    assert_eq!(get_sync_state(store, adapter.target_id()).unwrap().pending_changes_count, 0);
}

fn scenario(adapter: &dyn ProgressSyncAdapter) {
    let tmp = tempdir().unwrap();
    let mut a = ReaderStore::open(&tmp.path().join("a.db"), None).unwrap();
    let mut b = ReaderStore::open(&tmp.path().join("b.db"), None).unwrap();

    import(&mut a, "shared", 'a', None);
    import(&mut b, "independent", 'a', None);
    let a_work = a.list_works().unwrap()[0].work_id.clone();
    let b_work = b.list_works().unwrap()[0].work_id.clone();
    a.set_work_status(&a_work, WorkStatus::Reading).unwrap();
    b.set_work_status(&b_work, WorkStatus::Read).unwrap();
    b.set_shelf_tags(&b_work, reader_core::types::ShelfTagScope::Volume, &["local".into()]).unwrap();
    a.bind_dav_source("shared", "dav-private-identifier", "shelf/book.pdf").unwrap();
    a.save_local_position("shared", position(10), None).unwrap();
    let public = a.save_dav_account(DavAccountInput {
        account_id: "dav-private-identifier".into(), name: "Private".into(),
        purpose: DavAccountPurpose::Books, preset: DavPreset::Custom,
        base_url: "https://dav-private-host.example/dav/".into(), book_root_href: "shelf".into(),
        sync_href: "progress-v1.json".into(), username: "private-user".into(),
        secret: "private-password".into(), clear_secret: false,
    }).unwrap();
    assert!(!serde_json::to_string(&public).unwrap().contains("private-password"));
    sync(&a, adapter);
    sync(&b, adapter);
    sync(&a, adapter);
    assert!(b.get_source("independent").unwrap().is_none());
    assert_eq!(b.get_source("shared").unwrap().unwrap().url, r"Z:\private\local-book.pdf");
    let b_connection = rusqlite::Connection::open(tmp.path().join("b.db")).unwrap();
    let aliases: u32 = b_connection.query_row("SELECT COUNT(*) FROM sync_aliases", [], |row| row.get(0)).unwrap();
    assert_eq!(aliases, 3);
    assert_eq!(b.get_work(&a_work).unwrap().unwrap().volume_tags, ["local"]);
    assert!(a.get_work(&a_work).unwrap().unwrap().volume_tags.is_empty());
    assert_eq!(a.get_work(&a_work).unwrap().unwrap().status, WorkStatus::Read);

    import(&mut a, "second", 'b', Some(a_work.clone()));
    a.bind_dav_source("second", "dav-private-identifier", "shelf/second.pdf").unwrap();
    a.save_local_position("second", position(3), None).unwrap();
    sync(&a, adapter);
    sync(&b, adapter);
    assert!(b.dav_source_binding("second").unwrap().unwrap().content_missing);
    let second = b.get_source("second").unwrap().unwrap();
    assert_eq!(second.url, "");
    assert_eq!(second.position.unwrap().page_number, Some(3));

    a.save_local_position("second", position(7), None).unwrap();
    b.save_local_position("shared", position(11), None).unwrap();
    sync(&a, adapter);
    sync(&b, adapter);
    sync(&a, adapter);
    assert_eq!(a.get_source("shared").unwrap().unwrap().position.unwrap().page_number, Some(11));
    assert_eq!(b.get_source("second").unwrap().unwrap().position.unwrap().page_number, Some(7));

    a.set_work_status(&a_work, WorkStatus::Unread).unwrap();
    b.save_local_position("shared", position(12), None).unwrap();
    sync(&a, adapter);
    sync(&b, adapter);
    sync(&a, adapter);
    assert_eq!(a.get_work(&a_work).unwrap().unwrap().status, WorkStatus::Unread);
    assert_eq!(a.get_source("shared").unwrap().unwrap().position.unwrap().page_number, Some(12));

    a.set_work_status(&a_work, WorkStatus::Read).unwrap();
    b.set_work_status(&a_work, WorkStatus::Reading).unwrap();
    a.save_local_position("shared", position(20), None).unwrap();
    b.save_local_position("shared", position(2), None).unwrap();
    sync(&b, adapter);
    let outcome = sync_with_adapter(&a, adapter, "a").unwrap();
    assert_eq!(outcome.status, "conflict");
    assert_eq!(outcome.conflicts.len(), 2);
    for item in outcome.conflicts {
        assert!(matches!(resolve_sync_conflict(&a, adapter.target_id(), &item.conflict_id, "old", ConflictChoice::Remote),
            Err(CoreError::ConflictRevisionMismatch)));
        let choice = if item.field == "position" { ConflictChoice::Remote } else { ConflictChoice::Local };
        resolve_sync_conflict(&a, adapter.target_id(), &item.conflict_id, &item.revision, choice).unwrap();
    }
    assert_eq!(a.get_source("shared").unwrap().unwrap().position.unwrap().page_number, Some(2));
    sync(&a, adapter);
    sync(&b, adapter);

    a.detach_source("shared").unwrap();
    b.save_local_position("shared", position(5), None).unwrap();
    sync(&b, adapter);
    let outcome = sync_with_adapter(&a, adapter, "a").unwrap();
    let binding = outcome.conflicts.iter().find(|conflict| conflict.field == "binding").unwrap();
    resolve_sync_conflict(&a, adapter.target_id(), &binding.conflict_id, &binding.revision, ConflictChoice::Remote).unwrap();
    sync(&a, adapter);
    sync(&b, adapter);
    let before = adapter.read().unwrap().unwrap();
    sync(&a, adapter);
    sync(&b, adapter);
    let after = adapter.read().unwrap().unwrap();
    assert_eq!(before, after);
    assert_eq!(after.snapshot.works.len(), 1);
    assert_eq!(after.snapshot.editions.len(), 1);
    assert_eq!(after.snapshot.sources.len(), 2);

    let mut web = after.snapshot.sources["shared"].clone();
    web.provider_id = "kindle".into();
    web.url = Some("https://web-user:web-pass-fixture-42@example.com/book?token=query-secret#fragment-secret".into());
    let mut payload = after.snapshot.clone();
    payload.sources.insert("web".into(), web);
    let bytes = payload.canonical_bytes().unwrap();
    let json = std::str::from_utf8(&bytes).unwrap();
    for forbidden in ["local-book.pdf", "private-password", "private-user", "dav-private-host",
        "dav-private-identifier", "web-user", "web-pass-fixture-42", "query-secret", "fragment-secret",
        "cookies", "coverPath", "coverDataUrl"]
    {
        assert!(!json.contains(forbidden), "leaked {forbidden}");
    }
    assert!(json.contains("https://example.com/book"));
    let raw = String::from_utf8(after.snapshot.canonical_bytes().unwrap()).unwrap();
    assert!(!raw.contains("private"));

    a.set_sync_offline(true).unwrap();
    assert!(matches!(sync_with_adapter(&a, adapter, "a"), Err(CoreError::Offline)));
}

#[test]
fn two_device_directory() {
    let tmp = tempdir().unwrap();
    scenario(&DirectorySyncAdapter::new("target", tmp.path()));
}

#[test]
fn two_device_webdav() {
    let server = DavServer::new();
    scenario(&WebDavSyncAdapter::new("target", client(&server)));
}

struct Race<'a> {
    inner: &'a dyn ProgressSyncAdapter,
    won: std::cell::Cell<bool>,
}

impl ProgressSyncAdapter for Race<'_> {
    fn target_id(&self) -> &str { self.inner.target_id() }
    fn read(&self) -> Result<Option<VersionedSnapshot>, CoreError> { self.inner.read() }
    fn compare_and_swap(&self, expected: &ExpectedRevision, snapshot: &SyncSnapshot) -> Result<SyncRevision, CoreError> {
        if !self.won.replace(true) {
            assert_eq!(*expected, ExpectedRevision::Missing);
            self.inner.compare_and_swap(expected, &SyncSnapshot::default())?;
        }
        self.inner.compare_and_swap(expected, snapshot)
    }
}

fn creation_race(inner: &dyn ProgressSyncAdapter) {
    let mut store = ReaderStore::open(":memory:".as_ref(), None).unwrap();
    import(&mut store, "race", 'c', None);
    let racing = Race { inner, won: std::cell::Cell::new(false) };
    sync(&store, &racing);
    assert!(inner.read().unwrap().unwrap().snapshot.sources.contains_key("race"));
    assert!(matches!(inner.compare_and_swap(&ExpectedRevision::Missing, &SyncSnapshot::default()),
        Err(CoreError::PreconditionFailed)));
}

#[test]
fn both_adapters_retry_creation_races() {
    let tmp = tempdir().unwrap();
    creation_race(&DirectorySyncAdapter::new("directory", tmp.path()));
    let server = DavServer::new();
    creation_race(&WebDavSyncAdapter::new("dav", client(&server)));
    assert!(server.state.lock().unwrap().conflicts >= 2);
}

struct LostResponse<'a>(&'a DavServer, WebDavSyncAdapter);

impl ProgressSyncAdapter for LostResponse<'_> {
    fn target_id(&self) -> &str { self.1.target_id() }
    fn read(&self) -> Result<Option<VersionedSnapshot>, CoreError> { self.1.read() }
    fn compare_and_swap(&self, expected: &ExpectedRevision, snapshot: &SyncSnapshot) -> Result<SyncRevision, CoreError> {
        {
            let mut state = self.0.state.lock().unwrap();
            state.lost_put = true;
            state.hide_reads = 2;
        }
        self.1.compare_and_swap(expected, snapshot)
    }
}

#[test]
fn webdav_validators_auth_and_journal_recovery() {
    let tmp = tempdir().unwrap();
    let path = tmp.path().join("journal.db");
    let mut store = ReaderStore::open(&path, None).unwrap();
    let server = DavServer::new();
    server.state.lock().unwrap().auth = true;
    let unauthenticated = reader_core::webdav::WebDavClient::new(reader_core::webdav::WebDavConfig {
        base_url: format!("{}dav/", server.origin), book_root_href: String::new(),
        sync_href: "progress-v1.json".into(), username: "wrong".into(), secret: String::new(),
        preset: DavPreset::Custom,
    }).unwrap();
    assert!(matches!(WebDavSyncAdapter::new("auth", unauthenticated).read(), Err(CoreError::AuthRequired)));
    let adapter = WebDavSyncAdapter::new("journal", client(&server));
    sync(&store, &adapter);
    assert!(adapter.read().unwrap().unwrap().revision.starts_with('"'));

    server.state.lock().unwrap().weak = true;
    assert!(matches!(sync_with_adapter(&store, &adapter, "a"), Err(CoreError::WeakValidator)));
    server.state.lock().unwrap().weak = false;

    import(&mut store, "lost", 'd', None);
    let failure = LostResponse(&server, adapter);
    assert!(sync_with_adapter(&store, &failure, "a").is_err());
    drop(store);
    let conn = rusqlite::Connection::open(&path).unwrap();
    let count = |table| conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| row.get::<_, i64>(0)).unwrap();
    assert_eq!(count("sync_attempts"), 1);
    let mut store = ReaderStore::open(&path, None).unwrap();
    let puts = server.state.lock().unwrap().puts;
    sync(&store, &failure.1);
    assert_eq!(count("sync_attempts"), 0);
    assert_eq!(server.state.lock().unwrap().puts, puts);

    import(&mut store, "no-etag", 'e', None);
    server.state.lock().unwrap().omit_put_etag = true;
    sync(&store, &failure.1);
}

struct EditDuringPut<'a> {
    inner: &'a dyn ProgressSyncAdapter,
    db_path: &'a std::path::Path,
}

impl ProgressSyncAdapter for EditDuringPut<'_> {
    fn target_id(&self) -> &str { self.inner.target_id() }

    fn read(&self) -> Result<Option<VersionedSnapshot>, CoreError> { self.inner.read() }

    fn compare_and_swap(&self, expected: &ExpectedRevision, snapshot: &SyncSnapshot) -> Result<SyncRevision, CoreError> {
        let mut store = ReaderStore::open(self.db_path, None)?;
        assert!(matches!(sync_with_adapter(&store, self.inner, "other"), Err(CoreError::SyncInProgress)));
        store.save_local_position("local", position(2), None)?;
        self.inner.compare_and_swap(expected, snapshot)
    }
}

fn edits_during_put(adapter: &dyn ProgressSyncAdapter) {
    let tmp = tempdir().unwrap();
    let path = tmp.path().join("a.db");
    let mut store = ReaderStore::open(&path, None).unwrap();
    import(&mut store, "local", 'f', None);
    store.save_local_position("local", position(12), None).unwrap();
    let concurrent = EditDuringPut { inner: adapter, db_path: &path };
    sync_with_adapter(&store, &concurrent, "a").unwrap();
    let pending = get_sync_state(&store, adapter.target_id()).unwrap();
    assert!(pending.pending_changes_count > 0);
    assert_eq!(store.get_source("local").unwrap().unwrap().position.unwrap().page_number, Some(2));
    assert_eq!(adapter.read().unwrap().unwrap().snapshot.positions["local"].page_number, Some(12));
    sync(&store, adapter);
    assert_eq!(adapter.read().unwrap().unwrap().snapshot.positions["local"].page_number, Some(2));
}

#[test]
fn both_adapters_preserve_edits_made_after_capture() {
    let tmp = tempdir().unwrap();
    edits_during_put(&DirectorySyncAdapter::new("directory", tmp.path()));
    let server = DavServer::new();
    edits_during_put(&WebDavSyncAdapter::new("dav", client(&server)));
}

fn identity_matches_only_same_edition(adapter: &dyn ProgressSyncAdapter) {
    let mut a = ReaderStore::open(":memory:".as_ref(), None).unwrap();
    let mut b = ReaderStore::open(":memory:".as_ref(), None).unwrap();
    let isbn = "isbn:9789864770014";
    import_edition(&mut a, "first", '1', None, isbn, "en");
    import_edition(&mut b, "same-isbn", '2', None, isbn, "en");
    import_edition(&mut b, "translation", '3', None, isbn, "ja");
    import(&mut b, "title-only", '4', None);
    sync(&a, adapter);
    let first = sync_with_adapter(&b, adapter, "b").unwrap();
    assert_eq!(first.status, "conflict");
    assert_eq!(first.conflicts.len(), 1);
    let conflict = &first.conflicts[0];
    assert_eq!(conflict.field, "fileHash");
    assert!(conflict.base.is_none());
    resolve_sync_conflict(&b, adapter.target_id(), &conflict.conflict_id,
        &conflict.revision, ConflictChoice::Local).unwrap();
    sync(&b, adapter);
    sync(&a, adapter);
    let snapshot = adapter.read().unwrap().unwrap().snapshot;
    assert_eq!(snapshot.works.len(), 3);
    assert_eq!(snapshot.editions.len(), 3);
    assert_eq!(snapshot.sources.len(), 3);
    assert!(snapshot.sources.contains_key("first"));
    assert!(snapshot.sources.contains_key("translation"));
    assert!(snapshot.sources.contains_key("title-only"));
    assert!(a.get_source("first").unwrap().unwrap().content_missing);
}

#[test]
fn both_adapters_match_trusted_identity_and_keep_other_editions() {
    let tmp = tempdir().unwrap();
    identity_matches_only_same_edition(&DirectorySyncAdapter::new("directory", tmp.path()));
    let server = DavServer::new();
    identity_matches_only_same_edition(&WebDavSyncAdapter::new("dav", client(&server)));
}


#[test]
fn lost_put_is_recovered_after_a_thousand_subsequent_writes() {
    let tmp = tempdir().unwrap();
    let path = tmp.path().join("recover.db");
    let mut a = ReaderStore::open(&path, None).unwrap();
    let mut b = ReaderStore::open(":memory:".as_ref(), None).unwrap();
    let server = DavServer::new();
    let adapter = WebDavSyncAdapter::new("ancestor", client(&server));
    import(&mut a, "shared", 'a', None);
    import(&mut a, "other", 'b', None);
    a.save_local_position("shared", position(1), None).unwrap();
    assert_eq!(sync_with_adapter(&a, &adapter, "a").unwrap().status, "synced");
    sync(&b, &adapter);

    a.save_local_position("shared", position(2), None).unwrap();
    let failure = LostResponse(&server, adapter);
    assert!(sync_with_adapter(&a, &failure, "a").is_err());
    let journal = rusqlite::Connection::open(&path).unwrap();
    let (operation, device, seq): (String, String, u64) = journal.query_row(
        "SELECT operation_id,device_id,device_seq FROM sync_attempts", [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).unwrap();
    assert_eq!(device, "a");
    assert_eq!(seq, 2);
    a.save_local_position("other", position(8), None).unwrap();

    let adapter = &failure.1;
    sync(&b, adapter);
    for page in 3..1003 {
        b.save_local_position("shared", position(page), None).unwrap();
        sync(&b, adapter);
    }
    let advanced = adapter.read().unwrap().unwrap().snapshot;
    assert_ne!(advanced.operation_id.as_deref(), Some(operation.as_str()));
    assert!(!advanced.ancestor_operation_ids.contains(&operation));
    assert_eq!(advanced.device_seqs.get(&device), Some(&seq));
    assert_eq!(advanced.device_seqs["device"], 1000);

    let recovered = sync_with_adapter(&a, adapter, "a").unwrap();
    assert_eq!(recovered.status, "synced");
    let final_state = adapter.read().unwrap().unwrap().snapshot;
    assert_ne!(final_state.operation_id, advanced.operation_id);
    assert_eq!(final_state.ancestor_operation_ids.last(), advanced.operation_id.as_ref());
    assert_eq!(final_state.device_seqs["a"], seq + 1);
    assert_eq!(final_state.positions["shared"].page_number, Some(1002));
    assert_eq!(final_state.positions["other"].page_number, Some(8));
    let attempts: u32 = journal.query_row("SELECT COUNT(*) FROM sync_attempts", [], |row| row.get(0)).unwrap();
    assert_eq!(attempts, 0);
}

#[test]
fn resolving_old_conflict_refreshes_newer_local_edit() {
    let tmp = tempdir().unwrap();
    let adapter = DirectorySyncAdapter::new("revision", tmp.path());
    let mut a = ReaderStore::open(":memory:".as_ref(), None).unwrap();
    let mut b = ReaderStore::open(":memory:".as_ref(), None).unwrap();
    import(&mut a, "shared", 'a', None);
    a.save_local_position("shared", position(1), None).unwrap();
    sync(&a, &adapter);
    sync(&b, &adapter);
    a.save_local_position("shared", position(2), None).unwrap();
    b.save_local_position("shared", position(3), None).unwrap();
    sync(&b, &adapter);

    let outcome = sync_with_adapter(&a, &adapter, "a").unwrap();
    let conflict = &outcome.conflicts[0];
    a.save_local_position("shared", position(4), None).unwrap();
    assert!(matches!(resolve_sync_conflict(&a, "revision", &conflict.conflict_id,
        &conflict.revision, ConflictChoice::Remote), Err(CoreError::ConflictRevisionMismatch)));
    assert_eq!(a.get_source("shared").unwrap().unwrap().position.unwrap().page_number, Some(4));
    let state = get_sync_state(&a, "revision").unwrap();
    let refreshed = &state.conflicts[0];
    assert_eq!(refreshed.conflict_id, conflict.conflict_id);
    assert_ne!(refreshed.revision, conflict.revision);
    assert_eq!(refreshed.local["pageNumber"], 4);
    assert!(resolve_sync_conflict(&a, "revision", &refreshed.conflict_id,
        &refreshed.revision, ConflictChoice::Local).unwrap().is_empty());
    assert_eq!(get_sync_state(&a, "revision").unwrap().last_revision.as_deref(),
        Some(conflict.revision.as_str()));
    sync(&a, &adapter);
    assert_eq!(adapter.read().unwrap().unwrap().snapshot.positions["shared"].page_number, Some(4));
}

#[test]
fn first_sync_reconciliation_reports_divergent_metadata_and_keeps_highest_status() {
    let tmp = tempdir().unwrap();
    let adapter = DirectorySyncAdapter::new("first", tmp.path());
    let mut remote = ReaderStore::open(":memory:".as_ref(), None).unwrap();
    let local_path = tmp.path().join("local.db");
    let mut local = ReaderStore::open(&local_path, None).unwrap();
    import(&mut remote, "published", 'a', None);
    import(&mut local, "independent", 'a', None);
    let work = remote.list_works().unwrap()[0].work_id.clone();
    remote.set_work_status(&work, WorkStatus::Read).unwrap();
    remote.save_local_position("published", position(3), None).unwrap();
    sync(&remote, &adapter);
    local.save_local_position("independent", position(2), None).unwrap();
    let conn = rusqlite::Connection::open(&local_path).unwrap();
    conn.execute("UPDATE works SET title='Local title', author='Local author'", []).unwrap();

    let outcome = sync_with_adapter(&local, &adapter, "local").unwrap();
    assert_eq!(outcome.status, "conflict");
    for (kind, field) in [("work", "title"), ("work", "author"), ("position", "position")] {
        let conflict = outcome.conflicts.iter().find(|c| c.entity_kind == kind && c.field == field).unwrap();
        assert!(conflict.base.is_none());
    }
    assert_eq!(outcome.conflicts.len(), 3);
    let merged = local.get_work(&work).unwrap().unwrap();
    assert_eq!(merged.title, "Local title");
    assert_eq!(merged.status, WorkStatus::Read);
    assert_eq!(adapter.read().unwrap().unwrap().snapshot.works[&work].title, "Book");
}

#[test]
fn first_sync_title_resolution_keeps_local_only_author_pending() {
    let tmp = tempdir().unwrap();
    let adapter = DirectorySyncAdapter::new("first-author", tmp.path());
    let local_path = tmp.path().join("local.db");
    let remote_path = tmp.path().join("remote.db");
    let mut local = ReaderStore::open(&local_path, None).unwrap();
    let mut remote = ReaderStore::open(&remote_path, None).unwrap();
    import(&mut local, "local", 'a', None);
    import(&mut remote, "remote", 'a', None);
    let local_db = rusqlite::Connection::open(&local_path).unwrap();
    let remote_db = rusqlite::Connection::open(&remote_path).unwrap();
    local_db.execute("UPDATE works SET title='Local title', author='Local author'", []).unwrap();
    remote_db.execute("UPDATE works SET title='Remote title', author=''", []).unwrap();
    sync(&remote, &adapter);

    for _ in 0..2 {
        let outcome = sync_with_adapter(&local, &adapter, "local").unwrap();
        assert_eq!(outcome.conflicts.len(), 1);
        assert_eq!(outcome.conflicts[0].field, "title");
        assert!(outcome.conflicts[0].base.is_none());
    }
    let state = get_sync_state(&local, adapter.target_id()).unwrap();
    let conflict = &state.conflicts[0];
    resolve_sync_conflict(&local, adapter.target_id(), &conflict.conflict_id,
        &conflict.revision, ConflictChoice::Remote).unwrap();
    assert!(get_sync_state(&local, adapter.target_id()).unwrap().pending_changes_count > 0);
    sync(&local, &adapter);
    let published = adapter.read().unwrap().unwrap();
    assert_eq!(published.snapshot.works.len(), 1);
    let work = &published.snapshot.works[&conflict.entity_key];
    assert_eq!(work.title, "Remote title");
    assert_eq!(work.author, "Local author");
}

#[test]
fn remote_author_revert_survives_title_conflict_resolution() {
    let tmp = tempdir().unwrap();
    let adapter = DirectorySyncAdapter::new("author-revert", tmp.path());
    let local_path = tmp.path().join("local.db");
    let remote_path = tmp.path().join("remote.db");
    let mut local = ReaderStore::open(&local_path, None).unwrap();
    let remote = ReaderStore::open(&remote_path, None).unwrap();
    import(&mut local, "shared", 'a', None);
    let local_db = rusqlite::Connection::open(&local_path).unwrap();
    let remote_db = rusqlite::Connection::open(&remote_path).unwrap();
    local_db.execute("UPDATE works SET author='A'", []).unwrap();
    sync(&local, &adapter);
    sync(&remote, &adapter);

    local_db.execute("UPDATE works SET title='Local title'", []).unwrap();
    let work_id = local.list_works().unwrap()[0].work_id.clone();
    local.set_work_status(&work_id, WorkStatus::Reading).unwrap();
    remote_db.execute("UPDATE works SET title='Remote title', author='B'", []).unwrap();
    sync(&remote, &adapter);
    let outcome = sync_with_adapter(&local, &adapter, "local").unwrap();
    assert_eq!(outcome.conflicts.len(), 1);
    let conflict = &outcome.conflicts[0];
    assert_eq!(conflict.field, "title");
    assert_eq!(conflict.base, Some(serde_json::json!("Book")));
    assert_eq!(get_sync_state(&local, adapter.target_id()).unwrap().last_revision, outcome.revision);
    assert_eq!(local.get_work(&conflict.entity_key).unwrap().unwrap().author, "B");

    remote_db.execute("UPDATE works SET author='A'", []).unwrap();
    sync(&remote, &adapter);
    resolve_sync_conflict(&local, adapter.target_id(), &conflict.conflict_id,
        &conflict.revision, ConflictChoice::Local).unwrap();
    sync(&local, &adapter);
    assert_eq!(local.get_work(&conflict.entity_key).unwrap().unwrap().author, "A");
    let published = adapter.read().unwrap().unwrap().snapshot;
    let work = &published.works[&conflict.entity_key];
    assert_eq!(work.title, "Local title");
    assert_eq!(work.author, "A");
    assert_eq!(work.status, WorkStatus::Reading);
}

#[test]
fn sync_chapter_ids_remove_signed_url_data_and_local_paths() {
    let tmp = tempdir().unwrap();
    let adapter = DirectorySyncAdapter::new("chapters", tmp.path());
    let mut store = ReaderStore::open(":memory:".as_ref(), None).unwrap();
    import(&mut store, "source", 'a', None);
    for (index, (raw, portable)) in [
        ("HTTPS://web-user:password@example.com/chapter?sig=private#fragment", Some("https://example.com/chapter")),
        (r"C:\private\chapter.txt", None),
        (r"\\server\private\chapter.txt", None),
        ("/home/user/books/chapter.txt", None),
        ("OEBPS/chapter-1.xhtml", Some("OEBPS/chapter-1.xhtml")),
        ("chapters/12.xhtml?token=private:value#fragment", Some("chapters/12.xhtml")),
        ("chapters/13.xhtml#fragment", Some("chapters/13.xhtml")),
        ("12345", Some("12345")),
        ("section-3", Some("section-3")),
    ].into_iter().enumerate() {
        let mut value = position((index + 1) as u32);
        value.chapter_id = Some(raw.into());
        store.save_local_position("source", value, None).unwrap();
        sync(&store, &adapter);
        let snapshot = adapter.read().unwrap().unwrap().snapshot;
        assert_eq!(snapshot.positions["source"].chapter_id.as_deref(), portable);
    }
}

#[test]
fn commit_time_position_conflict_persists_with_a_partial_baseline() {
    let tmp = tempdir().unwrap();
    let path = tmp.path().join("local.db");
    let mut local = ReaderStore::open(&path, None).unwrap();
    let mut remote = ReaderStore::open(":memory:".as_ref(), None).unwrap();
    let adapter = DirectorySyncAdapter::new("commit-conflict", tmp.path());
    for (id, hash) in [("local", 'a'), ("upload", 'b'), ("download", 'c')] {
        import(&mut local, id, hash, None);
        local.save_local_position(id, position(1), None).unwrap();
    }
    sync_with_adapter(&local, &adapter, "local").unwrap();
    sync_with_adapter(&remote, &adapter, "remote").unwrap();
    remote.save_local_position("local", position(3), None).unwrap();
    remote.save_local_position("download", position(4), None).unwrap();
    sync_with_adapter(&remote, &adapter, "remote").unwrap();
    local.save_local_position("upload", position(5), None).unwrap();

    let concurrent = EditDuringPut { inner: &adapter, db_path: &path };
    let outcome = sync_with_adapter(&local, &concurrent, "local").unwrap();
    assert_eq!(outcome.status, "conflict");
    assert_eq!(outcome.conflicts.len(), 1);
    let conflict = &outcome.conflicts[0];
    assert_eq!(conflict.entity_key, "local");
    assert_eq!(conflict.base.as_ref().unwrap()["pageNumber"], 1);
    assert_eq!(conflict.local["pageNumber"], 2);
    assert_eq!(conflict.remote["pageNumber"], 3);
    assert_eq!(outcome.revision.as_deref(), Some(conflict.revision.as_str()));
    let state = get_sync_state(&local, adapter.target_id()).unwrap();
    assert_eq!(state.conflicts, outcome.conflicts);
    assert_eq!(local.get_source("download").unwrap().unwrap().position.unwrap().page_number, Some(4));
    let published = adapter.read().unwrap().unwrap();
    assert_eq!(published.revision, conflict.revision);
    assert_eq!(published.snapshot.positions["upload"].page_number, Some(5));

    let conn = rusqlite::Connection::open(&path).unwrap();
    let baseline: String = conn.query_row(
        "SELECT snapshot_json FROM sync_baselines WHERE target_id=?1",
        [adapter.target_id()], |row| row.get(0),
    ).unwrap();
    let mut expected_baseline = published.snapshot;
    expected_baseline.positions.insert("local".into(),
        serde_json::from_value(conflict.base.clone().unwrap()).unwrap());
    assert_eq!(SyncSnapshot::from_bytes(baseline.as_bytes()).unwrap(), expected_baseline);

    let retry = sync_with_adapter(&local, &adapter, "local").unwrap();
    assert_eq!(retry.status, "conflict");
    assert_eq!(retry.conflicts.len(), 1);
    let conflict = &retry.conflicts[0];
    resolve_sync_conflict(&local, adapter.target_id(), &conflict.conflict_id,
        &conflict.revision, ConflictChoice::Remote).unwrap();
    let settled = sync_with_adapter(&local, &adapter, "local").unwrap();
    assert_eq!(settled.status, "synced");
    assert_eq!(local.get_source("local").unwrap().unwrap().position.unwrap().page_number, Some(3));
}

#[test]
fn existing_worker_connection_reads_while_another_connection_holds_the_writer_lock() {
    let tmp = tempdir().unwrap();
    let db = tmp.path().join("reader.db");
    let mut store = ReaderStore::open(&db, None).unwrap();
    import(&mut store, "book", 'a', None);
    let writer = rusqlite::Connection::open(&db).unwrap();
    writer.execute_batch("BEGIN IMMEDIATE").unwrap();

    let worker = ReaderStore::open_existing(&db).unwrap();
    assert!(worker.get_source("book").unwrap().is_some());
    assert!(worker.list_dav_accounts().unwrap().is_empty());
    writer.execute_batch("ROLLBACK").unwrap();

    let absent = tmp.path().join("absent.db");
    assert!(ReaderStore::open_existing(&absent).is_err());
    assert!(!absent.exists());
}

#[test]
fn recovery_compares_the_source_snapshot_before_updating_under_the_writer_lock() {
    let tmp = tempdir().unwrap();
    let db = tmp.path().join("reader.db");
    let mut store = ReaderStore::open(&db, None).unwrap();
    import(&mut store, "book", 'a', None);
    let mut worker = ReaderStore::open_existing(&db).unwrap();
    let preview = worker.get_source("book").unwrap().unwrap();

    store.save_local_position("book", position(3), None).unwrap();
    let current = store.get_source("book").unwrap().unwrap();
    let rejected = worker.update_local_source_with_dav_binding(
        "book", "recovered.pdf", &"b".repeat(64), 123, None,
        Some(("account", "book.pdf")), Some(&preview),
    ).unwrap();
    assert!(rejected.is_none());
    assert_eq!(worker.get_source("book").unwrap(), Some(current.clone()));

    let updated = worker.update_local_source_with_dav_binding(
        "book", "recovered.pdf", &"b".repeat(64), 123, None, None, Some(&current),
    ).unwrap().unwrap();
    assert_eq!(updated.url, "recovered.pdf");
    assert_eq!(updated.position, current.position);
}

#[test]
fn manual_checks_sync_uses_dev_subdir_without_touching_progress_and_merges_devices() {
    assert_eq!(
        manual_checks_webdav_href("/.shuyu/progress-v1.json").unwrap(),
        ".shuyu/dev-checks/manual-checks-v1.json",
    );
    assert_eq!(
        manual_checks_webdav_href("progress-v1.json").unwrap(),
        "dev-checks/manual-checks-v1.json",
    );
    assert!(manual_checks_webdav_href("/.shuyu/").is_err());
    assert!(manual_checks_webdav_href("../escape.json").is_err());

    let server = DavServer::new();
    let progress_adapter = WebDavSyncAdapter::new("dav-progress", client(&server));
    let checks_adapter = WebDavManualChecksAdapter::new(client(&server)).unwrap();
    assert_eq!(checks_adapter.remote_path(), ".shuyu/dev-checks/manual-checks-v1.json");

    let tmp = tempdir().unwrap();
    let mut android = ReaderStore::open(&tmp.path().join("android.db"), None).unwrap();
    let macos = ReaderStore::open(&tmp.path().join("macos.db"), None).unwrap();

    // Seed normal reading progress first so we can prove manual checks sync never touches it.
    import(&mut android, "progress-book", 'p', None);
    android.save_local_position("progress-book", position(5), None).unwrap();
    sync(&android, &progress_adapter);
    let progress_before = server
        .state
        .lock()
        .unwrap()
        .files
        .get("/dav/.shuyu/progress-v1.json")
        .cloned()
        .expect("progress-v1.json should exist");

    // Device A (Android) records checks + spread acceptance and syncs.
    android
        .save_stage1_check("android", "bilinovel", Stage1Capability::Login, CheckStatus::Pass, "Android login ok")
        .unwrap();
    android
        .save_stage1_check("android", "kindle-jp", Stage1Capability::ReadPosition, CheckStatus::Partial, "Initial")
        .unwrap();
    android
        .set_provider_spread_acceptance("kindle-jp", "android", SpreadMode::Paired, true)
        .unwrap();

    let first = sync_manual_checks_with_adapter(&android, &checks_adapter).unwrap();
    assert!(first.uploaded);
    assert!(first.revision.is_some());
    assert!(server.state.lock().unwrap().files.contains_key("/dav/.shuyu/dev-checks/manual-checks-v1.json"));
    assert_eq!(
        server.state.lock().unwrap().files.get("/dav/.shuyu/progress-v1.json").cloned(),
        Some(progress_before.clone()),
    );

    // Device B (macOS) records macOS checks + a newer update to Android's kindle-jp check.
    std::thread::sleep(std::time::Duration::from_millis(5));
    macos
        .save_stage1_check("macos", "bilinovel", Stage1Capability::OpenBook, CheckStatus::Pass, "macOS open ok")
        .unwrap();
    macos
        .save_stage1_check("android", "kindle-jp", Stage1Capability::ReadPosition, CheckStatus::Pass, "Verified newer")
        .unwrap();
    macos
        .set_provider_spread_acceptance("bilinovel", "macos", SpreadMode::Single, true)
        .unwrap();

    let second = sync_manual_checks_with_adapter(&macos, &checks_adapter).unwrap();
    assert!(second.uploaded);
    assert_eq!(second.stage1_checks.len(), 3);
    assert_eq!(second.spread_acceptances.len(), 2);

    // Device A pulls merged state cleanly without an unnecessary PUT.
    let third = sync_manual_checks_with_adapter(&android, &checks_adapter).unwrap();
    assert!(!third.uploaded);
    assert_eq!(third.stage1_checks, second.stage1_checks);
    assert_eq!(third.spread_acceptances, second.spread_acceptances);
    let updated_kindle = android
        .list_stage1_checks()
        .unwrap()
        .into_iter()
        .find(|r| r.platform == "android" && r.provider_id == "kindle-jp")
        .unwrap();
    assert_eq!(updated_kindle.status, CheckStatus::Pass);
    assert_eq!(updated_kindle.notes, "Verified newer");

    // Normal reading progress file remains byte-for-byte untouched.
    assert_eq!(
        server.state.lock().unwrap().files.get("/dav/.shuyu/progress-v1.json").cloned(),
        Some(progress_before),
    );

    // Directory adapter also isolates manual checks into dev-checks/ subdir.
    let sync_dir = tmp.path().join("sync-dir");
    let dir_progress = DirectorySyncAdapter::new("dir-progress", &sync_dir);
    sync(&android, &dir_progress);
    let dir_progress_before = std::fs::read(sync_dir.join("progress-v1.json")).unwrap();
    let dir_checks = DirectoryManualChecksAdapter::new(&sync_dir);
    let dir_out = sync_manual_checks_with_adapter(&android, &dir_checks).unwrap();
    assert!(dir_out.uploaded);
    assert!(sync_dir.join("dev-checks").join("manual-checks-v1.json").is_file());
    assert_eq!(std::fs::read(sync_dir.join("progress-v1.json")).unwrap(), dir_progress_before);
}

#[test]
fn manual_checks_sync_retries_cas_conflict_without_losing_either_device() {
    use std::sync::Mutex;

    struct RacingAdapter {
        remote: Mutex<Option<(SyncRevision, ManualChecksSnapshot)>>,
        injected_race: Mutex<bool>,
        concurrent_record: reader_core::Stage1CheckRecord,
    }

    impl ManualChecksSyncAdapter for RacingAdapter {
        fn remote_path(&self) -> String {
            ".shuyu/dev-checks/manual-checks-v1.json".into()
        }

        fn read(&self) -> Result<Option<(SyncRevision, ManualChecksSnapshot)>, CoreError> {
            Ok(self.remote.lock().unwrap().clone())
        }

        fn compare_and_swap(
            &self,
            expected: &ExpectedRevision,
            snapshot: &ManualChecksSnapshot,
        ) -> Result<SyncRevision, CoreError> {
            let mut injected = self.injected_race.lock().unwrap();
            if !*injected {
                *injected = true;
                *self.remote.lock().unwrap() = Some((
                    "\"r-other\"".into(),
                    ManualChecksSnapshot::from_records(vec![self.concurrent_record.clone()], Vec::new()),
                ));
                return Err(CoreError::PreconditionFailed);
            }
            let mut remote = self.remote.lock().unwrap();
            match (expected, remote.as_ref()) {
                (ExpectedRevision::Exact(exp), Some((cur, _))) if exp == cur => {}
                _ => return Err(CoreError::PreconditionFailed),
            }
            let rev = "\"r-merged\"".to_string();
            *remote = Some((rev.clone(), snapshot.clone()));
            Ok(rev)
        }
    }

    let tmp = tempdir().unwrap();
    let store = ReaderStore::open(&tmp.path().join("local.db"), None).unwrap();
    store
        .save_stage1_check("windows", "bilinovel", Stage1Capability::Login, CheckStatus::Pass, "Windows ok")
        .unwrap();

    let adapter = RacingAdapter {
        remote: Mutex::new(None),
        injected_race: Mutex::new(false),
        concurrent_record: reader_core::Stage1CheckRecord {
            platform: "linux".into(),
            provider_id: "kindle-jp".into(),
            capability: Stage1Capability::OpenBook,
            status: CheckStatus::Pass,
            notes: "Linux ok".into(),
            observed_at: "2026-12-08T12:00:00Z".into(),
        },
    };

    let outcome = sync_manual_checks_with_adapter(&store, &adapter).unwrap();
    assert!(outcome.uploaded);
    assert_eq!(outcome.revision.as_deref(), Some("\"r-merged\""));
    assert_eq!(outcome.stage1_checks.len(), 2);
    assert!(outcome.stage1_checks.iter().any(|r| r.platform == "windows"));
    assert!(outcome.stage1_checks.iter().any(|r| r.platform == "linux"));
}

#[test]
fn debug_feedback_sync_uses_separate_file_merges_two_devices_and_propagates_tombstones() {
    assert_eq!(
        debug_feedback_webdav_href("/.shuyu/progress-v1.json").unwrap(),
        ".shuyu/dev-checks/feedback-v1.json",
    );
    assert_eq!(
        debug_feedback_webdav_href("progress-v1.json").unwrap(),
        "dev-checks/feedback-v1.json",
    );
    assert!(debug_feedback_webdav_href("/.shuyu/").is_err());

    let server = DavServer::new();
    let progress_adapter = WebDavSyncAdapter::new("dav-progress", client(&server));
    let checks_adapter = WebDavManualChecksAdapter::new(client(&server)).unwrap();
    let feedback_adapter = WebDavDebugFeedbackAdapter::new(client(&server)).unwrap();
    assert_eq!(feedback_adapter.remote_path(), ".shuyu/dev-checks/feedback-v1.json");
    assert_ne!(feedback_adapter.remote_path(), checks_adapter.remote_path());

    let tmp = tempdir().unwrap();
    let mut android = ReaderStore::open(&tmp.path().join("android.db"), None).unwrap();
    let macos = ReaderStore::open(&tmp.path().join("macos.db"), None).unwrap();

    // Seed progress + manual checks so we verify feedback uses its own independent file.
    import(&mut android, "progress-book", 'p', None);
    android.save_local_position("progress-book", position(5), None).unwrap();
    sync(&android, &progress_adapter);
    android
        .save_stage1_check("android", "bilinovel", Stage1Capability::Login, CheckStatus::Pass, "ok")
        .unwrap();
    sync_manual_checks_with_adapter(&android, &checks_adapter).unwrap();

    // Idempotent legacy ID migration + new entry on Android.
    android.add_debug_feedback("Legacy note", Some("legacy-0")).unwrap();
    android.add_debug_feedback("Legacy note", Some("legacy-0")).unwrap();
    android.add_debug_feedback("Fold layout glitch", None).unwrap();
    assert_eq!(android.list_debug_feedback().unwrap().len(), 2);

    let first = sync_debug_feedback_with_adapter(&android, &feedback_adapter).unwrap();
    assert!(first.uploaded);
    assert_eq!(first.items.len(), 2);
    {
        let files = &server.state.lock().unwrap().files;
        assert!(files.contains_key("/dav/.shuyu/progress-v1.json"));
        assert!(files.contains_key("/dav/.shuyu/dev-checks/manual-checks-v1.json"));
        assert!(files.contains_key("/dav/.shuyu/dev-checks/feedback-v1.json"));
    }

    // Device B (macOS) adds another entry and merges with Android.
    macos.add_debug_feedback("Image padding check", None).unwrap();
    let second = sync_debug_feedback_with_adapter(&macos, &feedback_adapter).unwrap();
    assert!(second.uploaded);
    assert_eq!(second.items.len(), 3);

    // Android pulls macOS's entry, then removes legacy-0 (tombstone) and syncs.
    let pulled = sync_debug_feedback_with_adapter(&android, &feedback_adapter).unwrap();
    assert!(!pulled.uploaded);
    assert_eq!(pulled.items.len(), 3);

    std::thread::sleep(std::time::Duration::from_millis(5));
    android.remove_debug_feedback("legacy-0").unwrap();
    let deleted_push = sync_debug_feedback_with_adapter(&android, &feedback_adapter).unwrap();
    assert!(deleted_push.uploaded);
    assert_eq!(deleted_push.items.len(), 2);
    assert!(!deleted_push.items.iter().any(|item| item.id == "legacy-0"));

    // macOS syncs and receives the tombstone without resurrecting legacy-0.
    let deleted_pull = sync_debug_feedback_with_adapter(&macos, &feedback_adapter).unwrap();
    assert!(!deleted_pull.uploaded);
    assert_eq!(deleted_pull.items.len(), 2);
    assert!(!deleted_pull.items.iter().any(|item| item.id == "legacy-0"));

    // Directory adapter also stores feedback in its own file under dev-checks/feedback-v1.json.
    let dir_adapter = DirectoryDebugFeedbackAdapter::new(tmp.path().join("dir-sync"));
    let dir_sync = sync_debug_feedback_with_adapter(&macos, &dir_adapter).unwrap();
    assert!(dir_sync.uploaded);
    assert!(tmp.path().join("dir-sync/dev-checks/feedback-v1.json").is_file());
}

#[test]
fn work_details_updates_sync_across_replicas() {
    let tmp = tempdir().unwrap();
    let adapter = DirectorySyncAdapter::new("dir:work-details", tmp.path().join("sync"));
    let mut a = ReaderStore::open(&tmp.path().join("a.db"), None).unwrap();
    let b = ReaderStore::open(&tmp.path().join("b.db"), None).unwrap();

    import(&mut a, "src-1", 'a', None);
    let work_id = a.list_works().unwrap()[0].work_id.clone();
    sync(&a, &adapter);
    sync(&b, &adapter);

    a.update_work_details(
        &work_id,
        "  Revised Book  ",
        "  New Author  ",
        "  Trilogy  ",
        " 3 ",
        Some(WorkStatus::Reading),
    )
    .unwrap();
    sync(&a, &adapter);
    sync(&b, &adapter);

    let synced = b.get_work(&work_id).unwrap().unwrap();
    assert_eq!(synced.title, "Revised Book");
    assert_eq!(synced.author, "New Author");
    assert_eq!(synced.series_name.as_deref(), Some("Trilogy"));
    assert_eq!(synced.volume_number.as_deref(), Some("3"));
    assert_eq!(synced.status, WorkStatus::Reading);

    b.update_work_details(&work_id, "Revised Book", "", "", "", None).unwrap();
    sync(&b, &adapter);
    sync(&a, &adapter);

    let cleared = a.get_work(&work_id).unwrap().unwrap();
    assert_eq!(cleared.author, "");
    assert_eq!(cleared.series_name, None);
    assert_eq!(cleared.volume_number, None);
    assert_eq!(cleared.status, WorkStatus::Reading);
}

#[test]
fn sidecar_thumbnails_sync_across_directory_and_webdav_without_touching_progress() {
    use reader_core::sync::{
        sync_thumbnails_with_adapter, DirectoryThumbnailSyncAdapter, ThumbnailSyncAdapter,
        WebDavThumbnailSyncAdapter,
    };

    const PNG_A: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
    const PNG_B: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

    fn run_pair(
        progress_adapter: &dyn ProgressSyncAdapter,
        thumb_adapter: &dyn ThumbnailSyncAdapter,
    ) {
        let tmp = tempdir().unwrap();
        let dir_a = tmp.path().join("dev-a");
        let dir_b = tmp.path().join("dev-b");
        let mut a = ReaderStore::open(&dir_a.join("reader.db"), None).unwrap();
        let mut b = ReaderStore::open(&dir_b.join("reader.db"), None).unwrap();
        b.set_cover_url_prefix("cover://localhost");

        import(&mut a, "src-thumb", 't', None);
        let work_id = a.list_works().unwrap()[0].work_id.clone();
        a.save_work_cover(&work_id, PNG_A).unwrap();
        let sha_a = a.get_work(&work_id).unwrap().unwrap().cover_sha256.unwrap();

        // Sync progress + thumbnails from Device A.
        sync(&a, progress_adapter);
        let first_a = sync_thumbnails_with_adapter(&a, progress_adapter.target_id(), thumb_adapter).unwrap();
        assert_eq!(first_a.uploaded_blobs, 1);
        assert_eq!(first_a.downloaded_blobs, 0);
        assert!(first_a.index_updated);

        // progress-v1.json stays clean and v0.4.0-compatible (no cover fields).
        let raw_progress = String::from_utf8(
            progress_adapter.read().unwrap().unwrap().snapshot.canonical_bytes().unwrap(),
        )
        .unwrap();
        assert!(!raw_progress.contains("coverPath"));
        assert!(!raw_progress.contains("coverDataUrl"));
        assert!(!raw_progress.contains(&sha_a));

        // Device B pulls progress + thumbnails and serves cached cover:// URL with zero pending changes.
        sync(&b, progress_adapter);
        let first_b = sync_thumbnails_with_adapter(&b, progress_adapter.target_id(), thumb_adapter).unwrap();
        assert_eq!(first_b.uploaded_blobs, 0);
        assert_eq!(first_b.downloaded_blobs, 1);
        assert_eq!(first_b.cached_works, 1);
        assert!(!first_b.index_updated);

        let b_work = b.get_work(&work_id).unwrap().unwrap();
        assert_eq!(b_work.cover_sha256.as_deref(), Some(sha_a.as_str()));
        assert_eq!(b_work.cover_url.as_deref(), Some(format!("cover://localhost/{sha_a}.png").as_str()));
        assert_eq!(b_work.cover_data_url, None);
        assert!(dir_b.join("covers").join(format!("{sha_a}.png")).is_file());
        assert_eq!(get_sync_state(&b, progress_adapter.target_id()).unwrap().pending_changes_count, 0);

        // Second sync is a complete no-op on both devices (content-addressed dedup).
        let noop_a = sync_thumbnails_with_adapter(&a, progress_adapter.target_id(), thumb_adapter).unwrap();
        assert_eq!((noop_a.uploaded_blobs, noop_a.downloaded_blobs, noop_a.index_updated), (0, 0, false));
        let noop_b = sync_thumbnails_with_adapter(&b, progress_adapter.target_id(), thumb_adapter).unwrap();
        assert_eq!((noop_b.uploaded_blobs, noop_b.downloaded_blobs, noop_b.index_updated), (0, 0, false));

        // Updating cover on Device A propagates newer thumbnail to Device B and cleans up old local cover.
        std::thread::sleep(std::time::Duration::from_millis(5));
        a.save_work_cover(&work_id, PNG_B).unwrap();
        let sha_b = a.get_work(&work_id).unwrap().unwrap().cover_sha256.unwrap();
        assert_ne!(sha_a, sha_b);
        let update_a = sync_thumbnails_with_adapter(&a, progress_adapter.target_id(), thumb_adapter).unwrap();
        assert_eq!(update_a.uploaded_blobs, 1);
        assert!(update_a.index_updated);

        let update_b = sync_thumbnails_with_adapter(&b, progress_adapter.target_id(), thumb_adapter).unwrap();
        assert_eq!(update_b.downloaded_blobs, 1);
        assert_eq!(update_b.cached_works, 1);
        let b_updated = b.get_work(&work_id).unwrap().unwrap();
        assert_eq!(b_updated.cover_sha256.as_deref(), Some(sha_b.as_str()));
        assert!(dir_b.join("covers").join(format!("{sha_b}.png")).is_file());
        assert!(!dir_b.join("covers").join(format!("{sha_a}.png")).exists());
    }

    // 1. Directory backend
    let dir_sync = tempdir().unwrap();
    let dir_progress = DirectorySyncAdapter::new("dir:thumbs", dir_sync.path());
    let dir_thumbs = DirectoryThumbnailSyncAdapter::new(dir_sync.path());
    run_pair(&dir_progress, &dir_thumbs);
    assert!(dir_sync.path().join("thumbnails").join("index-v1.json").is_file());

    // 2. WebDAV backend
    let server = DavServer::new();
    let dav_progress = WebDavSyncAdapter::new("dav:thumbs", client(&server));
    let dav_thumbs = WebDavThumbnailSyncAdapter::new(client(&server)).unwrap();
    run_pair(&dav_progress, &dav_thumbs);
    assert!(server.state.lock().unwrap().files.contains_key("/dav/.shuyu/thumbnails/index-v1.json"));
}

#[test]
fn thumbnail_sync_verifies_blob_integrity_retries_cas_and_remaps_work_aliases() {
    use std::collections::HashMap;
    use std::sync::Mutex;
    use reader_core::sync::{
        sync_thumbnails_with_adapter, DirectoryThumbnailSyncAdapter, ThumbnailIndexEntry,
        ThumbnailIndexSnapshot, ThumbnailSyncAdapter,
    };

    const PNG_A: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

    // 1. Tampered remote blob is rejected with IntegrityMismatch and never cached locally.
    let tmp = tempdir().unwrap();
    let dir_sync = tmp.path().join("sync");
    let progress = DirectorySyncAdapter::new("dir:integrity", &dir_sync);
    let thumbs = DirectoryThumbnailSyncAdapter::new(&dir_sync);
    let mut a = ReaderStore::open(&tmp.path().join("a/reader.db"), None).unwrap();
    let b = ReaderStore::open(&tmp.path().join("b/reader.db"), None).unwrap();
    import(&mut a, "src-1", '1', None);
    let work_id = a.list_works().unwrap()[0].work_id.clone();
    a.save_work_cover(&work_id, PNG_A).unwrap();
    let sha_a = a.get_work(&work_id).unwrap().unwrap().cover_sha256.unwrap();
    sync(&a, &progress);
    sync_thumbnails_with_adapter(&a, progress.target_id(), &thumbs).unwrap();
    sync(&b, &progress);

    // Corrupt the synced blob on disk while keeping byte length identical.
    let blob_path = dir_sync.join("thumbnails").join(format!("{sha_a}.png"));
    let mut corrupted = std::fs::read(&blob_path).unwrap();
    corrupted[0] ^= 0xff;
    std::fs::write(&blob_path, &corrupted).unwrap();
    assert!(matches!(
        sync_thumbnails_with_adapter(&b, progress.target_id(), &thumbs),
        Err(CoreError::IntegrityMismatch)
    ));
    assert_eq!(b.get_work(&work_id).unwrap().unwrap().cover_sha256, None);
    assert!(!tmp.path().join("b/covers").join(format!("{sha_a}.png")).exists());

    // 2. Work alias reconciliation + CAS retry preserve both devices' thumbnails.
    struct RacingThumbAdapter {
        index: Mutex<Option<(SyncRevision, ThumbnailIndexSnapshot)>>,
        blobs: Mutex<HashMap<String, Vec<u8>>>,
        injected_race: Mutex<bool>,
        concurrent_work_id: String,
        concurrent_entry: ThumbnailIndexEntry,
    }

    impl ThumbnailSyncAdapter for RacingThumbAdapter {
        fn read_index(&self) -> Result<Option<(SyncRevision, ThumbnailIndexSnapshot)>, CoreError> {
            Ok(self.index.lock().unwrap().clone())
        }

        fn write_index(
            &self,
            expected: &ExpectedRevision,
            snapshot: &ThumbnailIndexSnapshot,
        ) -> Result<SyncRevision, CoreError> {
            let mut injected = self.injected_race.lock().unwrap();
            if !*injected {
                *injected = true;
                let mut concurrent = ThumbnailIndexSnapshot::default();
                concurrent
                    .works
                    .insert(self.concurrent_work_id.clone(), self.concurrent_entry.clone());
                *self.index.lock().unwrap() = Some(("\"r1\"".into(), concurrent));
                return Err(CoreError::PreconditionFailed);
            }
            let mut guard = self.index.lock().unwrap();
            match (expected, guard.as_ref()) {
                (ExpectedRevision::Exact(exp), Some((cur, _))) if exp == cur => {}
                _ => return Err(CoreError::PreconditionFailed),
            }
            *guard = Some(("\"r2\"".into(), snapshot.clone()));
            Ok("\"r2\"".into())
        }

        fn read_blob(&self, sha256: &str, _mime: &str) -> Result<Option<Vec<u8>>, CoreError> {
            Ok(self.blobs.lock().unwrap().get(sha256).cloned())
        }

        fn put_blob_if_missing(
            &self,
            sha256: &str,
            _mime: &str,
            bytes: &[u8],
        ) -> Result<bool, CoreError> {
            let mut blobs = self.blobs.lock().unwrap();
            if blobs.contains_key(sha256) {
                Ok(false)
            } else {
                blobs.insert(sha256.to_owned(), bytes.to_vec());
                Ok(true)
            }
        }
    }

    let peer_bytes = b"fake-peer-thumb-bytes".to_vec();
    let peer_sha = reader_core::local::sha256_bytes(&peer_bytes);
    let mut initial_blobs = HashMap::new();
    initial_blobs.insert(peer_sha.clone(), peer_bytes.clone());
    let racing = RacingThumbAdapter {
        index: Mutex::new(None),
        blobs: Mutex::new(initial_blobs),
        injected_race: Mutex::new(false),
        concurrent_work_id: "peer-work-id".into(),
        concurrent_entry: ThumbnailIndexEntry {
            sha256: peer_sha.clone(),
            mime: "image/png".into(),
            byte_size: peer_bytes.len() as u64,
            updated_at: "2026-12-14T00:00:00Z".into(),
        },
    };
    let raced = sync_thumbnails_with_adapter(&a, "race-target", &racing).unwrap();
    assert_eq!(raced.uploaded_blobs, 1);
    assert!(raced.index_updated);
    let final_index = racing.index.lock().unwrap().clone().unwrap().1;
    assert_eq!(final_index.works.len(), 2);
    assert!(final_index.works.contains_key(&work_id));
    assert!(final_index.works.contains_key("peer-work-id"));

    // 3. Work alias reconciliation remaps remote alias_id to canonical work_id and caches cover locally.
    let alias_tmp = tempdir().unwrap();
    let alias_sync = alias_tmp.path().join("sync");
    let alias_progress = DirectorySyncAdapter::new("dir:alias", &alias_sync);
    let alias_thumbs = DirectoryThumbnailSyncAdapter::new(&alias_sync);
    let mut left = ReaderStore::open(&alias_tmp.path().join("left/reader.db"), None).unwrap();
    let mut right = ReaderStore::open(&alias_tmp.path().join("right/reader.db"), None).unwrap();
    import_edition(&mut left, "left-src", 'z', None, "isbn:9789864770014", "zh-TW");
    import_edition(&mut right, "right-src", 'z', None, "isbn:9789864770014", "zh-TW");
    let left_work_id = left.list_works().unwrap()[0].work_id.clone();
    let right_work_id = right.list_works().unwrap()[0].work_id.clone();
    assert_ne!(left_work_id, right_work_id);
    left.save_work_cover(&left_work_id, PNG_A).unwrap();
    // Publish left's thumbnail BEFORE progress reconciliation, then sync right first so right's work_id becomes canonical.
    sync_thumbnails_with_adapter(&left, alias_progress.target_id(), &alias_thumbs).unwrap();
    sync(&right, &alias_progress);
    sync(&left, &alias_progress);
    sync_thumbnails_with_adapter(&left, alias_progress.target_id(), &alias_thumbs).unwrap();
    sync_thumbnails_with_adapter(&right, alias_progress.target_id(), &alias_thumbs).unwrap();
    let right_work = right.get_work(&right_work_id).unwrap().unwrap();
    assert_eq!(right_work.cover_data_url.as_deref(), Some(PNG_A));
}

#[test]
fn synced_work_without_thumbnail_backfills_on_materialization_and_open_then_syncs_back() {
    use reader_core::sync::{
        sync_thumbnails_with_adapter, DirectoryThumbnailSyncAdapter,
    };

    const PNG_A: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
    const PNG_B: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

    let tmp = tempdir().unwrap();
    let dir_sync = tmp.path().join("sync");
    let progress = DirectorySyncAdapter::new("dir:backfill", &dir_sync);
    let thumbs = DirectoryThumbnailSyncAdapter::new(&dir_sync);

    let mut a = ReaderStore::open(&tmp.path().join("a/reader.db"), None).unwrap();
    let mut b = ReaderStore::open(&tmp.path().join("b/reader.db"), None).unwrap();
    b.set_cover_url_prefix("cover://localhost");

    // Device A has old progress with NO thumbnail synced to Device B.
    let hash = "f".repeat(64);
    a.upsert_source_and_position(UpsertSourceInput {
        source_id: Some("src-old".into()), target_work_id: None, relation: None,
        provider_id: "local-epub".into(), identity_key: "isbn:9789864770014".into(),
        title: "Old Progress Book".into(), author: "Author".into(),
        url: "/old-device/book.epub".into(), language: Some("zh-TW".into()),
        file_hash: Some(hash.clone()), file_size: Some(123), edition_label: None,
        detected_direction: None, direction_pref: None, page_turn_direction: None, position: None,
        series_name: None, volume_number: None, cover_data_url: None,
    }).unwrap();
    let work_id = a.list_works().unwrap()[0].work_id.clone();

    sync(&a, &progress);
    sync(&b, &progress);

    // Device B receives the synced non-placeholder source (metadata_placeholder=false, content_missing=true) with no cover.
    let b_source = b.get_source("src-old").unwrap().unwrap();
    assert!(b_source.content_missing);
    assert!(!b_source.metadata_placeholder);
    assert_eq!(b.get_work(&work_id).unwrap().unwrap().cover_sha256, None);

    // Device B downloads the book from WebDAV / relinks it (enrich=false) -> missing cover is backfilled!
    let make_inspection = |cover: &str| reader_core::LocalFileInspection {
        format: reader_core::LocalFormat::Epub,
        provider_id: "local-epub".into(),
        file_path: "/device-b/cache/book.epub".into(),
        file_name: "book.epub".into(),
        file_hash: hash.clone(),
        file_size: 123,
        title: Some("Old Progress Book".into()),
        author: Some("Author".into()),
        language: Some("zh-TW".into()),
        series_name: None,
        volume_number: None,
        cover_data_url: Some(cover.into()),
        edition_label: None,
        identity_key: Some("isbn:9789864770014".into()),
        identifier_quality: reader_core::IdentifierQuality::Isbn,
        raw_identifiers: Vec::new(),
        detected_direction: None,
        metadata_incomplete: false,
        encoding: Some("UTF-8".into()),
        page_count: None,
        chapter_count: Some(1),
        total_chars: None,
    };

    let materialized = b.materialize_dav_source_with_enrichment(
        "src-old", &make_inspection(PNG_A), None, Some(&b_source), false,
    ).unwrap().unwrap();
    assert!(!materialized.content_missing);

    let b_work = b.get_work(&work_id).unwrap().unwrap();
    let sha_a = b_work.cover_sha256.clone().expect("backfilled cover_sha256");
    assert_eq!(b_work.cover_url.as_deref(), Some(format!("cover://localhost/{sha_a}.png").as_str()));
    assert_eq!(b_work.cover_data_url, None);

    // A subsequent non-enrich materialization or open backfill MUST NOT overwrite an existing usable cover.
    let b_source_after = b.get_source("src-old").unwrap().unwrap();
    b.materialize_dav_source_with_enrichment(
        "src-old", &make_inspection(PNG_B), None, Some(&b_source_after), false,
    ).unwrap().unwrap();
    assert_eq!(b.get_work(&work_id).unwrap().unwrap().cover_sha256.as_deref(), Some(sha_a.as_str()));
    assert!(!b.backfill_work_cover_bytes(&work_id, b"other-bytes", "image/png").unwrap());

    // Next thumbnail sync propagates the backfilled cover from Device B back to Device A!
    let up_b = sync_thumbnails_with_adapter(&b, progress.target_id(), &thumbs).unwrap();
    assert_eq!(up_b.uploaded_blobs, 1);
    assert!(up_b.index_updated);

    let down_a = sync_thumbnails_with_adapter(&a, progress.target_id(), &thumbs).unwrap();
    assert_eq!(down_a.downloaded_blobs, 1);
    assert_eq!(down_a.cached_works, 1);
    assert_eq!(a.get_work(&work_id).unwrap().unwrap().cover_data_url.as_deref(), Some(PNG_A));

    // Also verify open-time backfill works when a work's cover file was missing on disk.
    let covers_file = tmp.path().join("b/covers").join(format!("{sha_a}.png"));
    std::fs::remove_file(&covers_file).unwrap();
    assert!(!b.work_has_usable_cover(&work_id).unwrap());
    let png_b_bytes = base64::Engine::decode(
        &base64::engine::general_purpose::STANDARD,
        PNG_B.strip_prefix("data:image/png;base64,").unwrap(),
    ).unwrap();
    assert!(b.backfill_work_cover_bytes(&work_id, &png_b_bytes, "image/png").unwrap());
    assert!(b.work_has_usable_cover(&work_id).unwrap());
    assert_ne!(b.get_work(&work_id).unwrap().unwrap().cover_sha256.as_deref(), Some(sha_a.as_str()));
}

#[test]
fn global_reader_settings_sync_lww_and_per_book_page_turn_direction_sync() {
    use reader_core::{PageTurnDirection, ReaderFontFamily, ReaderHudMetric, ReaderSettings};

    let tmp = tempdir().unwrap();
    let sync_dir = tmp.path().join("sync-settings");
    let adapter = DirectorySyncAdapter::new("dir-settings", &sync_dir);
    let mut a = ReaderStore::open(&tmp.path().join("a/reader.db"), None).unwrap();
    let mut b = ReaderStore::open(&tmp.path().join("b/reader.db"), None).unwrap();

    import(&mut a, "book-1", 'a', None);
    import(&mut a, "book-2", 'b', None);
    a.save_local_position_with_prefs("book-1", position(2), None, Some(PageTurnDirection::Ltr))
        .unwrap();
    a.save_local_position_with_prefs("book-2", position(4), None, Some(PageTurnDirection::Auto))
        .unwrap();
    a.save_reader_settings_with_timestamp(
        ReaderSettings {
            font_size: 22,
            font_family: ReaderFontFamily::Sans,
            hud_enabled: true,
            hud_metrics: vec![ReaderHudMetric::Battery, ReaderHudMetric::BookEta],
            reminders_enabled: true,
            rest_reminder_minutes: 30,
        },
        "2026-12-10T10:00:00.000Z",
    )
    .unwrap();

    assert!(get_sync_state(&a, adapter.target_id()).unwrap().pending_changes_count >= 1);
    sync(&a, &adapter);
    sync(&b, &adapter);

    // Device B inherits all global reader settings and per-book pageTurnDirection.
    assert_eq!(b.get_reader_settings().unwrap(), a.get_reader_settings().unwrap());
    assert_eq!(
        b.get_source("book-1").unwrap().unwrap().page_turn_direction,
        PageTurnDirection::Ltr
    );
    assert_eq!(
        b.get_source("book-2").unwrap().unwrap().page_turn_direction,
        PageTurnDirection::Auto
    );

    // Concurrent edits to global reader settings resolve by Last-Write-Wins (newer updatedAt wins) with zero conflicts.
    a.save_reader_settings_with_timestamp(
        ReaderSettings {
            font_size: 17,
            font_family: ReaderFontFamily::Serif,
            hud_enabled: false,
            hud_metrics: vec![],
            reminders_enabled: false,
            rest_reminder_minutes: 0,
        },
        "2026-12-10T11:00:00.000Z",
    )
    .unwrap();
    b.save_reader_settings_with_timestamp(
        ReaderSettings {
            font_size: 24,
            font_family: ReaderFontFamily::Sans,
            hud_enabled: true,
            hud_metrics: vec![ReaderHudMetric::Clock],
            reminders_enabled: true,
            rest_reminder_minutes: 60,
        },
        "2026-12-10T12:00:00.000Z",
    )
    .unwrap();

    sync(&a, &adapter);
    sync(&b, &adapter);
    sync(&a, &adapter);

    assert_eq!(a.get_reader_settings().unwrap().font_size, 24);
    assert_eq!(a.get_reader_settings().unwrap().rest_reminder_minutes, 60);
    assert_eq!(b.get_reader_settings().unwrap(), a.get_reader_settings().unwrap());

    // Reverting per-book pageTurnDirection back to Auto syncs cleanly across devices.
    b.save_local_position_with_prefs("book-1", position(2), None, Some(PageTurnDirection::Auto))
        .unwrap();
    sync(&b, &adapter);
    sync(&a, &adapter);
    assert_eq!(
        a.get_source("book-1").unwrap().unwrap().page_turn_direction,
        PageTurnDirection::Auto
    );
}

#[test]
fn v1_compat_mode_and_upgrade_migration_v2_with_backup() {
    use reader_core::sync::{upgrade_sync_schema_v2, SYNC_SCHEMA_VERSION_V1, SYNC_SCHEMA_VERSION_V2};
    use reader_core::{PageTurnDirection, ReaderFontFamily, ReaderSettings};

    let tmp = tempdir().unwrap();
    let sync_dir = tmp.path().join("sync-migrate");
    let adapter = DirectorySyncAdapter::new("dir-migrate", &sync_dir);
    let mut a = ReaderStore::open(&tmp.path().join("a/reader.db"), None).unwrap();
    let b = ReaderStore::open(&tmp.path().join("b/reader.db"), None).unwrap();

    // Put both devices in v1 compatibility mode first.
    a.set_sync_schema_version(SYNC_SCHEMA_VERSION_V1).unwrap();
    b.set_sync_schema_version(SYNC_SCHEMA_VERSION_V1).unwrap();
    import(&mut a, "book-v1", 'c', None);
    a.save_local_position_with_prefs("book-v1", position(5), None, Some(PageTurnDirection::Ltr))
        .unwrap();
    a.save_reader_settings_with_timestamp(
        ReaderSettings {
            font_size: 23,
            font_family: ReaderFontFamily::Sans,
            ..Default::default()
        },
        "2026-12-10T10:00:00.000Z",
    )
    .unwrap();

    sync(&a, &adapter);
    // In v1 mode, written snapshot is strictly v1 and omits readerSettings / pageTurnDirection.
    let v1_json = std::fs::read_to_string(sync_dir.join("progress-v1.json")).unwrap();
    assert!(v1_json.contains("\"schemaVersion\":1"), "expected v1 JSON: {v1_json}");
    assert!(!v1_json.contains("readerSettings"), "v1 JSON must omit readerSettings");
    assert!(!v1_json.contains("pageTurnDirection"), "v1 JSON must omit pageTurnDirection");

    let state_v1 = get_sync_state(&a, adapter.target_id()).unwrap();
    assert_eq!(state_v1.schema_version, SYNC_SCHEMA_VERSION_V1);
    assert_eq!(state_v1.baseline_schema_version, Some(SYNC_SCHEMA_VERSION_V1));
    assert!(state_v1.needs_v2_migration);

    // Upgrade Device A to v2 via explicit migration helper: creates local v1 backup and publishes v2.
    let migration = upgrade_sync_schema_v2(&a, &adapter, "dev-a").unwrap();
    assert_eq!(migration.outcome.status, "synced");
    assert_eq!(migration.migrated_from_version, Some(SYNC_SCHEMA_VERSION_V1));
    assert_eq!(migration.schema_version, SYNC_SCHEMA_VERSION_V2);
    let backup_path = migration.backup_path.expect("expected v1 backup path");
    assert!(std::path::Path::new(&backup_path).exists());
    let backup_bytes = std::fs::read_to_string(&backup_path).unwrap();
    assert!(backup_bytes.contains("\"schemaVersion\":1"));

    let v2_json = std::fs::read_to_string(sync_dir.join("progress-v1.json")).unwrap();
    assert!(v2_json.contains("\"schemaVersion\":2"));
    assert!(v2_json.contains("readerSettings"));
    assert!(v2_json.contains("\"pageTurnDirection\":\"ltr\""));

    let state_v2 = get_sync_state(&a, adapter.target_id()).unwrap();
    assert_eq!(state_v2.schema_version, SYNC_SCHEMA_VERSION_V2);
    assert_eq!(state_v2.baseline_schema_version, Some(SYNC_SCHEMA_VERSION_V2));
    assert!(!state_v2.needs_v2_migration);

    // Device B (still configured as v1) auto-promotes to v2 when reading the upgraded remote, never downgrading it.
    sync(&b, &adapter);
    assert_eq!(b.sync_schema_version().unwrap(), SYNC_SCHEMA_VERSION_V2);
    assert_eq!(b.get_reader_settings().unwrap().font_size, 23);
    assert_eq!(
        b.get_source("book-v1").unwrap().unwrap().page_turn_direction,
        PageTurnDirection::Ltr
    );
}

#[test]
fn shelf_tags_sync_across_directory_and_webdav_carry_series_renames_and_survive_work_merges() {
    use reader_core::sync::{
        sync_shelf_tags_with_adapter, DirectoryShelfTagsSyncAdapter, ShelfTagsSyncAdapter,
        WebDavShelfTagsSyncAdapter,
    };
    use reader_core::types::ShelfTagScope::{SeriesId, Volume};

    fn run_pair(progress: &dyn ProgressSyncAdapter, tags_adapter: &dyn ShelfTagsSyncAdapter) {
        let tmp = tempdir().unwrap();
        let mut a = ReaderStore::open(&tmp.path().join("a.db"), None).unwrap();
        let mut b = ReaderStore::open(&tmp.path().join("b.db"), None).unwrap();

        import(&mut a, "vol-1", '1', None);
        import(&mut a, "vol-2", '2', None);
        let works = a.list_works().unwrap();
        let w1 = works.iter().find(|w| w.editions[0].sources[0].source_id == "vol-1").unwrap().work_id.clone();
        let w2 = works.iter().find(|w| w.editions[0].sources[0].source_id == "vol-2").unwrap().work_id.clone();

        a.update_work_details(&w1, "Vol 1", "Author", "旅途", "1", None).unwrap();
        a.update_work_details(&w2, "Vol 2", "Author", "旅途", "2", None).unwrap();
        let sid = a.get_work(&w1).unwrap().unwrap().series_id.unwrap();
        a.set_shelf_tags(&w1, SeriesId(sid.clone()), &["奇幻 冒險".into()]).unwrap();
        a.set_shelf_tags(&w1, Volume, &["重讀".into()]).unwrap();

        sync(&a, progress);
        sync_shelf_tags_with_adapter(&a, progress.target_id(), tags_adapter).unwrap();
        sync(&b, progress);
        sync_shelf_tags_with_adapter(&b, progress.target_id(), tags_adapter).unwrap();

        let b_w1 = b.get_work(&w1).unwrap().unwrap();
        let b_w2 = b.get_work(&w2).unwrap().unwrap();
        assert_eq!(b_w1.series_id.as_deref(), Some(sid.as_str()));
        assert_eq!(b_w1.series_tags, ["奇幻", "冒險"]);
        assert_eq!(b_w2.series_tags, ["奇幻", "冒險"]);
        assert_eq!(b_w1.volume_tags, ["重讀"]);

        // Device A renames the series while Device B adds another series tag concurrently.
        std::thread::sleep(std::time::Duration::from_millis(5));
        a.rename_series(&sid, "旅途（文庫版）").unwrap();
        b.set_shelf_tags(&w2, SeriesId(sid.clone()), &["奇幻".into(), "冒險".into(), "神作".into()]).unwrap();
        sync(&a, progress);
        sync_shelf_tags_with_adapter(&a, progress.target_id(), tags_adapter).unwrap();
        sync(&b, progress);
        sync_shelf_tags_with_adapter(&b, progress.target_id(), tags_adapter).unwrap();
        sync(&a, progress);
        sync_shelf_tags_with_adapter(&a, progress.target_id(), tags_adapter).unwrap();

        for store in [&a, &b] {
            for wid in [&w1, &w2] {
                let w = store.get_work(wid).unwrap().unwrap();
                assert_eq!(w.series_id.as_deref(), Some(sid.as_str()));
                assert_eq!(w.series_name.as_deref(), Some("旅途（文庫版）"));
                let mut sorted = w.series_tags.clone();
                sorted.sort();
                assert_eq!(sorted, ["冒險", "奇幻", "神作"]);
            }
        }

        // Device B clears all volume tags on w1 -> propagates cleanly to Device A.
        std::thread::sleep(std::time::Duration::from_millis(5));
        b.set_shelf_tags(&w1, Volume, &[]).unwrap();
        sync(&b, progress);
        sync_shelf_tags_with_adapter(&b, progress.target_id(), tags_adapter).unwrap();
        sync(&a, progress);
        sync_shelf_tags_with_adapter(&a, progress.target_id(), tags_adapter).unwrap();
        assert!(a.get_work(&w1).unwrap().unwrap().volume_tags.is_empty());

        // P1 regression: already-synced works X and Y; B tags X, then A merges X's sole source into Y.
        // No reconciliation alias is produced for existing sources, yet X's tags survive on Y.
        import(&mut a, "src-x", 'x', None);
        import(&mut a, "src-y", 'y', None);
        let wx = a.get_source("src-x").unwrap().unwrap().work_id;
        let wy = a.get_source("src-y").unwrap().unwrap().work_id;
        sync(&a, progress);
        sync_shelf_tags_with_adapter(&a, progress.target_id(), tags_adapter).unwrap();
        sync(&b, progress);
        sync_shelf_tags_with_adapter(&b, progress.target_id(), tags_adapter).unwrap();

        b.set_shelf_tags(&wx, Volume, &["保留標籤".into()]).unwrap();
        // Relocate src-x into wy on Device A (deleting wx on A).
        import(&mut a, "src-x", 'x', Some(wy.clone()));
        assert!(a.get_work(&wx).unwrap().is_none());

        sync(&a, progress);
        sync_shelf_tags_with_adapter(&a, progress.target_id(), tags_adapter).unwrap();
        sync(&b, progress);
        sync_shelf_tags_with_adapter(&b, progress.target_id(), tags_adapter).unwrap();
        assert!(b.get_work(&wx).unwrap().is_none());
        assert_eq!(b.get_work(&wy).unwrap().unwrap().volume_tags, ["保留標籤"]);
    }

    // 1. Directory backend
    let dir_tmp = tempdir().unwrap();
    let dir_progress = DirectorySyncAdapter::new("dir:shelf-tags", dir_tmp.path());
    let dir_tags = DirectoryShelfTagsSyncAdapter::new(dir_tmp.path());
    run_pair(&dir_progress, &dir_tags);
    assert!(dir_tmp.path().join("shelf-tags/tags-v1.json").is_file());

    // 2. WebDAV backend
    let server = DavServer::new();
    let dav_progress = WebDavSyncAdapter::new("dav:shelf-tags", client(&server));
    let dav_tags = WebDavShelfTagsSyncAdapter::new(client(&server)).unwrap();
    run_pair(&dav_progress, &dav_tags);
    assert!(server.state.lock().unwrap().files.contains_key("/dav/.shuyu/shelf-tags/tags-v1.json"));
}

#[test]
fn deleting_source_and_work_propagates_across_two_synced_devices() {
    let dir = tempdir().unwrap();
    let adapter = DirectorySyncAdapter::new("dir:delete-sync", dir.path());
    let mut a = ReaderStore::open(std::path::Path::new(":memory:"), None).unwrap();
    let b = ReaderStore::open(std::path::Path::new(":memory:"), None).unwrap();

    // Seed a 2-source work (w1) and a 1-source work (w2) on Device A, then sync both to Device B.
    let w1 = a.upsert_source_and_position(UpsertSourceInput {
        source_id: Some("s-del-1".into()), target_work_id: None, relation: None,
        provider_id: "local-txt".into(), identity_key: "id:del-1".into(),
        title: "Multi Copy Book".into(), author: "Author".into(), url: "/a/1.txt".into(),
        language: None, series_name: None, volume_number: None, cover_data_url: None,
        file_hash: Some("1".repeat(64)), file_size: Some(10), edition_label: None,
        detected_direction: None, direction_pref: None, page_turn_direction: None, position: None,
    }).unwrap()[0].work_id.clone();
    a.upsert_source_and_position(UpsertSourceInput {
        source_id: Some("s-del-2".into()), target_work_id: Some(w1.clone()),
        relation: Some(SourceRelation::SameEdition),
        provider_id: "local-txt".into(), identity_key: "id:del-2".into(),
        title: "Multi Copy Book (Alt)".into(), author: "Author".into(), url: "/a/2.txt".into(),
        language: None, series_name: None, volume_number: None, cover_data_url: None,
        file_hash: Some("2".repeat(64)), file_size: Some(10), edition_label: None,
        detected_direction: None, direction_pref: None, page_turn_direction: None, position: None,
    }).unwrap();
    let w2 = a.upsert_source_and_position(UpsertSourceInput {
        source_id: Some("s-del-3".into()), target_work_id: None, relation: None,
        provider_id: "local-txt".into(), identity_key: "id:del-3".into(),
        title: "Whole Work To Delete".into(), author: "Author".into(), url: "/a/3.txt".into(),
        language: None, series_name: None, volume_number: None, cover_data_url: None,
        file_hash: Some("3".repeat(64)), file_size: Some(10), edition_label: None,
        detected_direction: None, direction_pref: None, page_turn_direction: None, position: None,
    }).unwrap().into_iter().find(|w| w.work_id != w1).unwrap().work_id;

    assert_eq!(sync_with_adapter(&a, &adapter, adapter.target_id()).unwrap().status, "synced");
    assert_eq!(sync_with_adapter(&b, &adapter, adapter.target_id()).unwrap().status, "synced");
    assert_eq!(b.list_works().unwrap().len(), 2);

    // Delete single copy s-del-1 and entire work w2 on Device A -> sync to Device B.
    a.delete_source("s-del-1").unwrap();
    a.delete_work(&w2).unwrap();
    assert_eq!(sync_with_adapter(&a, &adapter, adapter.target_id()).unwrap().status, "synced");
    assert_eq!(sync_with_adapter(&b, &adapter, adapter.target_id()).unwrap().status, "synced");

    let b_works = b.list_works().unwrap();
    assert_eq!(b_works.len(), 1);
    assert_eq!(b_works[0].work_id, w1);
    assert!(b.get_source("s-del-1").unwrap().is_none());
    assert!(b.get_source("s-del-2").unwrap().is_some());
    assert!(b.get_work(&w2).unwrap().is_none());
}
