// Copyright (c) 2026 Kristian Raymund A. Espedido
// SPDX-License-Identifier: Apache-2.0

//! Minimal HTTP/1.1 server on std::net with a thread per connection. It
//! serves POST /index, POST /search, POST /delete, GET /health and GET /stats.
//! Indexing holds the writer mutex; searches take a committed snapshot and run
//! outside the lock so they never block writes.

use crate::error::{Result, SeekError};
use crate::highlight::Highlighter;
use crate::index::Index;
use crate::schema::IndexSettings;
use crate::searcher::SearchOptions;
use serde::Deserialize;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const MAX_BODY: usize = 256 * 1024 * 1024;

#[derive(Deserialize, Debug)]
struct HighlightRequest {
    #[serde(default)]
    pre: Option<String>,
    #[serde(default)]
    post: Option<String>,
    #[serde(default)]
    fragment_size: Option<usize>,
}

#[derive(Deserialize, Debug)]
struct SearchRequest {
    query: String,
    #[serde(default = "default_k")]
    k: usize,
    #[serde(default)]
    track_total_hits: bool,
    #[serde(default)]
    highlight: bool,
    #[serde(default)]
    highlight_options: Option<HighlightRequest>,
}

fn default_k() -> usize {
    10
}

#[derive(Deserialize, Debug)]
struct IndexRequest {
    #[serde(default)]
    documents: Vec<Value>,
    #[serde(default)]
    settings: Option<IndexSettings>,
}

#[derive(Deserialize, Debug)]
struct DeleteRequest {
    ids: Vec<u32>,
}

pub struct HttpServer {
    index: Arc<Mutex<Index>>,
    shutdown: Arc<AtomicBool>,
}

#[derive(Deserialize, Debug)]
pub struct ServeOptions {
    pub dir: String,
    #[serde(default = "default_host")]
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
}

fn default_host() -> String {
    "127.0.0.1".to_string()
}

fn default_port() -> u16 {
    8080
}

impl HttpServer {
    pub fn new(index: Index) -> Self {
        HttpServer {
            index: Arc::new(Mutex::new(index)),
            shutdown: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn index_handle(&self) -> Arc<Mutex<Index>> {
        self.index.clone()
    }

    pub fn stop(&self) {
        self.shutdown.store(true, Ordering::SeqCst);
    }

    /// Binds and serves until `stop` is called. Returns the bound address
    /// through the `on_bound` callback so tests can pick port 0.
    pub fn serve<F: FnOnce(std::net::SocketAddr)>(
        &self,
        host: &str,
        port: u16,
        on_bound: F,
    ) -> Result<()> {
        let listener = TcpListener::bind((host, port))
            .map_err(|e| SeekError::io(format!("{host}:{port}"), e))?;
        on_bound(
            listener
                .local_addr()
                .map_err(|e| SeekError::io("listener", e))?,
        );
        listener
            .set_nonblocking(true)
            .map_err(|e| SeekError::io("listener", e))?;
        while !self.shutdown.load(Ordering::SeqCst) {
            match listener.accept() {
                Ok((stream, _)) => {
                    stream.set_nodelay(true).ok();
                    let index = self.index.clone();
                    std::thread::spawn(move || {
                        let _ = handle_connection(stream, index);
                    });
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(e) => return Err(SeekError::io("accept", e)),
            }
        }
        Ok(())
    }

    pub fn handle(&self, method: &str, path: &str, body: &[u8]) -> (u16, Value) {
        match (method, path) {
            ("GET", "/health") => (200, json!({"status": "ok"})),
            ("GET", "/stats") => match self.index.lock() {
                Ok(index) => match index.stats() {
                    Ok(stats) => (200, serde_json::to_value(stats).unwrap_or(Value::Null)),
                    Err(e) => error_response(&e),
                },
                Err(_) => (503, json!({"error": "writer busy"})),
            },
            ("POST", "/search") => match parse_body::<SearchRequest>(body) {
                Err(e) => error_response(&e),
                Ok(request) => {
                    let snapshot = match self.index.lock() {
                        Ok(index) => index.snapshot(),
                        Err(_) => return (503, json!({"error": "writer busy"})),
                    };
                    let highlighter = match &request.highlight_options {
                        Some(h) => Highlighter {
                            pre: h.pre.clone().unwrap_or_else(|| "<b>".into()),
                            post: h.post.clone().unwrap_or_else(|| "</b>".into()),
                            fragment_size: h.fragment_size.unwrap_or(200).clamp(20, 10_000),
                        },
                        None => Highlighter::default(),
                    };
                    let opts = SearchOptions {
                        k: request.k.clamp(1, 1000),
                        track_total: request.track_total_hits,
                        highlight: request.highlight,
                        highlighter,
                    };
                    match crate::query::parse_query(&request.query)
                        .and_then(|q| snapshot.searcher().search(&q, &opts))
                    {
                        Ok(result) => {
                            let hits: Vec<Value> = result
                                .hits
                                .iter()
                                .map(|h| json!({"score": h.score, "doc": h.doc}))
                                .collect();
                            (
                                200,
                                json!({
                                    "total": result.total,
                                    "total_is_exact": result.total_is_exact,
                                    "took_ms": result.took_ms,
                                    "segments_searched": result.segments_searched,
                                    "hits": hits,
                                }),
                            )
                        }
                        Err(e) => error_response(&e),
                    }
                }
            },
            ("POST", "/index") => match parse_body::<IndexRequest>(body) {
                Err(e) => error_response(&e),
                Ok(request) => {
                    let mut index = match self.index.lock() {
                        Ok(index) => index,
                        Err(_) => return (503, json!({"error": "writer busy"})),
                    };
                    if let Some(settings) = &request.settings {
                        if settings.schema != index.settings().schema
                            || settings.stop_words != index.settings().stop_words
                            || settings.stem != index.settings().stem
                        {
                            let snapshot = index.snapshot();
                            if snapshot.raw_doc_count() > 0 {
                                return error_response(&SeekError::Schema(
                                    "settings cannot change on a non-empty index".into(),
                                ));
                            }
                        }
                    }
                    match index
                        .parse_documents(&request.documents)
                        .and_then(|docs| index.add_documents(&docs))
                        .and_then(|_| index.commit())
                    {
                        Ok(report) => (
                            200,
                            json!({
                                "indexed": request.documents.len(),
                                "commit": report.commit,
                                "documents": report.docs_total,
                                "segments": report.segments,
                                "took_ms": report.took_ms,
                            }),
                        ),
                        Err(e) => error_response(&e),
                    }
                }
            },
            ("POST", "/delete") => match parse_body::<DeleteRequest>(body) {
                Err(e) => error_response(&e),
                Ok(request) => match self.index.lock().ok().and_then(|mut index| {
                    index
                        .delete_documents(&request.ids)
                        .and_then(|_| index.commit())
                        .ok()
                }) {
                    Some(report) => (
                        200,
                        json!({"deleted": request.ids.len(), "commit": report.commit, "documents": report.docs_total}),
                    ),
                    None => (503, json!({"error": "delete failed or writer busy"})),
                },
            },
            (_, "/search") | (_, "/index") | (_, "/delete") => {
                (405, json!({"error": "method not allowed"}))
            }
            _ => (404, json!({"error": "not found"})),
        }
    }
}

fn error_response(e: &SeekError) -> (u16, Value) {
    let status = match e {
        SeekError::QueryParse { .. }
        | SeekError::InvalidArgument(_)
        | SeekError::Document(_, _) => 400,
        SeekError::Schema(_) => 409,
        SeekError::Locked(_) => 423,
        SeekError::Http { status, .. } => *status,
        _ => 500,
    };
    (status, json!({"error": e.to_string()}))
}

fn parse_body<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T> {
    serde_json::from_slice(body).map_err(|e| SeekError::Http {
        status: 400,
        message: format!("invalid JSON body: {e}"),
    })
}

struct Request {
    method: String,
    path: String,
    body: Vec<u8>,
}

fn read_request(stream: &mut BufReader<TcpStream>) -> Result<Option<Request>> {
    let mut line = String::new();
    let n = stream
        .read_line(&mut line)
        .map_err(|e| SeekError::io("request line", e))?;
    if n == 0 {
        return Ok(None);
    }
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let path = parts
        .next()
        .unwrap_or("/")
        .split('?')
        .next()
        .unwrap_or("/")
        .to_string();
    let mut content_length = 0usize;
    loop {
        let mut header = String::new();
        let n = stream
            .read_line(&mut header)
            .map_err(|e| SeekError::io("headers", e))?;
        if n == 0 {
            break;
        }
        let header = header.trim_end();
        if header.is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                content_length = value.trim().parse().map_err(|_| SeekError::Http {
                    status: 400,
                    message: "bad content-length".into(),
                })?;
            }
        }
    }
    if content_length > MAX_BODY {
        return Err(SeekError::Http {
            status: 413,
            message: "body too large".into(),
        });
    }
    let mut body = vec![0u8; content_length];
    stream
        .read_exact(&mut body)
        .map_err(|e| SeekError::io("body", e))?;
    Ok(Some(Request { method, path, body }))
}

fn handle_connection(stream: TcpStream, index: Arc<Mutex<Index>>) -> Result<()> {
    let peer = stream
        .peer_addr()
        .map(|a| a.to_string())
        .unwrap_or_default();
    let mut writer = stream
        .try_clone()
        .map_err(|e| SeekError::io("stream clone", e))?;
    let mut reader = BufReader::new(stream);
    loop {
        let request = match read_request(&mut reader) {
            Ok(Some(r)) => r,
            Ok(None) => return Ok(()),
            Err(e) => {
                let (status, body) = error_response(&e);
                return write_response(&mut writer, status, &body);
            }
        };
        let keep_alive = true;
        let server = HttpServer {
            index: index.clone(),
            shutdown: Arc::new(AtomicBool::new(false)),
        };
        let (status, body) = server.handle(&request.method, &request.path, &request.body);
        write_response(&mut writer, status, &body)?;
        if !keep_alive {
            let _ = peer;
            return Ok(());
        }
    }
}

fn write_response(stream: &mut TcpStream, status: u16, body: &Value) -> Result<()> {
    let text = serde_json::to_string(body).unwrap_or_else(|_| "{}".into());
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        413 => "Payload Too Large",
        423 => "Locked",
        503 => "Service Unavailable",
        _ => "Internal Server Error",
    };
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n{}",
        text.len(),
        text
    );
    stream
        .write_all(response.as_bytes())
        .map_err(|e| SeekError::io("response", e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::{Schema, TextField};

    fn test_index(dir: &std::path::Path) -> Index {
        let schema = Schema {
            text_fields: vec![
                TextField {
                    name: "title".into(),
                    boost: 2.0,
                },
                TextField {
                    name: "body".into(),
                    boost: 1.0,
                },
            ],
            numeric_fields: vec!["year".into()],
            default_field: Some("body".into()),
        };
        Index::open(
            dir,
            IndexSettings::new(schema, true, true, Default::default()).unwrap(),
        )
        .unwrap()
    }

    #[test]
    fn routes_without_a_socket() {
        let dir = std::env::temp_dir().join(format!("seekdb-http-{}", std::process::id()));
        let server = HttpServer::new(test_index(&dir));
        assert_eq!(server.handle("GET", "/health", b"").0, 200);
        assert_eq!(server.handle("GET", "/nope", b"").0, 404);
        assert_eq!(server.handle("GET", "/search", b"").0, 405);
        assert_eq!(server.handle("POST", "/search", b"{bad").0, 400);
        let docs =
            br#"{"documents":[{"id":1,"title":"Fox","body":"quick brown fox","year":1999}]}"#;
        let (status, body) = server.handle("POST", "/index", docs);
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["documents"], 1);
        let (status, body) =
            server.handle("POST", "/search", br#"{"query":"fox","highlight":true}"#);
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["total"], 1);
        assert_eq!(body["hits"][0]["doc"]["_highlight"]["title"], "<b>Fox</b>");
        let (status, body) = server.handle(
            "POST",
            "/search",
            br#"{"query":"year:[1990 TO 2000]","track_total_hits":true}"#,
        );
        assert_eq!((status, body["total"].as_u64()), (200, Some(1)));
        let (status, _) = server.handle("POST", "/delete", br#"{"ids":[1]}"#);
        assert_eq!(status, 200);
        let (_, body) = server.handle("POST", "/search", br#"{"query":"fox"}"#);
        assert_eq!(body["total"], 0);
        let (status, _) = server.handle("GET", "/stats", b"");
        assert_eq!(status, 200);
        std::fs::remove_dir_all(&dir).ok();
    }
}
