#![allow(dead_code)]

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

#[derive(Default)]
pub struct State {
    pub files: HashMap<String, Vec<u8>>,
    pub truncate: bool,
    pub corrupt: bool,
    pub slow: bool,
    pub weak: bool,
    pub omit_put_etag: bool,
    pub lost_put: bool,
    pub auth: bool,
    pub redirect: Option<String>,
    pub puts: usize,
    pub requests: usize,
    pub conflicts: usize,
    pub hide_reads: usize,
    revision: usize,
    collections: HashSet<String>,
}

impl State {
    fn etag(&self, path: &str) -> String {
        let prefix = if self.weak { "W/" } else { "" };
        if path.ends_with("progress-v1.json")
            || path.ends_with("manual-checks-v1.json")
            || path.ends_with("index-v1.json")
        {
            format!("{prefix}\"sync-{}\"", self.revision)
        } else {
            format!("{prefix}\"book&tag\"")
        }
    }
}

pub struct DavServer {
    pub origin: String,
    pub state: Arc<Mutex<State>>,
    stop: Arc<std::sync::atomic::AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl DavServer {
    pub fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}/", listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        let state = Arc::new(Mutex::new(State::default()));
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let shared = state.clone();
        let stopped = stop.clone();
        let thread = thread::spawn(move || {
            while !stopped.load(std::sync::atomic::Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let shared = shared.clone();
                        thread::spawn(move || handle(stream, shared));
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock =>
                        thread::sleep(Duration::from_millis(2)),
                    Err(error) => panic!("{error}"),
                }
            }
        });
        Self { origin, state, stop, thread: Some(thread) }
    }
}

impl Drop for DavServer {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        self.thread.take().unwrap().join().unwrap();
    }
}

fn handle(mut stream: TcpStream, shared: Arc<Mutex<State>>) {
    stream.set_nonblocking(false).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    let mut reader = BufReader::new(&mut stream);
    let mut line = String::new();
    if reader.read_line(&mut line).unwrap_or_default() == 0 { return; }
    let request = line.clone();
    let mut parts = request.split_whitespace();
    let method = parts.next().unwrap();
    let path = parts.next().unwrap();
    let mut headers = HashMap::new();
    loop {
        line.clear();
        if reader.read_line(&mut line).unwrap_or_default() == 0 || line == "\r\n" { break; }
        if let Some((key, value)) = line.split_once(':') {
            headers.insert(key.to_ascii_lowercase(), value.trim().to_owned());
        }
    }
    let mut body = vec![0; headers.get("content-length").and_then(|n| n.parse().ok()).unwrap_or(0)];
    if reader.read_exact(&mut body).is_err() { return; }

    let mut state = shared.lock().unwrap();
    state.requests += 1;
    let mut etag = None;
    let mut data = Vec::new();
    let authenticated = headers.get("authorization").is_some_and(|value| value == "Basic cmVhZGVyOnNlY3JldA==");
    let redirect = state.redirect.clone();
    let status = if state.auth && !authenticated {
        "401 Unauthorized"
    } else if redirect.is_some() {
        "307 Temporary Redirect"
    } else {
        match method {
            "PROPFIND" => {
                let mut xml = format!("<d:multistatus xmlns:d=\"DAV:\"><d:response><d:href>{path}</d:href><d:propstat><d:prop><d:resourcetype><d:collection/></d:resourcetype></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>");
                if headers.get("depth").is_some_and(|v| v == "1") {
                    let mut entries: Vec<_> = state.files.iter().filter(|(href, _)| {
                        href.strip_prefix(path).is_some_and(|rest| !rest.contains('/'))
                    }).collect();
                    entries.sort_by_key(|(href, _)| *href);
                    for (href, bytes) in entries {
                        let tag = state.etag(href).replace('&', "&amp;");
                        xml.push_str(&format!("<d:response><d:href>{href}</d:href><d:propstat><d:prop><d:getetag>ignored</d:getetag></d:prop><d:status>HTTP/1.1 404 Not Found</d:status></d:propstat><d:propstat><d:prop><d:getetag>{tag}</d:getetag><d:getcontentlength>{}</d:getcontentlength><d:getcontenttype>application/octet-stream</d:getcontenttype></d:prop><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>", bytes.len()));
                    }
                    xml.push_str("<d:response><d:href>/dav/books/%2E%2e/escape.pdf</d:href><d:propstat><d:prop/><d:status>HTTP/1.1 200 OK</d:status></d:propstat></d:response>");
                }
                xml.push_str("</d:multistatus>");
                data = xml.into_bytes();
                "207 Multi-Status"
            }
            "GET" if path.ends_with("progress-v1.json") && state.hide_reads > 0 => {
                state.hide_reads -= 1;
                drop(state);
                return;
            }
            "GET" => match state.files.get(path) {
                Some(bytes) => {
                    data = bytes.clone();
                    if state.corrupt && !data.is_empty() { data[0] ^= 1; }
                    etag = Some(state.etag(path));
                    "200 OK"
                }
                None => "404 Not Found",
            },
            "PUT" => {
                state.puts += 1;
                let parent = format!("{}/", path.rsplit_once('/').unwrap().0);
                let exists = state.files.contains_key(path);
                let valid = if exists {
                    headers.get("if-match") == Some(&state.etag(path))
                } else {
                    headers.get("if-none-match").is_some_and(|value| value == "*")
                };
                if !valid {
                    state.conflicts += 1;
                    "412 Precondition Failed"
                } else if !state.collections.contains(&parent) && parent != "/dav/" {
                    "409 Conflict"
                } else {
                    state.files.insert(path.into(), body);
                    state.revision += 1;
                    if state.lost_put {
                        state.lost_put = false;
                        drop(state);
                        return;
                    }
                    if !state.omit_put_etag { etag = Some(state.etag(path)); }
                    if exists { "204 No Content" } else { "201 Created" }
                }
            }
            "MKCOL" => if state.collections.insert(path.into()) { "201 Created" } else { "405 Method Not Allowed" },
            _ => "405 Method Not Allowed",
        }
    };
    let length = data.len();
    if state.truncate && method == "GET" { data.truncate(length / 2); }
    let slow = state.slow && method == "GET";
    drop(state);
    let etag = etag.map_or_else(String::new, |tag| format!("ETag: {tag}\r\n"));
    let length_header = if status.starts_with("204") { String::new() } else { format!("Content-Length: {length}\r\n") };
    let location = redirect.map_or_else(String::new, |value| format!("Location: {value}\r\n"));
    let headers = format!("HTTP/1.1 {status}\r\nConnection: close\r\n{length_header}{etag}{location}\r\n");
    if stream.write_all(headers.as_bytes()).is_err() {
        return;
    }
    for chunk in data.chunks(if slow { 32 } else { 65536 }) {
        if stream.write_all(chunk).is_err() { break; }
        if slow { thread::sleep(Duration::from_millis(1)); }
    }
    let _ = stream.shutdown(std::net::Shutdown::Write);
    // Drain the peer's FIN so Winsock does not reset an otherwise complete
    // response when the server drops its socket.
    let _ = std::io::copy(&mut stream, &mut std::io::sink());
}

pub fn client(server: &DavServer) -> reader_core::webdav::WebDavClient {
    use reader_core::types::DavPreset;
    use reader_core::webdav::{WebDavClient, WebDavConfig};
    WebDavClient::new(WebDavConfig {
        base_url: format!("{}dav/", server.origin),
        book_root_href: "books/".into(),
        sync_href: "/.shuyu/progress-v1.json".into(),
        username: "reader".into(),
        secret: "secret".into(),
        preset: DavPreset::Custom,
    }).unwrap()
}

