mod render;

use std::sync::Arc;

use anyhow::Context;
use chrono::{DateTime, Utc};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{Notify, RwLock};

use crate::config::Config;
use crate::model::Snapshot;

pub use render::{escape_html, render_page, WebFilterParams, STYLESHEET};

const RELAY_R_PNG: &[u8] = include_bytes!("../../assets/relay_r.png");
const RELAY_HORIZONTAL_PNG: &[u8] = include_bytes!("../../assets/relay_horizontal.png");

#[derive(Debug, Clone, Default)]
pub struct WebSharedState {
    pub snapshot: Option<Snapshot>,
    pub is_loading: bool,
    pub from_cache: bool,
    pub last_error: Option<String>,
    pub last_updated: Option<DateTime<Utc>>,
}

const MAX_BODY: usize = 16 * 1024;

pub async fn bind_listener(bind: &str, port: u16) -> anyhow::Result<tokio::net::TcpListener> {
    let addr = format!("{bind}:{port}");
    tokio::net::TcpListener::bind(&addr)
        .await
        .with_context(|| format!("failed to bind web listener on {addr}"))
}

pub async fn serve(
    config: Config,
    shared: Arc<RwLock<WebSharedState>>,
    refresh_notify: Arc<Notify>,
) -> anyhow::Result<()> {
    if !config.web.enabled {
        anyhow::bail!("web dashboard is not enabled in config");
    }
    let listener = bind_listener(&config.web.bind, config.web.port).await?;
    serve_listener(listener, config, shared, refresh_notify).await
}

pub async fn serve_listener(
    listener: tokio::net::TcpListener,
    config: Config,
    shared: Arc<RwLock<WebSharedState>>,
    refresh_notify: Arc<Notify>,
) -> anyhow::Result<()> {
    loop {
        let (mut stream, _) = listener.accept().await?;
        let config = config.clone();
        let shared = Arc::clone(&shared);
        let refresh = Arc::clone(&refresh_notify);
        tokio::spawn(async move {
            let _ = handle_connection(&mut stream, &config, shared, refresh).await;
        });
    }
}

struct HttpRequest {
    method: String,
    path: String,
    query: String,
    body: Vec<u8>,
}

async fn handle_connection(
    stream: &mut TcpStream,
    config: &Config,
    shared: Arc<RwLock<WebSharedState>>,
    refresh_notify: Arc<Notify>,
) -> anyhow::Result<()> {
    let req = read_request(stream).await?;
    let path = req.path.as_str();

    match (req.method.as_str(), path) {
        ("GET", "/") => {
            let state = shared.read().await;
            let html = render_page(config, &state, &req.query);
            respond(
                stream,
                200,
                "OK",
                &[("Content-Type", "text/html; charset=utf-8")],
                html.as_bytes(),
            )
            .await?;
        }
        ("GET", "/style.css") => {
            respond(
                stream,
                200,
                "OK",
                &[("Content-Type", "text/css; charset=utf-8")],
                STYLESHEET.as_bytes(),
            )
            .await?;
        }
        ("GET", "/favicon.png") | ("GET", "/assets/relay_r.png") => {
            respond(
                stream,
                200,
                "OK",
                &[
                    ("Content-Type", "image/png"),
                    ("Cache-Control", "public, max-age=86400"),
                ],
                RELAY_R_PNG,
            )
            .await?;
        }
        ("GET", "/assets/relay_horizontal.png") => {
            respond(
                stream,
                200,
                "OK",
                &[
                    ("Content-Type", "image/png"),
                    ("Cache-Control", "public, max-age=86400"),
                ],
                RELAY_HORIZONTAL_PNG,
            )
            .await?;
        }
        ("GET", "/api/snapshot.json") => {
            let state = shared.read().await;
            let json = snapshot_json(&state);
            respond(
                stream,
                200,
                "OK",
                &[("Content-Type", "application/json; charset=utf-8")],
                json.as_bytes(),
            )
            .await?;
        }
        ("POST", "/refresh") => {
            let form = parse_form(&req.body);
            let return_to =
                sanitize_return_to(form.get("return_to").map(|s| s.as_str()).unwrap_or("/"));

            {
                let mut state = shared.write().await;
                state.is_loading = true;
            }
            refresh_notify.notify_one();

            respond(
                stream,
                303,
                "See Other",
                &[
                    ("Content-Type", "text/html; charset=utf-8"),
                    ("Location", &return_to),
                ],
                b"",
            )
            .await?;
        }
        _ => {
            let body = render::render_404();
            respond(
                stream,
                404,
                "Not Found",
                &[("Content-Type", "text/html; charset=utf-8")],
                body.as_bytes(),
            )
            .await?;
        }
    }
    Ok(())
}

fn snapshot_json(state: &WebSharedState) -> String {
    serde_json::json!({
        "snapshot": state.snapshot,
        "is_loading": state.is_loading,
        "from_cache": state.from_cache,
        "last_error": state.last_error,
        "last_updated": state.last_updated,
    })
    .to_string()
}

pub(crate) fn sanitize_return_to(path: &str) -> String {
    let trimmed = path.trim();
    if trimmed.starts_with('/') && !trimmed.starts_with("//") {
        trimmed.to_string()
    } else {
        "/".to_string()
    }
}

async fn read_request(stream: &mut TcpStream) -> anyhow::Result<HttpRequest> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let n = stream.read(&mut chunk).await?;
        if n == 0 && buf.is_empty() {
            anyhow::bail!("empty request");
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let header_end = pos + 4;
            let content_length = parse_content_length(&buf[..header_end]);
            let total_needed = header_end + content_length;
            while buf.len() < total_needed {
                let n = stream.read(&mut chunk).await?;
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..n]);
            }
            if content_length > MAX_BODY {
                anyhow::bail!("request body too large");
            }
            break;
        }
        if buf.len() > 64 * 1024 {
            anyhow::bail!("request headers too large");
        }
        if n == 0 {
            break;
        }
    }

    let header_end = buf
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|p| p + 4)
        .unwrap_or(buf.len());
    let header_text = String::from_utf8_lossy(&buf[..header_end.saturating_sub(4)]);
    let mut lines = header_text.lines();
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("GET").to_string();
    let raw_target = parts.next().unwrap_or("/").to_string();
    let (path, query) = match raw_target.split_once('?') {
        Some((p, q)) => (p.to_string(), q.to_string()),
        None => (raw_target, String::new()),
    };

    let mut headers = std::collections::HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    let content_length = headers
        .get("content-length")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let body = if content_length > 0 && header_end <= buf.len() {
        let end = (header_end + content_length).min(buf.len());
        buf[header_end..end].to_vec()
    } else {
        Vec::new()
    };

    Ok(HttpRequest {
        method,
        path,
        query,
        body,
    })
}

fn parse_content_length(headers: &[u8]) -> usize {
    let text = String::from_utf8_lossy(headers);
    for line in text.lines().skip(1) {
        if let Some(rest) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            if let Ok(n) = rest.trim().parse::<usize>() {
                return n.min(MAX_BODY);
            }
        }
    }
    0
}

fn parse_form(body: &[u8]) -> std::collections::HashMap<String, String> {
    let s = String::from_utf8_lossy(body);
    parse_query_pairs(&s)
}

pub(crate) fn parse_query_pairs(query: &str) -> std::collections::HashMap<String, String> {
    let mut map = std::collections::HashMap::new();
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (key, value) = match pair.split_once('=') {
            Some((k, v)) => (k, v),
            None => (pair, ""),
        };
        let key = percent_decode(key);
        let value = percent_decode(value);
        map.insert(key, value);
    }
    map
}

pub(crate) fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                let hex = &bytes[i + 1..i + 3];
                if let Ok(s) = std::str::from_utf8(hex) {
                    if let Ok(v) = u8::from_str_radix(s, 16) {
                        out.push(v);
                        i += 3;
                        continue;
                    }
                }
                out.push(bytes[i]);
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

async fn respond(
    stream: &mut TcpStream,
    code: u16,
    reason: &str,
    extra_headers: &[(&str, &str)],
    body: &[u8],
) -> anyhow::Result<()> {
    let mut head = format!(
        "HTTP/1.1 {code} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    for (k, v) in extra_headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(body).await?;
    stream.shutdown().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{OrgConfig, SortOrder, ThemeConfig, WebConfig};
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;
    use tokio::sync::Notify;

    fn test_config() -> Config {
        Config {
            refresh_interval_secs: 120,
            show_detail_pane: true,
            default_sort: SortOrder::Updated,
            hide_merge_queue: false,
            hide_created_only_issues: false,
            max_age_days: None,
            theme: ThemeConfig::default(),
            cache_enabled: true,
            cache_path: None,
            web: WebConfig::default(),
            orgs: vec![OrgConfig {
                name: "acme".into(),
                host: "github.com".into(),
                verify_repo: None,
                include_repos: vec![],
                exclude_repos: vec![],
            }],
        }
    }

    async fn http_get(addr: &str, target: &str) -> (u16, String, Vec<u8>) {
        let mut stream = TcpStream::connect(addr).await.unwrap();
        let req = format!("GET {target} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
        stream.write_all(req.as_bytes()).await.unwrap();
        let mut buf = Vec::new();
        stream.read_to_end(&mut buf).await.unwrap();
        let text = String::from_utf8_lossy(&buf).to_string();
        let status_line = text.lines().next().unwrap_or("");
        let code = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        let body_bytes = text
            .split_once("\r\n\r\n")
            .map(|(_, b)| b.as_bytes().to_vec())
            .unwrap_or_default();
        (code, text, body_bytes)
    }

    async fn http_post(addr: &str, path: &str, body: &str) -> (u16, String) {
        let mut stream = TcpStream::connect(addr).await.unwrap();
        let req = format!(
            "POST {path} HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(req.as_bytes()).await.unwrap();
        let mut buf = Vec::new();
        stream.read_to_end(&mut buf).await.unwrap();
        let text = String::from_utf8_lossy(&buf).to_string();
        let status_line = text.lines().next().unwrap_or("");
        let code = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        (code, text)
    }

    #[test]
    fn sanitize_return_to_blocks_open_redirect() {
        assert_eq!(sanitize_return_to("/"), "/");
        assert_eq!(sanitize_return_to("/?q=1"), "/?q=1");
        assert_eq!(sanitize_return_to("//evil.com"), "/");
        assert_eq!(sanitize_return_to("https://evil.com"), "/");
    }

    #[tokio::test]
    async fn web_routes_integration() {
        let listener = bind_listener("127.0.0.1", 0).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let config = test_config();
        let shared = Arc::new(RwLock::new(WebSharedState::default()));
        let notify = Arc::new(Notify::new());

        let server = tokio::spawn(serve_listener(
            listener,
            config.clone(),
            Arc::clone(&shared),
            Arc::clone(&notify),
        ));

        tokio::time::sleep(Duration::from_millis(50)).await;

        let addr_str = addr.to_string();
        let (code, _, body) = http_get(&addr_str, "/").await;
        assert_eq!(code, 200);
        let html = String::from_utf8_lossy(&body);
        assert!(html.contains("RELAY"));
        assert!(!html.to_lowercase().contains("<script"));

        let (code, _, body) = http_get(&addr_str, "/style.css").await;
        assert_eq!(code, 200);
        assert!(String::from_utf8_lossy(&body).contains("#0c0a1d"));

        let (code, raw_headers, _) = http_get(&addr_str, "/favicon.png").await;
        assert_eq!(code, 200);
        assert!(raw_headers.contains("Content-Type: image/png"));

        let (code, raw_headers, _) = http_get(&addr_str, "/assets/relay_horizontal.png").await;
        assert_eq!(code, 200);
        assert!(raw_headers.contains("Content-Type: image/png"));

        let (code, _, body) = http_get(&addr_str, "/api/snapshot.json").await;
        assert_eq!(code, 200);
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert!(json.get("snapshot").unwrap().is_null());

        let notified = tokio::spawn(async move {
            notify.notified().await;
        });
        let (code, headers) = http_post(&addr_str, "/refresh", "return_to=%2F").await;
        assert_eq!(code, 303);
        assert!(headers.contains("Location: /"));
        tokio::time::timeout(Duration::from_secs(2), notified)
            .await
            .expect("refresh notify")
            .unwrap();

        {
            let state = shared.read().await;
            assert!(state.is_loading);
        }

        let (code, _, _) = http_get(&addr_str, "/nope").await;
        assert_eq!(code, 404);

        server.abort();
    }
}
