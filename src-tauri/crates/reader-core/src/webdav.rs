use std::io::{Read, Write};
use std::time::Duration;

use reqwest::blocking::{Client, Response};
use reqwest::header::{CONTENT_LENGTH, ETAG, IF_MATCH, IF_NONE_MATCH, TRANSFER_ENCODING};
use reqwest::{Method, StatusCode};
use url::{Host, Url};

use crate::sync::ExpectedRevision;
use crate::types::{DavConnectionStatus, DavDownloadMeta, DavEntry, DavPreset};
use crate::CoreError;

#[derive(Clone)]
pub struct WebDavConfig {
    pub base_url: String,
    /// Path within the configured collection. Leading '/' is collection-relative.
    pub book_root_href: String,
    /// Path within the configured collection, independently of the book root.
    pub sync_href: String,
    pub username: String,
    pub secret: String,
    pub preset: DavPreset,
}

fn http_url(value: &str) -> Result<Url, CoreError> {
    let url = Url::parse(value).map_err(|_| CoreError::InvalidDavPath)?;
    if !matches!(url.scheme(), "https" | "http")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(CoreError::InvalidDavPath);
    }
    Ok(url)
}

pub(crate) fn base_url(config: &WebDavConfig) -> Result<Url, CoreError> {
    http_url(&config.base_url)
}

pub fn collection_url(config: &WebDavConfig) -> Result<Url, CoreError> {
    let mut url = base_url(config)?;
    let loopback = match url.host() {
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        Some(Host::Domain(host)) => host.eq_ignore_ascii_case("localhost"),
        None => false,
    };
    if url.scheme() == "http"
        && !(config.username.is_empty() && config.secret.is_empty())
        && !loopback
    {
        return Err(CoreError::InsecureTransport);
    }
    let nextcloud = config.preset == DavPreset::Nextcloud;
    if nextcloud && (config.username.is_empty() || matches!(config.username.as_str(), "." | "..")) {
        return Err(CoreError::InvalidDavPath);
    }
    const NEXTCLOUD_DAV_FILES: &str = "/remote.php/dav/files/";
    let path = url.path().trim_end_matches('/');
    if nextcloud && !path.contains(NEXTCLOUD_DAV_FILES) {
        let base = path.strip_suffix(NEXTCLOUD_DAV_FILES.trim_end_matches('/')).unwrap_or(path);
        let mut path = format!("{base}{NEXTCLOUD_DAV_FILES}");
        for byte in config.username.bytes() {
            if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
                path.push(byte as char);
            } else {
                use std::fmt::Write as _;
                write!(path, "%{byte:02X}").expect("writing a string cannot fail");
            }
        }
        path.push('/');
        url.set_path(&path);
    } else if !url.path().ends_with('/') {
        url.path_segments_mut()
            .map_err(|_| CoreError::InvalidDavPath)?
            .push("");
    }
    Ok(url)
}

pub fn decode_segment(segment: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(segment.len());
    let mut input = segment.as_bytes().iter().copied();
    while let Some(byte) = input.next() {
        bytes.push(if byte == b'%' {
            ((input.next()? as char).to_digit(16)? * 16
                + (input.next()? as char).to_digit(16)?) as u8
        } else {
            byte
        });
    }
    String::from_utf8(bytes).ok()
}

pub(crate) fn safe_relative(href: &str) -> bool {
    !href.starts_with("//")
        && href.trim() == href
        && !href.contains(['?', '#', '\\'])
        && href.split('/').all(|part| {
            decode_segment(part).is_some_and(|decoded| {
                !matches!(decoded.as_str(), "." | "..")
                    && !decoded.contains(['/', '\\', ':'])
                    && !decoded.chars().any(char::is_control)
            })
        })
}

fn join(root: &Url, href: &str) -> Result<Url, CoreError> {
    if !safe_relative(href) {
        return Err(CoreError::InvalidDavPath);
    }
    let url = root.join(href.trim_start_matches('/')).map_err(|_| CoreError::InvalidDavPath)?;
    if url.origin() != root.origin() || !url.path().starts_with(root.path()) {
        return Err(CoreError::InvalidDavPath);
    }
    Ok(url)
}

pub fn is_strong_etag(etag: &str) -> bool {
    let Some(inner) = etag.strip_prefix('"').and_then(|v| v.strip_suffix('"')) else {
        return false;
    };
    inner.bytes().all(|byte| byte == 0x21 || (0x23..=0x7e).contains(&byte) || byte >= 0x80)
}

fn etag(response: &Response) -> Option<String> {
    let mut values = response.headers().get_all(ETAG).iter();
    let value = values.next()?;
    if values.next().is_some() {
        return None;
    }
    std::str::from_utf8(value.as_bytes()).ok().map(str::to_owned)
}

#[derive(Clone)]
pub struct WebDavClient {
    config: WebDavConfig,
    client: Client,
    collection: Url,
    book_root: Url,
}

fn book_root_url(collection: &Url, href: &str) -> Result<Url, CoreError> {
    let mut root = join(collection, href)?;
    if !root.path().ends_with('/') {
        root.path_segments_mut().map_err(|_| CoreError::InvalidDavPath)?.push("");
    }
    Ok(root)
}

impl WebDavClient {
    pub(crate) fn matches_book_root(&self, config: &WebDavConfig) -> Result<bool, CoreError> {
        Ok(self.config.username == config.username
            && self.book_root == book_root_url(&collection_url(config)?, &config.book_root_href)?)
    }

    pub fn new(config: WebDavConfig) -> Result<Self, CoreError> {
        let collection = collection_url(&config)?;
        let book_root = book_root_url(&collection, &config.book_root_href)?;
        join(&collection, &config.sync_href)?;
        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(120))
            .build()
            .map_err(|_| CoreError::Network)?;
        Ok(Self { config, client, collection, book_root })
    }

    pub fn sync_href(&self) -> &str {
        &self.config.sync_href
    }

    fn request(&self, method: Method, url: Url) -> reqwest::blocking::RequestBuilder {
        let request = self.client.request(method, url);
        if self.config.username.is_empty() && self.config.secret.is_empty() {
            request
        } else {
            request.basic_auth(&self.config.username, Some(&self.config.secret))
        }
    }

    fn status(status: StatusCode) -> CoreError {
        match status.as_u16() {
            401 | 403 => CoreError::AuthRequired,
            404 => CoreError::NotFound("WebDAV resource".into()),
            409 | 412 => CoreError::PreconditionFailed,
            value => CoreError::DavStatus(value),
        }
    }

    fn propfind(&self, url: Url, depth: &str) -> Result<Response, CoreError> {
        let response = self.request(Method::from_bytes(b"PROPFIND").unwrap(), url)
            .header("Depth", depth)
            .header("Content-Type", "application/xml")
            .body(r#"<propfind xmlns="DAV:"><prop><resourcetype/><displayname/><getcontentlength/><getetag/><getcontenttype/><getlastmodified/></prop></propfind>"#)
            .send().map_err(|_| CoreError::Network)?;
        match response.status().as_u16() {
            200 | 207 => Ok(response),
            _ => Err(Self::status(response.status())),
        }
    }

    pub fn test_connection(&self) -> Result<DavConnectionStatus, CoreError> {
        let response = self.propfind(self.book_root.clone(), "0")?;
        Ok(DavConnectionStatus { status: response.status().as_u16() })
    }

    pub fn test_sync_connection(&self) -> Result<DavConnectionStatus, CoreError> {
        let response = self.propfind(self.collection.clone(), "0")?;
        Ok(DavConnectionStatus { status: response.status().as_u16() })
    }

    pub fn list_depth_one(&self, href: &str) -> Result<Vec<DavEntry>, CoreError> {
        let mut requested = join(&self.book_root, href)?;
        if !requested.path().ends_with('/') {
            requested.path_segments_mut().map_err(|_| CoreError::InvalidDavPath)?.push("");
        }
        let xml = self.propfind(requested.clone(), "1")?.text().map_err(|_| CoreError::Network)?;
        let doc = roxmltree::Document::parse(&xml).map_err(|_| CoreError::InvalidDavResponse)?;
        let root = doc.root_element();
        if !root.has_tag_name(("DAV:", "multistatus")) {
            return Err(CoreError::InvalidDavResponse);
        }
        let mut entries = Vec::new();
        for node in root.children().filter(|node| node.has_tag_name(("DAV:", "response"))) {
            let Some(raw) = dav_child(node, "href").and_then(|child| child.text()) else { continue };
            let url = if raw.starts_with("http://") || raw.starts_with("https://") {
                let Some((_, path)) = raw.split_once("://").and_then(|(_, rest)| rest.split_once('/')) else { continue };
                if !safe_relative(path) { continue; }
                let Ok(url) = http_url(raw) else { continue };
                url
            } else {
                if !safe_relative(raw) { continue; }
                requested.join(raw).map_err(|_| CoreError::InvalidDavPath)?
            };
            if url.origin() != requested.origin() { continue; }
            let Some(child_path) = url.path().strip_prefix(requested.path()) else { continue };
            let child_path = child_path.trim_end_matches('/');
            if child_path.is_empty() || child_path.contains('/') { continue; }
            let props: Vec<_> = node.children()
                .filter(|child| child.has_tag_name(("DAV:", "propstat")))
                .filter(|stat| dav_child(*stat, "status").and_then(|status| status.text())
                    .and_then(|value| value.split_whitespace().nth(1))
                    .and_then(|code| code.parse::<u16>().ok())
                    .is_some_and(|code| (200..300).contains(&code)))
                .filter_map(|stat| dav_child(stat, "prop"))
                .collect();
            if props.is_empty() { continue; }
            let prop = |name| props.iter().find_map(|node| dav_child(*node, name));
            let value = |name| prop(name).and_then(|node| node.text()).map(str::to_owned);
            let relative = url.path().strip_prefix(self.book_root.path()).ok_or(CoreError::InvalidDavPath)?;
            entries.push(DavEntry {
                href: relative.to_owned(),
                display_name: value("displayname").filter(|name| !name.is_empty())
                    .unwrap_or_else(|| decode_segment(child_path).unwrap_or_default()),
                is_collection: prop("resourcetype").and_then(|node| dav_child(node, "collection")).is_some(),
                content_length: value("getcontentlength").and_then(|length| length.trim().parse().ok()),
                etag: value("getetag"),
                content_type: value("getcontenttype"),
                last_modified: value("getlastmodified"),
            });
        }
        Ok(entries)
    }

    pub fn download_to_writer<W: Write, F: FnMut(u64, Option<u64>)>(
        &self, href: &str, writer: &mut W, on_progress: F,
    ) -> Result<DavDownloadMeta, CoreError> {
        let response = self.request(Method::GET, join(&self.book_root, href)?)
            .send().map_err(|_| CoreError::Network)?;
        Self::stream(response, writer, on_progress)
    }

    fn stream<W: Write>(
        mut response: Response, writer: &mut W, mut on_progress: impl FnMut(u64, Option<u64>),
    ) -> Result<DavDownloadMeta, CoreError> {
        let status = response.status();
        if status != StatusCode::OK { return Err(Self::status(status)); }
        let content_length = response.headers().get(CONTENT_LENGTH)
            .and_then(|header| header.to_str().ok()).and_then(|value| value.parse().ok());
        let is_chunked = response.headers().get_all(TRANSFER_ENCODING).iter()
            .filter_map(|header| header.to_str().ok())
            .flat_map(|value| value.split(','))
            .last().is_some_and(|coding| coding.trim().eq_ignore_ascii_case("chunked"));
        let framed_complete = content_length.is_some() || is_chunked;
        let has_etag_header = response.headers().contains_key(ETAG);
        let etag = etag(&response);
        let mut received_bytes = 0;
        let mut buf = [0; 32 * 1024];
        loop {
            let n = response.read(&mut buf).map_err(|_| CoreError::IncompleteTransfer)?;
            if n == 0 { break; }
            writer.write_all(&buf[..n])?;
            received_bytes += n as u64;
            on_progress(received_bytes, content_length);
        }
        if content_length.is_some_and(|length| length != received_bytes) {
            return Err(CoreError::IncompleteTransfer);
        }
        Ok(DavDownloadMeta { framed_complete, received_bytes, content_length, etag, has_etag_header, status: status.as_u16() })
    }

    pub fn get_bytes(&self, href: &str) -> Result<Option<(Vec<u8>, Option<String>)>, CoreError> {
        let response = self.request(Method::GET, join(&self.collection, href)?)
            .send().map_err(|_| CoreError::Network)?;
        if response.status() == StatusCode::NOT_FOUND { return Ok(None); }
        let mut bytes = Vec::new();
        let meta = Self::stream(response, &mut bytes, |_, _| {})?;
        Ok(Some((bytes, meta.etag)))
    }

    pub fn put_bytes_conditional(
        &self, href: &str, bytes: &[u8], expected: &ExpectedRevision,
    ) -> Result<Option<String>, CoreError> {
        self.put_bytes_conditional_with_content_type(href, bytes, expected, "application/json")
    }

    pub fn put_bytes_conditional_with_content_type(
        &self, href: &str, bytes: &[u8], expected: &ExpectedRevision, content_type: &str,
    ) -> Result<Option<String>, CoreError> {
        let url = join(&self.collection, href)?;
        if url.path().ends_with('/') {
            return Err(CoreError::InvalidDavPath);
        }
        let (header, validator) = match expected {
            ExpectedRevision::Missing => (IF_NONE_MATCH, "*"),
            ExpectedRevision::Exact(etag) if is_strong_etag(etag) => (IF_MATCH, etag.as_str()),
            ExpectedRevision::Exact(_) => return Err(CoreError::WeakValidator),
        };
        let put = || self.request(Method::PUT, url.clone())
            .header(header.clone(), validator).header("Content-Type", content_type)
            .body(bytes.to_vec()).send().map_err(|_| CoreError::Network);
        let mut response = put()?;
        if matches!(expected, ExpectedRevision::Missing) && matches!(response.status().as_u16(), 404 | 409) {
            let relative = url.path().strip_prefix(self.collection.path()).ok_or(CoreError::InvalidDavPath)?;
            if let Some((parents, _)) = relative.rsplit_once('/') {
                let mut parent = String::new();
                for segment in parents.split('/').filter(|segment| !segment.is_empty()) {
                    parent.push_str(segment);
                    parent.push('/');
                    let target = join(&self.collection, &parent)?;
                    let created = self.request(Method::from_bytes(b"MKCOL").unwrap(), target)
                        .send().map_err(|_| CoreError::Network)?;
                    if !matches!(created.status().as_u16(), 200 | 201 | 204 | 405) {
                        return Err(Self::status(created.status()));
                    }
                }
                response = put()?;
            }
        }
        if !response.status().is_success() { return Err(Self::status(response.status())); }
        Ok(etag(&response))
    }
}

fn dav_child<'a, 'input>(node: roxmltree::Node<'a, 'input>, name: &str) -> Option<roxmltree::Node<'a, 'input>> {
    node.children().find(|child| child.has_tag_name(("DAV:", name)))
}

