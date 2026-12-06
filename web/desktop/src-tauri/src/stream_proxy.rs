use axum::body::Body;
use axum::extract::{Path as AxumPath, Request as AxumRequest, State as AxumState};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response as AxumResponse};
use axum::routing::any;
use axum::Router;
use futures_util::stream;
use reqwest::Client;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;
use tokio::net::TcpListener;

const MAX_ROUTES: usize = 256;
const CHUNK_TIMEOUT: Duration = Duration::from_secs(15);
const SEND_TIMEOUT: Duration = Duration::from_secs(15);
const VISIONOS_USER_AGENT: &str =
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Safari/605.1.15";
const CHROME_USER_AGENT: &str =
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

#[derive(Clone)]
pub struct ProxiedTarget {
    pub url: String,
    pub headers: HashMap<String, String>,
}

#[derive(Default)]
struct ProxyRoutes {
    entries: HashMap<String, ProxiedTarget>,
    order: VecDeque<String>,
}

impl ProxyRoutes {
    fn insert(&mut self, token: String, target: ProxiedTarget) {
        if !self.entries.contains_key(&token) {
            self.order.push_back(token.clone());
        }
        self.entries.insert(token, target);
        while self.entries.len() > MAX_ROUTES {
            if let Some(oldest) = self.order.pop_front() {
                self.entries.remove(&oldest);
            } else {
                break;
            }
        }
    }

    fn get(&self, token: &str) -> Option<ProxiedTarget> {
        self.entries.get(token).cloned()
    }
}

#[derive(Clone)]
struct LoopbackProxyState {
    client: Client,
    routes: Arc<RwLock<ProxyRoutes>>,
}

/// Ephemeral loopback HTTP/1.1 streaming proxy (`http://127.0.0.1:{port}/stream/{token}`)
/// so WKWebView/Shaka fetches `googlevideo.com` over native HTTP instead of Base64 IPC.
pub struct LocalLoopbackStreamServer {
    port: u16,
    routes: Arc<RwLock<ProxyRoutes>>,
    next_seq: AtomicU64,
    shutdown: Option<tokio::sync::oneshot::Sender<()>>,
}

impl LocalLoopbackStreamServer {
    pub async fn start() -> Result<Self, String> {
        // Dedicated HTTP/1.1 client with no cookie jar prevents HTTP/2 GOAWAY / flow-control
        // stalls and avoids leaking session cookies into anonymous media streams.
        let client = Client::builder()
            .http1_only()
            .connect_timeout(Duration::from_secs(10))
            .tcp_keepalive(Duration::from_secs(30))
            .build()
            .map_err(|e| format!("failed to build loopback HTTP client: {e}"))?;

        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|e| format!("failed to bind loopback listener: {e}"))?;
        let port = listener
            .local_addr()
            .map_err(|e| format!("failed to read loopback port: {e}"))?
            .port();

        let routes = Arc::new(RwLock::new(ProxyRoutes::default()));
        let state = LoopbackProxyState {
            client,
            routes: Arc::clone(&routes),
        };
        let app = Router::new()
            .route("/stream/{token}", any(proxy_stream_handler))
            .with_state(state);

        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        tokio::spawn(async move {
            let server = axum::serve(listener, app).with_graceful_shutdown(async {
                let _ = rx.await;
            });
            let _ = server.await;
        });

        Ok(Self {
            port,
            routes,
            next_seq: AtomicU64::new(1),
            shutdown: Some(tx),
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn register(&self, url: String, headers: HashMap<String, String>) -> String {
        let seq = self.next_seq.fetch_add(1, Ordering::Relaxed);
        let token = format!("s{seq}");
        if let Ok(mut guard) = self.routes.write() {
            guard.insert(token.clone(), ProxiedTarget { url, headers });
        }
        format!("http://127.0.0.1:{}/stream/{token}", self.port)
    }
}

impl Drop for LocalLoopbackStreamServer {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
    }
}

fn cors_headers(out: &mut HeaderMap) {
    out.insert(
        HeaderName::from_static("access-control-allow-origin"),
        HeaderValue::from_static("*"),
    );
    out.insert(
        HeaderName::from_static("access-control-allow-methods"),
        HeaderValue::from_static("GET, POST, HEAD, OPTIONS"),
    );
    out.insert(
        HeaderName::from_static("access-control-allow-headers"),
        HeaderValue::from_static("*"),
    );
    out.insert(
        HeaderName::from_static("access-control-expose-headers"),
        HeaderValue::from_static("*"),
    );
}

fn is_transient_status(status: u16) -> bool {
    status == 408 || status == 429 || status >= 500
}

fn build_upstream_headers(target: &ProxiedTarget, incoming: &HeaderMap) -> reqwest::header::HeaderMap {
    let mut hdrs = reqwest::header::HeaderMap::new();
    for (k, v) in &target.headers {
        if let (Ok(hn), Ok(hv)) = (
            reqwest::header::HeaderName::from_bytes(k.as_bytes()),
            reqwest::header::HeaderValue::from_str(v),
        ) {
            hdrs.insert(hn, hv);
        }
    }
    for key in ["range", "content-type"] {
        if let Some(val) = incoming.get(key) {
            if let (Ok(hn), Ok(hv)) = (
                reqwest::header::HeaderName::from_bytes(key.as_bytes()),
                reqwest::header::HeaderValue::from_bytes(val.as_bytes()),
            ) {
                hdrs.insert(hn, hv);
            }
        }
    }
    if target.url.contains("googlevideo.com/") {
        if target.url.contains("c=VISIONOS") {
            hdrs.remove("origin");
            hdrs.remove("referer");
            hdrs.insert("user-agent", reqwest::header::HeaderValue::from_static(VISIONOS_USER_AGENT));
            hdrs.insert("x-youtube-client-name", reqwest::header::HeaderValue::from_static("101"));
            hdrs.insert("x-youtube-client-version", reqwest::header::HeaderValue::from_static("0.1"));
        } else {
            if !hdrs.contains_key("origin") {
                hdrs.insert("origin", reqwest::header::HeaderValue::from_static("https://www.youtube.com"));
            }
            if !hdrs.contains_key("referer") {
                hdrs.insert("referer", reqwest::header::HeaderValue::from_static("https://www.youtube.com/"));
            }
            if !hdrs.contains_key("user-agent") {
                hdrs.insert("user-agent", reqwest::header::HeaderValue::from_static(CHROME_USER_AGENT));
            }
        }
    }
    hdrs
}

async fn proxy_stream_handler(
    AxumState(state): AxumState<LoopbackProxyState>,
    AxumPath(token): AxumPath<String>,
    req: AxumRequest,
) -> AxumResponse {
    if req.method() == Method::OPTIONS {
        let mut hdrs = HeaderMap::new();
        cors_headers(&mut hdrs);
        return (StatusCode::NO_CONTENT, hdrs).into_response();
    }

    let Some(target) = state.routes.read().ok().and_then(|g| g.get(&token)) else {
        let mut hdrs = HeaderMap::new();
        cors_headers(&mut hdrs);
        return (StatusCode::NOT_FOUND, hdrs, "stream token not found").into_response();
    };

    let method = match reqwest::Method::from_bytes(req.method().as_str().as_bytes()) {
        Ok(m) => m,
        Err(_) => return (StatusCode::METHOD_NOT_ALLOWED, "unsupported method").into_response(),
    };
    let incoming_headers = req.headers().clone();
    let is_head = method == reqwest::Method::HEAD;
    let body_bytes = match axum::body::to_bytes(req.into_body(), 2 * 1024 * 1024).await {
        Ok(b) => b,
        Err(_) => return (StatusCode::PAYLOAD_TOO_LARGE, "request body too large").into_response(),
    };

    let upstream_headers = build_upstream_headers(&target, &incoming_headers);

    let mut upstream_res: Option<reqwest::Response> = None;
    let mut last_err = String::new();
    for attempt in 0..3u32 {
        if attempt > 0 {
            tokio::time::sleep(Duration::from_millis(200 * u64::from(attempt))).await;
        }
        let mut builder = state
            .client
            .request(method.clone(), &target.url)
            .headers(upstream_headers.clone());
        if !body_bytes.is_empty() {
            builder = builder.body(body_bytes.clone());
        }
        match tokio::time::timeout(SEND_TIMEOUT, builder.send()).await {
            Ok(Ok(res)) => {
                if is_transient_status(res.status().as_u16()) && attempt < 2 {
                    last_err = format!("upstream status {}", res.status());
                    continue;
                }
                upstream_res = Some(res);
                break;
            }
            Ok(Err(e)) => {
                last_err = e.to_string();
            }
            Err(_) => {
                last_err = "upstream connect/response timed out".to_string();
            }
        }
    }

    let Some(upstream) = upstream_res else {
        let mut hdrs = HeaderMap::new();
        cors_headers(&mut hdrs);
        return (StatusCode::BAD_GATEWAY, hdrs, last_err).into_response();
    };

    let status = StatusCode::from_u16(upstream.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let mut out_headers = HeaderMap::new();
    cors_headers(&mut out_headers);
    for name in ["content-type", "content-length", "content-range", "accept-ranges"] {
        if let Some(val) = upstream.headers().get(name) {
            if let (Ok(hn), Ok(hv)) = (
                HeaderName::from_bytes(name.as_bytes()),
                HeaderValue::from_bytes(val.as_bytes()),
            ) {
                out_headers.insert(hn, hv);
            }
        }
    }

    if is_head {
        return (status, out_headers, Body::empty()).into_response();
    }

    let byte_stream = stream::unfold(upstream.bytes_stream(), |mut st| async move {
        use futures_util::StreamExt;
        match tokio::time::timeout(CHUNK_TIMEOUT, st.next()).await {
            Ok(Some(Ok(bytes))) => Some((Ok::<_, std::io::Error>(bytes), st)),
            Ok(Some(Err(e))) => Some((Err(std::io::Error::other(e.to_string())), st)),
            Ok(None) => None,
            Err(_) => Some((Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "stream chunk timed out")), st)),
        }
    });

    (status, out_headers, Body::from_stream(byte_stream)).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visionos_headers_strip_origin_and_set_client_ua() {
        let mut custom = HashMap::new();
        custom.insert("Origin".to_string(), "https://www.youtube.com".to_string());
        custom.insert("Referer".to_string(), "https://www.youtube.com/".to_string());
        let target = ProxiedTarget {
            url: "https://rr1---sn.googlevideo.com/videoplayback?c=VISIONOS&itag=140".to_string(),
            headers: custom,
        };
        let hdrs = build_upstream_headers(&target, &HeaderMap::new());
        assert!(hdrs.get("origin").is_none());
        assert!(hdrs.get("referer").is_none());
        assert_eq!(
            hdrs.get("user-agent").and_then(|v| v.to_str().ok()),
            Some(VISIONOS_USER_AGENT)
        );
        assert_eq!(
            hdrs.get("x-youtube-client-name").and_then(|v| v.to_str().ok()),
            Some("101")
        );
    }

    #[test]
    fn route_eviction_keeps_latest_active_entries() {
        let mut routes = ProxyRoutes::default();
        for i in 0..300 {
            routes.insert(
                format!("tok-{i}"),
                ProxiedTarget {
                    url: format!("https://example.com/{i}"),
                    headers: HashMap::new(),
                },
            );
        }
        assert!(routes.get("tok-0").is_none());
        assert!(routes.get("tok-299").is_some());
        assert!(routes.get("tok-200").is_some());
    }

    #[tokio::test]
    async fn loopback_proxy_forwards_range_and_cors() {
        let upstream_app = Router::new().route(
            "/media",
            any(|req: AxumRequest| async move {
                let range = req
                    .headers()
                    .get("range")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                if range == "bytes=0-4" {
                    (
                        StatusCode::PARTIAL_CONTENT,
                        [
                            ("content-type", "audio/mp4"),
                            ("content-range", "bytes 0-4/10"),
                            ("accept-ranges", "bytes"),
                        ],
                        "hello",
                    )
                        .into_response()
                } else {
                    (StatusCode::OK, "helloworld").into_response()
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let up_port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let _ = axum::serve(listener, upstream_app).await;
        });

        let server = LocalLoopbackStreamServer::start().await.unwrap();
        let proxy_url = server.register(format!("http://127.0.0.1:{up_port}/media"), HashMap::new());
        let client = Client::new();
        let res = client
            .get(&proxy_url)
            .header("Range", "bytes=0-4")
            .send()
            .await
            .unwrap();
        assert_eq!(res.status().as_u16(), 206);
        assert_eq!(
            res.headers()
                .get("access-control-allow-origin")
                .and_then(|v| v.to_str().ok()),
            Some("*")
        );
        assert_eq!(
            res.headers()
                .get("content-range")
                .and_then(|v| v.to_str().ok()),
            Some("bytes 0-4/10")
        );
        assert_eq!(res.text().await.unwrap(), "hello");
    }
}
