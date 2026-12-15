use std::fs;

use reader_core::rules::evaluate_html;
use reader_core::scripts::{build_probe_js, build_restore_js};
use reader_core::store::{resolve_data_dir, ReaderStore};
use reader_core::types::*;
use tempfile::tempdir;

#[test]
fn test_resolve_data_dir() {
    let tmp = tempdir().unwrap();
    let exe_dir = tmp.path().join("bin");
    fs::create_dir_all(&exe_dir).unwrap();
    let exe_path = exe_dir.join("shuyu.exe");
    let fallback = tmp.path().join("AppData/Roaming/Shuyu");

    // Without marker
    let (dir, is_portable) = resolve_data_dir(&exe_path, &fallback);
    assert!(!is_portable);
    assert_eq!(dir, fallback);

    // With marker
    fs::write(exe_dir.join("portable.marker"), "").unwrap();
    let (dir_p, is_portable_p) = resolve_data_dir(&exe_path, &fallback);
    assert!(is_portable_p);
    assert_eq!(dir_p, exe_dir.join("data"));
}

#[test]
fn test_bilinovel_rules_evaluation() {
    let profile_json = include_str!("../../../../site-profiles/bilinovel.json");

    // 1. Detail page
    let detail_html = r#"
    <!DOCTYPE html>
    <html>
      <head><title>魔王學院的不適任者 - Bilinovel</title></head>
      <body>
        <h1 class="book-title">  魔王學院的不適任者  </h1>
        <span class="authorname">  秋  </span>
        <div id="bookSummary">史上最強的魔王始祖，轉生就讀子孫們的學校。</div>
        <span class="bkname-body">魔王學院｜不適任者</span>
        <span class="tag-small-group">
          <a>奇幻</a>
          <a>轉生</a>
        </span>
      </body>
    </html>
    "#;
    let res = evaluate_html(profile_json, "https://www.bilinovel.net/novel/9.html", detail_html).unwrap();
    assert_eq!(res.matched_page_id.as_deref(), Some("detail"));
    assert_eq!(res.title.as_deref(), Some("魔王學院的不適任者"));
    assert_eq!(res.author.as_deref(), Some("秋"));
    assert_eq!(res.work_id_from_site.as_deref(), Some("9"));
    assert_eq!(res.identity_key.as_deref(), Some("site:bilinovel:9"));
    assert!(res.restricted_message.is_none());

    // 2. Chapter page (normal)
    let chapter_html = r#"
    <!DOCTYPE html>
    <html>
      <head><title>第一章 序幕 - Bilinovel</title></head>
      <body>
        <h1 id="atitle"> 第一章 序幕 </h1>
        <div id="acontent" style="writing-mode: vertical-rl;">
          <p>暴虐的魔王阿諾斯·波魯迪戈烏多結束了兩千年前的大戰。</p>
          <p>轉生至和平時代的魔法世界。</p>
        </div>
      </body>
    </html>
    "#;
    let res_ch = evaluate_html(profile_json, "https://www.bilinovel.net/novel/9/2041.html", chapter_html).unwrap();
    assert_eq!(res_ch.matched_page_id.as_deref(), Some("chapter"));
    assert_eq!(res_ch.title.as_deref(), Some("第一章 序幕"));
    assert_eq!(res_ch.position.chapter_id.as_deref(), Some("2041"));
    assert_eq!(res_ch.position.direction, ReadingDirection::VerticalRl);
    assert_eq!(res_ch.position.first_line_snippet.as_deref(), Some("暴虐的魔王阿諾斯·波魯迪戈烏多結束了兩千年前的大"));

    // 3. Chapter page (restricted condition)
    let restricted_html = r#"
    <!DOCTYPE html>
    <html>
      <head><title>限定章節 - Bilinovel</title></head>
      <body>
        <h1 id="atitle">VIP章節</h1>
        <div class="notice">沒有可閱讀的章節，請升級會員等級或登入。</div>
      </body>
    </html>
    "#;
    let res_res = evaluate_html(profile_json, "https://www.bilinovel.net/novel/9/9999.html", restricted_html).unwrap();
    assert!(res_res.restricted_message.is_some());
    assert_eq!(res_res.restricted_message.as_deref(), Some("The current account cannot read this chapter."));
}

#[test]
fn test_kindle_jp_rules_and_cloud_reader() {
    let profile_json = include_str!("../../../../site-profiles/kindle-jp.json");

    // 1. Amazon JP Store Detail page
    let store_html = r#"
    <!DOCTYPE html>
    <html>
      <head><title>Amazon.co.jp: 探偵はもう、死んでいる。: Kindle</title></head>
      <body>
        <span id="productTitle"> 探偵はもう、死んでいる。 (MF文庫J) </span>
        <div id="bylineInfo">
          <span class="author"><a class="a-link-normal">二語十</a></span>
          <span class="author"><a class="a-link-normal">うみぼうず</a></span>
        </div>
      </body>
    </html>
    "#;
    let res_store = evaluate_html(profile_json, "https://www.amazon.co.jp/dp/B085XQ9WZZ", store_html).unwrap();
    assert_eq!(res_store.matched_page_id.as_deref(), Some("detail"));
    assert_eq!(res_store.title.as_deref(), Some("探偵はもう、死んでいる。 (MF文庫J)"));
    assert_eq!(res_store.author.as_deref(), Some("二語十, うみぼうず"));
    assert_eq!(res_store.work_id_from_site.as_deref(), Some("B085XQ9WZZ"));
    assert_eq!(res_store.identity_key.as_deref(), Some("kindle-jp:B085XQ9WZZ"));

    // 2. Kindle Cloud Reader page
    let reader_html = r#"
    <!DOCTYPE html>
    <html>
      <head><title>探偵はもう、死んでいる。 - Kindle Cloud Reader</title></head>
      <body data-spread="paired">
        <div id="kindleReader_bookTitle">探偵はもう、死んでいる。</div>
        <div id="kindleReader_bookAuthor">二語十</div>
        <div id="kindleReader_content"></div>
        <div class="kr-footer">
          <span>位置No. 1420 / 4500 (31%)</span>
        </div>
      </body>
    </html>
    "#;
    let res_kr = evaluate_html(profile_json, "https://read.amazon.co.jp/?asin=B085XQ9WZZ", reader_html).unwrap();
    assert_eq!(res_kr.matched_page_id.as_deref(), Some("reader"));
    assert_eq!(res_kr.work_id_from_site.as_deref(), Some("B085XQ9WZZ"));
    assert_eq!(res_kr.identity_key.as_deref(), Some("kindle-jp:B085XQ9WZZ"));
    assert_eq!(res_kr.title.as_deref(), Some("探偵はもう、死んでいる。"));
    assert_eq!(res_kr.author.as_deref(), Some("二語十"));
    assert_eq!(res_kr.position.kindle_location.as_deref(), Some("1420"));
    assert_eq!(res_kr.position.precision, PositionPrecision::KindleLocation);
    assert_eq!(res_kr.position.spread_mode, SpreadMode::Paired);
}

#[test]
fn test_store_crud_and_invariants() {
    let tmp = tempdir().unwrap();
    let db_path = tmp.path().join("reader.db");
    let mut store = ReaderStore::open(&db_path, None).unwrap();

    // 1. Initial empty state
    let works = store.list_works().unwrap();
    assert!(works.is_empty());

    // 2. Upsert first source (unread -> reading by default)
    let pos1 = SourcePosition {
        chapter_id: Some("1".into()),
        chapter_title: Some("Chapter 1".into()),
        url: Some("https://www.bilinovel.net/novel/9/1.html".into()),
        paragraph_index: Some(2),
        char_offset: Some(5),
        first_line_snippet: Some("初行文字片段".into()),
        kindle_location: None,
        epub_cfi: None,
        page_number: None,
        page_ratio: None,
        content_hash: None,
        precision: PositionPrecision::FirstLine,
        direction: ReadingDirection::VerticalRl,
        spread_mode: SpreadMode::Single,
        updated_at: "2026-11-24T12:00:00.000Z".into(),
    };

    let input1 = UpsertSourceInput {
        source_id: Some("src-1".into()),
        target_work_id: None,
        relation: None,
        provider_id: "bilinovel".into(),
        identity_key: "site:bilinovel:9".into(),
        title: "魔王學院".into(),
        author: "秋".into(),
        url: "https://www.bilinovel.net/novel/9.html".into(),
        language: Some("zh-TW".into()),
        file_hash: None,
        file_size: None,
        edition_label: None,
        detected_direction: None,
        direction_pref: Some(ReadingDirection::VerticalRl),
        page_turn_direction: None,
        position: Some(pos1),
        series_name: None,
        volume_number: None,
        cover_data_url: None,
    };

    let works1 = store.upsert_source_and_position(input1).unwrap();
    assert_eq!(works1.len(), 1);
    let w1 = &works1[0];
    assert_eq!(w1.title, "魔王學院");
    assert_eq!(w1.status, WorkStatus::Reading);
    assert_eq!(w1.editions.len(), 1);
    assert_eq!(w1.editions[0].sources.len(), 1);
    assert_eq!(w1.last_read_source_id.as_deref(), Some("src-1"));

    // 3. Add second source as translation
    let pos2 = SourcePosition {
        chapter_id: None,
        chapter_title: None,
        url: Some("https://read.amazon.co.jp/?asin=B001234567".into()),
        paragraph_index: None,
        char_offset: None,
        first_line_snippet: None,
        kindle_location: Some("350".into()),
        epub_cfi: None,
        page_number: None,
        page_ratio: None,
        content_hash: None,
        precision: PositionPrecision::KindleLocation,
        direction: ReadingDirection::VerticalRl,
        spread_mode: SpreadMode::Paired,
        updated_at: "2026-11-24T13:00:00.000Z".into(),
    };

    let input2 = UpsertSourceInput {
        source_id: Some("src-2".into()),
        target_work_id: Some(w1.work_id.clone()),
        relation: Some(SourceRelation::Translation),
        provider_id: "kindle-jp".into(),
        identity_key: "kindle-jp:B001234567".into(),
        title: "魔王学院の不適合者".into(),
        author: "秋".into(),
        url: "https://www.amazon.co.jp/dp/B001234567".into(),
        language: Some("ja".into()),
        file_hash: None,
        file_size: None,
        edition_label: None,
        detected_direction: None,
        direction_pref: Some(ReadingDirection::VerticalRl),
        page_turn_direction: None,
        position: Some(pos2),
        series_name: None,
        volume_number: None,
        cover_data_url: None,
    };

    let works2 = store.upsert_source_and_position(input2).unwrap();
    assert_eq!(works2.len(), 1);
    let w2 = &works2[0];
    assert_eq!(w2.editions.len(), 2);
    assert_eq!(w2.last_read_source_id.as_deref(), Some("src-2"));

    // 4. Set status to Read
    let works3 = store.set_work_status(&w2.work_id, WorkStatus::Read).unwrap();
    assert_eq!(works3[0].status, WorkStatus::Read);

    let original = &works3[0];
    let work_id = &original.work_id;
    let updated = store
        .update_work_details(work_id, " Revised title ", " Revised author ", " Series ", " 2 ", Some(WorkStatus::Reading))
        .unwrap();
    let mut expected = original.clone();
    expected.title = "Revised title".into();
    expected.author = "Revised author".into();
    expected.series_id = updated[0].series_id.clone();
    assert!(expected.series_id.is_some());
    expected.series_name = Some("Series".into());
    expected.volume_number = Some("2".into());
    expected.status = WorkStatus::Reading;
    assert_eq!(updated, vec![expected.clone()]);

    let reopened = ReaderStore::open(&db_path, None).unwrap();
    assert_eq!(reopened.get_work(work_id).unwrap(), Some(expected.clone()));
    assert!(matches!(
        store.update_work_details(work_id, "　 ", "", "", "", None),
        Err(reader_core::CoreError::BlankWorkTitle)
    ));
    assert!(matches!(
        store.update_work_details("missing", "Title", "", "", "", None),
        Err(reader_core::CoreError::NotFound(_))
    ));
    assert_eq!(store.get_work(work_id).unwrap(), Some(expected.clone()));

    let cleared = store
        .update_work_details(work_id, "Revised title", " ", " ", " ", None)
        .unwrap();
    expected.author.clear();
    expected.series_id = None;
    expected.series_name = None;
    expected.volume_number = None;
    assert_eq!(cleared, vec![expected]);

    store.set_work_status(work_id, WorkStatus::Read).unwrap();

    // 5. Detach src-2 into its own work
    let works4 = store.detach_source("src-2").unwrap();
    assert_eq!(works4.len(), 2);

    let src1_work = works4.iter().find(|w| w.editions.iter().any(|e| e.sources.iter().any(|s| s.source_id == "src-1"))).unwrap();
    let src2_work = works4.iter().find(|w| w.editions.iter().any(|e| e.sources.iter().any(|s| s.source_id == "src-2"))).unwrap();

    assert_ne!(src1_work.work_id, src2_work.work_id);
    assert_eq!(src2_work.status, WorkStatus::Read); // Inherits previous status
    let src2_record = &src2_work.editions[0].sources[0];
    assert_eq!(src2_record.position.as_ref().unwrap().kindle_location.as_deref(), Some("350"));

    // 6. Test Stage1Check save & list
    let checks = store.save_stage1_check("windows", "bilinovel", Stage1Capability::ExtractMetadata, CheckStatus::Pass, "Tested with chapter 2041").unwrap();
    assert_eq!(checks.len(), 1);
    assert_eq!(checks[0].capability, Stage1Capability::ExtractMetadata);
    assert_eq!(checks[0].status, CheckStatus::Pass);
}

#[test]
fn shelf_tags_follow_series_id_across_renames_and_split_spaces() {
    use ShelfTagScope::{SeriesId, Volume};
    let tmp = tempdir().unwrap();
    let path = tmp.path().join("shelf.db");
    let store = ReaderStore::open(&path, None).unwrap();
    // Includes leading U+FEFF (BOM) and full-width spaces to verify consistent key normalization.
    rusqlite::Connection::open(&path).unwrap().execute_batch(
        "INSERT INTO works(work_id,title,series_name,created_at,updated_at) VALUES
            ('a','First','\u{feff}　旅途 ',1,1), ('b','Second','旅途',2,2), ('c','Single',NULL,3,3);"
    ).unwrap();
    drop(store);
    let mut store = ReaderStore::open(&path, None).unwrap();

    let before = store.list_works().unwrap();
    assert!(before.iter().all(|w| w.series_tags.is_empty() && w.volume_tags.is_empty()));
    let series_id = before
        .iter()
        .find(|w| w.work_id == "a")
        .unwrap()
        .series_id
        .clone()
        .expect("series_id backfilled on open");
    assert_eq!(
        before.iter().find(|w| w.work_id == "b").unwrap().series_id.as_deref(),
        Some(series_id.as_str())
    );
    let series: ShelfTagScope =
        serde_json::from_value(serde_json::json!({"seriesId": series_id})).unwrap();

    // Spaces are forbidden inside tags and split into separate tags.
    store
        .set_shelf_tags("a", series.clone(), &[" 風景 sci fi ".into(), "".into(), "風景".into()])
        .unwrap();
    let tagged = store.set_shelf_tags("b", Volume, &["重讀 精選".into()]).unwrap();
    assert!(tagged.iter().map(|w| &w.work_id).eq(before.iter().map(|w| &w.work_id)));
    let first = tagged.iter().find(|w| w.work_id == "a").unwrap();
    assert_eq!(first.series_tags, ["風景", "sci", "fi"]);
    assert!(first.volume_tags.is_empty());
    assert!(tagged.iter().find(|w| w.work_id == "c").unwrap().series_tags.is_empty());
    assert!(store.set_shelf_tags("c", series.clone(), &["無系列".into()]).is_err());
    assert!(store.set_shelf_tags("missing", Volume, &[]).is_err());

    // Renaming the series keeps the same series_id and carries all series tags with zero tag rewrites.
    let renamed = store.rename_series(&series_id, "旅途（文庫版）").unwrap();
    for id in ["a", "b"] {
        let w = renamed.iter().find(|w| w.work_id == id).unwrap();
        assert_eq!(w.series_id.as_deref(), Some(series_id.as_str()));
        assert_eq!(w.series_name.as_deref(), Some("旅途（文庫版）"));
        assert_eq!(w.series_tags, ["風景", "sci", "fi"]);
    }
    assert!(matches!(
        store.rename_series(&series_id, "  "),
        Err(reader_core::CoreError::BlankSeriesName)
    ));

    drop(store);
    let mut store = ReaderStore::open(&path, None).unwrap();
    let second = store.get_work("b").unwrap().unwrap();
    let payload = serde_json::to_value(second).unwrap();
    assert_eq!(payload["seriesTags"], serde_json::json!(["風景", "sci", "fi"]));
    assert_eq!(payload["volumeTags"], serde_json::json!(["重讀", "精選"]));

    // Moving b out of a 2-volume series to a new series keeps b's volume tags and leaves a's series tags.
    store.set_shelf_tags("b", series.clone(), &["旅行".into(), "散文".into()]).unwrap();
    store.update_work_details("b", "Second", "", "新系列", "2", None).unwrap();
    assert!(store.set_shelf_tags("b", series.clone(), &["stale".into()]).is_err());
    let moved = store.get_work("b").unwrap().unwrap();
    assert!(moved.series_tags.is_empty());
    assert_eq!(moved.volume_tags, ["重讀", "精選"]);
    let new_sid = moved.series_id.clone().unwrap();
    assert_ne!(new_sid, series_id);
    // Tagging the 1-volume series then renaming it via update_work_details carries its tags in place.
    store.set_shelf_tags("b", SeriesId(new_sid.clone()), &["單冊系列".into()]).unwrap();
    store.update_work_details("b", "Second", "", "新系列改名", "2", None).unwrap();
    let renamed_single = store.get_work("b").unwrap().unwrap();
    assert_eq!(renamed_single.series_id.as_deref(), Some(new_sid.as_str()));
    assert_eq!(renamed_single.series_tags, ["單冊系列"]);

    // Adding c into the original series inherits its tags; clearing all removes tags cleanly.
    store.update_work_details("c", "Single", "", "旅途（文庫版）", "3", None).unwrap();
    assert_eq!(store.get_work("c").unwrap().unwrap().series_tags, ["旅行", "散文"]);
    store.set_shelf_tags("c", series, &[]).unwrap();
    store.set_shelf_tags("b", SeriesId(new_sid), &[]).unwrap();
    let cleared = store.set_shelf_tags("b", Volume, &[" ".into()]).unwrap();
    assert!(cleared.iter().all(|w| w.series_tags.is_empty() && w.volume_tags.is_empty()));
}

#[test]
fn test_script_builders() {
    let probe_js = build_probe_js(None, "bilinovel");
    assert!(probe_js.contains("PROVIDER_ID = \"bilinovel\""));
    assert!(probe_js.contains("writingMode"));
    assert!(probe_js.contains("first-line"));

    let pos = SourcePosition {
        chapter_id: Some("123".into()),
        chapter_title: Some("Intro".into()),
        url: Some("https://example.com".into()),
        paragraph_index: Some(3),
        char_offset: Some(10),
        first_line_snippet: Some("snippet".into()),
        kindle_location: Some("42".into()),
        epub_cfi: None,
        page_number: None,
        page_ratio: None,
        content_hash: None,
        precision: PositionPrecision::FirstLine,
        direction: ReadingDirection::VerticalRl,
        spread_mode: SpreadMode::Single,
        updated_at: "2026-11-24T00:00:00Z".into(),
    };
    let restore_js = build_restore_js("kindle-jp", &pos);
    assert!(restore_js.contains("kindle-goto"));
    assert!(restore_js.contains("PROVIDER_ID = \"kindle-jp\""));
}
