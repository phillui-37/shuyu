use reader_core::rules::{evaluate_html, validate_site_profile};
use reader_core::scripts::{build_probe_js, build_restore_js};
use reader_core::sync::{sync_with_adapter, DirectorySyncAdapter, ProgressSyncAdapter};
use reader_core::{
    PositionPrecision, ProbeResult, ProviderObservationStatus as Status, ReaderStore, SpreadMode,
    UpsertSourceInput,
};
use serde_json::json;
use std::io::Write;
use std::process::{Command, Stdio};
use tempfile::tempdir;

const BILINOVEL: &str = include_str!("../../../../site-profiles/bilinovel.json");
const KINDLE: &str = include_str!("../../../../site-profiles/kindle-jp.json");
const CHAPTER: &str = "https://tw.linovelib.com/novel/9/2041.html";
const DETAIL: &str = "https://www.bilinovel.com/novel/9.html";
const CLOUD: &str = "https://read.amazon.co.jp/?asin=B085XQ9WZZ";

macro_rules! fixture {
    ($name:literal) => { include_str!(concat!("fixtures/stage4/", $name)) };
}

#[test]
fn validation_rejects_bad_rules_without_changing_saved_profile() {
    let tmp = tempdir().unwrap();
    let store = ReaderStore::open(&tmp.path().join("reader.db"), None).unwrap();
    assert!(validate_site_profile(BILINOVEL).valid);
    assert!(validate_site_profile(KINDLE).valid);
    store.save_site_profile(BILINOVEL).unwrap();
    let mut broken: serde_json::Value = serde_json::from_str(fixture!("broken.json")).unwrap();
    broken["id"] = json!("bilinovel");
    let check = |raw: &str, cause: &str| {
        let result = validate_site_profile(raw);
        assert!(!result.valid, "{raw}");
        assert!(result.errors.join(" ").contains(cause), "{:?}", result.errors);
        assert!(store.save_site_profile(raw).is_err());
    };
    check(fixture!("malformed.json"), "JSON");
    check(&broken.to_string(), "regex");
    broken["pages"][0]["pattern"] = json!("/books");
    check(&broken.to_string(), "selector");
    broken["pages"][0]["fields"]["title"]["selector"] = json!("h1");
    check(&broken.to_string(), "Unsupported transform");
    let current = store.export_site_profile("bilinovel").unwrap();
    assert_eq!(current.raw_json, BILINOVEL);
    assert!(current.history.is_empty());
}

#[test]
fn profile_export_round_trips_exact_bytes_and_archives_in_order() {
    let tmp = tempdir().unwrap();
    let db = tmp.path().join("reader.db");
    let store = ReaderStore::open(&db, None).unwrap();
    let second = BILINOVEL.replace("\"name\": \"Bilinovel\"", "\"name\": \"Example\"");
    let third = format!(" {second}\n");
    for raw in [BILINOVEL, &second, &third, &third] {
        store.save_site_profile(raw).unwrap();
    }
    drop(store);
    let store = ReaderStore::open(&db, None).unwrap();
    let exported = store.export_site_profile("bilinovel").unwrap();
    assert_eq!(exported.version, 3);
    assert_eq!(exported.raw_json, third);
    assert_eq!(exported.history.iter().map(|entry| entry.version).collect::<Vec<_>>(), [1, 2]);
    let connection = rusqlite::Connection::open(&db).unwrap();
    for (version, expected) in [(1, BILINOVEL), (2, &second)] {
        let archived: String = connection.query_row(
            "SELECT raw_json FROM site_profile_versions WHERE profile_id = 'bilinovel' AND version = ?",
            [version], |row| row.get(0),
        ).unwrap();
        assert_eq!(archived, expected);
    }
    let other = ReaderStore::open(&tmp.path().join("other.db"), None).unwrap();
    other.save_site_profile(&exported.raw_json).unwrap();
    assert_eq!(other.export_site_profile("bilinovel").unwrap().raw_json, third);
}

#[test]
fn bilinovel_observes_all_statuses_across_mirrors() {
    for url in [CHAPTER, "https://www.linovelib.com/novel/9/2041.html",
        "https://www.bilinovel.com/novel/9/2041.html"] {
        let probe = evaluate_html(BILINOVEL, url, fixture!("bilinovel-chapter.html")).unwrap();
        assert_eq!(probe.status, Status::Ready);
        assert!(probe.can_persist_position);
        assert_eq!(probe.identity_key.as_deref(), Some("site:bilinovel:9"));
        assert_eq!(probe.position.chapter_id.as_deref(), Some("2041"));
        assert_eq!(probe.position.paragraph_index, Some(0));
        assert_eq!(probe.position.char_offset, Some(0));
        assert_eq!(probe.position.precision, PositionPrecision::FirstLine);
    }
    for (url, html, status) in [
        (DETAIL, fixture!("bilinovel-detail.html"), Status::PositionUnavailable),
        ("https://www.linovelib.com/novel/9/catalog", fixture!("bilinovel-catalog.html"), Status::PositionUnavailable),
        ("https://example.com/novel/9/2041.html", fixture!("bilinovel-chapter.html"), Status::UnmatchedUrl),
        ("https://tw.linovelib.com/search", "", Status::UnmatchedUrl),
        ("https://tw.linovelib.com/login", fixture!("bilinovel-login.html"), Status::AuthRequired),
        (CHAPTER, fixture!("bilinovel-login.html"), Status::AuthRequired),
        (CHAPTER, fixture!("bilinovel-restricted.html"), Status::AuthRequired),
        (CHAPTER, fixture!("bilinovel-missing.html"), Status::MissingFields),
        (CHAPTER, "<h1 id='atitle'>Empty</h1><div id='acontent'></div>", Status::PositionUnavailable),
    ] {
        let probe = evaluate_html(BILINOVEL, url, html).unwrap();
        assert_eq!(probe.status, status, "{url}");
        assert!(!probe.can_persist_position);
        if status == Status::MissingFields {
            assert_eq!(probe.missing_fields, ["title"]);
        }
    }
}

#[test]
fn kindle_storefront_is_metadata_only_and_reader_reports_location_and_spread() {
    let store = evaluate_html(KINDLE, "https://www.amazon.co.jp/dp/B085XQ9WZZ", fixture!("kindle-store.html")).unwrap();
    assert_eq!(store.status, Status::PositionUnavailable);
    assert_eq!(store.identity_key.as_deref(), Some("kindle-jp:B085XQ9WZZ"));
    assert!(!store.can_persist_position);
    for (html, mode, loc, pct) in [
        (fixture!("kindle-single.html"), SpreadMode::Single, "1420", 31),
        (fixture!("kindle-paired.html"), SpreadMode::Paired, "1550", 34),
    ] {
        let probe = evaluate_html(KINDLE, CLOUD, html).unwrap();
        assert_eq!(probe.status, Status::Ready);
        assert!(probe.can_persist_position);
        assert_eq!(probe.position.spread_mode, mode);
        assert_eq!(probe.position.kindle_location.as_deref(), Some(loc));
        assert_eq!(probe.location_total, Some(4500));
        assert_eq!(probe.progress_percent, Some(pct));
    }
    let percent_only = evaluate_html(KINDLE, CLOUD, "<footer>31%</footer>").unwrap();
    assert_eq!(percent_only.status, Status::PositionUnavailable);
    assert!(!percent_only.can_persist_position);
    assert_eq!(percent_only.progress_percent, Some(31));
    let auth = evaluate_html(KINDLE, "https://www.amazon.co.jp/ap/signin", "").unwrap();
    assert_eq!(auth.status, Status::AuthRequired);
}

fn input(provider: &str, source: &str, probe: &ProbeResult) -> UpsertSourceInput {
    serde_json::from_value(json!({
        "sourceId": source,
        "providerId": provider,
        "identityKey": probe.identity_key,
        "title": probe.title.as_deref().unwrap_or_default(),
        "author": probe.author.as_deref().unwrap_or_default(),
        "url": probe.url,
        "position": probe.can_persist_position.then_some(&probe.position),
    })).unwrap()
}

#[test]
fn metadata_and_failed_observations_preserve_chapter_and_manual_location() {
    let tmp = tempdir().unwrap();
    let mut store = ReaderStore::open(&tmp.path().join("reader.db"), None).unwrap();
    let chapter = evaluate_html(BILINOVEL, CHAPTER, fixture!("bilinovel-chapter.html")).unwrap();
    store.upsert_source_and_position(input("bilinovel", "book", &chapter)).unwrap();
    let detail = evaluate_html(BILINOVEL, DETAIL, fixture!("bilinovel-detail.html")).unwrap();
    store.upsert_source_and_position(input("bilinovel", "book", &detail)).unwrap();
    for (url, html) in [
        ("https://tw.linovelib.com/novel/9/catalog", fixture!("bilinovel-catalog.html")),
        ("https://tw.linovelib.com/login", fixture!("bilinovel-login.html")),
        (CHAPTER, fixture!("bilinovel-missing.html")),
        ("https://example.com/", ""),
    ] {
        let failed = evaluate_html(BILINOVEL, url, html).unwrap();
        let mut update = input("bilinovel", "book", &detail);
        update.position = failed.can_persist_position.then_some(failed.position);
        store.upsert_source_and_position(update).unwrap();
        assert_eq!(store.get_source("book").unwrap().unwrap().position.as_ref(), Some(&chapter.position));
    }
    assert_eq!(store.get_source("book").unwrap().unwrap().title, "Example Novel");
    let kindle = evaluate_html(KINDLE, CLOUD, fixture!("kindle-single.html")).unwrap();
    let mut change = input("kindle-jp", "kindle", &kindle);
    store.upsert_source_and_position(change.clone()).unwrap();
    change.title.clear();
    change.url.clear();
    let position = change.position.as_mut().unwrap();
    position.precision = PositionPrecision::ManualLocation;
    position.kindle_location = Some("1800".into());
    let expected = change.position.clone();
    store.upsert_source_and_position(change).unwrap();
    let source = store.get_source("kindle").unwrap().unwrap();
    assert_eq!(source.title, "Sample Work");
    assert_eq!(source.url, CLOUD);
    assert_eq!(source.position, expected);
}

#[test]
fn spread_acceptances_persist_and_are_scoped_by_provider_platform_and_mode() {
    let tmp = tempdir().unwrap();
    let db = tmp.path().join("reader.db");
    let store = ReaderStore::open(&db, None).unwrap();
    assert!(store.list_provider_spread_acceptances().unwrap().is_empty());
    store.set_provider_spread_acceptance("kindle-jp", "windows", SpreadMode::Paired, true).unwrap();
    store.set_provider_spread_acceptance("kindle-jp", "android", SpreadMode::Paired, true).unwrap();
    store.set_provider_spread_acceptance("bilinovel", "windows", SpreadMode::Single, true).unwrap();
    store.set_provider_spread_acceptance("kindle-jp", "windows", SpreadMode::Paired, false).unwrap();
    drop(store);
    let store = ReaderStore::open(&db, None).unwrap();
    let rows = store.get_bootstrap_state("windows", "x64", false, tmp.path()).unwrap().spread_acceptances;
    assert_eq!(rows.len(), 3);
    assert!(rows.iter().any(|row| row.platform == "android" && row.accepted));
    assert!(rows.iter().any(|row| row.provider_id == "kindle-jp" && row.platform == "windows" && !row.accepted));
}

#[test]
fn two_device_sync_preserves_both_anchors_and_only_portable_kindle_query() {
    let tmp = tempdir().unwrap();
    let mut first = ReaderStore::open(&tmp.path().join("first.db"), None).unwrap();
    let mut second = ReaderStore::open(&tmp.path().join("second.db"), None).unwrap();
    let adapter = DirectorySyncAdapter::new("stage4", tmp.path());
    let kindle_url = format!("{CLOUD}&session=PRIVATE_SESSION#PRIVATE_FRAGMENT");
    let chapter_url = format!("{CHAPTER}?cookie=PRIVATE_COOKIE");
    let kindle = evaluate_html(KINDLE, &kindle_url, fixture!("kindle-single.html")).unwrap();
    let chapter = evaluate_html(BILINOVEL, &chapter_url, fixture!("bilinovel-chapter.html")).unwrap();
    first.upsert_source_and_position(input("kindle-jp", "kindle", &kindle)).unwrap();
    first.upsert_source_and_position(input("bilinovel", "novel", &chapter)).unwrap();
    let sync = |store: &ReaderStore, device: &str| assert_eq!(sync_with_adapter(store, &adapter, device).unwrap().status, "synced");
    sync(&first, "device-a");
    sync(&second, "device-b");
    let b_kindle = second.get_source("kindle").unwrap().unwrap();
    assert_eq!(b_kindle.position.as_ref().unwrap().url.as_deref(), Some(CLOUD));
    assert_eq!(second.get_source("novel").unwrap().unwrap().position.unwrap().url.as_deref(), Some(CHAPTER));
    let mut manual = input("kindle-jp", "kindle", &kindle);
    let position = manual.position.as_mut().unwrap();
    position.url = Some(CLOUD.into());
    position.precision = PositionPrecision::ManualLocation;
    position.kindle_location = Some("1700".into());
    position.updated_at = "2026-12-02T23:51:00Z".into();
    second.upsert_source_and_position(manual).unwrap();
    sync(&second, "device-b");
    sync(&first, "device-a");
    let a_position = first.get_source("kindle").unwrap().unwrap().position.unwrap();
    assert_eq!(a_position.kindle_location.as_deref(), Some("1700"));
    assert_eq!(a_position.precision, PositionPrecision::ManualLocation);
    let bytes = adapter.read().unwrap().unwrap().snapshot.canonical_bytes().unwrap();
    let payload = String::from_utf8(bytes).unwrap();
    assert!(payload.contains("asin=B085XQ9WZZ"));
    assert!(!payload.contains("PRIVATE_"));
}

#[test]
fn every_profile_pattern_must_use_rust_and_webview_regex_syntax() {
    let profile: serde_json::Value = serde_json::from_str(BILINOVEL).unwrap();
    let chapter = "/pages/2";
    for path in [
        "/pages/2/pattern",
        "/pages/2/conditions/0/pattern",
        "/pages/2/fields/workId/pattern",
        "/pages/1/records/0/records/0/fields/id/transforms/0/pattern",
    ] {
        let mut draft = profile.clone();
        for pattern in [r"(?i)^/novel/", "(?m)a", "(?s)a", "(?x)a", "(?-i)a", "(?u)a",
            "(?P<workId>a)", "(?>a)", "(?i:a)", r"\x{0041}", r"\b+", "a++"] {
            *draft.pointer_mut(path).unwrap() = json!(pattern);
            let result = validate_site_profile(&draft.to_string());
            assert!(!result.valid, "{path}: {pattern}");
            assert!(result.errors.iter().any(|error| error.contains("unsupported JavaScript RegExp syntax")),
                "{path}: {pattern}: {:?}", result.errors);
        }
    }
    let mut draft = profile;
    draft.pointer_mut(chapter).unwrap()["pattern"] = json!(r"(?<workId>\d+)");
    assert!(validate_site_profile(&draft.to_string()).valid);
}

#[test]
fn a_bilinovel_draft_can_remove_the_builtin_host() {
    let mut draft: serde_json::Value = serde_json::from_str(BILINOVEL).unwrap();
    draft["hosts"] = json!(["tw.linovelib.com"]);
    let draft = draft.to_string();
    let html = fixture!("bilinovel-chapter.html");
    let result = evaluate_html(&draft, "https://www.bilinovel.com/novel/9/2041.html", html).unwrap();
    assert_eq!(result.status, Status::UnmatchedUrl);
    assert_eq!(evaluate_html(&draft, CHAPTER, html).unwrap().status, Status::Ready);

    let mut draft: serde_json::Value = serde_json::from_str(&draft).unwrap();
    draft["hosts"] = json!(["bilinovel.com"]);
    let result = evaluate_html(&draft.to_string(), "https://www.bilinovel.com/novel/9/2041.html", html).unwrap();
    assert_eq!(result.status, Status::UnmatchedUrl);
}

#[test]
fn kindle_identity_only_uses_complete_designated_url_tokens() {
    let html = "<div data-asin='B012345678'></div><footer class='kr-footer'>Location 1550</footer>";
    for path in ["/?AsIn=b012345678", "/dp/b012345678", "/gp/product/b012345678", "/ebook/b012345678/page"] {
        let probe = evaluate_html(KINDLE, &format!("https://read.amazon.co.jp{path}"), html).unwrap();
        assert_eq!(probe.identity_key.as_deref(), Some("kindle-jp:B012345678"), "{path}");
    }
    for path in ["/?asin=B012345678EXTRA", "/?asin=B012345678%0A", "/?other=B012345678",
        "/manga/B012345678", "/dp/B012345678EXTRA", "/gp/product/B012345678EXTRA", "/ebook/B012345678EXTRA"] {
        let probe = evaluate_html(KINDLE, &format!("https://read.amazon.co.jp{path}"), html).unwrap();
        assert_eq!(probe.identity_key, None, "{path}");
        assert!(!probe.can_persist_position, "{path}");
    }
}

#[test]
fn kindle_location_requires_a_reader_progress_indicator() {
    for html in [
        "<p>Location 1550 of 4500</p>",
        "<div id='kindleReader_content'><div role='status'>Location 1550</div></div>",
        "<div hidden><div role='status'>Location 1550</div></div>",
        "<div style='display: none'><div class='kr-footer'>Location 1550</div></div>",
    ] {
        let probe = evaluate_html(KINDLE, CLOUD, html).unwrap();
        assert_eq!(probe.status, Status::PositionUnavailable, "{html}");
        assert_eq!(probe.position.kindle_location, None, "{html}");
    }
    let probe = evaluate_html(KINDLE, CLOUD, "<div role='status' aria-label='Location 1550 of 4500'></div>").unwrap();
    assert_eq!(probe.position.kindle_location.as_deref(), Some("1550"));
    assert_eq!(probe.location_total, Some(4500));
}

fn run_generated_js(script: &str) {
    let mut child = match Command::new("node")
        .arg("-")
        .stdin(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            eprintln!("Skipping generated JavaScript assertions because Node.js is unavailable.");
            return;
        }
        Err(error) => panic!("Could not start Node.js: {error}"),
    };
    child.stdin.take().unwrap().write_all(script.as_bytes()).unwrap();
    assert!(child.wait().unwrap().success());
}

#[test]
fn kindle_locations_validate_the_entire_grouped_numeric_token() {
    let generated = build_probe_js(Some(KINDLE), "kindle-jp");
    let restore_position = evaluate_html(KINDLE, CLOUD, "<footer>Location 1234</footer>")
        .unwrap().position;
    let restore = build_restore_js("kindle-jp", &restore_position);
    let hidden_footer = r#"<footer><span aria-hidden="true">Location 120</span>Location 340</footer>"#;
    let visible_position = evaluate_html(KINDLE, CLOUD, hidden_footer).unwrap().position;
    assert_eq!(visible_position.kindle_location.as_deref(), Some("340"));
    let restore_visible = build_restore_js("kindle-jp", &visible_position);
    let hidden_position = evaluate_html(KINDLE, CLOUD, "<footer>Location 120</footer>")
        .unwrap().position;
    let restore_hidden = build_restore_js("kindle-jp", &hidden_position);
    let cases = [
        ("Location 1,234 of 5,678", Some("1234"), Some(5678)),
        ("Location 1,2", None, None),
        ("Location 1,,2", None, None),
        ("Location 1,234,", None, None),
    ];
    for (label, location, total) in cases {
        let probe = evaluate_html(KINDLE, CLOUD, &format!("<footer>{label}</footer>")).unwrap();
        assert_eq!(probe.position.kindle_location.as_deref(), location, "{label}");
        assert_eq!(probe.location_total, total, "{label}");
    }

    let cases = json!(cases);
    run_generated_js(&format!(r#"
const assert = require('node:assert/strict');
const root = {{}};
const body = {{ writingMode: 'horizontal-tb' }};
const content = {{ writingMode: 'vertical-rl' }};
const textNode = text => ({{ nodeType: 3, nodeValue: text }});
const indicator = {{
  closest: () => null, querySelector: () => null, getAttribute: () => null,
  getBoundingClientRect: () => ({{ width: 100, height: 20, top: 10, bottom: 30, left: 10, right: 110 }}),
}};
global.document = {{
  documentElement: root, body,
  querySelector: selector => selector.split(',').some(part => part.trim() === 'body') ? body
    : selector.includes('#kindleReader_content') ? content : null,
  querySelectorAll: selector => selector.includes('#kindleReader_footer_message') ? [indicator] : [],
}};
global.window = {{
  location: new URL('{CLOUD}'), innerWidth: 800, innerHeight: 600,
  getComputedStyle: el => ({{ display: 'block', visibility: 'visible', opacity: '1', writingMode: el.writingMode }}),
}};
global.location = window.location;
(async () => {{
  for (const [text, location, total] of {cases}) {{
    indicator.innerText = text;
    indicator.childNodes = [textNode(text)];
    const actual = {generated};
    assert.equal(actual.position.kindleLocation, location, text);
    assert.equal(actual.locationTotal, total, text);
    assert.equal(actual.position.direction, 'vertical-rl');
  }}
  indicator.innerText = 'Location 1,234 of 5,678';
  indicator.childNodes = [textNode(indicator.innerText)];
  const restored = await ({restore});
  assert.equal(restored.method, 'kindle-goto');
  assert.equal(restored.kindleLocation, '1234');

  // DOM representation of {hidden_footer}. ARIA does not change innerText.
  indicator.innerText = 'Location 120Location 340';
  indicator.childNodes = [
    {{
      nodeType: 1,
      matches: selector => selector.includes("[aria-hidden='true']"),
      childNodes: [textNode('Location 120')],
    }},
    textNode('Location 340'),
  ];
  const actual = {generated};
  assert.equal(actual.position.kindleLocation, '340');
  let now = 0;
  Date.now = () => (now += 8001);
  const restoredVisible = await ({restore_visible});
  assert.equal(restoredVisible.restored, true);
  assert.equal(restoredVisible.method, 'kindle-goto');
  assert.equal(restoredVisible.kindleLocation, '340');
  const restoredHidden = await ({restore_hidden});
  assert.equal(restoredHidden.restored, false);
  assert.equal(restoredHidden.method, 'manual-prompt');
}})().catch(error => {{ console.error(error); process.exitCode = 1; }});
"#));
}

#[test]
fn kindle_progress_ignores_hidden_descendant_text() {
    let probe = evaluate_html(KINDLE, CLOUD, fixture!("kindle-hidden-progress.html")).unwrap();
    assert_eq!(probe.position.kindle_location.as_deref(), Some("340"));
}

#[test]
fn profile_replace_removes_every_match_in_preview_and_live_probe() {
    let mut profile: serde_json::Value = serde_json::from_str(BILINOVEL).unwrap();
    profile["pages"][0]["fields"]["title"] = json!({
        "method": "css", "selector": "#test-title",
        "transforms": [{"transform": "replace", "pattern": "-", "value": ""}]
    });
    let profile = profile.to_string();
    let probe = evaluate_html(&profile, DETAIL, "<h1 id='test-title'>A-B-C</h1>").unwrap();
    assert_eq!(probe.title.as_deref(), Some("ABC"));

    let generated = build_probe_js(Some(&profile), "bilinovel");
    run_generated_js(&format!(r#"
const assert = require('node:assert/strict');
global.window = {{ location: {{ href: '{DETAIL}' }} }};
global.document = {{
  querySelector: () => null,
  querySelectorAll: selector => selector === '#test-title' ? [{{ textContent: 'A-B-C' }}] : [],
}};
const actual = {generated};
assert.equal(actual.title, 'ABC');
"#));
}

#[test]
fn bilinovel_restore_checks_which_occurrence_is_visible_after_scrolling() {
    let mut position = evaluate_html(BILINOVEL, CHAPTER, fixture!("bilinovel-chapter.html"))
        .unwrap().position;
    position.first_line_snippet = Some("Repeat".into());
    let restore = build_restore_js("bilinovel", &position);
    run_generated_js(&format!(r#"
const assert = require('node:assert/strict');
let visibleParagraph, visibleOffset;
const rect = (top, left = 0) => ({{ top, bottom: top + 10, left, right: left + 10, width: 10, height: 10 }});
const paragraphs = ['Repeat Repeat', 'Repeat'].map((text, index) => ({{
  textContent: text,
  closest: () => null,
  getBoundingClientRect: () => rect(index === visibleParagraph ? 5 : 800),
}}));
const container = {{ querySelectorAll: () => paragraphs }};
global.NodeFilter = {{ SHOW_TEXT: 4 }};
global.document = {{
  querySelector: () => container,
  createTreeWalker: paragraph => {{
    let node = {{ data: paragraph.textContent, parentElement: paragraph }};
    return {{ nextNode: () => {{ const next = node; node = null; return next; }} }};
  }},
  createRange: () => {{
    let node, offset;
    return {{
      selectNodeContents: text => {{ node = text; }},
      getClientRects: () => [node.parentElement.getBoundingClientRect()],
      setStart: (text, start) => {{ node = text; offset = start; }},
      setEnd: () => {{}},
      getBoundingClientRect: () => rect(
        node.parentElement === paragraphs[visibleParagraph] && offset >= visibleOffset ? 5 : 800,
        offset * 10,
      ),
    }};
  }},
}};
global.location = new URL('{CHAPTER}');
global.window = {{
  location, innerWidth: 800, innerHeight: 600, scrollBy: () => {{}},
  getComputedStyle: () => ({{ writingMode: 'horizontal-tb', visibility: 'visible' }}),
}};
(async () => {{
  for (const [paragraph, offset] of [[1, 0], [0, 7]]) {{
    visibleParagraph = paragraph;
    visibleOffset = offset;
    assert.equal((await ({restore})).method, 'chapter-only');
  }}
}})().catch(error => {{ console.error(error); process.exitCode = 1; }});
"#));
}

#[test]
fn bilinovel_extracts_book_metadata_on_chapter_volume_paginated_and_desktop_pages() {
    let tw_chapter_html = r#"<html><head><title>藥師少女的獨語 1 一話 貓貓_嗶哩輕小說</title></head><body>
      <script>var ReadParams={articleid:'2600',articlename:'藥師少女的獨語',author:'日向夏',chapterid:'100948',chaptername:'第一卷 一話 貓貓'}</script>
      <div class="atitle"><h1 id="atitle">一話 貓貓</h1><h3>藥師少女的獨語 1</h3></div>
      <div id="acontent"><p>（好想吃路邊攤的串燒喔。）</p></div>
    </body></html>"#;
    let probe = evaluate_html(BILINOVEL, "https://tw.linovelib.com/novel/2600/100948.html", tw_chapter_html).unwrap();
    assert_eq!(probe.status, Status::Ready);
    assert_eq!(probe.identity_key.as_deref(), Some("site:bilinovel:2600"));
    assert_eq!(probe.title.as_deref(), Some("藥師少女的獨語"));
    assert_eq!(probe.author.as_deref(), Some("日向夏"));
    assert_eq!(probe.position.chapter_id.as_deref(), Some("100948"));
    assert_eq!(probe.position.chapter_title.as_deref(), Some("一話 貓貓"));

    let paginated = evaluate_html(BILINOVEL, "https://www.bilinovel.net/novel/2600/100948_2.html", tw_chapter_html).unwrap();
    assert_eq!(paginated.status, Status::Ready);
    assert_eq!(paginated.position.chapter_id.as_deref(), Some("100948_2"));
    assert_eq!(paginated.title.as_deref(), Some("藥師少女的獨語"));

    let vol_html = r#"<h1 class="book-title">藥師少女的獨語 1</h1><span class="authorname"><a href="/a">日向夏</a></span>"#;
    let vol = evaluate_html(BILINOVEL, "https://tw.linovelib.com/novel/2600/vol_100947.html", vol_html).unwrap();
    assert_eq!(vol.matched_page_id.as_deref(), Some("detail"));
    assert_eq!(vol.identity_key.as_deref(), Some("site:bilinovel:2600"));
    assert_eq!(vol.title.as_deref(), Some("藥師少女的獨語 1"));
    assert_eq!(vol.author.as_deref(), Some("日向夏"));

    let desktop_detail = r#"<h1 class="book-name">药师少女的独语</h1><div class="au-name"><a href="/a">日向夏</a></div>"#;
    let d_detail = evaluate_html(BILINOVEL, "https://www.linovelib.com/novel/2600.html", desktop_detail).unwrap();
    assert_eq!(d_detail.matched_page_id.as_deref(), Some("detail"));
    assert_eq!(d_detail.title.as_deref(), Some("药师少女的独语"));
    assert_eq!(d_detail.author.as_deref(), Some("日向夏"));

    let desktop_chapter = r#"<script>var ReadParams={articleid:'2600',articlename:'药师少女的独语',author:'日向夏',chapterid:'100948'}</script>
      <div id="mlfy_main_text"><h1>一话 猫猫</h1><div id="TextContent"><p>（好想吃路边摊的串烧喔。）</p></div></div>"#;
    let d_ch = evaluate_html(BILINOVEL, "https://www.linovelib.com/novel/2600/100948.html", desktop_chapter).unwrap();
    assert_eq!(d_ch.status, Status::Ready);
    assert_eq!(d_ch.title.as_deref(), Some("药师少女的独语"));
    assert_eq!(d_ch.author.as_deref(), Some("日向夏"));
    assert_eq!(d_ch.position.chapter_title.as_deref(), Some("一话 猫猫"));
    assert_eq!(d_ch.position.first_line_snippet.as_deref(), Some("（好想吃路边摊的串烧喔。）"));
}

#[test]
fn bilinovel_probe_ignores_zero_size_decoy_paragraphs_and_reads_readparams() {
    let generated = build_probe_js(Some(BILINOVEL), "bilinovel");
    run_generated_js(&format!(r#"
const assert = require('node:assert/strict');
const mkPara = (text, visible, top) => ({{
  textContent: text,
  closest: () => null,
  getBoundingClientRect: () => visible
    ? {{ top, bottom: top + 24, left: 10, right: 700, width: 690, height: 24 }}
    : {{ top: 0, bottom: 0, left: 0, right: 0, width: 0, height: 0 }},
}});
const paragraphs = [
  mkPara('Decoy zero', false, 0),
  mkPara('Real first line', true, 10),
  mkPara('Decoy middle', false, 0),
  mkPara('Real second line', true, 40),
];
const container = {{
  textContent: paragraphs.map(p => p.textContent).join('\n'),
  querySelectorAll: sel => sel === 'p' ? paragraphs : [],
}};
const titleEl = {{ textContent: '一話 貓貓' }};
global.NodeFilter = {{ SHOW_TEXT: 4 }};
global.location = new URL('https://tw.linovelib.com/novel/2600/100948_2.html');
global.window = {{
  location, innerWidth: 800, innerHeight: 600,
  ReadParams: {{ articleid: '2600', articlename: '藥師少女的獨語', author: '日向夏', chapterid: '100948' }},
  getComputedStyle: () => ({{ display: 'block', visibility: 'visible', opacity: '1', writingMode: 'horizontal-tb', columnCount: '1' }}),
}};
global.document = {{
  title: '藥師少女的獨語 1 一話 貓貓_嗶哩輕小說',
  documentElement: {{}},
  querySelector: sel => sel === '#acontent' ? container : null,
  querySelectorAll: sel => sel.includes('#atitle') ? [titleEl] : [],
  createTreeWalker: p => {{
    let node = {{ data: p.textContent, parentElement: p }};
    return {{ nextNode: () => {{ const n = node; node = null; return n; }} }};
  }},
  createRange: () => {{
    let node;
    return {{
      selectNodeContents: t => {{ node = t; }},
      getClientRects: () => [node.parentElement.getBoundingClientRect()],
      setStart: t => {{ node = t; }},
      setEnd: () => {{}},
      getBoundingClientRect: () => node.parentElement.getBoundingClientRect(),
    }};
  }},
}};
const actual = {generated};
assert.equal(actual.status, 'ready');
assert.equal(actual.title, '藥師少女的獨語');
assert.equal(actual.author, '日向夏');
assert.equal(actual.position.chapterId, '100948_2');
assert.equal(actual.position.chapterTitle, '一話 貓貓');
assert.equal(actual.position.paragraphIndex, 0);
assert.equal(actual.position.firstLineSnippet, 'Real first line');
"#));
}

#[test]
fn kindle_ionic_reader_extracts_title_spread_rtl_and_restores_via_reader_menu() {
    let ionic_html = r#"<html><head><title>Kindle</title></head><body>
      <ion-header id="reader-header"><ion-title class="top-chrome__book-title">フェイスレス・ドロップアウト 3</ion-title></ion-header>
      <div id="kr-renderer"><div class="kg-full-page-img"><img src="blob:page1"></div></div>
      <ion-range id="kr-scrubber-bar" class="scrubber-bar rtl"></ion-range>
      <ion-footer class="reader-footer"><ion-title class="footer-label">Location 42 of 3547 ● 1%</ion-title></ion-footer>
    </body></html>"#;
    let probe = evaluate_html(KINDLE, CLOUD, ionic_html).unwrap();
    assert_eq!(probe.status, Status::Ready);
    assert_eq!(probe.title.as_deref(), Some("フェイスレス・ドロップアウト 3"));
    assert_eq!(probe.position.spread_mode, SpreadMode::Single);
    assert_eq!(probe.position.kindle_location.as_deref(), Some("42"));
    assert_eq!(probe.location_total, Some(3547));

    let generated = build_probe_js(Some(KINDLE), "kindle-jp");
    let mut target_pos = probe.position.clone();
    target_pos.kindle_location = Some("250".into());
    let restore = build_restore_js("kindle-jp", &target_pos);
    run_generated_js(&format!(r#"
const assert = require('node:assert/strict');
let currentLoc = 'Location 42 of 3547 ● 1%';
let menuOpened = false;
let modalOpened = false;
const textNode = text => ({{ nodeType: 3, nodeValue: text }});
const footer = {{
  closest: () => null, querySelector: () => null, getAttribute: () => null,
  getBoundingClientRect: () => ({{ width: 400, height: 30, top: 550, bottom: 580, left: 0, right: 400 }}),
  get childNodes() {{ return [textNode(currentLoc)]; }},
}};
const titleEl = {{ textContent: 'フェイスレス・ドロップアウト 3' }};
const pageImg = {{ getBoundingClientRect: () => ({{ width: 400, height: 500, top: 40, bottom: 540, left: 100, right: 500 }}) }};
const inputEl = {{ value: '', dispatchEvent: () => {{}} }};
const readerMenu = {{ click: () => {{ menuOpened = true; }} }};
const gotoItem = {{ textContent: 'Go to Location', click: () => {{ modalOpened = true; }} }};
const submitBtn = {{ click: () => {{ if (inputEl.value === '250') currentLoc = 'Location 250 of 3547 ● 7%'; }} }};
global.Event = class Event {{ constructor(t) {{ this.type = t; }} }};
global.KeyboardEvent = class KeyboardEvent {{ constructor(t) {{ this.type = t; }} }};
global.location = new URL('{CLOUD}');
global.window = {{
  location, innerWidth: 800, innerHeight: 600,
  HTMLInputElement: {{ prototype: {{}} }},
  getComputedStyle: () => ({{ display: 'block', visibility: 'visible', opacity: '1', writingMode: 'horizontal-tb' }}),
}};
global.document = {{
  title: 'Kindle',
  documentElement: {{}},
  body: {{}},
  querySelector: sel => {{
    if (sel.includes('.top-chrome__book-title')) return titleEl;
    if (sel.includes('#kr-scrubber-bar.rtl')) return {{}};
    if (sel.includes('ion-modal input') && modalOpened) return inputEl;
    if (sel.includes("Reader menu")) return readerMenu;
    if (sel.includes('go-to-modal-button-primary') && modalOpened) return submitBtn;
    return null;
  }},
  querySelectorAll: sel => {{
    if (sel.includes('#kindleReader_footer_message')) return [footer];
    if (sel.includes('.kg-full-page-img')) return [pageImg];
    if (sel.includes('ion-item') && menuOpened) return [gotoItem];
    return [];
  }},
}};
(async () => {{
  const observed = {generated};
  assert.equal(observed.title, 'フェイスレス・ドロップアウト 3');
  assert.equal(observed.position.spreadMode, 'single');
  assert.equal(observed.position.direction, 'vertical-rl');
  assert.equal(observed.position.kindleLocation, '42');
  const outcome = await ({restore});
  assert.equal(outcome.restored, true);
  assert.equal(outcome.method, 'kindle-goto');
  assert.equal(outcome.kindleLocation, '250');
}})().catch(err => {{ console.error(err); process.exitCode = 1; }});
"#));
}

#[test]
fn sync_bundled_profile_upgrades_unedited_profile_and_preserves_user_edits() {
    let tmp = tempdir().unwrap();
    let store = ReaderStore::open(&tmp.path().join("reader.db"), None).unwrap();
    let v3 = BILINOVEL.replace("\"version\": 4", "\"version\": 3").replace("h1.book-name", "h1.old-only");
    store.sync_bundled_profile(&v3).unwrap();
    assert!(store.get_profile("bilinovel").unwrap().unwrap().raw_json.contains("h1.old-only"));

    // Unedited stored profile upgrades automatically to bundled v4.
    store.sync_bundled_profile(BILINOVEL).unwrap();
    assert!(store.get_profile("bilinovel").unwrap().unwrap().raw_json.contains("h1.book-name"));

    // Once user customizes via save_site_profile (creates version history), bundled sync must not overwrite it.
    let custom = BILINOVEL.replace("\"version\": 4", "\"version\": 3").replace("Bilinovel", "My Custom Bili");
    store.save_site_profile(&custom).unwrap();
    let v5 = BILINOVEL.replace("\"version\": 4", "\"version\": 5");
    store.sync_bundled_profile(&v5).unwrap();
    assert!(store.get_profile("bilinovel").unwrap().unwrap().raw_json.contains("My Custom Bili"));
}
