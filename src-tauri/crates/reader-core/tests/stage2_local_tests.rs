use std::fs::{self, File};
use std::io::Write;
use std::path::Path;

use encoding_rs::{BIG5, SHIFT_JIS};
use lopdf::{dictionary, Document as PdfDocument, Object, Stream};
use reader_core::local::{
    detect_language_from_text, extract_epub_cover, extract_series_and_volume, inspect_local_file,
    load_epub_chapter, load_epub_chapter_with_manifest, load_epub_manifest, load_txt_document,
    normalize_language_tag, read_epub_image_asset, validate_isbn,
};
use reader_core::{
    CandidateMatchKind, IdentifierQuality, PageTurnDirection, PositionPrecision, ReaderHudMetric,
    ReaderStore, ReadingDirection, ReaderFontFamily, ReaderSettings, SourcePosition, SourceRelation,
    SpreadMode, UpsertSourceInput, WorkStatus,
};
use rusqlite::Connection;
use tempfile::tempdir;
use zip::write::SimpleFileOptions;
use zip::ZipWriter;

fn build_test_epub(
    path: &Path,
    identifiers: &[(&str, &str)],
    ppd: Option<&str>,
    css: &str,
    chapter_body_extra: &str,
) {
    let file = File::create(path).unwrap();
    let mut zip = ZipWriter::new(file);
    let opts = SimpleFileOptions::default();

    zip.start_file("mimetype", opts).unwrap();
    zip.write_all(b"application/epub+zip").unwrap();

    zip.start_file("META-INF/container.xml", opts).unwrap();
    zip.write_all(
        br#"<?xml version="1.0" encoding="UTF-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>"#,
    )
    .unwrap();

    let id_xml: String = identifiers
        .iter()
        .map(|(id, val)| format!(r#"<dc:identifier id="{id}">{val}</dc:identifier>"#))
        .collect::<Vec<_>>()
        .join("\n    ");
    let ppd_attr = ppd
        .map(|d| format!(r#" page-progression-direction="{d}""#))
        .unwrap_or_default();

    let opf = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="bookid">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>沿岸夜車</dc:title>
    <dc:creator>夏目遙</dc:creator>
    <dc:language>zh-Hant</dc:language>
    {id_xml}
  </metadata>
  <manifest>
    <item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>
    <item id="style" href="styles/main.css" media-type="text/css"/>
    <item id="img1" href="images/dot.png" media-type="image/png" properties="cover-image"/>
    <item id="ch1" href="text/ch1.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine{ppd_attr}>
    <itemref idref="ch1" properties="page-spread-left"/>
  </spine>
</package>"#
    );
    zip.start_file("OEBPS/content.opf", opts).unwrap();
    zip.write_all(opf.as_bytes()).unwrap();

    zip.start_file("OEBPS/nav.xhtml", opts).unwrap();
    zip.write_all(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops">
<body>
  <nav epub:type="toc"><ol><li><a href="text/ch1.xhtml">第一章　登車</a></li></ol></nav>
</body>
</html>"#
            .as_bytes(),
    )
    .unwrap();

    zip.start_file("OEBPS/styles/main.css", opts).unwrap();
    zip.write_all(css.as_bytes()).unwrap();

    // Minimal 1x1 transparent PNG bytes
    let png_bytes: [u8; 67] = [
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00,
        0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49,
        0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];
    zip.start_file("OEBPS/images/dot.png", opts).unwrap();
    zip.write_all(&png_bytes).unwrap();

    let chapter_content = if chapter_body_extra == "__image_only__" {
        "<img src=\"../images/dot.png\" />".to_string()
    } else {
        format!(
            "<p>fixture text fixture text fixture text</p><img src=\"../images/dot.png\" onload=\"alert(1)\"/><script>window.evil = true;</script>{chapter_body_extra}"
        )
    };
    let ch1 = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<html xmlns="http://www.w3.org/1999/xhtml">
<head><title>第一章　登車</title></head>
<body>
  {chapter_content}
</body>
</html>"#
    );
    zip.start_file("OEBPS/text/ch1.xhtml", opts).unwrap();
    zip.write_all(ch1.as_bytes()).unwrap();
    zip.finish().unwrap();
}

fn encode_pdf_utf16be(s: &str) -> Vec<u8> {
    let mut out = vec![0xFE, 0xFF];
    for u in s.encode_utf16() {
        out.push((u >> 8) as u8);
        out.push((u & 0xFF) as u8);
    }
    out
}

fn build_test_pdf(
    path: &Path,
    title_utf16: Option<&str>,
    direction: Option<&[u8]>,
    isbn_subject: Option<&str>,
) {
    let mut doc = PdfDocument::with_version("1.5");
    let pages_id = doc.new_object_id();
    let contents_id = doc.add_object(Stream::new(dictionary! {}, b"BT ET".to_vec()));
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
        "Contents" => contents_id,
    });
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page_id.into()],
            "Count" => 1,
        }),
    );

    let mut catalog = dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    };
    if let Some(dir_name) = direction {
        let vp_id = doc.add_object(dictionary! {
            "Direction" => Object::Name(dir_name.to_vec()),
        });
        catalog.set("ViewerPreferences", vp_id);
    }
    let catalog_id = doc.add_object(catalog);
    doc.trailer.set("Root", catalog_id);

    if title_utf16.is_some() || isbn_subject.is_some() {
        let mut info = lopdf::Dictionary::new();
        if let Some(t) = title_utf16 {
            info.set("Title", Object::string_literal(encode_pdf_utf16be(t)));
        }
        if let Some(sub) = isbn_subject {
            info.set("Subject", Object::string_literal(sub.as_bytes().to_vec()));
        }
        let info_id = doc.add_object(info);
        doc.trailer.set("Info", info_id);
    }

    doc.save(path).unwrap();
}

#[test]
fn stage2_language_and_series_detection() {
    assert_eq!(normalize_language_tag(" ja-JP ").as_deref(), Some("ja"));
    assert_eq!(normalize_language_tag("zh_TW").as_deref(), Some("zh-Hant"));
    assert_eq!(normalize_language_tag("zh-CN").as_deref(), Some("zh-Hans"));
    assert_eq!(detect_language_from_text("これは日本語の文章です。ひらがなとカタカナを含みます。").as_deref(), Some("ja"));
    assert_eq!(detect_language_from_text("繁體中文閱讀學習書籍門戶臺灣").as_deref(), Some("zh-Hant"));
    assert_eq!(detect_language_from_text("简体中文阅读学习书籍门口台湾").as_deref(), Some("zh-Hans"));
    assert_eq!(detect_language_from_text("This is a sample English paragraph for language detection.").as_deref(), Some("en"));

    let (series, volume) = extract_series_and_volume(
        "はにとらっ！～召喚勇者をハメるハニートラップ包囲網～（ブレイブ文庫）３",
        None,
        None,
    );
    assert_eq!(series.as_deref(), Some("はにとらっ！～召喚勇者をハメるハニートラップ包囲網～"));
    assert_eq!(volume.as_deref(), Some("3"));
    assert_eq!(extract_series_and_volume("Novel Vol. 2.5", None, None).1.as_deref(), Some("2.5"));
    assert_eq!(extract_series_and_volume("Book 第12話", None, None).1.as_deref(), Some("12"));
    assert_eq!(extract_series_and_volume("Title", Some("OPF Series"), Some("4")).0.as_deref(), Some("OPF Series"));
}

#[test]
fn stage2_epub_toc_spine_weights_and_cover() {
    let tmp = tempdir().unwrap();
    let path = tmp.path().join("cover.epub");
    build_test_epub(&path, &[], None, "", "<p>豬ｷ鬚ｨ蝨ｨ蜊∽ｸ鮟樣℃蠕瑚ｮ雁ｾ怜ｮ蛾撩縲・/p><img src=\"../images/dot.png\" onload=\"alert(1)\"/><script>window.evil = true;</script>");

    let manifest = load_epub_manifest(&path).unwrap();
    assert_eq!(manifest.toc.len(), 1);
    assert!(manifest.spine[0].char_count > 0);
    assert!(!manifest.spine[0].is_image_only);
    assert_eq!(manifest.spine[0].spread_property.as_deref(), Some("page-spread-left"));
    assert_eq!(manifest.total_chars, manifest.spine[0].char_count);
    let chapter = load_epub_chapter(&path, 0).unwrap();
    assert_eq!(chapter.title, "第一章　登車");
    assert_eq!(chapter.spread_property.as_deref(), Some("page-spread-left"));
    assert_eq!(chapter.char_count, manifest.spine[0].char_count);
    let (cover, mime) = extract_epub_cover(&path).unwrap();
    assert_eq!(mime, "image/png");
    assert!(!cover.is_empty());
    assert!(inspect_local_file(&path).unwrap().cover_data_url.unwrap().starts_with("data:image/png;base64,"));
}

#[test]
fn stage2_image_only_epub_chapter_is_marked() {
    let tmp = tempdir().unwrap();
    let path = tmp.path().join("image-only.epub");
    build_test_epub(&path, &[], None, "", "__image_only__");
    let manifest = load_epub_manifest(&path).unwrap();
    assert!(manifest.spine[0].is_image_only);
    assert!(manifest.spine[0].char_count < 20);
    assert!(load_epub_chapter(&path, 0).unwrap().is_image_only);
}

#[test]
fn stage2_svg_wrapped_illustration_pages_inline_xlink_and_mark_image_only() {
    let tmp = tempdir().unwrap();
    let path = tmp.path().join("svg-illustrations.epub");
    let file = File::create(&path).unwrap();
    let mut zip = ZipWriter::new(file);
    let opts = SimpleFileOptions::default();

    zip.start_file("mimetype", opts).unwrap();
    zip.write_all(b"application/epub+zip").unwrap();

    zip.start_file("META-INF/container.xml", opts).unwrap();
    zip.write_all(
        br#"<?xml version="1.0" encoding="UTF-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles>
</container>"#,
    )
    .unwrap();

    zip.start_file("OEBPS/content.opf", opts).unwrap();
    zip.write_all(
        br#"<?xml version="1.0" encoding="utf-8"?>
<package version="3.0" unique-identifier="ASIN" xmlns="http://www.idpf.org/2007/opf">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>SVG Illustration Fixture</dc:title>
    <dc:language>zh-CN</dc:language>
    <dc:identifier id="ASIN">B07S2TVM4F</dc:identifier>
  </metadata>
  <manifest>
    <item href="Text/p-cover.xhtml" id="p-cover" media-type="application/xhtml+xml" properties="svg" />
    <item href="Text/p-fmatter-001.xhtml" id="p-fmatter-001" media-type="application/xhtml+xml" properties="svg" />
    <item href="Text/p-fmatter-002.xhtml" id="p-fmatter-002" media-type="application/xhtml+xml" properties="svg" />
    <item href="Text/p-fmatter-003.xhtml" id="p-fmatter-003" media-type="application/xhtml+xml" properties="svg" />
    <item href="Text/p-gallery.xhtml" id="p-gallery" media-type="application/xhtml+xml" />
    <item href="Images/embed0000_HD.jpg" id="img0" media-type="image/jpeg" />
    <item href="Images/embed0001_HD.jpg" id="img1" media-type="image/jpeg" />
  </manifest>
  <spine>
    <itemref linear="yes" idref="p-cover" properties="rendition:layout-pre-paginated rendition:spread-none rendition:page-spread-center" />
    <itemref linear="yes" idref="p-fmatter-001" properties="rendition:layout-pre-paginated rendition:spread-none rendition:page-spread-center" />
    <itemref linear="yes" idref="p-fmatter-002" properties="rendition:layout-pre-paginated rendition:spread-none rendition:page-spread-center" />
    <itemref linear="yes" idref="p-fmatter-003" properties="rendition:layout-pre-paginated rendition:spread-none rendition:page-spread-center" />
    <itemref linear="yes" idref="p-gallery" />
  </spine>
</package>"#,
    )
    .unwrap();

    for img_name in ["OEBPS/Images/embed0000_HD.jpg", "OEBPS/Images/embed0001_HD.jpg"] {
        zip.start_file(img_name, opts).unwrap();
        zip.write_all(&[0xFF, 0xD8, 0xFF, 0xD9]).unwrap();
    }

    let svg_pages = [
        ("OEBPS/Text/p-cover.xhtml", "1441", "2048", "../Images/embed0000_HD.jpg"),
        ("OEBPS/Text/p-fmatter-001.xhtml", "1441", "2048", "../Images/embed0000_HD.jpg"),
        ("OEBPS/Text/p-fmatter-002.xhtml", "2048", "1456", "../Images/embed0001_HD.jpg"),
        ("OEBPS/Text/p-fmatter-003.xhtml", "1441", "2048", "../Images/embed0000_HD.jpg"),
    ];
    for (name, w, h, href) in svg_pages {
        zip.start_file(name, opts).unwrap();
        let xhtml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml">
<body>
  <div class="main">
    <svg xmlns="http://www.w3.org/2000/svg" version="1.1" xmlns:xlink="http://www.w3.org/1999/xlink" width="100%" height="100%" viewBox="0 0 {w} {h}">
      <image width="{w}" height="{h}" xlink:href="{href}" />
    </svg>
  </div>
</body>
</html>"#
        );
        zip.write_all(xhtml.as_bytes()).unwrap();
    }

    zip.start_file("OEBPS/Text/p-gallery.xhtml", opts).unwrap();
    zip.write_all(
        br#"<?xml version="1.0" encoding="UTF-8"?>
<html xmlns="http://www.w3.org/1999/xhtml"><body><div class="main">
<p><img src="../Images/embed0000_HD.jpg" alt="" /></p>
<p><img src="../Images/embed0001_HD.jpg" alt="" /></p>
</div></body></html>"#,
    )
    .unwrap();
    zip.finish().unwrap();

    let manifest = load_epub_manifest(&path).unwrap();
    assert_eq!(manifest.spine.len(), 5);
    for idx in 0..4 {
        assert!(manifest.spine[idx].is_image_only, "spine {idx} should be image-only");
        assert_eq!(manifest.spine[idx].char_count, 0);
        let ch = load_epub_chapter(&path, idx).unwrap();
        assert!(ch.is_image_only);
        assert!(ch.html.contains("viewBox="), "spine {idx} lost SVG viewBox");
        assert!(ch.html.contains("data:image/jpeg;base64,"), "spine {idx} failed to inline xlink:href image");
    }
    assert!(!manifest.spine[4].is_image_only, "multi-image gallery should not collapse into single image-only stage");
    let gallery = load_epub_chapter(&path, 4).unwrap();
    assert_eq!(gallery.html.matches("data:image/jpeg;base64,").count(), 2);
}

#[test]
fn stage2_settings_and_cover_persist_across_reopen() {
    let tmp = tempdir().unwrap();
    let db_path = tmp.path().join("settings.db");
    let cover = "data:image/png;base64,iVBORw0KGgo=";
    let work_id;
    {
        let mut store = ReaderStore::open(&db_path, None).unwrap();
        let mut settings = ReaderSettings {
            font_size: 42,
            font_family: ReaderFontFamily::Sans,
            ..Default::default()
        };
        settings.clamp();
        assert_eq!(settings.font_size, 28);
        store.save_reader_settings(ReaderSettings {
            font_size: 23,
            font_family: ReaderFontFamily::Sans,
            ..Default::default()
        }).unwrap();
        let works = store.upsert_source_and_position(UpsertSourceInput {
            source_id: None,
            target_work_id: None,
            relation: None,
            provider_id: "local-txt".into(),
            identity_key: String::new(),
            title: "Stored work".into(),
            author: String::new(),
            url: "sample.txt".into(),
            language: Some("en".into()),
            file_hash: None,
            file_size: None,
            edition_label: None,
            detected_direction: None,
            direction_pref: None,
            page_turn_direction: Some(PageTurnDirection::Ltr),
            position: None,
            series_name: Some("Stored series".into()),
            volume_number: Some("2".into()),
            cover_data_url: None,
        }).unwrap();
        work_id = works[0].work_id.clone();
        let updated = store.save_work_cover(&work_id, cover).unwrap();
        assert_eq!(updated[0].cover_data_url.as_deref(), Some(cover));
        assert_eq!(updated[0].series_name.as_deref(), Some("Stored series"));
        assert_eq!(updated[0].volume_number.as_deref(), Some("2"));
    }
    let store = ReaderStore::open(&db_path, None).unwrap();
    assert_eq!(
        store.get_reader_settings().unwrap(),
        ReaderSettings {
            font_size: 23,
            font_family: ReaderFontFamily::Sans,
            ..Default::default()
        }
    );
    let work = store.get_work(&work_id).unwrap().unwrap();
    assert_eq!(work.cover_data_url.as_deref(), Some(cover));
    assert_eq!(
        work.editions[0].sources[0].page_turn_direction,
        PageTurnDirection::Ltr
    );
}

#[test]
fn stage2_reader_settings_hud_defaults_and_clamping() {
    let legacy: ReaderSettings =
        serde_json::from_str(r#"{"fontSize":20,"fontFamily":"sans","pageTurnDirection":"ltr"}"#).unwrap();
    assert_eq!(legacy.font_size, 20);
    assert_eq!(legacy.font_family, ReaderFontFamily::Sans);
    assert!(legacy.hud_enabled);
    assert_eq!(
        legacy.hud_metrics,
        vec![ReaderHudMetric::Clock, ReaderHudMetric::ContinuousTime]
    );
    assert!(legacy.reminders_enabled);
    assert_eq!(legacy.rest_reminder_minutes, 45);

    let tmp = tempdir().unwrap();
    let db_path = tmp.path().join("hud-settings.db");
    let store = ReaderStore::open(&db_path, None).unwrap();
    store
        .save_reader_settings(ReaderSettings {
            font_size: 19,
            font_family: ReaderFontFamily::Serif,
            hud_enabled: true,
            hud_metrics: vec![
                ReaderHudMetric::Battery,
                ReaderHudMetric::Clock,
                ReaderHudMetric::Battery,
                ReaderHudMetric::ReadSpeed,
            ],
            reminders_enabled: true,
            rest_reminder_minutes: 999,
        })
        .unwrap();
    let clamped = store.get_reader_settings().unwrap();
    assert_eq!(
        clamped.hud_metrics,
        vec![ReaderHudMetric::Battery, ReaderHudMetric::Clock]
    );
    assert_eq!(clamped.rest_reminder_minutes, 180);

    store
        .save_reader_settings(ReaderSettings {
            font_size: 18,
            font_family: ReaderFontFamily::Serif,
            hud_enabled: false,
            hud_metrics: vec![],
            reminders_enabled: false,
            rest_reminder_minutes: 0,
        })
        .unwrap();
    let disabled = store.get_reader_settings().unwrap();
    assert!(!disabled.hud_enabled);
    assert!(disabled.hud_metrics.is_empty());
    assert!(!disabled.reminders_enabled);
    assert_eq!(disabled.rest_reminder_minutes, 0);
}

#[test]
fn test_isbn_and_epub_inspection_and_sanitization() {
    assert_eq!(validate_isbn("urn:isbn:978-986-477-001-4").as_deref(), Some("9789864770014"));
    assert_eq!(validate_isbn("978-986-477-001-9"), None);

    let tmp = tempdir().unwrap();

    // 1. Valid ISBN + spine rtl + image + script sanitization
    let epub_isbn = tmp.path().join("isbn.epub");
    build_test_epub(
        &epub_isbn,
        &[("bookid", "urn:isbn:978-986-477-001-4")],
        Some("rtl"),
        "body { font-size: 1em; }",
        "",
    );
    let insp = inspect_local_file(&epub_isbn).unwrap();
    assert_eq!(insp.title.as_deref(), Some("沿岸夜車"));
    assert_eq!(insp.author.as_deref(), Some("夏目遙"));
    assert_eq!(insp.identity_key.as_deref(), Some("isbn:9789864770014"));
    assert_eq!(insp.identifier_quality, IdentifierQuality::Isbn);
    assert_eq!(insp.detected_direction, Some(ReadingDirection::VerticalRl));
    assert!(!insp.metadata_incomplete);

    let manifest = load_epub_manifest(&epub_isbn).unwrap();
    assert_eq!(manifest.spine.len(), 1);
    assert_eq!(manifest.spine[0].title, "第一章　登車");

    let ch = load_epub_chapter(&epub_isbn, 0).unwrap();
    assert!(ch.html.contains("data:image/png;base64,"));
    assert!(!ch.html.contains("<script"));
    assert!(!ch.html.contains("onload="));

    // Verify fast cached-manifest path with custom protocol URL prefix (no Base64 bloat) + raw asset reader
    let ch_proto = load_epub_chapter_with_manifest(
        &epub_isbn,
        &manifest,
        0,
        Some("http://epub.localhost/src1/deadbeef"),
    )
    .unwrap();
    assert!(!ch_proto.html.contains("data:image/"));
    assert!(ch_proto.html.contains("http://epub.localhost/src1/deadbeef/OEBPS/images/dot.png"));
    assert!(!ch_proto.html.contains("<script"));
    assert!(!ch_proto.html.contains("onload="));
    assert_eq!(ch_proto.plain_text_len, ch.plain_text_len);

    let (asset_bytes, asset_mime) = read_epub_image_asset(&epub_isbn, "OEBPS/images/dot.png").unwrap();
    assert_eq!(asset_mime, "image/png");
    assert!(!asset_bytes.is_empty());
    // Non-image entries must be rejected by read_epub_image_asset
    assert!(read_epub_image_asset(&epub_isbn, "OEBPS/text/ch1.xhtml").is_err());
    assert!(read_epub_image_asset(&epub_isbn, "META-INF/container.xml").is_err());

    // 2. Placeholder ID rejection + CSS vertical-rl detection without spine attribute
    let epub_placeholder = tmp.path().join("placeholder.epub");
    build_test_epub(
        &epub_placeholder,
        &[("bookid", "urn:uuid:00000000-0000-0000-0000-000000000000"), ("alt", "unknown")],
        None,
        "html { writing-mode: vertical-rl; }",
        "",
    );
    let insp2 = inspect_local_file(&epub_placeholder).unwrap();
    assert_eq!(insp2.identity_key, None);
    assert_eq!(insp2.identifier_quality, IdentifierQuality::None);
    assert!(insp2.metadata_incomplete);
    assert_eq!(insp2.detected_direction, Some(ReadingDirection::VerticalRl));
}

#[test]
fn test_pdf_metadata_and_directions() {
    let tmp = tempdir().unwrap();

    let pdf_rtl = tmp.path().join("rtl.pdf");
    build_test_pdf(
        &pdf_rtl,
        Some("島的另一面"),
        Some(b"R2L"),
        Some("ISBN 978-986-477-001-4"),
    );
    let insp_rtl = inspect_local_file(&pdf_rtl).unwrap();
    assert_eq!(insp_rtl.title.as_deref(), Some("島的另一面"));
    assert_eq!(insp_rtl.detected_direction, Some(ReadingDirection::VerticalRl));
    assert_eq!(insp_rtl.identity_key.as_deref(), Some("isbn:9789864770014"));
    assert_eq!(insp_rtl.page_count, Some(1));
    assert!(!insp_rtl.metadata_incomplete);

    let pdf_ltr_incomplete = tmp.path().join("ltr.pdf");
    build_test_pdf(&pdf_ltr_incomplete, None, Some(b"L2R"), None);
    let insp_ltr = inspect_local_file(&pdf_ltr_incomplete).unwrap();
    assert_eq!(insp_ltr.detected_direction, Some(ReadingDirection::HorizontalTb));
    assert!(insp_ltr.metadata_incomplete);
}

#[test]
fn test_txt_encodings_and_no_auto_metadata() {
    let tmp = tempdir().unwrap();

    // Big5 TXT
    let big5_path = tmp.path().join("big5.txt");
    let sample_tc = "第一章　海邊的車站\r\n海風在十一點過後變得安靜，遠處燈塔亮起。\r\n";
    let (big5_bytes, _, _) = BIG5.encode(sample_tc);
    fs::write(&big5_path, &big5_bytes).unwrap();

    let insp_b5 = inspect_local_file(&big5_path).unwrap();
    assert_eq!(insp_b5.title, None);
    assert_eq!(insp_b5.identity_key, None);
    assert!(insp_b5.metadata_incomplete);
    assert_eq!(insp_b5.detected_direction, None);

    let doc_b5 = load_txt_document(&big5_path).unwrap();
    assert!(doc_b5.sections[0].paragraphs.iter().any(|p| p.text.contains("海風在十一點過後")));

    // Shift_JIS TXT
    let sjis_path = tmp.path().join("sjis.txt");
    let sample_jp = "夜汽車の窓から海が見える。";
    let (sjis_bytes, _, _) = SHIFT_JIS.encode(sample_jp);
    fs::write(&sjis_path, &sjis_bytes).unwrap();
    let doc_sjis = load_txt_document(&sjis_path).unwrap();
    assert!(doc_sjis.sections[0].paragraphs[0].text.contains("夜汽車"));
}

#[test]
fn test_stage1_migration_and_local_identity_workflows() {
    let tmp = tempdir().unwrap();
    let db_path = tmp.path().join("legacy_stage1.db");

    // Create a Stage 1 schema DB without Stage 2 columns and insert a Stage 1 record
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            r#"
            CREATE TABLE works (
                work_id TEXT PRIMARY KEY, title TEXT NOT NULL, author TEXT NOT NULL DEFAULT '',
                status TEXT NOT NULL DEFAULT 'unread', last_read_source_id TEXT, last_read_at TEXT,
                created_at TEXT NOT NULL, updated_at TEXT NOT NULL
            );
            CREATE TABLE editions (
                edition_id TEXT PRIMARY KEY, work_id TEXT NOT NULL, label TEXT NOT NULL,
                language TEXT, sort_order INTEGER NOT NULL DEFAULT 0, created_at TEXT NOT NULL
            );
            CREATE TABLE sources (
                source_id TEXT PRIMARY KEY, edition_id TEXT NOT NULL, work_id TEXT NOT NULL,
                provider_id TEXT NOT NULL, identity_key TEXT NOT NULL, title TEXT NOT NULL,
                author TEXT NOT NULL DEFAULT '', url TEXT NOT NULL, language TEXT,
                direction_pref TEXT NOT NULL DEFAULT 'vertical-rl', created_at TEXT NOT NULL, updated_at TEXT NOT NULL
            );
            CREATE TABLE source_positions (
                source_id TEXT PRIMARY KEY, chapter_id TEXT, chapter_title TEXT, url TEXT,
                paragraph_index INTEGER, char_offset INTEGER, first_line_snippet TEXT,
                kindle_location TEXT, precision TEXT NOT NULL, direction TEXT NOT NULL,
                spread_mode TEXT NOT NULL, updated_at TEXT NOT NULL
            );
            INSERT INTO works VALUES ('w1', 'Stage1 Book', 'Author', 'reading', 's1', '2026-11-24T00:00:00Z', '2026-11-24T00:00:00Z', '2026-11-24T00:00:00Z');
            INSERT INTO editions VALUES ('e1', 'w1', '原版', NULL, 0, '2026-11-24T00:00:00Z');
            INSERT INTO sources VALUES ('s1', 'e1', 'w1', 'bilinovel', 'site:bilinovel:9', 'Stage1 Book', 'Author', 'https://www.bilinovel.net/novel/9.html', NULL, 'vertical-rl', '2026-11-24T00:00:00Z', '2026-11-24T00:00:00Z');
            INSERT INTO source_positions VALUES ('s1', '2041', 'Ch1', 'https://www.bilinovel.net/novel/9/2041.html', 2, 0, '首行', NULL, 'first-line', 'vertical-rl', 'single', '2026-11-24T00:00:00Z');
            "#,
        )
        .unwrap();
    }

    // Reopen with Stage 2 ReaderStore -> idempotent migration keeps Stage 1 rows intact
    let mut store = ReaderStore::open(&db_path, None).unwrap();
    let works = store.list_works().unwrap();
    assert_eq!(works.len(), 1);
    assert_eq!(works[0].editions[0].sources[0].source_id, "s1");

    // Add a local EPUB source (initial unread until opened/position saved)
    let epub_works = store
        .upsert_source_and_position(UpsertSourceInput {
            source_id: Some("loc-epub-1".into()),
            target_work_id: None,
            relation: None,
            provider_id: "local-epub".into(),
            identity_key: "isbn:9789864770014".into(),
            title: "沿岸夜車".into(),
            author: "夏目遙".into(),
            url: "D:\\books\\night-train.epub".into(),
            language: Some("zh-Hant".into()),
            file_hash: Some("hash-aaa".into()),
            file_size: Some(1024),
            edition_label: Some("台版".into()),
            detected_direction: Some(ReadingDirection::VerticalRl),
            direction_pref: Some(ReadingDirection::VerticalRl),
            page_turn_direction: None,
            position: None,
            series_name: None,
            volume_number: None,
            cover_data_url: None,
        })
        .unwrap();
    let epub_work = epub_works.iter().find(|w| w.title == "沿岸夜車").unwrap();
    assert_eq!(epub_work.status, WorkStatus::Unread);

    // Saving position transitions unread -> reading
    let after_save = store
        .save_local_position(
            "loc-epub-1",
            SourcePosition {
                chapter_id: Some("0".into()),
                chapter_title: Some("第一章".into()),
                url: Some("D:\\books\\night-train.epub".into()),
                paragraph_index: Some(1),
                char_offset: Some(12),
                first_line_snippet: Some("海風在十一點過後".into()),
                kindle_location: None,
                epub_cfi: Some("epubcfi(/6/2!/4/2/1:12)".into()),
                page_number: None,
                page_ratio: None,
                content_hash: Some("hash-aaa".into()),
                precision: PositionPrecision::EpubCfi,
                direction: ReadingDirection::VerticalRl,
                spread_mode: SpreadMode::Paired,
                updated_at: "2026-11-28T00:00:00Z".into(),
            },
            None,
        )
        .unwrap();
    assert_eq!(
        after_save.iter().find(|w| w.title == "沿岸夜車").unwrap().status,
        WorkStatus::Reading
    );

    // Same hash with renamed file triggers ExactSourceHash candidate
    let hash_cands = store
        .find_local_candidates(
            "local-epub",
            Some("hash-aaa"),
            Some("isbn:9789864770014"),
            Some("沿岸夜車"),
            Some("夏目遙"),
            None,
        )
        .unwrap();
    assert_eq!(hash_cands[0].kind, CandidateMatchKind::ExactSourceHash);
    assert!(!hash_cands[0].content_changed);

    // Different hash with same identity_key flags content_changed
    let changed_cands = store
        .find_local_candidates(
            "local-epub",
            Some("hash-bbb"),
            Some("isbn:9789864770014"),
            Some("沿岸夜車"),
            Some("夏目遙"),
            None,
        )
        .unwrap();
    assert_eq!(changed_cands[0].kind, CandidateMatchKind::ExactIdentityKey);
    assert!(changed_cands[0].content_changed);

    // Same title as separate translation creates second edition
    let with_trans = store
        .upsert_source_and_position(UpsertSourceInput {
            source_id: Some("loc-epub-jp".into()),
            target_work_id: Some(epub_work.work_id.clone()),
            relation: Some(SourceRelation::Translation),
            provider_id: "local-epub".into(),
            identity_key: "isbn:9784000000018".into(),
            title: "沿岸夜行".into(),
            author: "夏目遙".into(),
            url: "D:\\books\\night-train-jp.epub".into(),
            language: Some("ja".into()),
            file_hash: Some("hash-ccc".into()),
            file_size: Some(2048),
            edition_label: Some("日文原版".into()),
            detected_direction: Some(ReadingDirection::VerticalRl),
            direction_pref: Some(ReadingDirection::VerticalRl),
            page_turn_direction: None,
            position: None,
            series_name: None,
            volume_number: None,
            cover_data_url: None,
        })
        .unwrap();
    let updated_epub_work = with_trans.iter().find(|w| w.work_id == epub_work.work_id).unwrap();
    assert_eq!(updated_epub_work.editions.len(), 2);
}

#[test]
fn test_real_nextcloud_samples_if_env_set() {
    if let Ok(epub_path) = std::env::var("SHUYU_SAMPLE_EPUB") {
        let p = Path::new(&epub_path);
        assert!(p.exists(), "SHUYU_SAMPLE_EPUB does not exist: {epub_path}");
        let insp = inspect_local_file(p).expect("inspect real epub failed");
        let manifest = load_epub_manifest(p).expect("load real epub manifest failed");
        assert!(!manifest.spine.is_empty(), "real epub spine is empty");
        assert!(!manifest.toc.is_empty(), "real EPUB TOC is empty");
        let ch0 = load_epub_chapter(p, 0).expect("load real epub chapter 0 failed");
        println!(
            "[REAL EPUB] file={} | title={:?} | author={:?} | key={:?} ({:?}) | dir={:?} | spine={} | toc={} | series={:?} | volume={:?} | language={:?} | cover={} | ch0_len={}",
            insp.file_name,
            insp.title,
            insp.author,
            insp.identity_key,
            insp.identifier_quality,
            insp.detected_direction,
            manifest.spine.len(),
            manifest.toc.len(),
            insp.series_name,
            insp.volume_number,
            insp.language,
            insp.cover_data_url.is_some(),
            ch0.plain_text_len
        );
    }

    if let Ok(pdf_path) = std::env::var("SHUYU_SAMPLE_PDF") {
        let p = Path::new(&pdf_path);
        assert!(p.exists(), "SHUYU_SAMPLE_PDF does not exist: {pdf_path}");
        let insp = inspect_local_file(p).expect("inspect real pdf failed");
        println!(
            "[REAL PDF] file={} | title={:?} | author={:?} | key={:?} ({:?}) | dir={:?} | pages={:?} | incomplete={}",
            insp.file_name,
            insp.title,
            insp.author,
            insp.identity_key,
            insp.identifier_quality,
            insp.detected_direction,
            insp.page_count,
            insp.metadata_incomplete
        );
    }
}

#[test]
fn legacy_global_page_turn_direction_migrates_to_per_book_sources() {
    let tmp = tempdir().unwrap();
    let db_path = tmp.path().join("legacy-turn.db");
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE works (work_id TEXT PRIMARY KEY, title TEXT NOT NULL, author TEXT NOT NULL DEFAULT '', status TEXT NOT NULL DEFAULT 'unread', last_read_source_id TEXT, last_read_at TEXT, created_at TEXT NOT NULL, updated_at TEXT NOT NULL);
             CREATE TABLE editions (edition_id TEXT PRIMARY KEY, work_id TEXT NOT NULL, label TEXT NOT NULL, language TEXT, sort_order INTEGER NOT NULL DEFAULT 0, created_at TEXT NOT NULL);
             CREATE TABLE sources (source_id TEXT PRIMARY KEY, edition_id TEXT NOT NULL, work_id TEXT NOT NULL, provider_id TEXT NOT NULL, identity_key TEXT NOT NULL, title TEXT NOT NULL, author TEXT NOT NULL DEFAULT '', url TEXT NOT NULL, language TEXT, direction_pref TEXT NOT NULL DEFAULT 'vertical-rl', created_at TEXT NOT NULL, updated_at TEXT NOT NULL);
             CREATE TABLE source_positions (source_id TEXT PRIMARY KEY, chapter_id TEXT, chapter_title TEXT, url TEXT, paragraph_index INTEGER, char_offset INTEGER, first_line_snippet TEXT, kindle_location TEXT, precision TEXT NOT NULL, direction TEXT NOT NULL, spread_mode TEXT NOT NULL, updated_at TEXT NOT NULL);
             CREATE TABLE site_profiles (id TEXT PRIMARY KEY, name TEXT NOT NULL, hosts_json TEXT NOT NULL, raw_json TEXT NOT NULL, updated_at TEXT NOT NULL);
             CREATE TABLE stage1_checks (platform TEXT NOT NULL, provider_id TEXT NOT NULL, capability TEXT NOT NULL, status TEXT NOT NULL, notes TEXT NOT NULL DEFAULT '', observed_at TEXT NOT NULL, PRIMARY KEY (platform, provider_id, capability));
             CREATE TABLE app_settings (key TEXT PRIMARY KEY, value TEXT NOT NULL, updated_at TEXT NOT NULL);",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO works VALUES ('w1','Book 1','Author','reading','s1','2026-12-01T00:00:00Z','2026-12-01T00:00:00Z','2026-12-01T00:00:00Z')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO editions VALUES ('e1','w1','原版','ja',0,'2026-12-01T00:00:00Z')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO sources VALUES ('s1','e1','w1','local-epub','isbn:1','Book 1','Author','book1.epub','ja','vertical-rl','2026-12-01T00:00:00Z','2026-12-01T00:00:00Z')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO app_settings VALUES ('reader', '{\"fontSize\":21,\"fontFamily\":\"sans\",\"pageTurnDirection\":\"ltr\"}', '2026-12-01T00:00:00Z')",
            [],
        )
        .unwrap();
    }

    let mut store = ReaderStore::open(&db_path, None).unwrap();
    let migrated_source = store.get_source("s1").unwrap().unwrap();
    assert_eq!(migrated_source.page_turn_direction, PageTurnDirection::Ltr);
    let settings = store.get_reader_settings().unwrap();
    assert_eq!(settings.font_size, 21);
    assert_eq!(settings.font_family, ReaderFontFamily::Sans);

    // Per-book updates persist independently on each source.
    store
        .save_local_position_with_prefs(
            "s1",
            SourcePosition {
                chapter_id: Some("0".into()),
                chapter_title: None,
                url: Some("book1.epub".into()),
                paragraph_index: Some(0),
                char_offset: Some(0),
                first_line_snippet: None,
                kindle_location: None,
                epub_cfi: None,
                page_number: None,
                page_ratio: None,
                content_hash: None,
                precision: PositionPrecision::ChapterOnly,
                direction: ReadingDirection::VerticalRl,
                spread_mode: SpreadMode::Single,
                updated_at: "2026-12-02T00:00:00Z".into(),
            },
            Some(ReadingDirection::VerticalRl),
            Some(PageTurnDirection::Rtl),
        )
        .unwrap();
    assert_eq!(
        store.get_source("s1").unwrap().unwrap().page_turn_direction,
        PageTurnDirection::Rtl
    );
}
