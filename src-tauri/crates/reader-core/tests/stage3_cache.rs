#[path = "support/dav_server.rs"]
mod dav_server;

use std::fs;
use std::io::{Cursor, Write};
use std::path::Path;
use std::sync::{Arc, Barrier};

use dav_server::{client, DavServer};
use lopdf::{dictionary, Document, Object};
use reader_core::cache::BookCache;
use reader_core::local::{inspect_local_file, load_epub_chapter, load_txt_document, sha256_bytes};
use reader_core::types::{DavAccountInput, DavAccountPurpose, DavPreset};
use reader_core::webdav::{collection_url, WebDavConfig};
use reader_core::{CoreError, ReaderStore};
use tempfile::tempdir;

fn part_count(data: &Path) -> usize {
    fs::read_dir(data.join("cache/books/.tmp")).unwrap()
        .filter(|entry| entry.as_ref().unwrap().path().extension().is_some_and(|ext| ext == "part"))
        .count()
}

fn epub() -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (path, content) in [
        ("META-INF/container.xml", r#"<container><rootfiles><rootfile full-path="book.opf"/></rootfiles></container>"#),
        ("book.opf", r#"<package><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>Cache EPUB</dc:title></metadata><manifest><item id="ch" href="ch.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="ch"/></spine></package>"#),
        ("ch.xhtml", "<html><head><title>One</title></head><body><p>Cache chapter</p></body></html>"),
    ] {
        zip.start_file(path, zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(content.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn pdf() -> Vec<u8> {
    let mut doc = Document::with_version("1.5");
    let pages = doc.new_object_id();
    let page = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages,
        "MediaBox" => vec![0.into(), 0.into(), 100.into(), 100.into()],
    });
    doc.objects.insert(pages, Object::Dictionary(dictionary! {
        "Type" => "Pages",
        "Kids" => vec![page.into()],
        "Count" => 1,
    }));
    let root = doc.add_object(dictionary! {"Type" => "Catalog", "Pages" => pages});
    doc.trailer.set("Root", root);
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes).unwrap();
    bytes
}

#[test]
fn dav_browse_and_cache_stage2_formats() {
    let tmp = tempdir().unwrap();
    let server = DavServer::new();
    let epub = epub();
    let pdf = pdf();
    server.state.lock().unwrap().files.extend([
        ("/dav/books/%E6%9B%B8.epub".into(), epub.clone()),
        ("/dav/books/book.pdf".into(), pdf.clone()),
    ]);
    let client = client(&server);
    assert_eq!(client.test_connection().unwrap().status, 207);
    let entries = client.list_depth_one("").unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].display_name, "書.epub");
    assert_eq!(entries[0].etag.as_deref(), Some("\"book&tag\""));
    assert!(matches!(client.list_depth_one("%2e%2e/"), Err(CoreError::InvalidDavPath)));
    let store = ReaderStore::open(Path::new(":memory:"), None).unwrap();
    let cache = BookCache::new(tmp.path()).unwrap();
    for (entry, bytes) in entries.iter().zip([epub, pdf]) {
        let mut progress = Vec::new();
        let result = cache.ensure_cached(&store, &client, "account", &entry.href, entry.etag.as_deref(),
            Some(&sha256_bytes(&bytes)), entry.content_length, false, |count, total| progress.push((count, total))).unwrap();
        assert_eq!(progress.last(), Some(&(bytes.len() as u64, Some(bytes.len() as u64))));
        assert_eq!(fs::read(&result.entry.path).unwrap(), bytes);
        let inspection = inspect_local_file(&result.entry.path).unwrap();
        if entry.href.ends_with(".epub") {
            assert!(load_epub_chapter(&result.entry.path, 0).unwrap().html.contains("Cache chapter"));
        } else {
            assert_eq!(inspection.page_count, Some(1));
        }
    }
}

#[test]
fn failed_download_and_refresh_keep_only_verified_blobs() {
    let tmp = tempdir().unwrap();
    let server = DavServer::new();
    let client = client(&server);
    let store = ReaderStore::open(Path::new(":memory:"), None).unwrap();
    let cache = BookCache::new(tmp.path()).unwrap();
    let bytes = b"One line of verified reading content.";
    let hash = sha256_bytes(bytes);
    let fetch = |force| cache.ensure_cached(&store, &client, "a", "book.txt", None, Some(&hash), None, force, |_, _| {});
    {
        let mut state = server.state.lock().unwrap();
        state.files.insert("/dav/books/book.txt".into(), bytes.to_vec());
        state.truncate = true;
    }
    let truncated = fetch(false);
    assert!(matches!(truncated, Err(CoreError::IncompleteTransfer)), "{truncated:?}");
    assert!(cache.resolve_cached_path(&store, "a", "book.txt").unwrap().is_none());
    assert_eq!(part_count(tmp.path()), 0);
    assert_eq!(fs::read_dir(tmp.path().join("cache/books")).unwrap().count(), 1);
    {
        let mut state = server.state.lock().unwrap();
        state.truncate = false;
        state.corrupt = true;
    }
    assert!(matches!(fetch(false), Err(CoreError::IntegrityMismatch)));
    server.state.lock().unwrap().corrupt = false;
    let first = fetch(false).unwrap();
    server.state.lock().unwrap().corrupt = true;
    let stale = fetch(true).unwrap();
    assert!(stale.entry.stale);
    assert_eq!(stale.refresh_error.as_deref(), Some("integrityMismatch"));
    assert_eq!(stale.entry.path, first.entry.path);
    assert_eq!(fs::read(&stale.entry.path).unwrap(), bytes);
    store.set_sync_offline(true).unwrap();
    let requests = server.state.lock().unwrap().requests;
    let offline = fetch(false).unwrap();
    assert_eq!(offline.refresh_error.as_deref(), Some("offline"));
    assert_eq!(server.state.lock().unwrap().requests, requests);
    assert!(!load_txt_document(&offline.entry.path).unwrap().sections.is_empty());
}

#[test]
fn concurrent_publication_and_uncommitted_blob_recovery() {
    let tmp = tempdir().unwrap();
    let server = DavServer::new();
    let client = client(&server);
    let path = tmp.path().join("cache.db");
    ReaderStore::open(&path, None).unwrap();
    let bytes = vec![b'x'; 2048];
    {
        let mut state = server.state.lock().unwrap();
        state.files.insert("/dav/books/book.txt".into(), bytes.clone());
        state.slow = true;
    }
    let gate = Arc::new(Barrier::new(2));
    std::thread::scope(|scope| {
        let fetch = || {
            let store = ReaderStore::open(&path, None).unwrap();
            let cache = BookCache::new(tmp.path()).unwrap();
            gate.wait();
            cache.ensure_cached(&store, &client, "a", "book.txt", None, None, None, true, |_, _| {}).unwrap().entry.path
        };
        let writer = scope.spawn(fetch);
        let other = scope.spawn(fetch);
        assert_eq!(writer.join().unwrap(), other.join().unwrap());
    });
    let connection = rusqlite::Connection::open(&path).unwrap();
    connection.execute("DELETE FROM book_cache", []).unwrap();
    let orphan_path = tmp.path().join("cache/books/.tmp/interrupted.part");
    fs::File::create(&orphan_path).unwrap();
    let active_path = tmp.path().join("cache/books/.tmp/active.part");
    let active = fs::File::create(&active_path).unwrap();
    active.try_lock().unwrap();
    let cache = BookCache::new(tmp.path()).unwrap();
    assert!(!orphan_path.exists());
    assert!(active_path.exists());
    drop(active);
    cache.cleanup_orphan_parts().unwrap();
    assert!(!active_path.exists());
    let store = ReaderStore::open(&path, None).unwrap();
    assert!(cache.resolve_cached_path(&store, "a", "book.txt").unwrap().is_none());
    let repaired = cache.ensure_cached(&store, &client, "a", "book.txt", None, None, None, false, |_, _| {}).unwrap();
    assert_eq!(fs::read(&repaired.entry.path).unwrap(), bytes);
    fs::write(&repaired.entry.path, b"damaged on disk").unwrap();
    assert!(cache.resolve_cached_path(&store, "a", "book.txt").unwrap().is_none());
    let repaired = cache.ensure_cached(&store, &client, "a", "book.txt", None, None, None, false, |_, _| {}).unwrap();
    assert_eq!(fs::read(&repaired.entry.path).unwrap(), bytes);
    assert_eq!(part_count(tmp.path()), 0);
}

#[test]
fn migration_preserves_stage2_database_and_account_updates_keep_secret() {
    let tmp = tempdir().unwrap();
    let path = tmp.path().join("upgrade.db");
    ReaderStore::open(&path, None).unwrap();
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(r#"
        DROP TABLE dav_accounts; DROP TABLE book_cache; DROP TABLE sync_baselines; DROP TABLE sync_attempts;
        DROP TABLE sync_conflicts; DROP TABLE sync_aliases; DROP TABLE deleted_entities;
        DELETE FROM app_settings WHERE key='sync_offline';
        ALTER TABLE sources DROP COLUMN dav_account_id;
        ALTER TABLE sources DROP COLUMN dav_href;
        ALTER TABLE sources DROP COLUMN content_missing;
        INSERT INTO app_settings VALUES('reader','{"fontSize":23,"fontFamily":"sans"}','ts');
        INSERT INTO works(work_id,title,status,cover_path,created_at,updated_at)
          VALUES('w','Preserved','reading','covers/w.png','ts','ts');
        INSERT INTO editions(edition_id,work_id,label,created_at) VALUES('e','w','Original','ts');
        INSERT INTO sources(source_id,edition_id,work_id,provider_id,identity_key,title,url,created_at,updated_at,file_hash)
          VALUES('s','e','w','local-epub','isbn:9789864770014','Preserved','C:/book.epub','ts','ts','digest');
        INSERT INTO source_positions(source_id,precision,direction,spread_mode,updated_at,epub_cfi)
          VALUES('s','epub-cfi','vertical-rl','single','ts','epubcfi(/6/2)');
    "#).unwrap();
    fs::create_dir(tmp.path().join("covers")).unwrap();
    fs::write(tmp.path().join("covers/w.png"), b"cover bytes").unwrap();
    for _ in 0..2 {
        let store = ReaderStore::open(&path, None).unwrap();
        let source = store.get_source("s").unwrap().unwrap();
        assert_eq!(source.url, "C:/book.epub");
        assert_eq!(source.position.unwrap().epub_cfi.as_deref(), Some("epubcfi(/6/2)"));
        assert_eq!(source.file_hash.as_deref(), Some("digest"));
        assert_eq!(conn.query_row("SELECT cover_path FROM works", [], |r| r.get::<_, String>(0)).unwrap(), "covers/w.png");
        assert_eq!(store.get_reader_settings().unwrap().font_size, 23);
        assert!(!store.sync_offline().unwrap());
    }
    let store = ReaderStore::open(&path, None).unwrap();
    let input = |secret: &str, clear_secret| DavAccountInput {
        account_id: "account".into(), name: "Nextcloud".into(), purpose: DavAccountPurpose::Books,
        preset: DavPreset::Nextcloud, base_url: "https://cloud.example.com/".into(), book_root_href: String::new(),
        sync_href: "progress-v1.json".into(), username: "name+字@domain".into(),
        secret: secret.into(), clear_secret,
    };
    assert!(matches!(
        store.save_dav_account(DavAccountInput { base_url: String::new(), ..input("password", false) }),
        Err(CoreError::InvalidDavPath)
    ));
    assert!(matches!(
        collection_url(&WebDavConfig {
            base_url: String::new(),
            book_root_href: String::new(),
            sync_href: String::new(),
            username: "reader".into(),
            secret: String::new(),
            preset: DavPreset::Nextcloud,
        }),
        Err(CoreError::InvalidDavPath)
    ));
    assert!(store.save_dav_account(input("password", false)).unwrap().has_credential);
    assert!(store.save_dav_account(input("", false)).unwrap().has_credential);
    let config = store.dav_config("account").unwrap().unwrap();
    assert_eq!(config.secret, "password");
    assert!(collection_url(&config).unwrap().as_str().ends_with("/name%2B%E5%AD%97%40domain/"));
    let base = collection_url(&WebDavConfig { username: "a/b".into(), ..config }).unwrap();
    assert_eq!(base.as_str(), "https://cloud.example.com/remote.php/dav/files/a%2Fb/");
    assert!(!store.save_dav_account(input("", true)).unwrap().has_credential);
}

#[test]
fn never_follows_redirects_with_credentials() {
    let origin = DavServer::new();
    let other = DavServer::new();
    origin.state.lock().unwrap().redirect = Some(other.origin.clone());
    assert!(matches!(client(&origin).test_connection(), Err(CoreError::DavStatus(307))));
    assert_eq!(other.state.lock().unwrap().requests, 0);
}

#[test]
fn device_directory_cache_is_persisted_and_invalidated_with_book_root() {
    let tmp = tempdir().unwrap();
    let db = tmp.path().join("reader.db");
    let store = ReaderStore::open(&db, None).unwrap();
    let base = "https://example.test/dav/";
    store.save_dav_account(account(base)).unwrap();
    let (_, _, generation) = store.dav_config_with_purpose_and_generation("a").unwrap().unwrap();
    let seq1 = store.next_dav_dir_cache_seq().unwrap();
    let seq2 = store.next_dav_dir_cache_seq().unwrap();
    assert!(seq2 > seq1);
    store.save_dav_directory_cache("a", "novels/", r#"[{"href":"novels/new.epub"}]"#, generation, seq2).unwrap();
    // Out-of-order older refresh (seq1 < seq2) must not overwrite the newer snapshot.
    store.save_dav_directory_cache("a", "/novels", r#"[{"href":"novels/old.epub"}]"#, generation, seq1).unwrap();
    assert_eq!(store.get_dav_directory_cache("a", "/novels").unwrap().unwrap().0, r#"[{"href":"novels/new.epub"}]"#);
    assert_eq!(store.get_dav_directory_cache("a", "novels/").unwrap().unwrap().0, r#"[{"href":"novels/new.epub"}]"#);
    // Reopening the database keeps the persistent sequence counter monotonic across restarts.
    let reopened = ReaderStore::open(&db, None).unwrap();
    let seq3 = reopened.next_dav_dir_cache_seq().unwrap();
    assert!(seq3 > seq2);
    let mut changed = account(base);
    changed.book_root_href = "library".into();
    store.save_dav_account(changed).unwrap();
    assert!(store.get_dav_directory_cache("a", "novels").unwrap().is_none());
}

#[test]
fn metadata_only_dav_import_is_idempotent_keeps_placeholder_and_skips_hash_collisions() {
    let tmp = tempdir().unwrap();
    let server = DavServer::new();
    let epub = epub();
    {
        let mut state = server.state.lock().unwrap();
        state.files.insert("/dav/books/novels/cached-a.epub".into(), epub.clone());
        state.files.insert("/dav/books/novels/cached-b.epub".into(), epub);
    }
    let mut store = ReaderStore::open(&tmp.path().join("reader.db"), None).unwrap();
    let cache = BookCache::new(tmp.path()).unwrap();
    store.save_dav_account(account(&format!("{}dav/", server.origin))).unwrap();
    let (_, _, generation) = store.dav_config_with_purpose_and_generation("a").unwrap().unwrap();
    assert!(store.import_dav_metadata_record("a", "/novels/book.epub", "book.epub", Some(42), None, Some(generation), None).unwrap());
    assert!(!store.import_dav_metadata_record("a", "novels/book.epub", "book.epub", Some(42), None, Some(generation), None).unwrap());
    let source = store.list_works().unwrap().remove(0).editions.remove(0).sources.remove(0);
    assert_eq!(source.provider_id, "local-epub");
    assert_eq!(source.dav_href.as_deref(), Some("novels/book.epub"));
    assert_eq!(source.identity_key, "webdav:a:novels/book.epub");
    assert!(source.content_missing);
    assert!(source.metadata_placeholder);
    assert!(source.url.is_empty());
    assert_eq!(source.file_size, Some(42));

    // Sync to a second device preserves metadata_placeholder so first open enriches cleanly.
    let sync_dir = tmp.path().join("sync-dir");
    let adapter_a = reader_core::sync::DirectorySyncAdapter::new("dir", sync_dir.clone());
    reader_core::sync::sync_with_adapter(&store, &adapter_a, "dev-a").unwrap();
    let store_b = ReaderStore::open(&tmp.path().join("reader-b.db"), None).unwrap();
    let adapter_b = reader_core::sync::DirectorySyncAdapter::new("dir", sync_dir);
    reader_core::sync::sync_with_adapter(&store_b, &adapter_b, "dev-b").unwrap();
    let synced_source = store_b.list_works().unwrap().remove(0).editions.remove(0).sources.remove(0);
    assert!(synced_source.content_missing);
    assert!(synced_source.metadata_placeholder);
    assert_eq!(synced_source.dav_href.as_deref(), Some("novels/book.epub"));

    // Cached duplicate file with the same SHA-256 at another href must not overwrite existing binding.
    let dav = reader_core::webdav::WebDavClient::new(store.dav_config("a").unwrap().unwrap()).unwrap();
    let cached_a = cache.ensure_cached(&store, &dav, "a", "novels/cached-a.epub", None, None, None, false, |_, _| {}).unwrap();
    let cached_b = cache.ensure_cached(&store, &dav, "a", "novels/cached-b.epub", None, None, None, false, |_, _| {}).unwrap();
    let path_a = cached_a.entry.path.to_string_lossy().into_owned();
    let path_b = cached_b.entry.path.to_string_lossy().into_owned();
    assert!(store.import_dav_metadata_record("a", "novels/cached-a.epub", "cached-a.epub", None, Some((&path_a, &cached_a.entry.sha256)), Some(generation), None).unwrap());
    let imported_cached_a = store.list_works().unwrap().into_iter()
        .flat_map(|w| w.editions).flat_map(|e| e.sources)
        .find(|s| s.dav_href.as_deref() == Some("novels/cached-a.epub")).unwrap();
    assert_eq!(imported_cached_a.file_size, Some(cached_a.entry.size));
    assert!(!store.import_dav_metadata_record("a", "novels/cached-b.epub", "cached-b.epub", Some(cached_b.entry.size), Some((&path_b, &cached_b.entry.sha256)), Some(generation), None).unwrap());
    // If book_cache no longer matches the inspected hash (e.g. concurrent refresh replaced it),
    // alias recording fails with PreconditionFailed instead of aliasing a stale hash.
    assert!(matches!(
        store.import_dav_metadata_record("a", "novels/not-in-cache.epub", "not-in-cache.epub", Some(cached_b.entry.size), Some((&path_b, &cached_b.entry.sha256)), Some(generation), None),
        Err(CoreError::PreconditionFailed)
    ));
    // Even if cache is later lost, the skipped cached duplicate recorded an alias so rescanning skips it.
    assert!(!store.import_dav_metadata_record("a", "novels/cached-b.epub", "cached-b.epub", Some(cached_b.entry.size), None, Some(generation), None).unwrap());
    let imported_cached_a_after = store.list_works().unwrap().into_iter()
        .flat_map(|w| w.editions).flat_map(|e| e.sources)
        .find(|s| s.dav_href.as_deref() == Some("novels/cached-a.epub")).unwrap();
    assert!(imported_cached_a_after.dav_aliases.iter().any(|alias| alias.account_id == "a" && alias.href == "novels/cached-b.epub"));

    // Rescanning an already-imported href skips BEFORE parsing any malformed cached file at that path.
    let malformed_path = tmp.path().join("malformed.epub");
    fs::write(&malformed_path, b"not-a-valid-zip").unwrap();
    let malformed_str = malformed_path.to_string_lossy().into_owned();
    let malformed_hash = sha256_bytes(b"not-a-valid-zip");
    assert!(!store.import_dav_metadata_record("a", "novels/book.epub", "book.epub", Some(15), Some((&malformed_str, &malformed_hash)), Some(generation), None).unwrap());

    // A second account with a cached copy matching only account A's file_hash still imports cleanly
    // (instead of skipping without recording any binding or alias for account B).
    let mut acct_b = account(&format!("{}dav/", server.origin));
    acct_b.account_id = "b".into();
    store.save_dav_account(acct_b).unwrap();
    let (_, _, gen_b) = store.dav_config_with_purpose_and_generation("b").unwrap().unwrap();
    let dav_b = reader_core::webdav::WebDavClient::new(store.dav_config("b").unwrap().unwrap()).unwrap();
    let cached_for_b = cache.ensure_cached(&store, &dav_b, "b", "novels/cached-a.epub", None, None, None, false, |_, _| {}).unwrap();
    let path_for_b = cached_for_b.entry.path.to_string_lossy().into_owned();
    assert!(store.import_dav_metadata_record("b", "novels/cached-a.epub", "cached-a.epub", Some(cached_for_b.entry.size), Some((&path_for_b, &cached_for_b.entry.sha256)), Some(gen_b), None).unwrap());
    assert!(store.list_works().unwrap().into_iter().flat_map(|w| w.editions).flat_map(|e| e.sources)
        .any(|s| s.dav_account_id.as_deref() == Some("b") && s.dav_href.as_deref() == Some("novels/cached-a.epub")));
    let bound_hrefs: Vec<_> = store.list_works().unwrap().into_iter()
        .flat_map(|w| w.editions).flat_map(|e| e.sources)
        .filter_map(|s| s.dav_href)
        .collect();
    assert!(bound_hrefs.contains(&"novels/cached-a.epub".to_string()));
    assert!(!bound_hrefs.contains(&"novels/cached-b.epub".to_string()));

    // Percent-encoded filename extension (e.g. Book%2Eepub) is decoded before matching format,
    // while extensionless hrefs (e.g. files/123) are skipped even if displayName ends with .epub.
    assert!(store.import_dav_metadata_record("a", "novels/Book%2Eepub", "Book", Some(55), None, Some(generation), None).unwrap());
    assert!(!store.import_dav_metadata_record("a", "files/123", "Book.epub", Some(55), None, Some(generation), None).unwrap());

    // Changing book_root invalidates BOTH placeholders and materialized bindings for that account,
    // while preserving local cached paths, and rejects stale-generation batch imports.
    let mut moved_root = account(&format!("{}dav/", server.origin));
    moved_root.book_root_href = "other-books".into();
    store.save_dav_account(moved_root).unwrap();
    let invalidated = store.get_source(&source.source_id).unwrap().unwrap();
    assert_eq!(invalidated.dav_account_id, None);
    assert!(!invalidated.metadata_placeholder);
    let detached_cached = store.get_source(&imported_cached_a.source_id).unwrap().unwrap();
    assert_eq!(detached_cached.dav_account_id, None);
    assert!(!detached_cached.url.is_empty());
    assert!(detached_cached.dav_aliases.is_empty());
    assert!(matches!(
        store.import_dav_metadata_record("a", "novels/stale.epub", "stale.epub", Some(10), None, Some(generation), None),
        Err(CoreError::PreconditionFailed)
    ));
}

fn account(base_url: &str) -> DavAccountInput {
    DavAccountInput {
        account_id: "a".into(), name: "Test DAV".into(), purpose: DavAccountPurpose::Books,
        preset: DavPreset::Custom, base_url: base_url.into(), book_root_href: "books".into(),
        sync_href: "progress-v1.json".into(), username: "reader".into(),
        secret: String::new(), clear_secret: false,
    }
}

#[test]
fn blank_password_only_survives_the_same_normalized_authentication_identity() {
    let store = ReaderStore::open(Path::new(":memory:"), None).unwrap();
    let mut input = account("https://EXAMPLE.com:443/old/");
    input.secret = "saved".into();
    store.save_dav_account(input).unwrap();

    let input = account("https://example.com/new/");
    assert!(store.save_dav_account(input).unwrap().has_credential);
    let input = account("https://another.example/new/");
    assert!(!store.save_dav_account(input).unwrap().has_credential);

    let mut input = account("https://another.example/new/");
    input.secret = "replacement".into();
    store.save_dav_account(input).unwrap();
    let mut input = account("https://another.example/new/");
    input.username = "another-user".into();
    assert!(!store.save_dav_account(input).unwrap().has_credential);
    assert_eq!(store.dav_config("a").unwrap().unwrap().secret, "");
}

#[test]
fn credentials_require_https_except_on_loopback() {
    use reader_core::webdav::WebDavClient;

    let config = |base_url: &str, username: &str, secret: &str| WebDavConfig {
        base_url: base_url.into(), book_root_href: String::new(), sync_href: "sync.json".into(),
        username: username.into(), secret: secret.into(), preset: DavPreset::Custom,
    };
    for (username, secret) in [("reader", ""), ("", "password"), ("reader", "password")] {
        assert!(matches!(WebDavClient::new(config("http://example.com/", username, secret)),
            Err(CoreError::InsecureTransport)));
    }
    for base in ["https://example.com/", "http://localhost:8080/",
        "http://127.0.0.1/", "http://127.18.29.40/", "http://127.255.255.254/", "http://[::1]/"]
    {
        assert!(WebDavClient::new(config(base, "reader", "password")).is_ok(), "{base}");
    }
    assert!(WebDavClient::new(config("http://example.com/", "", "")).is_ok());
}

#[test]
fn nextcloud_preserves_installation_subpath_and_existing_dav_root() {
    let mut config = WebDavConfig {
        base_url: "https://example.com/cloud/".into(), book_root_href: String::new(),
        sync_href: "sync.json".into(), username: "a/b".into(), secret: String::new(),
        preset: DavPreset::Nextcloud,
    };
    let expected = "https://example.com/cloud/remote.php/dav/files/a%2Fb/";
    assert_eq!(collection_url(&config).unwrap().as_str(), expected);
    config.base_url = expected.trim_end_matches('/').into();
    assert_eq!(collection_url(&config).unwrap().as_str(), expected);
}

#[test]
fn cache_requires_framing_or_independent_evidence_of_completeness() {
    use std::io::BufRead;
    use std::net::TcpListener;

    use reader_core::webdav::WebDavClient;

    let tmp = tempdir().unwrap();
    let store = ReaderStore::open(Path::new(":memory:"), None).unwrap();
    let cache = BookCache::new(tmp.path()).unwrap();
    let digest = sha256_bytes(b"book");
    for (index, (headers, body, size, hash, succeeds)) in [
        ("", "boo", None, None, false),
        ("", "book", Some(4), None, true),
        ("", "book", None, Some(digest.as_str()), true),
        ("Content-Length: 4\r\n", "book", Some(5), Some(digest.as_str()), false),
        ("Transfer-Encoding: chunked\r\n", "4\r\nbook\r\n0\r\n\r\n", Some(4), None, true),
        ("Transfer-Encoding: chunked\r\n", "4\r\nbook\r\n0\r\n\r\n", None, None, false),
        ("Transfer-Encoding: chunked\r\n", "4\r\nbook\r\n0\r\n\r\n", None, Some(digest.as_str()), true),
        ("Transfer-Encoding: chunked\r\n", "4\r\nbook\r\n", Some(4), None, false),
    ].into_iter().enumerate() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = WebDavClient::new(WebDavConfig {
            base_url: format!("http://{}/", listener.local_addr().unwrap()),
            book_root_href: String::new(), sync_href: "sync.json".into(),
            username: String::new(), secret: String::new(), preset: DavPreset::Custom,
        }).unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = std::io::BufReader::new(&mut stream);
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" { break; }
            }
            write!(stream, "HTTP/1.1 200 OK\r\nConnection: close\r\n{headers}\r\n{body}").unwrap();
        });
        let href = format!("book-{index}.txt");
        let result = cache.ensure_cached(&store, &client, "a", &href, None, hash, size, false, |_, _| {});
        server.join().unwrap();
        if succeeds {
            assert_eq!(fs::read(result.unwrap().entry.path).unwrap(), b"book");
        } else {
            assert!(matches!(result, Err(CoreError::IncompleteTransfer)), "{index}: {result:?}");
            assert!(cache.resolve_cached_path(&store, "a", &href).unwrap().is_none());
        }
        assert_eq!(part_count(tmp.path()), 0);
    }

    // Completeness size hints:
    // - Matching strong ETag ties an unframed/no-Content-Length transfer to that exact version.
    // - A mismatched ETag (e.g. unframed truncated "v2" matching "v1" listing size) is rejected.
    // - An ETag-less hint (None) only applies when the response also carries no ETag.
    // - Bookshelf open without listing size or strong ETag (hint = None) rejects unframed responses.
    for (index, (headers, body, hint, succeeds)) in [
        ("Transfer-Encoding: chunked\r\n", "4\r\nbook\r\n0\r\n\r\n", Some((4u64, None)), true),
        ("Transfer-Encoding: chunked\r\nETag: \"v2\"\r\n", "4\r\nbook\r\n0\r\n\r\n", Some((4u64, None)), false),
        ("ETag: \"v1\"\r\nETag: \"v2\"\r\n", "book", Some((4u64, None)), false),
        ("Transfer-Encoding: chunked\r\nETag: \"v2\"\r\n", "4\r\nbook\r\n0\r\n\r\n", Some((4u64, Some("\"v2\""))), true),
        ("Transfer-Encoding: chunked\r\nETag: \"v2\"\r\n", "3\r\nboo\r\n0\r\n\r\n", Some((4u64, Some("\"v2\""))), false),
        ("ETag: \"v2\"\r\n", "book", Some((8u64, None)), false),
        ("ETag: \"v1\"\r\n", "book", Some((4u64, Some("\"v1\""))), true),
        ("ETag: \"v2\"\r\n", "book", Some((4u64, Some("\"v1\""))), false),
        ("", "book", Some((4u64, Some("\"v1\""))), false),
        ("", "book", None, false),
    ].into_iter().enumerate() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = WebDavClient::new(WebDavConfig {
            base_url: format!("http://{}/", listener.local_addr().unwrap()),
            book_root_href: String::new(), sync_href: "sync.json".into(),
            username: String::new(), secret: String::new(), preset: DavPreset::Custom,
        }).unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = std::io::BufReader::new(&mut stream);
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" { break; }
            }
            write!(stream, "HTTP/1.1 200 OK\r\nConnection: close\r\n{headers}\r\n{body}").unwrap();
        });
        let href = format!("hint-book-{index}.txt");
        let result = cache.ensure_cached_with_size_hint(&store, &client, "a", &href, None, None, None, hint, true, |_, _| {});
        server.join().unwrap();
        if succeeds {
            let cached = result.unwrap();
            assert_eq!(fs::read(&cached.entry.path).unwrap(), b"book");
        } else {
            assert!(matches!(result, Err(CoreError::IncompleteTransfer)), "hint {index}: {result:?}");
        }
    }
    // Ordinary download with expected_size but completeness_hint = None (e.g. live listing with weak ETag):
    // - Keeps size mismatch rejection on framed responses of a different size.
    // - Accepts framed responses matching expected_size.
    // - Rejects unframed responses even when received bytes match expected_size.
    for (index, (headers, body, expected_size, succeeds)) in [
        ("Content-Length: 4\r\n", "book", Some(4u64), true),
        ("Content-Length: 4\r\n", "book", Some(5u64), false),
        ("", "book", Some(4u64), false),
        ("ETag: W/\"v1\"\r\n", "book", Some(4u64), false),
    ].into_iter().enumerate() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = WebDavClient::new(WebDavConfig {
            base_url: format!("http://{}/", listener.local_addr().unwrap()),
            book_root_href: String::new(), sync_href: "sync.json".into(),
            username: String::new(), secret: String::new(), preset: DavPreset::Custom,
        }).unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = std::io::BufReader::new(&mut stream);
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" { break; }
            }
            write!(stream, "HTTP/1.1 200 OK\r\nConnection: close\r\n{headers}\r\n{body}").unwrap();
        });
        let href = format!("ordinary-weak-{index}.txt");
        let result = cache.ensure_cached_with_size_hint(&store, &client, "a", &href, None, None, expected_size, None, true, |_, _| {});
        server.join().unwrap();
        if succeeds {
            let cached = result.unwrap();
            assert_eq!(fs::read(&cached.entry.path).unwrap(), b"book");
        } else {
            assert!(matches!(result, Err(CoreError::IncompleteTransfer)), "ordinary-weak {index}: {result:?}");
        }
    }
}

#[test]
fn automatic_refresh_failure_marks_verified_fallback_stale() {
    let tmp = tempdir().unwrap();
    let server = DavServer::new();
    let client = client(&server);
    let store = ReaderStore::open(Path::new(":memory:"), None).unwrap();
    let cache = BookCache::new(tmp.path()).unwrap();
    server.state.lock().unwrap().files.insert("/dav/books/book.txt".into(), b"old".to_vec());
    cache.ensure_cached(&store, &client, "a", "book.txt", None, None, None, false, |_, _| {}).unwrap();
    let fallback = cache.ensure_cached(&store, &client, "a", "book.txt", Some("\"new\""),
        None, None, false, |_, _| {}).unwrap();
    assert_eq!(fallback.refresh_error.as_deref(), Some("preconditionFailed"));
    assert!(fallback.entry.stale);
    assert!(cache.resolve_cached_path(&store, "a", "book.txt").unwrap().unwrap().stale);
}

#[test]
fn slower_refresh_returns_the_winner_without_replacing_or_marking_it_stale() {
    let tmp = tempdir().unwrap();
    let server = DavServer::new();
    let client = client(&server);
    let path = tmp.path().join("race.db");
    let store = ReaderStore::open(&path, None).unwrap();
    let other = ReaderStore::open(&path, None).unwrap();
    let cache = BookCache::new(tmp.path()).unwrap();
    let old_hash = sha256_bytes(b"old");
    let new_hash = sha256_bytes(b"new book");
    let unrelated_hash = sha256_bytes(b"unrelated");
    for (etag, hash, size, weak_winner, compatible) in [
        (None, None, None, false, true),
        (None, Some(new_hash.as_str()), Some(8), false, true),
        (None, Some(old_hash.as_str()), None, false, false),
        (None, Some(unrelated_hash.as_str()), None, false, false),
        (None, None, Some(3), false, false),
        (None, None, Some(10), false, false),
        (Some("\"book&tag\""), None, None, true, false),
        (Some("\"wrong\""), None, None, false, false),
    ] {
        server.state.lock().unwrap().files.insert("/dav/books/book.txt".into(), b"old".to_vec());
        cache.ensure_cached(&store, &client, "a", "book.txt", None, None, None, true, |_, _| {}).unwrap();
        let mut winner = None;
        let result = cache.ensure_cached(&store, &client, "a", "book.txt", etag, hash, size, true, |_, _| {
            if winner.is_none() {
                {
                    let mut state = server.state.lock().unwrap();
                    state.weak = weak_winner;
                    state.files.insert("/dav/books/book.txt".into(), b"new book".to_vec());
                }
                winner = Some(cache.ensure_cached(&other, &client, "a", "book.txt", None,
                    None, None, true, |_, _| {}).unwrap().entry);
            }
        });
        server.state.lock().unwrap().weak = false;
        let winner = winner.unwrap();
        if compatible {
            let result = result.unwrap();
            assert_eq!(result.entry.path, winner.path);
            assert!(result.refresh_error.is_none());
        } else {
            assert!(matches!(result, Err(CoreError::PreconditionFailed)));
        }
        let committed = cache.resolve_cached_path(&store, "a", "book.txt").unwrap().unwrap();
        assert_eq!(committed.path, winner.path);
        assert_eq!(committed.etag, winner.etag);
        assert_eq!(fs::read(&committed.path).unwrap(), b"new book");
        assert!(!committed.stale);
    }
}

#[test]
fn collection_change_invalidates_books_and_blocks_in_flight_old_downloads() {
    use reader_core::webdav::WebDavClient;

    let tmp = tempdir().unwrap();
    let server = DavServer::new();
    let store = ReaderStore::open(Path::new(":memory:"), None).unwrap();
    let cache = BookCache::new(tmp.path()).unwrap();
    let base = format!("{}dav/", server.origin);
    store.save_dav_account(account(&base)).unwrap();
    let client = WebDavClient::new(store.dav_config("a").unwrap().unwrap()).unwrap();
    server.state.lock().unwrap().files.insert("/dav/books/book.txt".into(), b"old library".to_vec());
    cache.ensure_cached(&store, &client, "a", "book.txt", None, None, None, false, |_, _| {}).unwrap();
    let mut unrelated_change = account(&base);
    unrelated_change.sync_href = "another-sync.json".into();
    store.save_dav_account(unrelated_change).unwrap();
    assert!(cache.resolve_cached_path(&store, "a", "book.txt").unwrap().is_some());

    let result = cache.ensure_cached(&store, &client, "a", "book.txt", None, None, None, true, |_, _| {
        let mut new_collection = account(&base);
        new_collection.book_root_href = "new-library".into();
        store.save_dav_account(new_collection).unwrap();
    });
    assert!(matches!(result, Err(CoreError::PreconditionFailed)));
    assert!(cache.resolve_cached_path(&store, "a", "book.txt").unwrap().is_none());
    assert!(matches!(cache.ensure_cached(&store, &client, "a", "book.txt", None, None, None,
        false, |_, _| {}), Err(CoreError::PreconditionFailed)));
}

#[test]
fn custom_username_change_invalidates_cache_and_rejects_old_clients() {
    use reader_core::webdav::WebDavClient;

    let tmp = tempdir().unwrap();
    let server = DavServer::new();
    let path = tmp.path().join("reader.db");
    let store = ReaderStore::open(&path, None).unwrap();
    let other = ReaderStore::open(&path, None).unwrap();
    let cache = BookCache::new(tmp.path()).unwrap();
    let base = format!("{}dav/", server.origin);
    let mut alice = account(&base);
    alice.username = "alice".into();
    store.save_dav_account(alice).unwrap();
    let alice = WebDavClient::new(store.dav_config("a").unwrap().unwrap()).unwrap();
    let conn = rusqlite::Connection::open(&path).unwrap();
    let collection_generation = || -> i64 {
        conn.query_row("SELECT collection_generation FROM dav_accounts WHERE account_id='a'",
            [], |row| row.get(0)).unwrap()
    };
    let alice_generation = collection_generation();
    let href = "book.txt";
    let server_path = "/dav/books/book.txt";
    server.state.lock().unwrap().files.insert(server_path.into(), b"Alice's book".to_vec());
    cache.ensure_cached(&store, &alice, "a", href, None, None, None, false, |_, _| {}).unwrap();

    let mut bob_entry = None;
    let in_flight = cache.ensure_cached(&store, &alice, "a", href, None, None, None, true, |_, _| {
        if bob_entry.is_some() { return; }
        let mut bob = account(&base);
        bob.username = "bob".into();
        other.save_dav_account(bob).unwrap();
        assert_eq!(collection_generation(), alice_generation + 1);
        assert!(cache.resolve_cached_path(&other, "a", href).unwrap().is_none());
        assert!(matches!(cache.ensure_cached(&other, &alice, "a", href, None, None, None, false, |_, _| {}),
            Err(CoreError::PreconditionFailed)));

        server.state.lock().unwrap().files.insert(server_path.into(), b"Bob's book".to_vec());
        let bob = WebDavClient::new(other.dav_config("a").unwrap().unwrap()).unwrap();
        bob_entry = Some(cache.ensure_cached(&other, &bob, "a", href, None, None, None, false, |_, _| {})
            .unwrap().entry);
    });
    assert!(matches!(in_flight, Err(CoreError::PreconditionFailed)));
    let cached = cache.resolve_cached_path(&store, "a", href).unwrap().unwrap();
    assert_eq!(cached.path, bob_entry.unwrap().path);
    assert_eq!(fs::read(cached.path).unwrap(), b"Bob's book");
}

#[test]
fn directory_cache_metadata_defers_blob_hashing_until_open() {
    let tmp = tempdir().unwrap();
    let server = DavServer::new();
    server.state.lock().unwrap().files.insert("/dav/books/book.txt".into(), b"original".to_vec());
    let store = ReaderStore::open(&tmp.path().join("reader.db"), None).unwrap();
    let cache = BookCache::new(tmp.path()).unwrap();
    let cached = cache.ensure_cached(
        &store, &client(&server), "owner", "book.txt", None, None, None, false, |_, _| {},
    ).unwrap().entry;

    fs::write(&cached.path, b"modified").unwrap();
    let listing = cache.list_cached_metadata(&store, "owner").unwrap();
    assert_eq!(listing["book.txt"].sha256, cached.sha256);
    assert_eq!(listing["book.txt"].etag, cached.etag);
    assert_eq!(listing["book.txt"].size, cached.size);
    assert!(cache.list_cached_metadata(&store, "other").unwrap().is_empty());
    assert!(cache.resolve_cached_path(&store, "owner", "book.txt").unwrap().is_none());

    fs::remove_file(&cached.path).unwrap();
    assert!(cache.list_cached_metadata(&store, "owner").unwrap().is_empty());
}

#[test]
fn book_store_and_sync_webdav_configs_are_isolated_and_legacy_db_migrates() {
    use reader_core::webdav::WebDavClient;

    let tmp = tempdir().unwrap();
    let server = DavServer::new();
    let base = format!("{}dav/", server.origin);

    // 1. Fresh DB: books and sync accounts are strictly separated by purpose.
    let store = ReaderStore::open(&tmp.path().join("isolated.db"), None).unwrap();
    let cache = BookCache::new(tmp.path()).unwrap();
    let mut book_input = account(&base);
    book_input.account_id = "books-1".into();
    book_input.name = "Books Server".into();
    book_input.purpose = DavAccountPurpose::Books;
    book_input.sync_href = String::new();
    store.save_dav_account(book_input).unwrap();

    // Sync config must require a file path for sync_href.
    for bad_sync_href in ["", "/", "folder/"] {
        let bad = DavAccountInput {
            account_id: "sync-bad".into(),
            name: "Bad Sync".into(),
            purpose: DavAccountPurpose::Sync,
            preset: DavPreset::Custom,
            base_url: base.clone(),
            book_root_href: String::new(),
            sync_href: bad_sync_href.into(),
            username: "sync-user".into(),
            secret: "sync-pass".into(),
            clear_secret: false,
        };
        assert!(matches!(store.save_dav_account(bad), Err(CoreError::InvalidDavPath)));
    }

    let sync_input = DavAccountInput {
        account_id: "sync-1".into(),
        name: "Sync Server".into(),
        purpose: DavAccountPurpose::Sync,
        preset: DavPreset::Custom,
        base_url: base.clone(),
        book_root_href: "nonexistent-book-root".into(),
        sync_href: ".shuyu/progress-v1.json".into(),
        username: "sync-user".into(),
        secret: "sync-pass".into(),
        clear_secret: false,
    };
    let saved_sync = store.save_dav_account(sync_input).unwrap();
    assert_eq!(saved_sync.purpose, DavAccountPurpose::Sync);
    assert!(saved_sync.has_credential);

    // Purpose-filtered listing isolates book store vs sync accounts.
    let books = store.list_dav_accounts_by_purpose(Some(DavAccountPurpose::Books)).unwrap();
    let syncs = store.list_dav_accounts_by_purpose(Some(DavAccountPurpose::Sync)).unwrap();
    assert_eq!(books.len(), 1);
    assert_eq!(books[0].account_id, "books-1");
    assert_eq!(syncs.len(), 1);
    assert_eq!(syncs[0].account_id, "sync-1");

    // Mutating an account's purpose in place is rejected.
    let cross_overwrite = DavAccountInput {
        account_id: "books-1".into(),
        name: "Hijack".into(),
        purpose: DavAccountPurpose::Sync,
        preset: DavPreset::Custom,
        base_url: base.clone(),
        book_root_href: String::new(),
        sync_href: "progress.json".into(),
        username: "reader".into(),
        secret: String::new(),
        clear_secret: false,
    };
    assert!(matches!(store.save_dav_account(cross_overwrite), Err(CoreError::PreconditionFailed)));

    // Sync connection test probes collection root even when book_root_href does not exist.
    let sync_client = WebDavClient::new(store.dav_config("sync-1").unwrap().unwrap()).unwrap();
    assert_eq!(sync_client.test_sync_connection().unwrap().status, 207);

    // Updating sync account never invalidates cached books for the book store account.
    server.state.lock().unwrap().files.insert("/dav/books/novel.txt".into(), b"chapter 1".to_vec());
    let book_client = WebDavClient::new(store.dav_config("books-1").unwrap().unwrap()).unwrap();
    cache.ensure_cached(&store, &book_client, "books-1", "novel.txt", None, None, None, false, |_, _| {}).unwrap();
    store.save_dav_account(DavAccountInput {
        account_id: "sync-1".into(),
        name: "Sync Server Updated".into(),
        purpose: DavAccountPurpose::Sync,
        preset: DavPreset::Custom,
        base_url: base.clone(),
        book_root_href: String::new(),
        sync_href: "sync/v2.json".into(),
        username: "sync-user".into(),
        secret: String::new(),
        clear_secret: false,
    }).unwrap();
    assert!(cache.resolve_cached_path(&store, "books-1", "novel.txt").unwrap().is_some());
    assert_eq!(store.dav_config("sync-1").unwrap().unwrap().secret, "sync-pass");

    // 2. Legacy DB without `purpose` column migrates shared accounts into independent book + sync records.
    let legacy_path = tmp.path().join("legacy-shared.db");
    ReaderStore::open(&legacy_path, None).unwrap();
    let conn = rusqlite::Connection::open(&legacy_path).unwrap();
    let legacy_target = r#"["webdav","legacy-1","custom","https://dav.example/","lee","/.shuyu/progress-v1.json"]"#;
    conn.execute_batch(r#"
        DROP TABLE dav_accounts;
        CREATE TABLE dav_accounts (
            account_id TEXT PRIMARY KEY, name TEXT NOT NULL, preset TEXT NOT NULL,
            base_url TEXT NOT NULL, book_root_href TEXT NOT NULL, sync_href TEXT NOT NULL,
            username TEXT NOT NULL, secret TEXT NOT NULL, updated_at TEXT NOT NULL,
            collection_generation INTEGER NOT NULL DEFAULT 1
        );
        INSERT INTO dav_accounts(account_id,name,preset,base_url,book_root_href,sync_href,username,secret,updated_at)
          VALUES('legacy-1','My Cloud','custom','https://dav.example/','books/','/.shuyu/progress-v1.json','lee','legacy-secret','ts');
    "#).unwrap();
    conn.execute(
        "INSERT INTO sync_baselines(target_id,revision,snapshot_json,synced_at) VALUES(?1,'rev-1','{}','ts')",
        [legacy_target],
    ).unwrap();
    drop(conn);

    // Open twice to confirm idempotency.
    for _ in 0..2 {
        let migrated = ReaderStore::open(&legacy_path, None).unwrap();
        let migrated_books = migrated.list_dav_accounts_by_purpose(Some(DavAccountPurpose::Books)).unwrap();
        let migrated_syncs = migrated.list_dav_accounts_by_purpose(Some(DavAccountPurpose::Sync)).unwrap();
        assert_eq!(migrated_books.len(), 1);
        assert_eq!(migrated_books[0].account_id, "legacy-1");
        assert_eq!(migrated_books[0].book_root_href, "books/");
        assert_eq!(migrated_books[0].sync_href, "");
        assert!(migrated_books[0].has_credential);
        assert_eq!(migrated.dav_config("legacy-1").unwrap().unwrap().secret, "legacy-secret");

        assert_eq!(migrated_syncs.len(), 1);
        assert_eq!(migrated_syncs[0].account_id, "legacy-1::sync");
        assert_eq!(migrated_syncs[0].book_root_href, "");
        assert_eq!(migrated_syncs[0].sync_href, "/.shuyu/progress-v1.json");
        assert!(migrated_syncs[0].has_credential);
        assert_eq!(migrated.dav_config("legacy-1::sync").unwrap().unwrap().secret, "legacy-secret");
    }

    let verify_conn = rusqlite::Connection::open(&legacy_path).unwrap();
    let rewritten_target: String = verify_conn
        .query_row("SELECT target_id FROM sync_baselines", [], |row| row.get(0))
        .unwrap();
    assert_eq!(
        rewritten_target,
        r#"["webdav","legacy-1::sync","custom","https://dav.example/","lee","/.shuyu/progress-v1.json"]"#
    );
}

#[test]
fn cover_writes_reject_traversal_and_clean_up_losing_recovery_files() {
    let tmp = tempdir().unwrap();
    let db_path = tmp.path().join("reader.db");
    let mut store = ReaderStore::open(&db_path, None).unwrap();

    // Simulate a synced work whose work_id contains path traversal components.
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    conn.execute(
        "INSERT INTO works(work_id,title,author,status,created_at,updated_at) VALUES('../escape','Sync Book','','unread','ts','ts')",
        [],
    ).unwrap();
    conn.execute(
        "INSERT INTO editions(edition_id,work_id,label,created_at) VALUES('ed-1','../escape','原版','ts')",
        [],
    ).unwrap();
    conn.execute(
        "INSERT INTO sources(source_id,edition_id,work_id,provider_id,identity_key,title,author,url,direction_pref,created_at,updated_at,content_missing,metadata_placeholder)
         VALUES('src-1','ed-1','../escape','local-epub','','Sync Book','','','auto','ts','ts',1,1)",
        [],
    ).unwrap();
    drop(conn);

    let png_a = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
    let png_b = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

    let initial_snapshot = store.get_source("src-1").unwrap().unwrap();
    let make_inspection = |hash: &str, cover: &str| reader_core::LocalFileInspection {
        format: reader_core::LocalFormat::Epub,
        provider_id: "local-epub".into(),
        file_path: "/tmp/book.epub".into(),
        file_name: "book.epub".into(),
        file_hash: hash.into(),
        file_size: 100,
        title: Some("Enriched Title".into()),
        author: Some("Author".into()),
        language: None,
        series_name: None,
        volume_number: None,
        cover_data_url: Some(cover.into()),
        edition_label: None,
        identity_key: None,
        identifier_quality: reader_core::IdentifierQuality::Isbn,
        raw_identifiers: Vec::new(),
        detected_direction: None,
        metadata_incomplete: false,
        encoding: None,
        page_count: None,
        chapter_count: None,
        total_chars: None,
    };

    // Winning materialization writes cover strictly inside data_dir/covers/ (never ../escape.png).
    let winner = store.materialize_dav_source_with_enrichment(
        "src-1",
        &make_inspection("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", png_a),
        None,
        Some(&initial_snapshot),
        true,
    ).unwrap();
    assert!(winner.is_some());
    assert!(!tmp.path().join("escape.png").exists());
    let covers_dir = tmp.path().join("covers");
    let files_after_win: Vec<_> = std::fs::read_dir(&covers_dir).unwrap().map(|e| e.unwrap().path()).collect();
    assert_eq!(files_after_win.len(), 1);
    let winner_bytes = std::fs::read(&files_after_win[0]).unwrap();

    // A failing recovery that runs AFTER write_cover creates its candidate (e.g. uncached DAV binding
    // precondition failure inside the immediate transaction) must NOT overwrite the winning cover
    // and must remove its own candidate cover file via TempCover drop guard.
    let current_snapshot = store.get_source("src-1").unwrap().unwrap();
    let failed_after_cover = store.materialize_dav_source_with_enrichment(
        "src-1",
        &make_inspection("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb", png_b),
        Some(("missing-account", "novels/missing.epub")),
        Some(&current_snapshot),
        true,
    );
    assert!(matches!(failed_after_cover, Err(CoreError::PreconditionFailed)));
    let files_after_fail: Vec<_> = std::fs::read_dir(&covers_dir).unwrap().map(|e| e.unwrap().path()).collect();
    assert_eq!(files_after_fail.len(), 1);
    assert_eq!(std::fs::read(&files_after_fail[0]).unwrap(), winner_bytes);

    // Replacing a work's cover via save_work_cover writes a new unique file and deletes the superseded cover.
    store.save_work_cover("../escape", png_b).unwrap();
    let files_after_replace: Vec<_> = std::fs::read_dir(&covers_dir).unwrap().map(|e| e.unwrap().path()).collect();
    assert_eq!(files_after_replace.len(), 1);
    assert_ne!(files_after_replace[0], files_after_win[0]);
    assert_ne!(std::fs::read(&files_after_replace[0]).unwrap(), winner_bytes);
}

#[test]
fn placeholder_etag_and_lazy_materialization_deduplicate_identical_hash() {
    let tmp = tempdir().unwrap();
    let db_path = tmp.path().join("reader.db");
    let mut store = ReaderStore::open(&db_path, None).unwrap();
    store.save_dav_account(account("https://books.example.test/dav/")).unwrap();
    let (_, _, generation) = store.dav_config_with_purpose_and_generation("a").unwrap().unwrap();

    // Strong ETag is persisted on placeholder; weak ETag is ignored.
    assert!(store.import_dav_metadata_record("a", "novels/a.epub", "a.epub", Some(100), None, Some(generation), Some("\"etag-a\"")).unwrap());
    assert!(store.import_dav_metadata_record("a", "novels/b.epub", "b.epub", Some(100), None, Some(generation), Some("W/\"weak\"")).unwrap());
    assert!(store.import_dav_metadata_record("a", "novels/c.epub", "c.epub", Some(100), None, Some(generation), None).unwrap());
    let all_sources: Vec<_> = store.list_works().unwrap().into_iter()
        .flat_map(|w| w.editions).flat_map(|e| e.sources).collect();
    let src_a = all_sources.iter().find(|s| s.dav_href.as_deref() == Some("novels/a.epub")).unwrap().clone();
    let src_b = all_sources.iter().find(|s| s.dav_href.as_deref() == Some("novels/b.epub")).unwrap().clone();
    let src_c = all_sources.iter().find(|s| s.dav_href.as_deref() == Some("novels/c.epub")).unwrap().clone();
    assert_eq!(src_a.dav_etag.as_deref(), Some("\"etag-a\""));
    assert_eq!(src_b.dav_etag, None);

    let png = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
    let same_inspection = reader_core::LocalFileInspection {
        format: reader_core::LocalFormat::Epub,
        provider_id: "local-epub".into(),
        file_path: "/tmp/same.epub".into(),
        file_name: "same.epub".into(),
        file_hash: "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc".into(),
        file_size: 100,
        title: Some("Identical Book".into()),
        author: Some("Author".into()),
        language: None,
        series_name: None,
        volume_number: None,
        cover_data_url: Some(png.into()),
        edition_label: None,
        identity_key: None,
        identifier_quality: reader_core::IdentifierQuality::Isbn,
        raw_identifiers: Vec::new(),
        detected_direction: None,
        metadata_incomplete: false,
        encoding: None,
        page_count: None,
        chapter_count: None,
        total_chars: None,
    };

    // Materializing placeholder A clears its dav_etag and keeps 1 cover.
    let mat_a = store.materialize_dav_source_with_enrichment(
        &src_a.source_id, &same_inspection, None, Some(&src_a), true,
    ).unwrap().unwrap();
    assert_eq!(mat_a.source_id, src_a.source_id);
    assert_eq!(mat_a.dav_etag, None);
    use reader_core::types::ShelfTagScope::Volume;
    store.set_shelf_tags(&src_a.work_id, Volume, &["A".into()]).unwrap();
    store.set_shelf_tags(&src_b.work_id, Volume, &["A".into(), "B".into()]).unwrap();

    // Materializing placeholder B with the identical file_hash deduplicates into A,
    // removes B's redundant work/edition/source (including any existing managed cover on B's work),
    // records all 3 tombstones, preserves B's href as an alias so rescanning skips both, and leaves no orphan cover.
    // Saving an identical cover onto B deduplicates to the same content-addressed file;
    // replacing B with a distinct cover creates a second file that is cleaned up when B deduplicates into A.
    store.save_work_cover(&src_b.work_id, png).unwrap();
    assert_eq!(std::fs::read_dir(tmp.path().join("covers")).unwrap().count(), 1);
    let png_b = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
    store.save_work_cover(&src_b.work_id, png_b).unwrap();
    assert_eq!(std::fs::read_dir(tmp.path().join("covers")).unwrap().count(), 2);
    let mat_b = store.materialize_dav_source_with_enrichment(
        &src_b.source_id, &same_inspection, None, Some(&src_b), true,
    ).unwrap().unwrap();
    assert_eq!(mat_b.source_id, src_a.source_id);
    assert_eq!(store.get_work(&src_a.work_id).unwrap().unwrap().volume_tags, ["A", "B"]);
    assert!(mat_b.dav_aliases.iter().any(|alias| alias.account_id == "a" && alias.href == "novels/b.epub"));
    assert!(!store.import_dav_metadata_record("a", "novels/a.epub", "a.epub", Some(100), None, Some(generation), None).unwrap());
    assert!(!store.import_dav_metadata_record("a", "novels/b.epub", "b.epub", Some(100), None, Some(generation), None).unwrap());

    // Explicit DAV binding during placeholder deduplication verifies book_cache still matches
    // the inspected hash before recording an alias and deleting the placeholder.
    assert!(store.import_dav_metadata_record("a", "novels/b-stale.epub", "b-stale.epub", Some(100), None, Some(generation), None).unwrap());
    let src_b_stale = store.list_works().unwrap().into_iter()
        .flat_map(|w| w.editions).flat_map(|e| e.sources)
        .find(|s| s.dav_href.as_deref() == Some("novels/b-stale.epub")).unwrap();
    assert!(matches!(
        store.materialize_dav_source_with_enrichment(
            &src_b_stale.source_id,
            &same_inspection,
            Some(("a", "novels/b-stale.epub")),
            Some(&src_b_stale),
            true,
        ),
        Err(CoreError::PreconditionFailed)
    ));
    assert!(store.get_source(&src_b_stale.source_id).unwrap().is_some());
    let cover_files: Vec<_> = std::fs::read_dir(tmp.path().join("covers")).unwrap().collect();
    assert_eq!(cover_files.len(), 1);
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    for (kind, id) in [("source", &src_b.source_id), ("edition", &src_b.edition_id), ("work", &src_b.work_id)] {
        let has_tombstone: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM deleted_entities WHERE entity_kind=?1 AND entity_id=?2)",
            rusqlite::params![kind, id], |row| row.get(0),
        ).unwrap();
        assert!(has_tombstone, "missing {kind} tombstone");
    }

    // A placeholder with a saved reading position skips deduplication on hash collision and
    // materializes in place so its source ID and reading progress survive recovery.
    conn.execute(
        "INSERT INTO source_positions(source_id,precision,direction,spread_mode,updated_at) VALUES(?1,'chapter-only','auto','unknown','ts')",
        [&src_c.source_id],
    ).unwrap();
    let src_c_with_pos = store.get_source(&src_c.source_id).unwrap().unwrap();
    let materialized_in_place = store.materialize_dav_source_with_enrichment(
        &src_c.source_id, &same_inspection, None, Some(&src_c_with_pos), true,
    ).unwrap().unwrap();
    assert_eq!(materialized_in_place.source_id, src_c.source_id);
    assert!(!materialized_in_place.content_missing);
    assert!(!materialized_in_place.metadata_placeholder);
    assert!(materialized_in_place.position.is_some());
    assert_eq!(std::fs::read_dir(tmp.path().join("covers")).unwrap().count(), 1);
    assert_eq!(
        store.get_work(&src_c.work_id).unwrap().unwrap().cover_data_url.as_deref(),
        Some(png)
    );

    // Deduplicating into a synced source that has content_missing=1 materializes that surviving source
    // inside the same transaction so opening it does not prompt for recovery again.
    conn.execute(
        "INSERT INTO works(work_id,title,author,status,created_at,updated_at) VALUES('w-synced','Synced','','reading','ts','ts')",
        [],
    ).unwrap();
    conn.execute(
        "INSERT INTO editions(edition_id,work_id,label,created_at) VALUES('ed-synced','w-synced','原版','ts')",
        [],
    ).unwrap();
    let missing_hash = "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd";
    conn.execute(
        "INSERT INTO sources(source_id,edition_id,work_id,provider_id,identity_key,title,author,url,direction_pref,created_at,updated_at,file_hash,content_missing,metadata_placeholder)
         VALUES('src-synced-missing','ed-synced','w-synced','local-epub','isbn:synced','Synced','','','auto','ts','ts',?1,1,0)",
        [missing_hash],
    ).unwrap();
    drop(conn);
    assert!(store.import_dav_metadata_record("a", "novels/d.epub", "d.epub", Some(100), None, Some(generation), None).unwrap());
    let src_d = store.list_works().unwrap().into_iter()
        .flat_map(|w| w.editions).flat_map(|e| e.sources)
        .find(|s| s.dav_href.as_deref() == Some("novels/d.epub")).unwrap();
    let mut synced_inspection = same_inspection;
    synced_inspection.file_hash = missing_hash.into();
    synced_inspection.file_path = "/tmp/synced-verified.epub".into();
    let surviving = store.materialize_dav_source_with_enrichment(
        &src_d.source_id, &synced_inspection, None, Some(&src_d), true,
    ).unwrap().unwrap();
    assert_eq!(surviving.source_id, "src-synced-missing");
    assert!(!surviving.content_missing);
    assert_eq!(surviving.url, "/tmp/synced-verified.epub");
    assert!(store.get_source(&src_d.source_id).unwrap().is_none());

    // Deduplicating into a local source whose content_missing=0 but whose local file was moved/deleted
    // updates the survivor to the verified candidate path rather than pointing at the dead path.
    let moved_hash = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";
    let moved_path = tmp.path().join("moved-away.epub");
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    conn.execute(
        "INSERT INTO works(work_id,title,author,status,created_at,updated_at) VALUES('w-moved','Moved','','reading','ts','ts')",
        [],
    ).unwrap();
    conn.execute(
        "INSERT INTO editions(edition_id,work_id,label,created_at) VALUES('ed-moved','w-moved','原版','ts')",
        [],
    ).unwrap();
    conn.execute(
        "INSERT INTO sources(source_id,edition_id,work_id,provider_id,identity_key,title,author,url,direction_pref,created_at,updated_at,file_hash,content_missing,metadata_placeholder)
         VALUES('src-local-moved','ed-moved','w-moved','local-epub','isbn:moved','Moved','',?1,'auto','ts','ts',?2,0,0)",
        rusqlite::params![moved_path.to_string_lossy().into_owned(), moved_hash],
    ).unwrap();
    drop(conn);
    assert!(store.import_dav_metadata_record("a", "novels/e.epub", "e.epub", Some(100), None, Some(generation), None).unwrap());
    let src_e = store.list_works().unwrap().into_iter()
        .flat_map(|w| w.editions).flat_map(|e| e.sources)
        .find(|s| s.dav_href.as_deref() == Some("novels/e.epub")).unwrap();
    synced_inspection.file_hash = moved_hash.into();
    synced_inspection.file_path = "/tmp/verified-cache-copy.epub".into();
    let healed = store.materialize_dav_source_with_enrichment(
        &src_e.source_id, &synced_inspection, None, Some(&src_e), true,
    ).unwrap().unwrap();
    assert_eq!(healed.source_id, "src-local-moved");
    assert!(!healed.content_missing);
    assert_eq!(healed.url, "/tmp/verified-cache-copy.epub");
    assert!(store.get_source(&src_e.source_id).unwrap().is_none());

    // Deduplicating a WebDAV placeholder against a healthy unbound local copy transfers the DAV
    // binding onto the survivor while preserving its readable local path.
    let healthy_path = tmp.path().join("healthy-local.epub");
    std::fs::write(&healthy_path, b"healthy-bytes").unwrap();
    let healthy_hash = sha256_bytes(b"healthy-bytes");
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    conn.execute(
        "INSERT INTO works(work_id,title,author,status,created_at,updated_at) VALUES('w-healthy','Healthy','','reading','ts','ts')",
        [],
    ).unwrap();
    conn.execute(
        "INSERT INTO editions(edition_id,work_id,label,created_at) VALUES('ed-healthy','w-healthy','原版','ts')",
        [],
    ).unwrap();
    conn.execute(
        "INSERT INTO sources(source_id,edition_id,work_id,provider_id,identity_key,title,author,url,direction_pref,created_at,updated_at,file_hash,content_missing,metadata_placeholder)
         VALUES('src-healthy','ed-healthy','w-healthy','local-epub','isbn:healthy','Healthy','',?1,'auto','ts','ts',?2,0,0)",
        rusqlite::params![healthy_path.to_string_lossy().into_owned(), healthy_hash],
    ).unwrap();
    conn.execute(
        "INSERT INTO book_cache(account_id,href,etag,sha256,size,relative_path,cached_at,last_verified_at,stale,generation)
         VALUES('a','novels/f.epub','\"etag-f\"',?1,13,'f.epub','ts','ts',0,1)",
        [&healthy_hash],
    ).unwrap();
    drop(conn);
    assert!(store.import_dav_metadata_record("a", "novels/f.epub", "f.epub", Some(13), None, Some(generation), None).unwrap());
    let src_f = store.list_works().unwrap().into_iter()
        .flat_map(|w| w.editions).flat_map(|e| e.sources)
        .find(|s| s.dav_href.as_deref() == Some("novels/f.epub")).unwrap();
    synced_inspection.file_hash = healthy_hash;
    synced_inspection.file_size = 13;
    synced_inspection.file_path = "/tmp/cached-f.epub".into();
    let bound_survivor = store.materialize_dav_source_with_enrichment(
        &src_f.source_id, &synced_inspection, Some(("a", "novels/f.epub")), Some(&src_f), true,
    ).unwrap().unwrap();
    assert_eq!(bound_survivor.source_id, "src-healthy");
    assert_eq!(bound_survivor.url, healthy_path.to_string_lossy());
    assert_eq!(bound_survivor.dav_account_id.as_deref(), Some("a"));
    assert_eq!(bound_survivor.dav_href.as_deref(), Some("novels/f.epub"));
    assert!(store.get_source(&src_f.source_id).unwrap().is_none());

    // Confirmed local relink (binding = None) of a bound placeholder against an unbound healthy
    // survivor also transfers the placeholder's stored DAV binding and prevents duplicate reimport.
    let relink_path = tmp.path().join("healthy-relink.epub");
    std::fs::write(&relink_path, b"relink-bytes").unwrap();
    let relink_hash = sha256_bytes(b"relink-bytes");
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    conn.execute(
        "INSERT INTO works(work_id,title,author,status,created_at,updated_at) VALUES('w-relink','Relink','','reading','ts','ts')",
        [],
    ).unwrap();
    conn.execute(
        "INSERT INTO editions(edition_id,work_id,label,created_at) VALUES('ed-relink','w-relink','原版','ts')",
        [],
    ).unwrap();
    conn.execute(
        "INSERT INTO sources(source_id,edition_id,work_id,provider_id,identity_key,title,author,url,direction_pref,created_at,updated_at,file_hash,content_missing,metadata_placeholder)
         VALUES('src-relink-healthy','ed-relink','w-relink','local-epub','isbn:relink','Relink','',?1,'auto','ts','ts',?2,0,0)",
        rusqlite::params![relink_path.to_string_lossy().into_owned(), relink_hash],
    ).unwrap();
    drop(conn);
    assert!(store.import_dav_metadata_record("a", "novels/g.epub", "g.epub", Some(12), None, Some(generation), None).unwrap());
    let src_g = store.list_works().unwrap().into_iter()
        .flat_map(|w| w.editions).flat_map(|e| e.sources)
        .find(|s| s.dav_href.as_deref() == Some("novels/g.epub")).unwrap();
    synced_inspection.file_hash = relink_hash;
    synced_inspection.file_size = 12;
    synced_inspection.file_path = relink_path.to_string_lossy().into_owned();
    let relinked_survivor = store.materialize_dav_source_with_enrichment(
        &src_g.source_id, &synced_inspection, None, Some(&src_g), true,
    ).unwrap().unwrap();
    assert_eq!(relinked_survivor.source_id, "src-relink-healthy");
    assert_eq!(relinked_survivor.url, relink_path.to_string_lossy());
    assert_eq!(relinked_survivor.dav_account_id.as_deref(), Some("a"));
    assert_eq!(relinked_survivor.dav_href.as_deref(), Some("novels/g.epub"));
    assert!(!store.import_dav_metadata_record("a", "novels/g.epub", "g.epub", Some(12), None, Some(generation), None).unwrap());

    // A second WebDAV account with the same file hash materializes its placeholder in place
    // so both accounts retain their bindings and rescanning the second account skips it cleanly.
    let mut acct_b = account("https://books-b.example.test/dav/");
    acct_b.account_id = "b".into();
    store.save_dav_account(acct_b).unwrap();
    let (_, _, gen_b) = store.dav_config_with_purpose_and_generation("b").unwrap().unwrap();
    assert!(store.import_dav_metadata_record("b", "novels/g.epub", "g.epub", Some(12), None, Some(gen_b), None).unwrap());
    let src_g_b = store.list_works().unwrap().into_iter()
        .flat_map(|w| w.editions).flat_map(|e| e.sources)
        .find(|s| s.dav_account_id.as_deref() == Some("b") && s.dav_href.as_deref() == Some("novels/g.epub")).unwrap();
    let materialized_b = store.materialize_dav_source_with_enrichment(
        &src_g_b.source_id, &synced_inspection, None, Some(&src_g_b), true,
    ).unwrap().unwrap();
    assert_eq!(materialized_b.source_id, src_g_b.source_id);
    assert_eq!(materialized_b.dav_account_id.as_deref(), Some("b"));
    assert_eq!(materialized_b.dav_href.as_deref(), Some("novels/g.epub"));
    assert!(!store.import_dav_metadata_record("b", "novels/g.epub", "g.epub", Some(12), None, Some(gen_b), None).unwrap());

    // Reading a surviving source through one of its known aliases preserves its original primary
    // DAV binding so both the original href and the alias remain skipped on rescan.
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    conn.execute(
        "INSERT INTO book_cache(account_id,href,etag,sha256,size,relative_path,cached_at,last_verified_at,stale,generation)
         VALUES('a','novels/b.epub','\"etag-b\"',?1,100,'b.epub','ts','ts',0,1)",
        ["cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc"],
    ).unwrap();
    drop(conn);
    let mut alias_read_inspection = synced_inspection.clone();
    alias_read_inspection.file_hash = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc".into();
    alias_read_inspection.file_size = 100;
    alias_read_inspection.file_path = "/tmp/same-alias-read.epub".into();
    let src_a_before_alias_read = store.get_source(&src_a.source_id).unwrap().unwrap();
    let src_a_after_alias_read = store.materialize_dav_source_with_enrichment(
        &src_a.source_id,
        &alias_read_inspection,
        Some(("a", "novels/b.epub")),
        Some(&src_a_before_alias_read),
        false,
    ).unwrap().unwrap();
    assert_eq!(src_a_after_alias_read.dav_href.as_deref(), Some("novels/a.epub"));
    assert!(src_a_after_alias_read.dav_aliases.iter().any(|alias| alias.account_id == "a" && alias.href == "novels/b.epub"));
    assert!(!store.import_dav_metadata_record("a", "novels/a.epub", "a.epub", Some(100), None, Some(generation), None).unwrap());
    assert!(!store.import_dav_metadata_record("a", "novels/b.epub", "b.epub", Some(100), None, Some(generation), None).unwrap());

    // Sync reconciliation adopting a remote canonical source ID retargets local dav_source_aliases
    // before deleting the old local source so rescanning the aliased href still skips it.
    let sync_dir = tmp.path().join("sync-alias-reconcile");
    let mut store_remote = ReaderStore::open(&tmp.path().join("remote-reconcile.db"), None).unwrap();
    store_remote.upsert_source_and_position(reader_core::UpsertSourceInput {
        source_id: None, target_work_id: None, relation: None,
        provider_id: "local-epub".into(), identity_key: "isbn:reconcile-alias".into(),
        title: "Reconcile Book".into(), author: "Author".into(), url: "/remote/book.epub".into(),
        language: None, series_name: None, volume_number: None, cover_data_url: None,
        file_hash: Some("ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff".into()),
        file_size: Some(100), edition_label: None, detected_direction: None,
        direction_pref: Some(reader_core::ReadingDirection::VerticalRl), page_turn_direction: None, position: None,
    }).unwrap();
    let remote_adapter = reader_core::sync::DirectorySyncAdapter::new("dir-reconcile", sync_dir.clone());
    reader_core::sync::sync_with_adapter(&store_remote, &remote_adapter, "dev-remote").unwrap();

    let mut store_local = ReaderStore::open(&tmp.path().join("local-reconcile.db"), None).unwrap();
    store_local.save_dav_account(account("https://books.example.test/dav/")).unwrap();
    let (_, _, local_gen) = store_local.dav_config_with_purpose_and_generation("a").unwrap().unwrap();
    let local_works = store_local.upsert_source_and_position(reader_core::UpsertSourceInput {
        source_id: None, target_work_id: None, relation: None,
        provider_id: "local-epub".into(), identity_key: "isbn:reconcile-alias".into(),
        title: "Reconcile Book".into(), author: "Author".into(), url: "/local/book.epub".into(),
        language: None, series_name: None, volume_number: None, cover_data_url: None,
        file_hash: Some("ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff".into()),
        file_size: Some(100), edition_label: None, detected_direction: None,
        direction_pref: Some(reader_core::ReadingDirection::VerticalRl), page_turn_direction: None, position: None,
    }).unwrap();
    let local_src_id = local_works[0].editions[0].sources[0].source_id.clone();
    store_local.bind_dav_source(&local_src_id, "a", "novels/primary.epub").unwrap();
    let local_conn = rusqlite::Connection::open(&tmp.path().join("local-reconcile.db")).unwrap();
    local_conn.execute(
        "INSERT INTO dav_source_aliases(account_id,href,source_id) VALUES('a','novels/alias.epub',?1)",
        [&local_src_id],
    ).unwrap();
    drop(local_conn);

    let local_adapter = reader_core::sync::DirectorySyncAdapter::new("dir-reconcile", sync_dir);
    reader_core::sync::sync_with_adapter(&store_local, &local_adapter, "dev-local").unwrap();
    let reconciled_src = store_local.list_works().unwrap().remove(0).editions.remove(0).sources.remove(0);
    assert_ne!(reconciled_src.source_id, local_src_id);
    assert!(reconciled_src.dav_aliases.iter().any(|alias| alias.account_id == "a" && alias.href == "novels/alias.epub"));
    assert!(!store_local.import_dav_metadata_record("a", "novels/alias.epub", "alias.epub", Some(100), None, Some(local_gen), None).unwrap());

    // Cached batch import colliding with a synced content-missing source heals its local path
    // and content_missing flag in the same transaction while preserving its reading position.
    let cached_file = tmp.path().join("cached-synced-book.txt");
    let cached_bytes = "第一章 燈塔後的站牌\n正文內容。".as_bytes();
    fs::write(&cached_file, cached_bytes).unwrap();
    let cached_hash = sha256_bytes(cached_bytes);
    let synced_works = store_local.upsert_source_and_position(reader_core::UpsertSourceInput {
        source_id: None, target_work_id: None, relation: None,
        provider_id: "local-txt".into(), identity_key: "txt:synced-missing".into(),
        title: "燈塔後的站牌".into(), author: "作者".into(), url: "/other-device/book.txt".into(),
        language: None, series_name: None, volume_number: None, cover_data_url: None,
        file_hash: Some(cached_hash.clone()), file_size: Some(cached_bytes.len() as u64),
        edition_label: None, detected_direction: None,
        direction_pref: Some(reader_core::ReadingDirection::VerticalRl),
        page_turn_direction: None,
        position: Some(reader_core::SourcePosition {
            chapter_id: Some("ch-1".into()),
            chapter_title: Some("第一章".into()),
            url: None,
            paragraph_index: Some(12),
            char_offset: Some(3),
            first_line_snippet: None,
            kindle_location: None,
            epub_cfi: None,
            page_number: None,
            page_ratio: Some(0.5),
            content_hash: None,
            precision: reader_core::PositionPrecision::TxtOffset,
            direction: reader_core::ReadingDirection::VerticalRl,
            spread_mode: reader_core::SpreadMode::Single,
            updated_at: "2026-01-01T00:00:00Z".into(),
        }),
    }).unwrap();
    let synced_missing_src_id = synced_works.iter()
        .flat_map(|w| w.editions.iter())
        .flat_map(|e| e.sources.iter())
        .find(|s| s.identity_key == "txt:synced-missing")
        .unwrap()
        .source_id
        .clone();
    let heal_conn = rusqlite::Connection::open(&tmp.path().join("local-reconcile.db")).unwrap();
    heal_conn.execute(
        "UPDATE sources SET content_missing=1, url='' WHERE source_id=?1",
        [&synced_missing_src_id],
    ).unwrap();
    heal_conn.execute(
        "INSERT INTO book_cache(account_id,href,etag,sha256,size,relative_path,cached_at,last_verified_at,stale,generation)
         VALUES('a','novels/synced-heal.txt','\"etag-heal\"',?1,?2,'synced-heal.txt','ts','ts',0,1)",
        rusqlite::params![cached_hash, cached_bytes.len() as i64],
    ).unwrap();
    drop(heal_conn);

    let inserted = store_local.import_dav_metadata_record(
        "a",
        "novels/synced-heal.txt",
        "synced-heal.txt",
        Some(cached_bytes.len() as u64),
        Some((cached_file.to_str().unwrap(), cached_hash.as_str())),
        Some(local_gen),
        Some("\"etag-heal\""),
    ).unwrap();
    assert!(!inserted, "hash collision with existing synced source should skip creating a duplicate work");
    let healed = store_local.get_source(&synced_missing_src_id).unwrap().unwrap();
    assert!(!healed.content_missing, "healed source should no longer be marked content_missing");
    assert_eq!(healed.url, cached_file.to_str().unwrap());
    assert_eq!(healed.dav_account_id.as_deref(), Some("a"));
    assert_eq!(healed.dav_href.as_deref(), Some("novels/synced-heal.txt"));
    assert_eq!(healed.position.as_ref().and_then(|p| p.chapter_id.as_deref()), Some("ch-1"));
    assert_eq!(healed.position.as_ref().and_then(|p| p.paragraph_index), Some(12));
    assert!(!store_local.import_dav_metadata_record("a", "novels/synced-heal.txt", "synced-heal.txt", Some(cached_bytes.len() as u64), None, Some(local_gen), None).unwrap());
}

#[test]
fn cover_protocol_validator_and_prefix_serving_enforce_strict_filenames_and_legacy_fallback() {
    let valid_sha = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    assert_eq!(
        reader_core::parse_cover_filename(&format!("{valid_sha}.jpg")),
        Some((valid_sha, "jpg", "image/jpeg")),
    );
    assert_eq!(
        reader_core::parse_cover_filename(&format!("{valid_sha}.webp")),
        Some((valid_sha, "webp", "image/webp")),
    );
    for invalid in [
        "",
        "../secret.jpg",
        &format!("nested/{valid_sha}.jpg"),
        &format!("{valid_sha}.svg"),
        &format!("{valid_sha}.jpg.png"),
        &format!("{}.jpg", "A".repeat(64)),
        "short.jpg",
    ] {
        assert_eq!(reader_core::parse_cover_filename(invalid), None, "should reject {invalid}");
    }

    let tmp = tempdir().unwrap();
    let db_path = tmp.path().join("covers.db");
    let mut store = ReaderStore::open(&db_path, None).unwrap();
    store.set_cover_url_prefix("http://cover.localhost");
    let png = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

    // Content-addressed cover serves cover_url with cover_data_url omitted (zero base64 IPC).
    let works = store.upsert_source_and_position(reader_core::UpsertSourceInput {
        source_id: Some("s-new".into()), target_work_id: None, relation: None,
        provider_id: "local-epub".into(), identity_key: "isbn:9789864770014".into(),
        title: "Cached Book".into(), author: "Author".into(), url: "/tmp/cached.epub".into(),
        language: None, series_name: None, volume_number: None, cover_data_url: Some(png.into()),
        file_hash: Some("e".repeat(64)), file_size: Some(12), edition_label: None,
        detected_direction: None, direction_pref: None, page_turn_direction: None, position: None,
    }).unwrap();
    let w = &works[0];
    let sha = w.cover_sha256.as_deref().unwrap();
    assert_eq!(w.cover_url.as_deref(), Some(format!("http://cover.localhost/{sha}.png").as_str()));
    assert_eq!(w.cover_data_url, None);

    // Legacy v0.4.0 row (cover_path without cover_sha256) gracefully falls back to cover_data_url.
    let legacy_path = tmp.path().join("covers").join("legacy-cover.png");
    let legacy_bytes = b"\x89PNG\r\n\x1a\nlegacy";
    fs::write(&legacy_path, legacy_bytes).unwrap();
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    conn.execute(
        "INSERT INTO works(work_id,title,author,status,cover_path,created_at,updated_at)
         VALUES('w-legacy','Legacy','','unread',?1,'ts','ts')",
        [legacy_path.to_string_lossy().into_owned()],
    ).unwrap();
    drop(conn);
    let legacy = store.get_work("w-legacy").unwrap().unwrap();
    assert_eq!(legacy.cover_url, None);
    assert!(legacy.cover_data_url.as_deref().is_some_and(|v| v.starts_with("data:image/png;base64,")));
}

#[test]
fn book_cache_max_bytes_setting_round_trip() {
    let store = ReaderStore::open(Path::new(":memory:"), None).unwrap();
    assert_eq!(store.book_cache_max_bytes().unwrap(), None);
    assert_eq!(store.set_book_cache_max_bytes(Some(0)).unwrap(), None);
    assert_eq!(store.book_cache_max_bytes().unwrap(), None);

    let cap = 512 * 1024 * 1024u64;
    assert_eq!(store.set_book_cache_max_bytes(Some(cap)).unwrap(), Some(cap));
    assert_eq!(store.book_cache_max_bytes().unwrap(), Some(cap));

    assert_eq!(store.set_book_cache_max_bytes(None).unwrap(), None);
    assert_eq!(store.book_cache_max_bytes().unwrap(), None);
}

#[test]
fn book_cache_lru_eviction_and_oversized_pinned_warning() {
    let tmp = tempdir().unwrap();
    let server = DavServer::new();
    let a_bytes = vec![b'a'; 120];
    let b_bytes = vec![b'b'; 120];
    let c_bytes = vec![b'c'; 120];
    let d_bytes = vec![b'd'; 320];
    server.state.lock().unwrap().files.extend([
        ("/dav/books/a.txt".into(), a_bytes.clone()),
        ("/dav/books/b.txt".into(), b_bytes.clone()),
        ("/dav/books/c.txt".into(), c_bytes.clone()),
        ("/dav/books/d.txt".into(), d_bytes.clone()),
    ]);
    let client = client(&server);
    let store = ReaderStore::open(Path::new(":memory:"), None).unwrap();
    let cache = BookCache::new(tmp.path()).unwrap();

    let a = cache.ensure_cached(&store, &client, "acct", "a.txt", None, None, Some(120), false, |_, _| {}).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(12));
    let b = cache.ensure_cached(&store, &client, "acct", "b.txt", None, None, Some(120), false, |_, _| {}).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(12));
    let c = cache.ensure_cached(&store, &client, "acct", "c.txt", None, None, Some(120), false, |_, _| {}).unwrap();
    assert!(a.entry.last_accessed_at.is_some());

    // Touch A via file path (simulating opening book A in local reader), making B the oldest.
    std::thread::sleep(std::time::Duration::from_millis(12));
    assert!(cache.touch_accessed_by_path(&store, &a.entry.path).unwrap());

    let before = cache.status(&store).unwrap();
    assert_eq!(before.blob_count, 3);
    assert_eq!(before.entry_count, 3);
    assert_eq!(before.total_bytes, 360);

    // Cap at 250 bytes -> B must be evicted while A and C stay.
    store.set_book_cache_max_bytes(Some(250)).unwrap();
    let report = cache.enforce_capacity(&store, &[]).unwrap();
    assert_eq!(report.removed_blobs, 1);
    assert_eq!(report.removed_entries, 1);
    assert_eq!(report.freed_bytes, 120);
    assert!(!report.exceeds_limit);
    assert_eq!(report.status.total_bytes, 240);
    assert_eq!(report.status.blob_count, 2);
    assert!(cache.resolve_cached_path(&store, "acct", "b.txt").unwrap().is_none());
    assert!(!b.entry.path.exists());
    assert!(cache.resolve_cached_path(&store, "acct", "a.txt").unwrap().is_some());
    assert!(cache.resolve_cached_path(&store, "acct", "c.txt").unwrap().is_some());

    // Download oversized D (320 bytes > 250 cap) and pin D: A and C are evicted, D stays readable with exceeds_limit = true.
    std::thread::sleep(std::time::Duration::from_millis(12));
    let d = cache.ensure_cached(&store, &client, "acct", "d.txt", None, None, Some(320), false, |_, _| {}).unwrap();
    let oversized = cache.enforce_capacity(&store, &[d.entry.path.clone()]).unwrap();
    assert_eq!(oversized.removed_blobs, 2);
    assert_eq!(oversized.freed_bytes, 240);
    assert!(oversized.exceeds_limit);
    assert_eq!(oversized.status.blob_count, 1);
    assert_eq!(oversized.status.total_bytes, 320);
    assert!(d.entry.path.is_file());
    assert!(cache.resolve_cached_path(&store, "acct", "d.txt").unwrap().is_some());
    assert!(!a.entry.path.exists());
    assert!(!c.entry.path.exists());
}

#[test]
fn book_cache_shared_blob_refcount_and_sync_isolation() {
    let tmp = tempdir().unwrap();
    let server = DavServer::new();
    let shared_bytes = b"Identical shared ebook content across two remote paths.".to_vec();
    server.state.lock().unwrap().files.extend([
        ("/dav/books/a.txt".into(), shared_bytes.clone()),
        ("/dav/books/copy.txt".into(), shared_bytes.clone()),
    ]);
    let client = client(&server);
    let db_path = tmp.path().join("shared.db");
    let mut store = ReaderStore::open(&db_path, None).unwrap();
    let cache = BookCache::new(tmp.path()).unwrap();

    let first = cache.ensure_cached(&store, &client, "acct-1", "a.txt", None, None, Some(shared_bytes.len() as u64), false, |_, _| {}).unwrap();
    let second = cache.ensure_cached(&store, &client, "acct-2", "copy.txt", None, None, Some(shared_bytes.len() as u64), false, |_, _| {}).unwrap();
    assert_eq!(first.entry.path, second.entry.path);

    // Link a shelf source to the cached blob and record its initial updated_at in SQLite.
    let works = store.upsert_source_with_dav_binding(
        reader_core::UpsertSourceInput {
            source_id: Some("src-shared".into()),
            target_work_id: None,
            relation: None,
            provider_id: "local-txt".into(),
            identity_key: format!("local-txt:sha256:{}", &first.entry.sha256[..24]),
            title: "Shared Book".into(),
            author: "Tester".into(),
            url: first.entry.path.to_string_lossy().into_owned(),
            language: None,
            series_name: None,
            volume_number: None,
            cover_data_url: None,
            file_hash: Some(first.entry.sha256.clone()),
            file_size: Some(first.entry.size),
            edition_label: None,
            detected_direction: None,
            direction_pref: None,
            page_turn_direction: None,
            position: Some(reader_core::SourcePosition {
                chapter_id: Some("0".into()),
                chapter_title: Some("Ch 1".into()),
                paragraph_index: Some(4),
                page_number: None,
                char_offset: Some(10),
                epub_cfi: None,
                page_ratio: None,
                kindle_location: None,
                first_line_snippet: Some("Identical".into()),
                url: None,
                content_hash: Some(first.entry.sha256.clone()),
                precision: reader_core::PositionPrecision::FirstLine,
                direction: reader_core::ReadingDirection::VerticalRl,
                spread_mode: reader_core::SpreadMode::Single,
                updated_at: "2026-12-15T10:00:00.000Z".into(),
            }),
        },
        Some(("acct-1", "a.txt")),
    ).unwrap();
    let src_before = &works[0].editions[0].sources[0];
    assert!(!src_before.content_missing);
    let read_updated_at = || -> String {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.query_row("SELECT updated_at FROM sources WHERE source_id='src-shared'", [], |row| row.get(0)).unwrap()
    };
    let updated_at_before = read_updated_at();

    let status = cache.status(&store).unwrap();
    assert_eq!(status.blob_count, 1);
    assert_eq!(status.entry_count, 2);
    assert_eq!(status.total_bytes, shared_bytes.len() as u64);

    // Clear first entry: blob stays on disk because second entry still references it.
    let rep1 = cache.clear_entry(&store, "acct-1", "a.txt", &[]).unwrap();
    assert_eq!(rep1.removed_entries, 1);
    assert_eq!(rep1.removed_blobs, 0);
    assert_eq!(rep1.freed_bytes, 0);
    assert!(rep1.affected_source_ids.is_empty());
    assert!(first.entry.path.is_file());
    assert!(!store.get_source("src-shared").unwrap().unwrap().content_missing);

    // Clear second entry: blob is deleted and linked source becomes content_missing without touching updated_at/binding/position.
    let rep2 = cache.clear_entry(&store, "acct-2", "copy.txt", &[]).unwrap();
    assert_eq!(rep2.removed_entries, 1);
    assert_eq!(rep2.removed_blobs, 1);
    assert_eq!(rep2.freed_bytes, shared_bytes.len() as u64);
    assert_eq!(rep2.affected_source_ids, vec!["src-shared".to_string()]);
    assert!(!first.entry.path.exists());

    let src_after = store.get_source("src-shared").unwrap().unwrap();
    assert!(src_after.content_missing);
    assert_eq!(read_updated_at(), updated_at_before);
    assert_eq!(src_after.dav_account_id.as_deref(), Some("acct-1"));
    assert_eq!(src_after.dav_href.as_deref(), Some("a.txt"));
    assert_eq!(src_after.file_hash.as_deref(), Some(first.entry.sha256.as_str()));
    assert_eq!(src_after.position.as_ref().and_then(|p| p.paragraph_index), Some(4));
}

#[test]
fn book_cache_clear_all_respects_protected_path_and_preserves_imported_books() {
    let tmp = tempdir().unwrap();
    let imported_dir = tmp.path().join("imported-books");
    fs::create_dir_all(&imported_dir).unwrap();
    let imported_file = imported_dir.join("local-only.txt");
    fs::write(&imported_file, b"local import must stay").unwrap();

    let server = DavServer::new();
    server.state.lock().unwrap().files.extend([
        ("/dav/books/one.txt".into(), b"first cached book".to_vec()),
        ("/dav/books/two.txt".into(), b"second cached book!".to_vec()),
    ]);
    let client = client(&server);
    let store = ReaderStore::open(Path::new(":memory:"), None).unwrap();
    let cache = BookCache::new(tmp.path()).unwrap();

    let one = cache.ensure_cached(&store, &client, "acct", "one.txt", None, None, Some(17), false, |_, _| {}).unwrap();
    let two = cache.ensure_cached(&store, &client, "acct", "two.txt", None, None, Some(19), false, |_, _| {}).unwrap();

    // Clearing the protected entry directly must fail with PreconditionFailed.
    let protected_err = cache.clear_entry(&store, "acct", "one.txt", &[one.entry.path.clone()]);
    assert!(matches!(protected_err, Err(CoreError::PreconditionFailed)));

    // Clear all while protecting `one` keeps `one`, removes `two`, and preserves `imported-books/`.
    let rep = cache.clear_all(&store, &[one.entry.path.clone()]).unwrap();
    assert_eq!(rep.removed_entries, 1);
    assert_eq!(rep.removed_blobs, 1);
    assert_eq!(rep.freed_bytes, 19);
    assert!(one.entry.path.is_file());
    assert!(!two.entry.path.exists());
    assert!(imported_file.is_file());

    // Delete `one` externally and clear_all again -> tolerates NotFound cleanly.
    fs::remove_file(&one.entry.path).unwrap();
    let rep2 = cache.clear_all(&store, &[]).unwrap();
    assert_eq!(rep2.removed_entries, 1);
    assert_eq!(rep2.status.blob_count, 0);
    assert_eq!(rep2.status.total_bytes, 0);
    assert!(imported_file.is_file());
}

#[test]
fn clear_source_and_delete_records_manage_cache_tombstones_and_protect_external_files() {
    let tmp = tempdir().unwrap();
    let external_dir = tmp.path().join("user-external");
    let imported_dir = tmp.path().join("imported-books");
    fs::create_dir_all(&external_dir).unwrap();
    fs::create_dir_all(&imported_dir).unwrap();
    let external_file = external_dir.join("keep-me.txt");
    let imported_file = imported_dir.join("internal-copy.txt");
    fs::write(&external_file, b"external user file must never be deleted").unwrap();
    fs::write(&imported_file, b"app-copied imported file").unwrap();

    let server = DavServer::new();
    let dav_bytes = b"WebDAV cached copy content for shelf deletion tests.".to_vec();
    server.state.lock().unwrap().files.insert("/dav/books/shelf.txt".into(), dav_bytes.clone());
    let client = client(&server);
    let db_path = tmp.path().join("shelf.db");
    let mut store = ReaderStore::open(&db_path, None).unwrap();
    let cache = BookCache::new(tmp.path()).unwrap();

    let cached = cache.ensure_cached(&store, &client, "acct", "shelf.txt", None, None, Some(dav_bytes.len() as u64), false, |_, _| {}).unwrap();
    let works = store.upsert_source_with_dav_binding(
        reader_core::UpsertSourceInput {
            source_id: Some("src-dav".into()),
            target_work_id: None,
            relation: None,
            provider_id: "local-txt".into(),
            identity_key: format!("local-txt:sha256:{}", &cached.entry.sha256[..24]),
            title: "Shelf Work".into(),
            author: "Author".into(),
            url: cached.entry.path.to_string_lossy().into_owned(),
            language: None,
            series_name: Some("My Series".into()),
            volume_number: Some("1".into()),
            cover_data_url: None,
            file_hash: Some(cached.entry.sha256.clone()),
            file_size: Some(cached.entry.size),
            edition_label: None,
            detected_direction: None,
            direction_pref: None,
            page_turn_direction: None,
            position: None,
        },
        Some(("acct", "shelf.txt")),
    ).unwrap();
    let work_id = works[0].work_id.clone();

    // Add a second copy (app-imported file) to the same work.
    store.upsert_source_and_position(reader_core::UpsertSourceInput {
        source_id: Some("src-imported".into()),
        target_work_id: Some(work_id.clone()),
        relation: Some(reader_core::SourceRelation::SameEdition),
        provider_id: "local-txt".into(),
        identity_key: "local-txt:imported:1".into(),
        title: "Shelf Work Imported".into(),
        author: "Author".into(),
        url: imported_file.to_string_lossy().into_owned(),
        language: None,
        series_name: None,
        volume_number: None,
        cover_data_url: None,
        file_hash: Some("a".repeat(64)),
        file_size: Some(24),
        edition_label: None,
        detected_direction: None,
        direction_pref: None,
        page_turn_direction: None,
        position: None,
    }).unwrap();

    // Add a separate work pointing to an external user file.
    let works_ext = store.upsert_source_and_position(reader_core::UpsertSourceInput {
        source_id: Some("src-external".into()),
        target_work_id: None,
        relation: None,
        provider_id: "local-txt".into(),
        identity_key: "local-txt:external:1".into(),
        title: "External Work".into(),
        author: "Author".into(),
        url: external_file.to_string_lossy().into_owned(),
        language: None,
        series_name: None,
        volume_number: None,
        cover_data_url: None,
        file_hash: Some("b".repeat(64)),
        file_size: Some(40),
        edition_label: None,
        detected_direction: None,
        direction_pref: None,
        page_turn_direction: None,
        position: None,
    }).unwrap();
    let ext_work_id = works_ext.iter().find(|w| w.title == "External Work").unwrap().work_id.clone();

    // 1. Per-copy clear_source on cached WebDAV copy removes blob and flips content_missing without touching external file.
    let clear_dav = cache.clear_source(&store, "src-dav", &[]).unwrap();
    assert_eq!(clear_dav.removed_entries, 1);
    assert_eq!(clear_dav.removed_blobs, 1);
    assert_eq!(clear_dav.affected_source_ids, vec!["src-dav".to_string()]);
    assert!(!cached.entry.path.exists());
    assert!(store.get_source("src-dav").unwrap().unwrap().content_missing);

    // clear_source on an external local file is a safe no-op.
    let clear_ext = cache.clear_source(&store, "src-external", &[]).unwrap();
    assert_eq!(clear_ext.removed_entries, 0);
    assert_eq!(clear_ext.removed_blobs, 0);
    assert!(external_file.is_file());
    assert!(!store.get_source("src-external").unwrap().unwrap().content_missing);

    // 2. Re-cache src-dav, then delete_source("src-dav") -> cleans cache blob, keeps work & src-imported.
    let recached = cache.ensure_cached(&store, &client, "acct", "shelf.txt", None, None, Some(dav_bytes.len() as u64), false, |_, _| {}).unwrap();
    assert!(recached.entry.path.is_file());
    let del_dav = store.delete_source("src-dav").unwrap();
    assert_eq!(del_dav.deleted_source_ids, vec!["src-dav".to_string()]);
    assert_eq!(del_dav.removed_dav_bindings, vec![("acct".to_string(), "shelf.txt".to_string())]);
    let pruned = cache.clear_unreferenced_bindings(&store, &del_dav.removed_dav_bindings, &[]).unwrap();
    assert_eq!(pruned.removed_blobs, 1);
    assert!(!recached.entry.path.exists());
    assert!(store.get_work(&work_id).unwrap().is_some());
    assert!(imported_file.is_file());

    // 3. Delete last remaining copy ("src-imported") -> removes work, deletes app-internal imported copy, writes tombstones.
    let del_last = store.delete_source("src-imported").unwrap();
    assert!(del_last.works.iter().all(|w| w.work_id != work_id));
    assert!(!imported_file.exists());
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let has_tomb = |kind: &str, id: &str| -> bool {
        conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM deleted_entities WHERE entity_kind=?1 AND entity_id=?2)",
            rusqlite::params![kind, id],
            |r| r.get(0),
        ).unwrap()
    };
    assert!(has_tomb("source", "src-dav"));
    assert!(has_tomb("source", "src-imported"));
    assert!(has_tomb("work", &work_id));

    // 4. delete_work on external work deletes DB record + tombstones, NEVER deletes user's external file.
    let del_ext = store.delete_work(&ext_work_id).unwrap();
    assert!(del_ext.works.is_empty());
    assert!(has_tomb("work", &ext_work_id));
    assert!(has_tomb("source", "src-external"));
    assert!(external_file.is_file());
}
