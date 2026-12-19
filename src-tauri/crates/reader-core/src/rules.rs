use std::collections::HashMap;

use chrono::{SecondsFormat, Utc};
use regex::Regex;
use scraper::{ElementRef, Html, Selector};
use serde::{Deserialize, Serialize};
use url::Url;

use crate::error::CoreError;
use crate::types::{ProfileValidationResult, ProviderObservationStatus as Status, PositionPrecision, ProbeResult, ReadingDirection, SourcePosition, SpreadMode};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SiteProfile {
    pub id: String,
    pub name: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    pub hosts: Vec<String>,
    #[serde(default)]
    pub pages: Vec<PageRule>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SelectorStep {
    pub selector: String,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageRule {
    pub id: String,
    #[serde(default)]
    pub pattern: Option<String>,
    #[serde(default)]
    pub support: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub fields: HashMap<String, FieldRule>,
    #[serde(default)]
    pub conditions: Vec<ConditionRule>,
    #[serde(default)]
    pub records: Vec<RecordRule>,
    #[serde(default)]
    pub steps: Vec<SelectorStep>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FieldRule {
    pub method: String,
    #[serde(default)]
    pub selector: Option<String>,
    #[serde(default)]
    pub pattern: Option<String>,
    #[serde(default)]
    pub capture: Option<String>,
    #[serde(default)]
    pub value: Option<String>,
    #[serde(default)]
    pub attribute: Option<String>,
    #[serde(default)]
    pub many: bool,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub transforms: Vec<TransformRule>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TransformRule {
    pub transform: String,
    #[serde(default)]
    pub separator: Option<String>,
    #[serde(default)]
    pub pattern: Option<String>,
    #[serde(default)]
    pub value: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConditionRule {
    pub selector: String,
    pub pattern: String,
    pub status: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordRule {
    pub name: String,
    pub selector: String,
    #[serde(default)]
    pub fields: HashMap<String, FieldRule>,
    #[serde(default)]
    pub records: Vec<RecordRule>,
}

#[derive(Debug, Clone)]
enum ExtractedValue {
    Single(String),
    Many(Vec<String>),
}

impl ExtractedValue {
    fn as_joined_non_empty(&self) -> Option<String> {
        match self {
            Self::Single(s) => {
                let trimmed = s.trim();
                (!trimmed.is_empty()).then(|| s.clone())
            }
            Self::Many(items) => {
                let non_empty: Vec<&str> = items
                    .iter()
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .collect();
                (!non_empty.is_empty()).then(|| non_empty.join(", "))
            }
        }
    }
}

pub fn validate_site_profile(profile_json: &str) -> ProfileValidationResult {
    let mut result = ProfileValidationResult::default();
    match serde_json::from_str::<SiteProfile>(profile_json) {
        Ok(profile) => {
            result.errors = profile_errors(&profile);
            result.valid = result.errors.is_empty();
            result.profile_id = Some(profile.id);
            result.name = Some(profile.name);
            result.hosts = profile.hosts;
            result.page_ids = profile.pages.into_iter().map(|page| page.id).collect();
            if !profile.enabled {
                result.warnings.push("Profile is disabled".into());
            }
        }
        Err(error) => result.errors.push(format!("Invalid JSON profile: {error}")),
    }
    result
}

pub fn parse_site_profile(profile_json: &str) -> Result<SiteProfile, CoreError> {
    let profile: SiteProfile = serde_json::from_str(profile_json)?;
    let errors = profile_errors(&profile);
    if errors.is_empty() {
        Ok(profile)
    } else {
        Err(CoreError::InvalidProfile(errors.join("\n")))
    }
}

fn profile_errors(profile: &SiteProfile) -> Vec<String> {
    let mut errors = Vec::new();
    if profile.id.trim().is_empty() {
        errors.push("id must not be empty".into());
    }
    if profile.name.trim().is_empty() {
        errors.push("name must not be empty".into());
    }
    if profile.hosts.is_empty() || profile.hosts.iter().any(|host| host.trim().is_empty()) {
        errors.push("hosts must contain non-empty host names".into());
    }
    if profile.pages.is_empty() {
        errors.push("pages must not be empty".into());
    }

    let mut ids = std::collections::HashSet::new();
    for (index, page) in profile.pages.iter().enumerate() {
        let path = format!("pages[{index}] ({})", page.id);
        if page.id.trim().is_empty() || !ids.insert(&page.id) {
            errors.push(format!("{path}: empty or duplicate page id"));
        }
        if page.pattern.is_some() || page.support.as_deref() != Some("unsupported") {
            check_pattern(&format!("{path}.pattern"), page.pattern.as_deref(), &mut errors);
        }
        for (index, step) in page.steps.iter().enumerate() {
            check_selector(&format!("{path}.steps[{index}]"), Some(&step.selector), &mut errors);
        }
        for (index, condition) in page.conditions.iter().enumerate() {
            let path = format!("{path}.conditions[{index}]");
            if !matches!(condition.status.as_str(), "restricted" | "authRequired")
                || condition.message.trim().is_empty()
            {
                errors.push(format!("{path}: invalid condition status or message"));
            }
            check_selector(&path, Some(&condition.selector), &mut errors);
            check_pattern(&path, Some(&condition.pattern), &mut errors);
        }
        validate_fields(&path, &page.fields, &mut errors);
        validate_records(&path, &page.records, &mut errors);
    }
    errors
}

fn check_pattern(path: &str, pattern: Option<&str>, errors: &mut Vec<String>) {
    match pattern.filter(|pattern| !pattern.trim().is_empty()) {
        Some(pattern) => {
            if let Some(syntax) = unsupported_webview_regex_syntax(pattern) {
                errors.push(format!("{path}: unsupported JavaScript RegExp syntax '{syntax}' in '{pattern}'"));
            }
            if let Err(error) = Regex::new(pattern) {
                errors.push(format!("{path}: invalid regex '{pattern}': {error}"));
            }
        }
        None => errors.push(format!("{path}: a non-empty regex pattern is required")),
    }
}

// Profile scripts use RegExp without flags. Restrict Rust regexes to syntax
// understood by the WebView, including WebViews without inline modifiers.
fn unsupported_webview_regex_syntax(pattern: &str) -> Option<&str> {
    let mut chars = pattern.char_indices().peekable();
    let mut in_class = false;
    let mut assertion = false;
    let mut repeated = false;
    let mut lazy = false;
    while let Some((index, ch)) = chars.next() {
        let rest = &pattern[index..];
        match ch {
            '\\' => {
                let (offset, escaped) = chars.next()?;
                if matches!(escaped, 'A' | 'z' | 'p' | 'P' | 'a' | 'U')
                    || matches!(escaped, 'x' | 'u') && chars.peek().is_some_and(|(_, c)| *c == '{')
                {
                    return Some(&pattern[index..offset + escaped.len_utf8()]);
                }
                assertion = !in_class && matches!(escaped, 'b' | 'B');
            }
            '[' if in_class => return Some("["),
            '[' => in_class = true,
            ']' => in_class = false,
            '&' | '-' | '~' if in_class && rest.as_bytes().get(1) == Some(&(ch as u8)) => {
                return Some(&rest[..2]);
            }
            _ if in_class && ch.len_utf16() > 1 => return Some(&rest[..ch.len_utf8()]),
            _ if in_class => continue,
            '(' if rest.starts_with("(?") => {
                if let Some(name) = rest.strip_prefix("(?<").and_then(|tail| tail.split_once('>')) {
                    if name.0.as_bytes().first().is_none_or(u8::is_ascii_digit) || !name.0.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                        return Some(&rest[..name.0.len() + 4]);
                    }
                } else if !rest.starts_with("(?:") {
                    let end = rest.find([':', ')', '<', '>']).map_or(2, |end| end + 1);
                    return Some(&rest[..end]);
                }
                // Skip the group prefix so its '?' is not read as a quantifier.
                chars.next();
                while chars.next().is_some_and(|(_, c)| c != ':' && c != '>') {}
                assertion = false;
            }
            '^' | '$' => assertion = true,
            '?' if repeated && !lazy => {
                lazy = true;
                continue;
            }
            '?' | '*' | '+' | '{' => {
                if assertion || repeated {
                    return Some(&rest[..1]);
                }
                if ch == '{' {
                    while chars.next().is_some_and(|(_, c)| c != '}') {}
                }
                repeated = true;
                lazy = false;
                continue;
            }
            _ => assertion = false,
        }
        repeated = false;
    }
    None
}

fn check_selector(path: &str, selector: Option<&str>, errors: &mut Vec<String>) {
    match selector {
        Some(selector) => {
            if let Err(error) = parse_css_selector(selector) {
                errors.push(format!("{path}: {error}"));
            }
        }
        None => errors.push(format!("{path}: CSS selector is required")),
    }
}

fn validate_fields(path: &str, fields: &HashMap<String, FieldRule>, errors: &mut Vec<String>) {
    let mut fields: Vec<_> = fields.iter().collect();
    fields.sort_by_key(|(name, _)| *name);
    for (name, field) in fields {
        let path = format!("{path}.fields.{name}");
        if field.method == "css" || field.selector.is_some() {
            check_selector(&path, field.selector.as_deref(), errors);
        }
        if field.method == "url" || field.pattern.is_some() {
            check_pattern(&path, field.pattern.as_deref(), errors);
        }
        match field.method.as_str() {
            "css" | "url" => {}
            "template" if field.value.is_some() => {}
            "template" => errors.push(format!("{path}: template requires a value")),
            other => errors.push(format!("{path}: unsupported field extraction method '{other}'")),
        }
        for (index, transform) in field.transforms.iter().enumerate() {
            let path = format!("{path}.transforms[{index}]");
            if matches!(transform.transform.as_str(), "replace" | "regex") || transform.pattern.is_some() {
                check_pattern(&path, transform.pattern.as_deref(), errors);
            }
            match transform.transform.as_str() {
                "trim" | "split" | "resolveUrl" | "replace" | "regex" => {}
                "template" if transform.value.is_some() => {}
                "template" => errors.push(format!("{path}: template requires a value")),
                other => errors.push(format!("{path}: Unsupported transform '{other}'")),
            }
        }
    }
}

fn validate_records(path: &str, records: &[RecordRule], errors: &mut Vec<String>) {
    for (index, record) in records.iter().enumerate() {
        let path = format!("{path}.records[{index}] ({})", record.name);
        if record.name.trim().is_empty() {
            errors.push(format!("{path}: record name is required"));
        }
        check_selector(&path, Some(&record.selector), errors);
        validate_fields(&path, &record.fields, errors);
        validate_records(&path, &record.records, errors);
    }
}

fn normalize_scope_selector(selector: &str) -> String {
    let trimmed = selector.trim();
    if trimmed == ":scope" {
        String::new()
    } else if let Some(rest) = trimmed.strip_prefix(":scope") {
        let rest = rest.trim_start();
        if let Some(after_gt) = rest.strip_prefix('>') {
            after_gt.trim_start().to_string()
        } else {
            rest.to_string()
        }
    } else {
        trimmed.to_string()
    }
}

fn parse_css_selector(selector: &str) -> Result<Selector, CoreError> {
    Selector::parse(selector).map_err(|err| CoreError::InvalidSelector {
        selector: selector.to_string(),
        detail: format!("{err:?}"),
    })
}

fn host_matches(profile_hosts: &[String], actual_host: &str) -> bool {
    profile_hosts.iter().any(|expected| expected.trim().eq_ignore_ascii_case(actual_host))
}

pub fn evaluate_html(
    profile_json: &str,
    page_url: &str,
    html: &str,
) -> Result<ProbeResult, CoreError> {
    let profile = parse_site_profile(profile_json)?;
    let parsed_url = Url::parse(page_url).map_err(|source| CoreError::InvalidUrl {
        url: page_url.to_string(),
        source,
    })?;

    let host = parsed_url.host_str().unwrap_or_default();
    let document = Html::parse_document(html);
    let page_title = extract_document_title(&document);
    let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
    let path = parsed_url.path().to_ascii_lowercase();
    let auth = path.split('/').any(|segment| matches!(segment, "login" | "signin" | "sign-in"))
        || Selector::parse("form#ap_signin_form, #challenge-form, #captcha-form, #cf-challenge-running, form[action*='/login']")
            .is_ok_and(|selector| document.select(&selector).next().is_some());
    let supported_host = profile.enabled && matches!(parsed_url.scheme(), "http" | "https")
        && host_matches(&profile.hosts, host);
    if auth || !supported_host {
        let (status, detail) = if auth {
            (Status::AuthRequired, "The page requires sign-in or a browser verification.")
        } else {
            (Status::UnmatchedUrl, "The URL host is outside the enabled profile.")
        };
        return Ok(unavailable(page_url, page_title, now, status, detail));
    }

    if profile.id == "kindle-jp" && host.eq_ignore_ascii_case("read.amazon.co.jp") {
        return Ok(evaluate_kindle_cloud_reader(
            &profile.id,
            &parsed_url,
            page_url,
            &document,
            page_title,
            now,
        ));
    }

    let mut matched: Option<(&PageRule, HashMap<String, String>)> = None;
    for page in &profile.pages {
        let Some(pattern) = &page.pattern else {
            continue;
        };
        let re = Regex::new(pattern).map_err(|source| CoreError::InvalidRegex {
            pattern: pattern.clone(),
            source,
        })?;

        let subject = if pattern.starts_with('/') || pattern.starts_with("^/") {
            parsed_url.path()
        } else {
            page_url
        };
        if let Some(caps) = re.captures(subject) {
            let mut vars = HashMap::new();
            vars.insert("scheme".to_string(), parsed_url.scheme().to_string());
            vars.insert("host".to_string(), host.to_string());
            vars.insert("path".to_string(), parsed_url.path().to_string());
            vars.insert("url".to_string(), page_url.to_string());

            for name in re.capture_names().flatten() {
                if let Some(m) = caps.name(name) {
                    vars.insert(name.to_string(), m.as_str().to_string());
                }
            }
            matched = Some((page, vars));
            break;
        }
    }

    let Some((page, mut template_vars)) = matched else {
        return Ok(unavailable(page_url, page_title, now, Status::UnmatchedUrl, "No page rule matched the URL."));
    };
    if page.support.as_deref() == Some("unsupported") {
        return Ok(unavailable(page_url, page_title, now, Status::UnmatchedUrl,
            page.reason.as_deref().unwrap_or("Page is unsupported.")));
    }

    let mut restricted_message: Option<String> = None;
    for cond in &page.conditions {
        let sel = parse_css_selector(&cond.selector)?;
        let re = Regex::new(&cond.pattern).map_err(|source| CoreError::InvalidRegex {
            pattern: cond.pattern.clone(),
            source,
        })?;
        for el in document.select(&sel) {
            let text = el.text().collect::<Vec<_>>().join("");
            if re.is_match(&text) && matches!(cond.status.as_str(), "restricted" | "authRequired") {
                restricted_message = Some(cond.message.clone());
                break;
            }
        }
        if restricted_message.is_some() {
            break;
        }
    }

    let mut extracted_fields: HashMap<String, ExtractedValue> = HashMap::new();

    // Two-pass evaluation: non-template fields first so templates can reference extracted fields.
    let mut deferred_templates: Vec<(&String, &FieldRule)> = Vec::new();
    let mut sorted_keys: Vec<&String> = page.fields.keys().collect();
    sorted_keys.sort();
    let mut missing_fields = Vec::new();

    for key in sorted_keys {
        let rule = &page.fields[key];
        if rule.method == "template" {
            deferred_templates.push((key, rule));
            continue;
        }
        let val = evaluate_field(rule, page_url, &parsed_url, &document, &template_vars)?;
        if let Some(joined) = val.as_ref().and_then(ExtractedValue::as_joined_non_empty) {
            template_vars.insert(key.clone(), joined);
        } else if rule.required && restricted_message.is_none() {
            missing_fields.push(key.clone());
        }
        if let Some(v) = val {
            extracted_fields.insert(key.clone(), v);
        }
    }

    for (key, rule) in deferred_templates {
        let val = evaluate_field(rule, page_url, &parsed_url, &document, &template_vars)?;
        if let Some(joined) = val.as_ref().and_then(ExtractedValue::as_joined_non_empty) {
            template_vars.insert(key.clone(), joined);
        } else if rule.required && restricted_message.is_none() {
            missing_fields.push(key.clone());
        }
        if let Some(v) = val {
            extracted_fields.insert(key.clone(), v);
        }
    }

    // Evaluate nested record selectors to validate catalog rules against HTML when present.
    let mut first_catalog_chapter: Option<(Option<String>, Option<String>)> = None;
    if !page.records.is_empty() {
        first_catalog_chapter = extract_first_nested_chapter(&document, &parsed_url, &page.records)?;
    }

    let work_id_from_site = extracted_fields
        .get("productId")
        .and_then(ExtractedValue::as_joined_non_empty)
        .or_else(|| {
            extracted_fields
                .get("workId")
                .and_then(ExtractedValue::as_joined_non_empty)
        })
        .or_else(|| template_vars.get("productId").cloned())
        .or_else(|| template_vars.get("workId").cloned());

    let work_id_from_site = if profile.id == "kindle-jp" {
        kindle_asin(&parsed_url)
    } else {
        work_id_from_site
    };

    let identity_key = work_id_from_site.as_ref().map(|wid| {
        if profile.id == "kindle-jp" {
            format!("kindle-jp:{wid}")
        } else {
            format!("site:{}:{wid}", profile.id)
        }
    });

    let mut extracted_title = extracted_fields
        .get("title")
        .and_then(ExtractedValue::as_joined_non_empty);
    let mut author = extracted_fields
        .get("author")
        .and_then(ExtractedValue::as_joined_non_empty);

    let chapter_id = extracted_fields
        .get("chapterId")
        .and_then(ExtractedValue::as_joined_non_empty)
        .or_else(|| template_vars.get("chapterId").cloned())
        .or_else(|| {
            first_catalog_chapter
                .as_ref()
                .and_then(|(cid, _)| cid.clone())
        });

    let chapter_title = if page.id == "chapter" {
        extracted_fields
            .get("chapterTitle")
            .and_then(ExtractedValue::as_joined_non_empty)
            .or_else(|| extracted_title.clone())
    } else {
        extracted_fields
            .get("chapterTitle")
            .and_then(ExtractedValue::as_joined_non_empty)
            .or_else(|| {
                first_catalog_chapter
                    .as_ref()
                    .and_then(|(_, ctitle)| ctitle.clone())
            })
    };

    if profile.id == "bilinovel" && page.id == "chapter" {
        let (rp_title, rp_author) = extract_bilinovel_read_params(html);
        if let Some(book_title) = rp_title
            .or_else(|| select_first_text(&document, ".book-title, .book-name"))
            .or_else(|| select_first_text(&document, ".atitle h3"))
        {
            extracted_title = Some(book_title);
        }
        if author.is_none() {
            author = rp_author
                .or_else(|| select_first_text(&document, "span.authorname, .au-name a, [rel='author']"));
        }
    }

    let reading_page = matches!(page.id.as_str(), "chapter" | "reading" | "reader" | "cloud-reader");
    let (paragraph_index, char_offset, first_line_snippet) = if reading_page
        && restricted_message.is_none()
    {
        extract_static_first_paragraph_snippet(&document, &profile.id)
    } else {
        (None, None, None)
    };

    let position = SourcePosition {
        chapter_id,
        chapter_title,
        url: Some(page_url.to_string()),
        paragraph_index,
        char_offset,
        first_line_snippet,
        kindle_location: None,
        epub_cfi: None,
        page_number: None,
        page_ratio: None,
        content_hash: None,
        precision: if paragraph_index.is_some() { PositionPrecision::FirstLine } else { PositionPrecision::ChapterOnly },
        direction: detect_static_direction(&document),
        spread_mode: SpreadMode::Single,
        updated_at: now,
    };

    if matches!(page.id.as_str(), "detail" | "chapter") {
        if extracted_title.is_none() { missing_fields.push("title".into()); }
        if identity_key.is_none() { missing_fields.push("identityKey".into()); }
    }
    missing_fields.sort();
    missing_fields.dedup();
    let (status, diagnostic_message) = if let Some(message) = &restricted_message {
        missing_fields.clear();
        (Status::AuthRequired, Some(message.clone()))
    } else if !missing_fields.is_empty() {
        (Status::MissingFields, Some(format!("Missing fields: {}", missing_fields.join(", "))))
    } else if reading_page && identity_key.is_some() && position.chapter_id.is_some() && position.first_line_snippet.is_some() {
        (Status::Ready, None)
    } else {
        (Status::PositionUnavailable, Some("No reading anchor was found on this page.".into()))
    };

    Ok(ProbeResult {
        status, missing_fields, diagnostic_message, can_persist_position: status == Status::Ready,
        location_total: None, progress_percent: None,
        url: page_url.to_string(),
        page_title,
        matched_page_id: Some(page.id.clone()),
        restricted_message,
        identity_key,
        work_id_from_site,
        title: extracted_title,
        author,
        position,
    })
}

fn unavailable(url: &str, page_title: String, now: String, status: Status, detail: &str) -> ProbeResult {
    ProbeResult {
        status, missing_fields: Vec::new(), diagnostic_message: Some(detail.into()), can_persist_position: false,
        location_total: None, progress_percent: None,
        url: url.into(), page_title, matched_page_id: None,
        restricted_message: (status == Status::AuthRequired).then(|| detail.into()),
        identity_key: None, work_id_from_site: None, title: None, author: None,
        position: SourcePosition {
            chapter_id: None, chapter_title: None, url: Some(url.into()), paragraph_index: None,
            char_offset: None, first_line_snippet: None, kindle_location: None, epub_cfi: None,
            page_number: None, page_ratio: None, content_hash: None, precision: PositionPrecision::ChapterOnly,
            direction: ReadingDirection::Auto, spread_mode: SpreadMode::Unknown, updated_at: now,
        },
    }
}

fn kindle_asin(url: &Url) -> Option<String> {
    let valid = |token: &str| token.len() == 10 && token.bytes().all(|byte| byte.is_ascii_alphanumeric());
    if let Some((_, token)) = url.query_pairs().find(|(key, _)| key.eq_ignore_ascii_case("asin")) {
        if valid(&token) {
            return Some(token.to_ascii_uppercase());
        }
    }
    let segments: Vec<_> = url.path_segments()?.collect();
    segments.iter().enumerate().find_map(|(index, segment)| {
        let token = if segment.eq_ignore_ascii_case("dp") || segment.eq_ignore_ascii_case("ebook") {
            segments.get(index + 1)?
        } else if segment.eq_ignore_ascii_case("gp") && segments.get(index + 1)?.eq_ignore_ascii_case("product") {
            segments.get(index + 2)?
        } else {
            return None;
        };
        valid(token).then(|| token.to_ascii_uppercase())
    })
}

fn evaluate_kindle_cloud_reader(
    profile_id: &str,
    parsed_url: &Url,
    page_url: &str,
    document: &Html,
    page_title: String,
    now: String,
) -> ProbeResult {
    let asin = kindle_asin(parsed_url);

    let title = select_first_text(
        document,
        ".top-chrome__book-title, .fixed-book-title, #kindleReader_bookTitle, [data-testid='book-title'], .kr-book-title, .book-title, header h1",
    )
    .or_else(|| {
        let t = page_title.trim();
        if !t.is_empty()
            && !t.eq_ignore_ascii_case("Kindle")
            && !t.eq_ignore_ascii_case("Kindle Cloud Reader")
        {
            Some(
                t.trim_end_matches("- Kindle Cloud Reader")
                    .trim_end_matches("| Kindle Cloud Reader")
                    .trim()
                    .to_string(),
            )
        } else {
            None
        }
    });

    let author = select_first_text(
        document,
        "#kindleReader_bookAuthor, [data-testid='book-author'], .kr-book-author, .book-author",
    );

    let progress = Selector::parse(crate::scripts::KINDLE_PROGRESS_SELECTORS).expect("valid progress selector");
    let excluded = Selector::parse(crate::scripts::KINDLE_PROGRESS_EXCLUSIONS).expect("valid exclusions");
    let hidden = Selector::parse("[hidden], [aria-hidden='true'], [role='dialog'], input, button").expect("valid hidden selector");
    let percent_regex = Regex::new(r"\b(\d{1,3})\s*%").expect("valid percent regex");
    let location_regex = Regex::new(&format!("(?i){}", crate::scripts::KINDLE_LOCATION_PATTERN))
        .expect("valid location regex");
    let number_regex = Regex::new(crate::scripts::KINDLE_LOCATION_NUMBER_PATTERN)
        .expect("valid location number regex");
    let normalize_location = |token: &str| {
        if !number_regex.is_match(token) {
            return None;
        }
        let digits = token.replace(',', "");
        let digits = digits.trim_start_matches('0');
        (!digits.is_empty()).then(|| digits.to_owned())
    };
    let is_hidden = |element: &ElementRef<'_>| {
        hidden.matches(element) || element.value().attr("style").is_some_and(|style| {
            let style: String = style.chars().filter(|ch| !ch.is_ascii_whitespace()).collect();
            let style = style.to_ascii_lowercase();
            style.contains("display:none") || style.contains("visibility:hidden") || style.contains("opacity:0;")
                || style.ends_with("opacity:0")
        })
    };
    let mut progress_percent = None;
    let (kindle_location, location_total) = document.select(&progress)
        .filter(|element| !matches!(element.value().name(), "html" | "body")
            && element.select(&excluded).next().is_none() && !std::iter::once(*element)
            .chain(element.ancestors().filter_map(scraper::ElementRef::wrap))
            .any(|ancestor| excluded.matches(&ancestor) || is_hidden(&ancestor)))
        .find_map(|element| {
            let visible_text = element.descendants().filter_map(|node| {
                let text = node.value().as_text()?;
                let hidden = node.ancestors().take_while(|ancestor| ancestor.id() != element.id())
                    .filter_map(ElementRef::wrap).any(|ancestor| is_hidden(&ancestor));
                (!hidden).then_some(text.as_ref())
            });
            let text = element.value().attr("aria-label").into_iter().chain(visible_text).collect::<Vec<_>>().join(" ");
            let percent = percent_regex.captures(&text)
                .and_then(|caps| caps[1].parse::<u8>().ok()).filter(|value| *value <= 100);
            progress_percent = progress_percent.or(percent);
            let observed = location_regex.captures(&text)?;
            let location = normalize_location(observed.get(1)?.as_str())?;
            let total = observed.get(2).and_then(|token| normalize_location(token.as_str()))
                .and_then(|digits| digits.parse().ok());
            progress_percent = percent.or(progress_percent);
            Some((Some(location), total))
        })
        .unwrap_or_default();

    let spread_mode = detect_kindle_spread_from_html(document);
    let direction = detect_static_direction(document);

    let identity_key = asin.as_ref().map(|a| {
        if profile_id == "kindle-jp" {
            format!("kindle-jp:{a}")
        } else {
            format!("site:{profile_id}:{a}")
        }
    });

    let precision = if kindle_location.is_some() {
        PositionPrecision::KindleLocation
    } else {
        PositionPrecision::ChapterOnly
    };

    let status = if identity_key.is_some() && kindle_location.is_some() {
        Status::Ready
    } else {
        Status::PositionUnavailable
    };
    ProbeResult {
        status, can_persist_position: status == Status::Ready, missing_fields: Vec::new(),
        diagnostic_message: (status != Status::Ready).then(|| "The Kindle book or Location could not be observed.".into()),
        location_total, progress_percent,
        url: page_url.to_string(),
        page_title,
        matched_page_id: Some("reader".to_string()),
        restricted_message: None,
        identity_key,
        work_id_from_site: asin,
        title,
        author,
        position: SourcePosition {
            chapter_id: None,
            chapter_title: select_first_text(
                document,
                "#kindleReader_chapterTitle, .kr-chapter-title, .chapter-title",
            ),
            url: Some(page_url.to_string()),
            paragraph_index: None,
            char_offset: None,
            first_line_snippet: None,
            kindle_location: kindle_location,
            epub_cfi: None,
            page_number: None,
            page_ratio: None,
            content_hash: None,
            precision,
            direction,
            spread_mode,
            updated_at: now,
        },
    }
}


fn detect_kindle_spread_from_html(document: &Html) -> SpreadMode {
    if let Ok(sel) = Selector::parse("[data-spread]") {
        for el in document.select(&sel) {
            match el.value().attr("data-spread") {
                Some("paired") | Some("two-page") | Some("2") => return SpreadMode::Paired,
                Some("single") | Some("one-page") | Some("1") => return SpreadMode::Single,
                _ => {}
            }
        }
    }

    if let Ok(sel) = Selector::parse(".kr-column, .kindleReader_page, .page-column, #kr-renderer .kg-full-page-img") {
        let count = document.select(&sel).count();
        if count >= 2 {
            return SpreadMode::Paired;
        } else if count == 1 {
            return SpreadMode::Single;
        }
    }

    SpreadMode::Unknown
}

fn detect_static_direction(document: &Html) -> ReadingDirection {
    if let Ok(sel) = Selector::parse("#acontent, article, main, body, html") {
        for el in document.select(&sel) {
            if let Some(style) = el.value().attr("style") {
                let lower = style.to_ascii_lowercase();
                if lower.contains("vertical-rl") {
                    return ReadingDirection::VerticalRl;
                }
                if lower.contains("horizontal-tb") {
                    return ReadingDirection::HorizontalTb;
                }
            }
        }
    }
    ReadingDirection::VerticalRl
}

fn extract_bilinovel_read_params(html: &str) -> (Option<String>, Option<String>) {
    let Some(block_re) = Regex::new(r"var\s+ReadParams\s*=\s*\{([^}]+)\}").ok() else {
        return (None, None);
    };
    let Some(caps) = block_re.captures(html) else {
        return (None, None);
    };
    let body = &caps[1];
    let pick = |key: &str| {
        let pat = format!(r#"{key}\s*:\s*['"]([^'"]+)['"]"#);
        Regex::new(&pat)
            .ok()
            .and_then(|re| re.captures(body))
            .and_then(|c| c.get(1))
            .map(|m| m.as_str().trim().to_string())
            .filter(|s| !s.is_empty())
    };
    (pick("articlename"), pick("author"))
}

fn extract_static_first_paragraph_snippet(document: &Html, provider_id: &str) -> (Option<u32>, Option<u32>, Option<String>) {
    let selector = if provider_id == "bilinovel" {
        "#acontent p, #TextContent p, .chapter-content p, #nr1 p"
    } else {
        "article p, main p"
    };
    if let Ok(sel) = Selector::parse(selector) {
        for (idx, el) in document.select(&sel).enumerate() {
            let raw = el.text().collect::<Vec<_>>().join("");
            let normalized = raw.split_whitespace().collect::<Vec<_>>().join(" ");
            if !normalized.is_empty() {
                let snippet: String = normalized.chars().take(24).collect();
                return (Some(idx as u32), Some(0), Some(snippet));
            }
        }
    }
    (None, None, None)
}

fn select_first_text(document: &Html, selector_str: &str) -> Option<String> {
    let sel = Selector::parse(selector_str).ok()?;
    for el in document.select(&sel) {
        let text = el.text().collect::<Vec<_>>().join("");
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    None
}

fn extract_document_title(document: &Html) -> String {
    select_first_text(document, "title").unwrap_or_default()
}

fn evaluate_field(
    rule: &FieldRule,
    page_url: &str,
    parsed_url: &Url,
    document: &Html,
    template_vars: &HashMap<String, String>,
) -> Result<Option<ExtractedValue>, CoreError> {
    match rule.method.as_str() {
        "url" => {
            let pat = rule.pattern.as_deref().unwrap_or_default();
            let re = Regex::new(pat).map_err(|source| CoreError::InvalidRegex {
                pattern: pat.to_string(),
                source,
            })?;
            let Some(caps) = re
                .captures(page_url)
                .or_else(|| re.captures(parsed_url.path()))
            else {
                return Ok(None);
            };
            let raw = if let Some(cap_name) = &rule.capture {
                caps.name(cap_name).map(|m| m.as_str().to_string())
            } else {
                caps.get(1)
                    .or_else(|| caps.get(0))
                    .map(|m| m.as_str().to_string())
            };
            let Some(raw_val) = raw else {
                return Ok(None);
            };
            Ok(Some(apply_transforms(
                vec![raw_val],
                &rule.transforms,
                parsed_url,
                rule.many,
            )?))
        }
        "css" => {
            let sel_str = rule.selector.as_deref().unwrap_or_default();
            let sel = parse_css_selector(sel_str)?;
            let mut values = Vec::new();
            for el in document.select(&sel) {
                if let Some(v) = extract_from_element(el, rule.attribute.as_deref()) {
                    values.push(v);
                    if !rule.many {
                        break;
                    }
                }
            }
            if values.is_empty() {
                return Ok(None);
            }
            Ok(Some(apply_transforms(
                values,
                &rule.transforms,
                parsed_url,
                rule.many,
            )?))
        }
        "template" => {
            let tpl = rule.value.as_deref().unwrap_or_default();
            let mut missing_placeholder = false;
            let placeholder_re = Regex::new(r"\{([a-zA-Z0-9_]+)\}").expect("valid placeholder regex");
            let rendered = placeholder_re
                .replace_all(tpl, |caps: &regex::Captures<'_>| {
                    let key = &caps[1];
                    match template_vars.get(key) {
                        Some(v) if !v.is_empty() => v.clone(),
                        _ => {
                            missing_placeholder = true;
                            String::new()
                        }
                    }
                })
                .into_owned();

            if missing_placeholder || rendered.trim().is_empty() {
                return Ok(None);
            }
            Ok(Some(apply_transforms(
                vec![rendered],
                &rule.transforms,
                parsed_url,
                rule.many,
            )?))
        }
        other => Err(CoreError::InvalidProfile(format!(
            "unsupported field extraction method '{other}'"
        ))),
    }
}

fn extract_from_element(el: ElementRef<'_>, attribute: Option<&str>) -> Option<String> {
    match attribute {
        Some(attr) => el.value().attr(attr).map(ToOwned::to_owned),
        None => Some(el.text().collect::<Vec<_>>().join("")),
    }
}

fn apply_transforms(
    initial: Vec<String>,
    transforms: &[TransformRule],
    base_url: &Url,
    many: bool,
) -> Result<ExtractedValue, CoreError> {
    let mut items = initial;
    let mut became_many = many;

    for tr in transforms {
        match tr.transform.as_str() {
            "trim" => {
                items = items.into_iter().map(|s| s.trim().to_string()).collect();
            }
            "split" => {
                became_many = true;
                let sep = tr.separator.as_deref().unwrap_or(",");
                items = items
                    .into_iter()
                    .flat_map(|s| {
                        s.split(sep)
                            .map(|part| part.trim().to_string())
                            .filter(|part| !part.is_empty())
                            .collect::<Vec<_>>()
                    })
                    .collect();
            }
            "replace" => {
                let pat = tr.pattern.as_deref().unwrap_or_default();
                let re = Regex::new(pat).map_err(|source| CoreError::InvalidRegex {
                    pattern: pat.to_string(),
                    source,
                })?;
                let replacement = tr.value.as_deref().unwrap_or_default();
                items = items
                    .into_iter()
                    .map(|s| re.replace_all(&s, replacement).into_owned())
                    .collect();
            }
            "template" => {
                let template = tr.value.as_deref().unwrap_or_default();
                items = items.into_iter().map(|value| template.replace("{value}", &value)).collect();
            }
            "regex" => {
                let pattern = tr.pattern.as_deref().unwrap_or_default();
                let regex = Regex::new(pattern).map_err(|source| CoreError::InvalidRegex {
                    pattern: pattern.into(), source,
                })?;
                items = items.into_iter().filter_map(|value| {
                    let caps = regex.captures(&value)?;
                    if let Some(template) = &tr.value {
                        let mut output = String::new();
                        caps.expand(template, &mut output);
                        Some(output)
                    } else {
                        caps.get(1).or_else(|| caps.get(0)).map(|value| value.as_str().to_string())
                    }
                }).collect();
            }
            "resolveUrl" => {
                items = items
                    .into_iter()
                    .map(|s| {
                        let trimmed = s.trim();
                        base_url
                            .join(trimmed)
                            .map(|u| u.to_string())
                            .unwrap_or_else(|_| trimmed.to_string())
                    })
                    .collect();
            }
            _ => {}
        }
    }

    if became_many {
        Ok(ExtractedValue::Many(items))
    } else {
        Ok(ExtractedValue::Single(
            items.into_iter().next().unwrap_or_default(),
        ))
    }
}

fn extract_first_nested_chapter(
    document: &Html,
    base_url: &Url,
    records: &[RecordRule],
) -> Result<Option<(Option<String>, Option<String>)>, CoreError> {
    for rec in records {
        let sel = parse_css_selector(&rec.selector)?;
        for el in document.select(&sel) {
            if let Some(found) = extract_chapter_from_element(el, base_url, rec)? {
                return Ok(Some(found));
            }
        }
    }
    Ok(None)
}

fn extract_chapter_from_element(
    scope_el: ElementRef<'_>,
    base_url: &Url,
    rec: &RecordRule,
) -> Result<Option<(Option<String>, Option<String>)>, CoreError> {
    if rec.name == "chapters" {
        let mut cid = None;
        let mut ctitle = None;
        for (field_name, rule) in &rec.fields {
            if rule.method != "css" {
                continue;
            }
            let raw_sel = rule.selector.as_deref().unwrap_or_default();
            let normalized = normalize_scope_selector(raw_sel);
            let raw_val = if normalized.is_empty() {
                extract_from_element(scope_el, rule.attribute.as_deref())
            } else {
                let sub_sel = parse_css_selector(&normalized)?;
                scope_el
                    .select(&sub_sel)
                    .next()
                    .and_then(|child| extract_from_element(child, rule.attribute.as_deref()))
            };

            if let Some(v) = raw_val {
                let transformed = apply_transforms(vec![v], &rule.transforms, base_url, rule.many)?;
                if field_name == "id" {
                    cid = transformed.as_joined_non_empty();
                } else if field_name == "title" {
                    ctitle = transformed.as_joined_non_empty();
                }
            }
        }
        if cid.is_some() || ctitle.is_some() {
            return Ok(Some((cid, ctitle)));
        }
    }

    for child_rec in &rec.records {
        let sub_sel = parse_css_selector(&normalize_scope_selector(&child_rec.selector))?;
        for child_el in scope_el.select(&sub_sel) {
            if let Some(found) = extract_chapter_from_element(child_el, base_url, child_rec)? {
                return Ok(Some(found));
            }
        }
    }

    Ok(None)
}
