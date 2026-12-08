use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, CONTENT_RANGE, RANGE};
use reqwest::{Client, StatusCode};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::f64::consts::PI;
use std::fs::{File, OpenOptions};
use std::io::{self, Cursor, Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::time::Duration;
use symphonia::core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
use symphonia::core::codecs::registry::CodecRegistry;
use symphonia::core::codecs::CodecParameters;
use symphonia::core::common::Tier;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo, TrackType};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::units::{Time, TimeBase};
use symphonia_opus::OpusDecoder;
use tauri::{AppHandle, Manager};
use url::Url;

use crate::app_database::AppDatabase;
use crate::auth;
use crate::automix_analyzer::{analyze_pcm_segment, MixCueAnalysis};
use crate::dsp::{
    builtin_autoeq_presets, compute_loudness_gain, EqConfig, MasterEqProcessor, SpectrumAnalyzer,
};
use crate::media_controls::MediaControlsService;

const HTTP_PAGE_SIZE: usize = 256 * 1024;
const HTTP_MAX_CACHE_PAGES: usize = 32;
const HTTP_IO_TIMEOUT: Duration = Duration::from_secs(15);
const PREFETCH_AHEAD_PAGES: u64 = 4;
const RING_SECONDS: usize = 4;
const VISIONOS_USER_AGENT: &str =
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 15_7_3) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15";
const CHROME_USER_AGENT: &str =
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

fn summarize_url(raw: &str) -> String {
    let Ok(parsed) = Url::parse(raw) else {
        return raw.chars().take(60).collect();
    };
    let host = parsed.host_str().unwrap_or("-").to_string();
    let mut c = String::from("-");
    let mut itag = String::from("-");
    let mut clen = String::from("-");
    let mut source = String::from("-");
    for (k, v) in parsed.query_pairs() {
        match k.as_ref() {
            "c" => c = v.into_owned(),
            "itag" => itag = v.into_owned(),
            "clen" => clen = v.into_owned(),
            "source" => source = v.into_owned(),
            _ => {}
        }
    }
    format!("host={host} c={c} itag={itag} clen={clen} source={source}")
}

static LOG_PATH: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
static LOG_MUTEX: Mutex<()> = Mutex::new(());

fn init_native_log(path: PathBuf) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(&path, b"");
    let _ = LOG_PATH.set(path);
}

pub(crate) fn native_log(msg: &str) {
    let Some(path) = LOG_PATH.get() else {
        return;
    };
    let Ok(_guard) = LOG_MUTEX.lock() else {
        return;
    };
    let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) else {
        return;
    };
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let _ = writeln!(f, "[{ts}] {msg}");
}

fn audio_http_client() -> Result<&'static Client, String> {
    static CLIENT: std::sync::OnceLock<Result<Client, String>> = std::sync::OnceLock::new();
    CLIENT
        .get_or_init(|| {
            Client::builder()
                .http1_only()
                .connect_timeout(Duration::from_secs(10))
                .tcp_keepalive(Duration::from_secs(30))
                .redirect(reqwest::redirect::Policy::limited(8))
                .build()
                .map_err(|e| format!("failed to build native audio HTTP client: {e}"))
        })
        .as_ref()
        .map_err(|e| e.clone())
}

fn audio_tokio_rt() -> Result<&'static tokio::runtime::Runtime, String> {
    static RT: std::sync::OnceLock<Result<tokio::runtime::Runtime, String>> =
        std::sync::OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("aura-audio-net")
            .build()
            .map_err(|e| format!("failed to build audio runtime: {e}"))
    })
    .as_ref()
    .map_err(|e| e.clone())
}

fn audio_codec_registry() -> &'static CodecRegistry {
    static REGISTRY: std::sync::OnceLock<CodecRegistry> = std::sync::OnceLock::new();
    REGISTRY.get_or_init(|| {
        let mut registry = CodecRegistry::new();
        symphonia::default::register_enabled_codecs(&mut registry);
        registry.register_audio_decoder_at_tier::<OpusDecoder>(Tier::Fallback);
        registry
    })
}

fn build_upstream_headers(url: &str, custom: &HashMap<String, String>) -> HeaderMap {
    let mut map = HeaderMap::new();
    for (k, v) in custom {
        if let (Ok(name), Ok(val)) = (
            HeaderName::from_bytes(k.trim().as_bytes()),
            HeaderValue::from_str(v),
        ) {
            map.insert(name, val);
        }
    }
    if url.contains("googlevideo.com/") {
        if url.contains("c=VISIONOS") {
            map.remove("origin");
            map.remove("referer");
            if !map.contains_key("user-agent") {
                map.insert("user-agent", HeaderValue::from_static(VISIONOS_USER_AGENT));
            }
            if !map.contains_key("x-youtube-client-name") {
                map.insert("x-youtube-client-name", HeaderValue::from_static("101"));
            }
            if !map.contains_key("x-youtube-client-version") {
                map.insert("x-youtube-client-version", HeaderValue::from_static("1.02"));
            }
        } else {
            let is_web_remix = url.contains("c=WEB_REMIX");
            if !map.contains_key("origin") {
                map.insert(
                    "origin",
                    HeaderValue::from_static(if is_web_remix {
                        "https://music.youtube.com"
                    } else {
                        "https://www.youtube.com"
                    }),
                );
            }
            if !map.contains_key("referer") {
                map.insert(
                    "referer",
                    HeaderValue::from_static(if is_web_remix {
                        "https://music.youtube.com/"
                    } else {
                        "https://www.youtube.com/"
                    }),
                );
            }
            if !map.contains_key("user-agent") {
                map.insert("user-agent", HeaderValue::from_static(CHROME_USER_AGENT));
            }
        }
    } else if !map.contains_key("user-agent") {
        map.insert("user-agent", HeaderValue::from_static(CHROME_USER_AGENT));
    }
    map
}

fn parse_content_range_total(val: Option<&HeaderValue>) -> Option<u64> {
    let s = val?.to_str().ok()?;
    let slash = s.rsplit('/').next()?;
    if slash == "*" {
        return None;
    }
    slash.trim().parse::<u64>().ok()
}

fn is_transient_status(code: u16) -> bool {
    code == 408 || code == 429 || code >= 500
}

#[derive(Default)]
struct SharedPageCache {
    pages: VecDeque<(u64, Vec<u8>)>,
    in_flight: HashSet<u64>,
    prefetch_target: Option<u64>,
    eof_page: Option<u64>,
}

struct PageCacheSync {
    inner: Mutex<SharedPageCache>,
    cv: Condvar,
}

impl PageCacheSync {
    fn new() -> Self {
        Self {
            inner: Mutex::new(SharedPageCache::default()),
            cv: Condvar::new(),
        }
    }
}

fn fetch_http_range_page(
    rt: &tokio::runtime::Runtime,
    client: &Client,
    url: &str,
    headers: &HeaderMap,
    start: u64,
    end: u64,
) -> io::Result<(u16, Option<u64>, Vec<u8>)> {
    let range_val = format!("bytes={start}-{end}");
    rt.block_on(async move {
        let mut last_err = io::Error::other("HTTP fetch failed");
        for attempt in 0..3u32 {
            if attempt > 0 {
                tokio::time::sleep(Duration::from_millis(200 * u64::from(attempt))).await;
            }
            let send_res = tokio::time::timeout(
                HTTP_IO_TIMEOUT,
                client
                    .get(url)
                    .headers(headers.clone())
                    .header(RANGE, &range_val)
                    .send(),
            )
            .await;

            let resp = match send_res {
                Ok(Ok(r)) => r,
                Ok(Err(e)) => {
                    last_err = io::Error::other(e);
                    continue;
                }
                Err(_) => {
                    last_err = io::Error::new(io::ErrorKind::TimedOut, "http send timeout");
                    continue;
                }
            };

            let status = resp.status().as_u16();
            if status == StatusCode::RANGE_NOT_SATISFIABLE.as_u16() {
                return Ok((status, None, Vec::new()));
            }
            if is_transient_status(status) && attempt < 2 {
                last_err = io::Error::other(format!("HTTP {status}"));
                continue;
            }
            if !resp.status().is_success() && status != StatusCode::PARTIAL_CONTENT.as_u16() {
                native_log(&format!(
                    "HTTP range error status={status} range={range_val} {}",
                    summarize_url(url)
                ));
                return Err(io::Error::other(format!("HTTP {status}")));
            }
            let total_len = parse_content_range_total(resp.headers().get(CONTENT_RANGE));
            match tokio::time::timeout(HTTP_IO_TIMEOUT, resp.bytes()).await {
                Ok(Ok(bytes)) => return Ok((status, total_len, bytes.to_vec())),
                Ok(Err(e)) => {
                    last_err = io::Error::other(e);
                }
                Err(_) => {
                    last_err = io::Error::new(io::ErrorKind::TimedOut, "http body timeout");
                }
            }
        }
        Err(last_err)
    })
}

enum HttpTransport {
    Paged {
        total_len: Option<u64>,
        cache: Arc<PageCacheSync>,
        _prefetch_guard: Arc<AtomicBool>,
    },
    Sequential {
        buf: Vec<u8>,
        cursor: usize,
        stream: Option<reqwest::Response>,
    },
}

struct HttpMediaSource {
    client: Client,
    rt: &'static tokio::runtime::Runtime,
    url: String,
    headers: HeaderMap,
    stop: Arc<AtomicBool>,
    pos: u64,
    transport: HttpTransport,
}

impl HttpMediaSource {
    fn open(
        url: &str,
        request_headers: &HashMap<String, String>,
        stop: Arc<AtomicBool>,
    ) -> io::Result<Self> {
        let rt = audio_tokio_rt().map_err(io::Error::other)?;
        let client = audio_http_client().map_err(io::Error::other)?.clone();
        let headers = build_upstream_headers(url, request_headers);

        let initial_end = (HTTP_PAGE_SIZE - 1) as u64;
        let range_val = format!("bytes=0-{initial_end}");
        let mut last_err = io::Error::other("http open failed");
        let mut open_resp: Option<reqwest::Response> = None;
        for attempt in 0..3u32 {
            if stop.load(Ordering::Relaxed) {
                return Err(io::Error::new(io::ErrorKind::Interrupted, "stopped"));
            }
            if attempt > 0 {
                std::thread::sleep(Duration::from_millis(200 * u64::from(attempt)));
            }
            let send_res = rt.block_on(async {
                tokio::time::timeout(
                    HTTP_IO_TIMEOUT,
                    client
                        .get(url)
                        .headers(headers.clone())
                        .header(RANGE, &range_val)
                        .send(),
                )
                .await
            });
            match send_res {
                Ok(Ok(resp)) => {
                    let code = resp.status().as_u16();
                    if is_transient_status(code) && attempt < 2 {
                        last_err = io::Error::other(format!("HTTP {code}"));
                        continue;
                    }
                    if !resp.status().is_success() && resp.status() != StatusCode::PARTIAL_CONTENT {
                        return Err(io::Error::other(format!("HTTP {code}")));
                    }
                    open_resp = Some(resp);
                    break;
                }
                Ok(Err(e)) => last_err = io::Error::other(e),
                Err(_) => last_err = io::Error::new(io::ErrorKind::TimedOut, "http open timeout"),
            }
        }
        let resp = open_resp.ok_or(last_err)?;

        if resp.status() == StatusCode::PARTIAL_CONTENT {
            let total_len = parse_content_range_total(resp.headers().get(CONTENT_RANGE));
            let bytes = rt.block_on(async {
                tokio::time::timeout(HTTP_IO_TIMEOUT, resp.bytes())
                    .await
                    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "http init body timeout"))?
                    .map_err(io::Error::other)
            })?;

            let cache = Arc::new(PageCacheSync::new());
            if let Ok(mut guard) = cache.inner.lock() {
                if bytes.is_empty() {
                    guard.eof_page = Some(0);
                } else {
                    guard.pages.push_back((0, bytes.to_vec()));
                    guard.prefetch_target = Some(1);
                }
            }

            let prefetch_stop = Arc::new(AtomicBool::new(false));
            let pf_stop_flag = Arc::clone(&stop);
            let pf_guard = Arc::clone(&prefetch_stop);
            let pf_cache = Arc::clone(&cache);
            let pf_client = client.clone();
            let pf_url = url.to_string();
            let pf_headers = headers.clone();

            std::thread::Builder::new()
                .name("aura-audio-prefetch".to_string())
                .spawn(move || {
                    while !pf_stop_flag.load(Ordering::Relaxed) && !pf_guard.load(Ordering::Relaxed) {
                        let next_page = {
                            let mut guard = pf_cache.inner.lock().unwrap();
                            let mut found = None;
                            while !pf_stop_flag.load(Ordering::Relaxed)
                                && !pf_guard.load(Ordering::Relaxed)
                            {
                                if let Some(base) = guard.prefetch_target {
                                    for offset in 0..PREFETCH_AHEAD_PAGES {
                                        let cand = base + offset;
                                        if let Some(eof_p) = guard.eof_page {
                                            if cand >= eof_p {
                                                break;
                                            }
                                        }
                                        if let Some(total) = total_len {
                                            if cand.saturating_mul(HTTP_PAGE_SIZE as u64) >= total {
                                                break;
                                            }
                                        }
                                        let cached = guard.pages.iter().any(|(i, _)| *i == cand);
                                        if !cached && !guard.in_flight.contains(&cand) {
                                            guard.in_flight.insert(cand);
                                            found = Some(cand);
                                            break;
                                        }
                                    }
                                    if found.is_some() {
                                        break;
                                    }
                                }
                                let (g, _) = pf_cache
                                    .cv
                                    .wait_timeout(guard, Duration::from_millis(250))
                                    .unwrap();
                                guard = g;
                            }
                            found
                        };

                        let Some(page_idx) = next_page else {
                            continue;
                        };
                        let start = page_idx.saturating_mul(HTTP_PAGE_SIZE as u64);
                        let end = start + HTTP_PAGE_SIZE as u64 - 1;
                        let fetched =
                            fetch_http_range_page(rt, &pf_client, &pf_url, &pf_headers, start, end);

                        let mut guard = pf_cache.inner.lock().unwrap();
                        guard.in_flight.remove(&page_idx);
                        match fetched {
                            Ok((status, _, data)) => {
                                if status == StatusCode::RANGE_NOT_SATISFIABLE.as_u16() || data.is_empty() {
                                    guard.eof_page = Some(
                                        guard.eof_page.map_or(page_idx, |prev| prev.min(page_idx)),
                                    );
                                } else if !guard.pages.iter().any(|(i, _)| *i == page_idx) {
                                    if guard.pages.len() >= HTTP_MAX_CACHE_PAGES {
                                        guard.pages.pop_front();
                                    }
                                    guard.pages.push_back((page_idx, data));
                                }
                            }
                            Err(e) => {
                                let msg = e.to_string();
                                if msg.contains("HTTP 403") || msg.contains("HTTP 401") {
                                    guard.eof_page = Some(
                                        guard.eof_page.map_or(page_idx, |prev| prev.min(page_idx)),
                                    );
                                }
                            }
                        }
                        pf_cache.cv.notify_all();
                    }
                })
                .ok();

            return Ok(Self {
                client,
                rt,
                url: url.to_string(),
                headers,
                stop,
                pos: 0,
                transport: HttpTransport::Paged {
                    total_len,
                    cache,
                    _prefetch_guard: prefetch_stop,
                },
            });
        }

        Ok(Self {
            client,
            rt,
            url: url.to_string(),
            headers,
            stop,
            pos: 0,
            transport: HttpTransport::Sequential {
                buf: Vec::new(),
                cursor: 0,
                stream: Some(resp),
            },
        })
    }

    fn fetch_page_bytes(&mut self, page_idx: u64) -> io::Result<Vec<u8>> {
        let HttpTransport::Paged { total_len, cache, .. } = &mut self.transport else {
            return Err(io::Error::other("not paged"));
        };

        if let Some(total) = *total_len {
            if page_idx.saturating_mul(HTTP_PAGE_SIZE as u64) >= total {
                return Ok(Vec::new());
            }
        }

        {
            let mut guard = cache.inner.lock().unwrap();
            guard.prefetch_target = Some(page_idx + 1);
            cache.cv.notify_all();

            if let Some(pos) = guard.pages.iter().position(|(idx, _)| *idx == page_idx) {
                if let Some(entry) = guard.pages.remove(pos) {
                    guard.pages.push_back(entry);
                }
                return Ok(guard.pages.back().expect("just pushed").1.clone());
            }

            // If prefetch already has this page in flight, wait briefly for it rather than duplicating the HTTP call.
            while guard.in_flight.contains(&page_idx) && !self.stop.load(Ordering::Relaxed) {
                let (g, _) = cache.cv.wait_timeout(guard, Duration::from_millis(50)).unwrap();
                guard = g;
                if let Some(pos) = guard.pages.iter().position(|(idx, _)| *idx == page_idx) {
                    if let Some(entry) = guard.pages.remove(pos) {
                        guard.pages.push_back(entry);
                    }
                    return Ok(guard.pages.back().expect("just pushed").1.clone());
                }
            }
            guard.in_flight.insert(page_idx);
        }

        if self.stop.load(Ordering::Relaxed) {
            if let Ok(mut guard) = cache.inner.lock() {
                guard.in_flight.remove(&page_idx);
                cache.cv.notify_all();
            }
            return Err(io::Error::new(io::ErrorKind::Interrupted, "stopped"));
        }

        let start = page_idx.saturating_mul(HTTP_PAGE_SIZE as u64);
        let end = start + HTTP_PAGE_SIZE as u64 - 1;
        let fetched = fetch_http_range_page(self.rt, &self.client, &self.url, &self.headers, start, end);

        let mut guard = cache.inner.lock().unwrap();
        guard.in_flight.remove(&page_idx);
        match fetched {
            Ok((_, _, data)) => {
                if guard.pages.len() >= HTTP_MAX_CACHE_PAGES {
                    guard.pages.pop_front();
                }
                guard.pages.push_back((page_idx, data.clone()));
                cache.cv.notify_all();
                Ok(data)
            }
            Err(e) => {
                cache.cv.notify_all();
                Err(e)
            }
        }
    }
}

impl Drop for HttpMediaSource {
    fn drop(&mut self) {
        if let HttpTransport::Paged {
            cache,
            _prefetch_guard,
            ..
        } = &self.transport
        {
            _prefetch_guard.store(true, Ordering::Relaxed);
            cache.cv.notify_all();
        }
    }
}

impl Read for HttpMediaSource {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() || self.stop.load(Ordering::Relaxed) {
            return Ok(0);
        }

        match &mut self.transport {
            HttpTransport::Paged { total_len, .. } => {
                if let Some(total) = *total_len {
                    if self.pos >= total {
                        return Ok(0);
                    }
                }
                let page_idx = self.pos / HTTP_PAGE_SIZE as u64;
                let page_off = (self.pos % HTTP_PAGE_SIZE as u64) as usize;
                let page = self.fetch_page_bytes(page_idx)?;
                if page_off >= page.len() {
                    return Ok(0);
                }
                let avail = page.len() - page_off;
                let n = out.len().min(avail);
                out[..n].copy_from_slice(&page[page_off..page_off + n]);
                self.pos += n as u64;
                Ok(n)
            }
            HttpTransport::Sequential {
                buf,
                cursor,
                stream,
            } => {
                if *cursor >= buf.len() {
                    buf.clear();
                    *cursor = 0;
                    if let Some(resp) = stream.as_mut() {
                        let chunk = self.rt.block_on(async {
                            tokio::time::timeout(HTTP_IO_TIMEOUT, resp.chunk())
                                .await
                                .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "chunk timeout"))?
                                .map_err(io::Error::other)
                        })?;
                        match chunk {
                            Some(c) => buf.extend_from_slice(&c),
                            None => {
                                *stream = None;
                                return Ok(0);
                            }
                        }
                    } else {
                        return Ok(0);
                    }
                }
                let avail = buf.len() - *cursor;
                let n = out.len().min(avail);
                out[..n].copy_from_slice(&buf[*cursor..*cursor + n]);
                *cursor += n;
                self.pos += n as u64;
                Ok(n)
            }
        }
    }
}

impl Seek for HttpMediaSource {
    fn seek(&mut self, style: SeekFrom) -> io::Result<u64> {
        let HttpTransport::Paged { total_len, .. } = &self.transport else {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "sequential HTTP stream is not seekable",
            ));
        };
        let target: i128 = match style {
            SeekFrom::Start(p) => i128::from(p),
            SeekFrom::Current(d) => i128::from(self.pos) + i128::from(d),
            SeekFrom::End(d) => {
                let len = (*total_len).ok_or_else(|| {
                    io::Error::new(io::ErrorKind::Unsupported, "unknown HTTP stream length")
                })?;
                i128::from(len) + i128::from(d)
            }
        };
        if target < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "seek before start of stream",
            ));
        }
        self.pos = target as u64;
        Ok(self.pos)
    }
}

impl MediaSource for HttpMediaSource {
    fn is_seekable(&self) -> bool {
        matches!(self.transport, HttpTransport::Paged { .. })
    }

    fn byte_len(&self) -> Option<u64> {
        match &self.transport {
            HttpTransport::Paged { total_len, .. } => *total_len,
            HttpTransport::Sequential { .. } => None,
        }
    }
}

fn single_sample_entry_view(mut source: Box<dyn MediaSource>) -> Box<dyn MediaSource> {
    const HEAD_MAX: usize = 64 * 1024;
    if !source.is_seekable() || source.seek(SeekFrom::Start(0)).is_err() {
        return source;
    }
    let mut head = vec![0u8; HEAD_MAX];
    let mut filled = 0;
    while filled < HEAD_MAX {
        match source.read(&mut head[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(_) => break,
        }
    }
    head.truncate(filled);
    if source.seek(SeekFrom::Start(0)).is_err() {
        return source;
    }
    let is_mp4 = head.get(4..8) == Some(b"ftyp");
    let stsd_at = if is_mp4 {
        head.windows(4).position(|w| w == b"stsd")
    } else {
        None
    };
    let Some(at) = stsd_at else {
        return source;
    };
    let count_at = at + 8;
    let Some(count) = head
        .get(count_at..count_at + 4)
        .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    else {
        return source;
    };
    if count <= 1 {
        return source;
    }
    head[count_at..count_at + 4].copy_from_slice(&1u32.to_be_bytes());
    Box::new(PatchedHeadSource {
        head,
        inner: source,
        pos: 0,
    })
}

struct PatchedHeadSource {
    head: Vec<u8>,
    inner: Box<dyn MediaSource>,
    pos: u64,
}

impl Read for PatchedHeadSource {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let head_len = self.head.len() as u64;
        if self.pos < head_len {
            let start = self.pos as usize;
            let n = out.len().min(self.head.len() - start);
            out[..n].copy_from_slice(&self.head[start..start + n]);
            self.pos += n as u64;
            return Ok(n);
        }
        self.inner.seek(SeekFrom::Start(self.pos))?;
        let n = self.inner.read(out)?;
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for PatchedHeadSource {
    fn seek(&mut self, style: SeekFrom) -> io::Result<u64> {
        let target = match style {
            SeekFrom::Start(p) => p as i64,
            SeekFrom::Current(d) => self.pos as i64 + d,
            SeekFrom::End(d) => {
                let len = self.inner.byte_len().ok_or_else(|| {
                    io::Error::new(io::ErrorKind::Unsupported, "unknown length")
                })?;
                len as i64 + d
            }
        };
        if target < 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "seek before start"));
        }
        self.pos = target as u64;
        Ok(self.pos)
    }
}

impl MediaSource for PatchedHeadSource {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        self.inner.byte_len()
    }
}

fn is_hls_stream(url: &str, mime_type: &str) -> bool {
    let lower_url = url.split('?').next().unwrap_or(url).to_ascii_lowercase();
    let lower_mime = mime_type.to_ascii_lowercase();
    lower_url.ends_with(".m3u8")
        || lower_mime.contains("mpegurl")
        || lower_mime.contains("application/x-mpegurl")
}

fn extract_attr_uri(line: &str) -> Option<&str> {
    let idx = line.find("URI=\"")?;
    let rest = &line[idx + 5..];
    let end = rest.find('"')?;
    Some(&rest[..end])
}

struct HlsMediaSource {
    client: Client,
    rt: &'static tokio::runtime::Runtime,
    playlist_url: String,
    headers: HeaderMap,
    stop: Arc<AtomicBool>,
    pending_segments: VecDeque<String>,
    seen_segments: HashSet<String>,
    init_loaded: bool,
    endlist: bool,
    buf: Vec<u8>,
    cursor: usize,
    pos: u64,
    first_ext: Option<String>,
}

impl HlsMediaSource {
    fn open(
        url: &str,
        request_headers: &HashMap<String, String>,
        stop: Arc<AtomicBool>,
    ) -> io::Result<Self> {
        let rt = audio_tokio_rt().map_err(io::Error::other)?;
        let client = audio_http_client().map_err(io::Error::other)?.clone();
        let headers = build_upstream_headers(url, request_headers);
        let mut src = Self {
            client,
            rt,
            playlist_url: url.to_string(),
            headers,
            stop,
            pending_segments: VecDeque::new(),
            seen_segments: HashSet::new(),
            init_loaded: false,
            endlist: false,
            buf: Vec::new(),
            cursor: 0,
            pos: 0,
            first_ext: None,
        };
        src.resolve_initial_playlist()?;
        Ok(src)
    }

    fn fetch_text(&self, url: &str) -> io::Result<String> {
        let client = &self.client;
        let headers = &self.headers;
        self.rt.block_on(async {
            let resp = tokio::time::timeout(HTTP_IO_TIMEOUT, client.get(url).headers(headers.clone()).send())
                .await
                .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "hls playlist timeout"))?
                .map_err(io::Error::other)?;
            let resp = resp.error_for_status().map_err(io::Error::other)?;
            tokio::time::timeout(HTTP_IO_TIMEOUT, resp.text())
                .await
                .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "hls text timeout"))?
                .map_err(io::Error::other)
        })
    }

    fn resolve_initial_playlist(&mut self) -> io::Result<()> {
        let text = self.fetch_text(&self.playlist_url)?;
        if text.contains("#EXT-X-STREAM-INF") {
            let base = Url::parse(&self.playlist_url).map_err(io::Error::other)?;
            let mut next_is_uri = false;
            for line in text.lines().map(str::trim) {
                if line.starts_with("#EXT-X-STREAM-INF") {
                    next_is_uri = true;
                    continue;
                }
                if next_is_uri && !line.is_empty() && !line.starts_with('#') {
                    if let Ok(resolved) = base.join(line) {
                        self.playlist_url = resolved.to_string();
                        break;
                    }
                    next_is_uri = false;
                }
            }
            let media_text = self.fetch_text(&self.playlist_url)?;
            self.enqueue_media_playlist(&media_text)?;
        } else {
            self.enqueue_media_playlist(&text)?;
        }
        Ok(())
    }

    fn enqueue_media_playlist(&mut self, text: &str) -> io::Result<()> {
        let base = Url::parse(&self.playlist_url).map_err(io::Error::other)?;
        if text.contains("#EXT-X-ENDLIST") {
            self.endlist = true;
        }
        for line in text.lines().map(str::trim) {
            if line.is_empty() {
                continue;
            }
            if !self.init_loaded && line.starts_with("#EXT-X-MAP:") {
                if let Some(uri) = extract_attr_uri(line) {
                    if let Ok(resolved) = base.join(uri) {
                        self.init_loaded = true;
                        self.pending_segments.push_back(resolved.to_string());
                    }
                }
                continue;
            }
            if line.starts_with('#') {
                continue;
            }
            if let Ok(resolved) = base.join(line) {
                let s = resolved.to_string();
                if self.first_ext.is_none() {
                    let clean = s.split('?').next().unwrap_or(&s);
                    if let Some(ext) = std::path::Path::new(clean).extension().and_then(|e| e.to_str()) {
                        self.first_ext = Some(ext.to_string());
                    }
                }
                if self.seen_segments.insert(s.clone()) {
                    if self.seen_segments.len() > 256 {
                        self.seen_segments.clear();
                        self.seen_segments.insert(s.clone());
                    }
                    self.pending_segments.push_back(s);
                }
            }
        }
        Ok(())
    }

    fn load_next_segment(&mut self) -> io::Result<bool> {
        if self.pending_segments.is_empty() && !self.endlist {
            let text = self.fetch_text(&self.playlist_url)?;
            self.enqueue_media_playlist(&text)?;
        }
        let Some(seg_url) = self.pending_segments.pop_front() else {
            return Ok(false);
        };
        let client = &self.client;
        let headers = &self.headers;
        let bytes = self.rt.block_on(async {
            let resp = tokio::time::timeout(HTTP_IO_TIMEOUT, client.get(&seg_url).headers(headers.clone()).send())
                .await
                .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "hls seg timeout"))?
                .map_err(io::Error::other)?;
            let resp = resp.error_for_status().map_err(io::Error::other)?;
            tokio::time::timeout(HTTP_IO_TIMEOUT, resp.bytes())
                .await
                .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "hls seg body timeout"))?
                .map_err(io::Error::other)
        })?;
        self.buf = bytes.to_vec();
        self.cursor = 0;
        Ok(!self.buf.is_empty())
    }
}

impl Read for HlsMediaSource {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() || self.stop.load(Ordering::Relaxed) {
            return Ok(0);
        }
        while self.cursor >= self.buf.len() {
            if !self.load_next_segment()? {
                return Ok(0);
            }
        }
        let avail = self.buf.len() - self.cursor;
        let n = out.len().min(avail);
        out[..n].copy_from_slice(&self.buf[self.cursor..self.cursor + n]);
        self.cursor += n;
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for HlsMediaSource {
    fn seek(&mut self, _style: SeekFrom) -> io::Result<u64> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "HLS stream is sequential"))
    }
}

impl MediaSource for HlsMediaSource {
    fn is_seekable(&self) -> bool {
        false
    }

    fn byte_len(&self) -> Option<u64> {
        None
    }
}

fn infer_extension_from_mime(clean_mime: &str) -> Option<&'static str> {
    match clean_mime {
        "audio/webm" | "video/webm" => Some("webm"),
        "audio/x-matroska" | "video/x-matroska" | "audio/matroska" => Some("mkv"),
        "audio/mp4" | "audio/m4a" | "audio/x-m4a" => Some("mp4"),
        "audio/aac" | "audio/aacp" | "audio/x-aac" => Some("aac"),
        "audio/ogg" | "application/ogg" => Some("ogg"),
        "audio/opus" => Some("opus"),
        "audio/flac" | "audio/x-flac" => Some("flac"),
        "audio/mpeg" | "audio/mp3" => Some("mp3"),
        "audio/wav" | "audio/x-wav" | "audio/wave" => Some("wav"),
        "audio/aiff" | "audio/x-aiff" => Some("aiff"),
        _ => None,
    }
}

fn build_hint(url: &str, mime_type: &str) -> Hint {
    let mut hint = Hint::new();
    let clean_mime = mime_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if !clean_mime.is_empty() {
        hint.mime_type(&clean_mime);
    }
    let path_part = url.split('?').next().unwrap_or(url);
    let url_ext = std::path::Path::new(path_part)
        .extension()
        .and_then(|e| e.to_str())
        .filter(|e| !e.is_empty());
    if let Some(ext) = url_ext {
        hint.with_extension(ext);
    } else if let Some(ext) = infer_extension_from_mime(&clean_mime) {
        hint.with_extension(ext);
    }
    hint
}

struct OpenedTrack {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track_id: u32,
    time_base: Option<TimeBase>,
    src_sample_rate: u32,
    duration_sec: Option<f64>,
}

#[derive(Clone)]
enum AudioSourceSpec {
    Url {
        url: String,
        mime: String,
        headers: HashMap<String, String>,
    },
    Bytes {
        data: Arc<Vec<u8>>,
        mime: String,
    },
}

fn open_symphonia_source(
    spec: &AudioSourceSpec,
    stop: &Arc<AtomicBool>,
) -> Result<OpenedTrack, String> {
    let (source, hint): (Box<dyn MediaSource>, Hint) = match spec {
        AudioSourceSpec::Bytes { data, mime } => {
            let cursor = Cursor::new(data.as_ref().clone());
            let source = single_sample_entry_view(Box::new(cursor));
            let hint = build_hint("", mime);
            (source, hint)
        }
        AudioSourceSpec::Url { url, mime, headers } => {
            if (url.starts_with("http://") || url.starts_with("https://")) && is_hls_stream(url, mime) {
                let hls = HlsMediaSource::open(url, headers, Arc::clone(stop))
                    .map_err(|e| format!("Failed opening HLS stream: {e}"))?;
                let mut hint = Hint::new();
                if let Some(ref ext) = hls.first_ext {
                    hint.with_extension(ext);
                }
                (Box::new(hls), hint)
            } else if url.starts_with("http://") || url.starts_with("https://") {
                let http = HttpMediaSource::open(url, headers, Arc::clone(stop))
                    .map_err(|e| format!("Failed opening HTTP stream: {e}"))?;
                let source = single_sample_entry_view(Box::new(http));
                let hint = build_hint(url, mime);
                (source, hint)
            } else {
                let path = if url.starts_with("file://") {
                    Url::parse(url)
                        .ok()
                        .and_then(|u| u.to_file_path().ok())
                        .unwrap_or_else(|| PathBuf::from(url))
                } else {
                    PathBuf::from(url)
                };
                let file = File::open(&path).map_err(|e| format!("Failed opening file: {e}"))?;
                let source = single_sample_entry_view(Box::new(file));
                let hint = build_hint(url, mime);
                (source, hint)
            }
        }
    };

    let mss = MediaSourceStream::new(source, Default::default());
    let format = symphonia::default::get_probe()
        .probe(&hint, mss, FormatOptions::default(), MetadataOptions::default())
        .or_else(|e| {
            // Retry extensionless probe if mime hint disagreed with actual container bytes.
            if let AudioSourceSpec::Url { url, headers, .. } = spec {
                if url.starts_with("http://") || url.starts_with("https://") {
                    if let Ok(http2) = HttpMediaSource::open(url, headers, Arc::clone(stop)) {
                        let mss2 = MediaSourceStream::new(single_sample_entry_view(Box::new(http2)), Default::default());
                        return symphonia::default::get_probe().probe(
                            &Hint::new(),
                            mss2,
                            FormatOptions::default(),
                            MetadataOptions::default(),
                        );
                    }
                }
            }
            Err(e)
        })
        .map_err(|e| format!("Failed probing audio container: {e}"))?;

    let track = format
        .default_track(TrackType::Audio)
        .ok_or_else(|| "No audio track found in stream".to_string())?
        .clone();
    let Some(CodecParameters::Audio(ref audio_params)) = track.codec_params else {
        return Err("Default track is not audio".to_string());
    };
    let decoder = audio_codec_registry()
        .make_audio_decoder(audio_params, &AudioDecoderOptions::default())
        .map_err(|e| format!("Unsupported audio codec: {e}"))?;

    let src_sample_rate = audio_params.sample_rate.unwrap_or(44_100).max(8_000);
    let duration_sec = match (track.num_frames, track.time_base) {
        (Some(frames), Some(tb)) => i64::try_from(frames)
            .ok()
            .and_then(|ts| tb.calc_time(ts.into()))
            .map(|t| t.as_secs_f64()),
        _ => None,
    };

    Ok(OpenedTrack {
        format,
        decoder,
        track_id: track.id,
        time_base: track.time_base,
        src_sample_rate,
        duration_sec,
    })
}

struct StereoResampler {
    pos: f64,
    prev_l: f32,
    prev_r: f32,
    has_prev: bool,
}

impl StereoResampler {
    fn new() -> Self {
        Self {
            pos: 0.0,
            prev_l: 0.0,
            prev_r: 0.0,
            has_prev: false,
        }
    }

    fn reset(&mut self) {
        self.pos = 0.0;
        self.prev_l = 0.0;
        self.prev_r = 0.0;
        self.has_prev = false;
    }

    fn push_interleaved(
        &mut self,
        interleaved: &[f32],
        channels: usize,
        src_rate: u32,
        dst_rate: u32,
        out: &mut Vec<f32>,
    ) {
        out.clear();
        if channels == 0 || interleaved.is_empty() {
            return;
        }
        let frames = interleaved.len() / channels;
        if frames == 0 {
            return;
        }
        let get_lr = |idx: usize| -> (f32, f32) {
            let base = idx * channels;
            let l = interleaved[base];
            let r = if channels > 1 { interleaved[base + 1] } else { l };
            (l, r)
        };

        if src_rate == dst_rate {
            out.reserve(frames * 2);
            for i in 0..frames {
                let (l, r) = get_lr(i);
                out.push(l);
                out.push(r);
            }
            let (last_l, last_r) = get_lr(frames - 1);
            self.prev_l = last_l;
            self.prev_r = last_r;
            self.has_prev = true;
            return;
        }

        let step = f64::from(src_rate) / f64::from(dst_rate.max(8_000));
        if !self.has_prev {
            let (l0, r0) = get_lr(0);
            self.prev_l = l0;
            self.prev_r = r0;
            self.has_prev = true;
        }

        while self.pos < frames as f64 {
            let (l0, r0, l1, r1, frac) = if self.pos < 0.0 {
                let (n_l, n_r) = get_lr(0);
                (self.prev_l, self.prev_r, n_l, n_r, ((self.pos + 1.0) as f32).clamp(0.0, 1.0))
            } else {
                let idx = self.pos as usize;
                let frac = (self.pos - idx as f64) as f32;
                let (c_l, c_r) = get_lr(idx);
                if idx + 1 < frames {
                    let (n_l, n_r) = get_lr(idx + 1);
                    (c_l, c_r, n_l, n_r, frac)
                } else {
                    break;
                }
            };
            out.push(l0 + (l1 - l0) * frac);
            out.push(r0 + (r1 - r0) * frac);
            self.pos += step;
        }
        let (last_l, last_r) = get_lr(frames - 1);
        self.prev_l = last_l;
        self.prev_r = last_r;
        self.pos -= frames as f64;
    }
}

#[derive(Clone, Copy)]
struct BiquadState {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1_l: f32,
    z2_l: f32,
    z1_r: f32,
    z2_r: f32,
    bypass: bool,
}

impl BiquadState {
    fn bypass() -> Self {
        Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
            z1_l: 0.0,
            z2_l: 0.0,
            z1_r: 0.0,
            z2_r: 0.0,
            bypass: true,
        }
    }

    fn set_lowpass(&mut self, cutoff_hz: f32, sample_rate: u32) {
        if cutoff_hz >= (sample_rate as f32 * 0.45) {
            self.bypass = true;
            return;
        }
        let w0 = 2.0 * PI * f64::from(cutoff_hz.max(40.0)) / f64::from(sample_rate.max(8_000));
        let alpha = w0.sin() / (2.0 * 0.70710678);
        let cos_w0 = w0.cos();
        let a0 = 1.0 + alpha;
        self.b0 = ((1.0 - cos_w0) * 0.5 / a0) as f32;
        self.b1 = ((1.0 - cos_w0) / a0) as f32;
        self.b2 = self.b0;
        self.a1 = (-2.0 * cos_w0 / a0) as f32;
        self.a2 = ((1.0 - alpha) / a0) as f32;
        self.bypass = false;
    }

    fn set_highpass(&mut self, cutoff_hz: f32, sample_rate: u32) {
        if cutoff_hz <= 20.0 {
            self.bypass = true;
            return;
        }
        let w0 = 2.0 * PI * f64::from(cutoff_hz.min(sample_rate as f32 * 0.4)) / f64::from(sample_rate.max(8_000));
        let alpha = w0.sin() / (2.0 * 0.70710678);
        let cos_w0 = w0.cos();
        let a0 = 1.0 + alpha;
        self.b0 = ((1.0 + cos_w0) * 0.5 / a0) as f32;
        self.b1 = (-(1.0 + cos_w0) / a0) as f32;
        self.b2 = self.b0;
        self.a1 = (-2.0 * cos_w0 / a0) as f32;
        self.a2 = ((1.0 - alpha) / a0) as f32;
        self.bypass = false;
    }

    #[inline]
    fn process(&mut self, l: f32, r: f32) -> (f32, f32) {
        if self.bypass {
            return (l, r);
        }
        let out_l = self.b0 * l + self.z1_l;
        self.z1_l = self.b1 * l - self.a1 * out_l + self.z2_l;
        self.z2_l = self.b2 * l - self.a2 * out_l;

        let out_r = self.b0 * r + self.z1_r;
        self.z1_r = self.b1 * r - self.a1 * out_r + self.z2_r;
        self.z2_r = self.b2 * r - self.a2 * out_r;
        (out_l, out_r)
    }
}

struct DeckAudioBuffer {
    ring: VecDeque<f32>,
    gain: f32,
    loudness_gain: f32,
    loudness_db: Option<f64>,
    lowpass: BiquadState,
    highpass: BiquadState,
    playing: bool,
    buffering: bool,
    underrun_callbacks: u32,
    decoder_eof: bool,
    ended: bool,
    seek_base_sec: f64,
    played_frames: u64,
    duration_sec: f64,
    rms_sq_avg: f32,
    last_error: Option<String>,
    active_load_id: u64,
    sample_rate: u32,
    has_audio_ready: bool,
}

impl DeckAudioBuffer {
    fn new(sample_rate: u32) -> Self {
        Self {
            ring: VecDeque::with_capacity(sample_rate as usize * 2 * RING_SECONDS),
            gain: 1.0,
            loudness_gain: 1.0,
            loudness_db: None,
            lowpass: BiquadState::bypass(),
            highpass: BiquadState::bypass(),
            playing: false,
            buffering: false,
            underrun_callbacks: 0,
            decoder_eof: false,
            ended: false,
            seek_base_sec: 0.0,
            played_frames: 0,
            duration_sec: 0.0,
            rms_sq_avg: 0.0,
            last_error: None,
            active_load_id: 0,
            sample_rate,
            has_audio_ready: false,
        }
    }

    fn current_time(&self) -> f64 {
        let base = self.seek_base_sec;
        let sr = f64::from(self.sample_rate.max(8_000));
        base + (self.played_frames as f64 / sr)
    }

    fn rms_db(&self) -> f32 {
        if self.rms_sq_avg <= 1e-8 {
            -80.0
        } else {
            10.0 * self.rms_sq_avg.log10()
        }
    }

    fn snapshot(&self, deck_idx: usize) -> DeckSnapshot {
        let status = if self.last_error.is_some() {
            "error"
        } else if self.ended {
            "ended"
        } else if self.playing && self.buffering {
            "buffering"
        } else if self.playing {
            "playing"
        } else if self.active_load_id > 0 && self.has_audio_ready {
            "paused"
        } else if self.active_load_id > 0 {
            "buffering"
        } else {
            "idle"
        };
        DeckSnapshot {
            deck: deck_idx,
            load_id: self.active_load_id,
            status: status.to_string(),
            current_time: self.current_time(),
            duration: self.duration_sec,
            rms_db: self.rms_db(),
            paused: !self.playing,
            ended: self.ended,
            ready_state: if self.has_audio_ready { 4 } else { 0 },
            error: self.last_error.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeckSnapshot {
    pub deck: usize,
    pub load_id: u64,
    pub status: String,
    pub current_time: f64,
    pub duration: f64,
    pub rms_db: f32,
    pub paused: bool,
    pub ended: bool,
    pub ready_state: u8,
    pub error: Option<String>,
}

enum DeckCmd {
    Load {
        load_id: u64,
        spec: AudioSourceSpec,
        start_sec: f64,
        autoplay: bool,
        duration_hint: Option<f64>,
    },
    Seek {
        load_id: u64,
        sec: f64,
    },
    Stop,
}

struct DeckHandle {
    audio: Arc<Mutex<DeckAudioBuffer>>,
    cmd_tx: mpsc::Sender<DeckCmd>,
    latest_load_id: Arc<AtomicU64>,
    cancel_io: Arc<Mutex<Arc<AtomicBool>>>,
}

impl DeckHandle {
    fn bump_cancel(&self) -> u64 {
        let id = self.latest_load_id.fetch_add(1, Ordering::SeqCst) + 1;
        let next_stop = Arc::new(AtomicBool::new(false));
        if let Ok(mut g) = self.cancel_io.lock() {
            g.store(true, Ordering::SeqCst);
            *g = next_stop;
        }
        id
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioOutputDeviceInfo {
    pub id: String,
    pub name: String,
    pub is_default: bool,
    pub sample_rate: u32,
    pub channels: u16,
}

pub struct MasterDspState {
    pub eq: MasterEqProcessor,
    pub spectrum: SpectrumAnalyzer,
}

enum CpalHostCmd {
    SwitchDevice {
        device_id: Option<String>,
        reply: mpsc::Sender<Result<(String, u32), String>>,
    },
}

pub struct NativeAudioService {
    decks: [DeckHandle; 2],
    output_sample_rate: u32,
    app: AppHandle,
    has_output: AtomicBool,
    dsp: Arc<Mutex<MasterDspState>>,
    cpal_cmd_tx: mpsc::Sender<CpalHostCmd>,
    active_device_name: Arc<Mutex<String>>,
}

impl NativeAudioService {
    pub fn start(app: AppHandle) -> Self {
        if let Ok(app_dir) = app.path().app_data_dir() {
            init_native_log(app_dir.join("native_audio.log"));
        }
        let output_sample_rate = detect_default_output_sample_rate().unwrap_or(48_000);
        native_log(&format!("NativeAudioService starting at output_sample_rate={output_sample_rate}"));

        let initial_eq = app
            .try_state::<AppDatabase>()
            .map(|db| db.load_eq_config())
            .unwrap_or_default();
        let mut eq_proc = MasterEqProcessor::new(output_sample_rate);
        eq_proc.update_config(initial_eq);
        let dsp = Arc::new(Mutex::new(MasterDspState {
            eq: eq_proc,
            spectrum: SpectrumAnalyzer::new(),
        }));

        let deck0 = spawn_deck_worker(0, output_sample_rate, app.clone());
        let deck1 = spawn_deck_worker(1, output_sample_rate, app.clone());

        let audio0 = Arc::clone(&deck0.audio);
        let audio1 = Arc::clone(&deck1.audio);
        let dsp_cpal = Arc::clone(&dsp);
        let app_cb = app.clone();
        let active_device_name = Arc::new(Mutex::new("Default Output".to_string()));
        let active_dev_cpal = Arc::clone(&active_device_name);

        let (ready_tx, ready_rx) = mpsc::channel::<bool>();
        let (cpal_cmd_tx, cpal_cmd_rx) = mpsc::channel::<CpalHostCmd>();

        std::thread::Builder::new()
            .name("aura-cpal-host".to_string())
            .spawn(move || {
                let mut current_stream: Option<cpal::Stream> = None;
                match start_cpal_output(
                    Arc::clone(&audio0),
                    Arc::clone(&audio1),
                    Arc::clone(&dsp_cpal),
                    output_sample_rate,
                    None,
                ) {
                    Ok((stream, dev_name)) => {
                        native_log(&format!("start_cpal_output OK ({dev_name})"));
                        *active_dev_cpal.lock().unwrap() = dev_name;
                        current_stream = Some(stream);
                        let _ = ready_tx.send(true);
                    }
                    Err(e) => {
                        native_log(&format!("start_cpal_output FAILED: {e}"));
                        let _ = ready_tx.send(false);
                    }
                }

                while let Ok(cmd) = cpal_cmd_rx.recv() {
                    match cmd {
                        CpalHostCmd::SwitchDevice { device_id, reply } => {
                            drop(current_stream.take());
                            match start_cpal_output(
                                Arc::clone(&audio0),
                                Arc::clone(&audio1),
                                Arc::clone(&dsp_cpal),
                                output_sample_rate,
                                device_id.as_deref(),
                            ) {
                                Ok((stream, dev_name)) => {
                                    native_log(&format!("Switched output device to {dev_name}"));
                                    *active_dev_cpal.lock().unwrap() = dev_name.clone();
                                    current_stream = Some(stream);
                                    let _ = reply.send(Ok((dev_name, output_sample_rate)));
                                }
                                Err(e) => {
                                    native_log(&format!("SwitchDevice FAILED: {e}"));
                                    let _ = reply.send(Err(e));
                                }
                            }
                        }
                    }
                }
            })
            .ok();

        let output_ok = ready_rx.recv_timeout(Duration::from_secs(2)).unwrap_or(false);
        native_log(&format!("NativeAudioService ready has_output={output_ok}"));

        // Background ticker pushes smooth time/status updates to the WebView every 150ms when playing
        // and syncs OS media controls (souvlaki).
        let tick0 = Arc::clone(&deck0.audio);
        let tick1 = Arc::clone(&deck1.audio);
        std::thread::Builder::new()
            .name("aura-audio-tick".to_string())
            .spawn(move || {
                let mut prev_ended = [false, false];
                let mut prev_status = [String::new(), String::new()];
                loop {
                    std::thread::sleep(Duration::from_millis(150));
                    let mut active_playing: Option<(bool, f64)> = None;
                    for (idx, buf) in [(0usize, &tick0), (1usize, &tick1)] {
                        let snap = {
                            let Ok(g) = buf.lock() else { continue };
                            g.snapshot(idx)
                        };
                        let changed = snap.ended != prev_ended[idx] || snap.status != prev_status[idx];
                        prev_ended[idx] = snap.ended;
                        prev_status[idx] = snap.status.clone();
                        if changed || snap.status == "playing" || snap.status == "buffering" {
                            emit_deck_snapshot(&app_cb, &snap);
                        }
                        if snap.status == "playing" {
                            active_playing = Some((true, snap.current_time));
                        } else if active_playing.is_none() && snap.status == "paused" {
                            active_playing = Some((false, snap.current_time));
                        }
                    }
                    if let Some(mc) = app_cb.try_state::<MediaControlsService>() {
                        if let Some((playing, pos)) = active_playing {
                            mc.update_playback(Some(playing), pos, false);
                        }
                    }
                }
            })
            .ok();

        Self {
            decks: [deck0, deck1],
            output_sample_rate,
            app,
            has_output: AtomicBool::new(output_ok),
            dsp,
            cpal_cmd_tx,
            active_device_name,
        }
    }

    pub fn output_sample_rate(&self) -> u32 {
        self.output_sample_rate
    }

    pub fn active_device_name(&self) -> String {
        self.active_device_name.lock().unwrap().clone()
    }

    pub fn list_output_devices(&self) -> Vec<AudioOutputDeviceInfo> {
        let host = cpal::default_host();
        let default_name = host
            .default_output_device()
            .and_then(|d| d.name().ok())
            .unwrap_or_default();
        let Ok(devices) = host.output_devices() else {
            return Vec::new();
        };
        devices
            .filter_map(|dev| {
                let name = dev.name().ok()?;
                let cfg = dev.default_output_config().ok()?;
                Some(AudioOutputDeviceInfo {
                    id: name.clone(),
                    is_default: name == default_name,
                    name,
                    sample_rate: cfg.sample_rate().0,
                    channels: cfg.channels(),
                })
            })
            .collect()
    }

    pub fn set_output_device(&self, device_id: Option<String>) -> Result<String, String> {
        let (tx, rx) = mpsc::channel();
        self.cpal_cmd_tx
            .send(CpalHostCmd::SwitchDevice {
                device_id,
                reply: tx,
            })
            .map_err(|_| "Audio host thread unavailable".to_string())?;
        let (name, _sr) = rx
            .recv_timeout(Duration::from_secs(4))
            .map_err(|_| "Timed out switching audio device".to_string())??;
        self.has_output.store(true, Ordering::Relaxed);
        Ok(name)
    }

    pub fn get_eq_config(&self) -> EqConfig {
        self.dsp.lock().unwrap().eq.config()
    }

    pub fn set_eq_config(&self, cfg: EqConfig) -> EqConfig {
        let norm_enabled = cfg.loudness_norm;
        let target_lufs = cfg.target_lufs;
        {
            let mut g = self.dsp.lock().unwrap();
            g.eq.update_config(cfg.clone());
        }
        if let Some(db) = self.app.try_state::<AppDatabase>() {
            db.save_eq_config(&cfg);
        }
        for d in &self.decks {
            if let Ok(mut g) = d.audio.lock() {
                g.loudness_gain = compute_loudness_gain(g.loudness_db, target_lufs, norm_enabled);
            }
        }
        cfg
    }

    pub fn spectrum_bands(&self) -> [f32; 32] {
        let Ok(mut g) = self.dsp.try_lock() else {
            return [0.0; 32];
        };
        g.spectrum.compute_bands(self.output_sample_rate)
    }

    fn active_deck_index(&self) -> usize {
        for idx in [0usize, 1usize] {
            if let Ok(g) = self.decks[idx].audio.lock() {
                if g.playing || g.has_audio_ready {
                    return idx;
                }
            }
        }
        0
    }

    pub fn pause_active(&self) {
        let idx = self.active_deck_index();
        let _ = self.pause(idx);
    }

    pub fn resume_active_if_paused(&self) {
        let idx = self.active_deck_index();
        let _ = self.play(idx);
    }

    pub fn toggle_active(&self) {
        let idx = self.active_deck_index();
        let is_playing = self.decks[idx]
            .audio
            .lock()
            .map(|g| g.playing)
            .unwrap_or(false);
        if is_playing {
            let _ = self.pause(idx);
        } else {
            let _ = self.play(idx);
        }
    }

    pub fn seek_active(&self, sec: f64) {
        let idx = self.active_deck_index();
        let _ = self.seek(idx, sec);
    }

    pub fn active_position_sec(&self) -> f64 {
        let idx = self.active_deck_index();
        self.decks[idx]
            .audio
            .lock()
            .map(|g| g.current_time())
            .unwrap_or(0.0)
    }

    pub fn is_available(&self) -> bool {
        self.has_output.load(Ordering::Relaxed)
    }

    pub fn load(
        &self,
        deck: usize,
        url: String,
        mime: String,
        headers: HashMap<String, String>,
        start_sec: f64,
        autoplay: bool,
        duration_hint: Option<f64>,
        loudness_db: Option<f64>,
    ) -> Result<u64, String> {
        let d = self.decks.get(deck).ok_or_else(|| format!("Invalid deck {deck}"))?;
        let load_id = d.bump_cancel();
        let eq_cfg = self.get_eq_config();
        let l_gain = compute_loudness_gain(loudness_db, eq_cfg.target_lufs, eq_cfg.loudness_norm);
        native_log(&format!(
            "deck {deck} load {load_id} start_sec={start_sec:.2} mime={mime} loudness_gain={l_gain:.3} {}",
            summarize_url(&url)
        ));
        if let Ok(mut g) = d.audio.lock() {
            g.ring.clear();
            g.playing = autoplay;
            g.buffering = true;
            g.underrun_callbacks = 0;
            g.decoder_eof = false;
            g.ended = false;
            g.seek_base_sec = start_sec.max(0.0);
            g.played_frames = 0;
            g.duration_sec = duration_hint.unwrap_or(0.0);
            g.loudness_db = loudness_db;
            g.loudness_gain = l_gain;
            g.last_error = None;
            g.active_load_id = load_id;
            g.has_audio_ready = false;
        }
        let _ = d.cmd_tx.send(DeckCmd::Load {
            load_id,
            spec: AudioSourceSpec::Url { url, mime, headers },
            start_sec: start_sec.max(0.0),
            autoplay,
            duration_hint,
        });
        Ok(load_id)
    }

    pub fn load_bytes(
        &self,
        deck: usize,
        data_base64: String,
        mime: String,
        start_sec: f64,
        autoplay: bool,
        duration_hint: Option<f64>,
        loudness_db: Option<f64>,
    ) -> Result<u64, String> {
        let bytes = BASE64
            .decode(data_base64.as_bytes())
            .map_err(|e| format!("Invalid audio base64: {e}"))?;
        let d = self.decks.get(deck).ok_or_else(|| format!("Invalid deck {deck}"))?;
        let load_id = d.bump_cancel();
        let eq_cfg = self.get_eq_config();
        let l_gain = compute_loudness_gain(loudness_db, eq_cfg.target_lufs, eq_cfg.loudness_norm);
        native_log(&format!(
            "deck {deck} load {load_id} offline start_sec={start_sec:.2} mime={mime} bytes={}",
            bytes.len()
        ));
        if let Ok(mut g) = d.audio.lock() {
            g.ring.clear();
            g.playing = autoplay;
            g.buffering = true;
            g.underrun_callbacks = 0;
            g.decoder_eof = false;
            g.ended = false;
            g.seek_base_sec = start_sec.max(0.0);
            g.played_frames = 0;
            g.duration_sec = duration_hint.unwrap_or(0.0);
            g.loudness_db = loudness_db;
            g.loudness_gain = l_gain;
            g.last_error = None;
            g.active_load_id = load_id;
            g.has_audio_ready = false;
        }
        let _ = d.cmd_tx.send(DeckCmd::Load {
            load_id,
            spec: AudioSourceSpec::Bytes {
                data: Arc::new(bytes),
                mime,
            },
            start_sec: start_sec.max(0.0),
            autoplay,
            duration_hint,
        });
        Ok(load_id)
    }

    pub fn play(&self, deck: usize) -> Result<DeckSnapshot, String> {
        let d = self.decks.get(deck).ok_or_else(|| format!("Invalid deck {deck}"))?;
        let snap = {
            let mut g = d.audio.lock().map_err(|_| "deck lock poisoned".to_string())?;
            if g.ended {
                let load_id = g.active_load_id;
                g.ended = false;
                g.playing = true;
                let _ = d.cmd_tx.send(DeckCmd::Seek { load_id, sec: 0.0 });
            } else {
                g.playing = true;
            }
            g.snapshot(deck)
        };
        emit_deck_snapshot(&self.app, &snap);
        Ok(snap)
    }

    pub fn pause(&self, deck: usize) -> Result<DeckSnapshot, String> {
        let d = self.decks.get(deck).ok_or_else(|| format!("Invalid deck {deck}"))?;
        let snap = {
            let mut g = d.audio.lock().map_err(|_| "deck lock poisoned".to_string())?;
            g.playing = false;
            g.snapshot(deck)
        };
        emit_deck_snapshot(&self.app, &snap);
        Ok(snap)
    }

    pub fn seek(&self, deck: usize, sec: f64) -> Result<DeckSnapshot, String> {
        let d = self.decks.get(deck).ok_or_else(|| format!("Invalid deck {deck}"))?;
        let clamped = sec.max(0.0);
        let (load_id, snap) = {
            let mut g = d.audio.lock().map_err(|_| "deck lock poisoned".to_string())?;
            let load_id = g.active_load_id;
            g.ring.clear();
            g.buffering = true;
            g.underrun_callbacks = 0;
            g.decoder_eof = false;
            g.ended = false;
            g.seek_base_sec = clamped;
            g.played_frames = 0;
            (load_id, g.snapshot(deck))
        };
        native_log(&format!("deck {deck} load {load_id} seek -> {clamped:.2}s"));
        let _ = d.cmd_tx.send(DeckCmd::Seek {
            load_id,
            sec: clamped,
        });
        emit_deck_snapshot(&self.app, &snap);
        Ok(snap)
    }

    pub fn stop(&self, deck: usize) -> Result<(), String> {
        let d = self.decks.get(deck).ok_or_else(|| format!("Invalid deck {deck}"))?;
        let _load_id = d.bump_cancel();
        let snap = {
            let mut g = d.audio.lock().map_err(|_| "deck lock poisoned".to_string())?;
            g.ring.clear();
            g.playing = false;
            g.buffering = false;
            g.underrun_callbacks = 0;
            g.decoder_eof = false;
            g.ended = false;
            g.seek_base_sec = 0.0;
            g.played_frames = 0;
            g.duration_sec = 0.0;
            g.last_error = None;
            g.active_load_id = 0;
            g.has_audio_ready = false;
            g.rms_sq_avg = 0.0;
            g.snapshot(deck)
        };
        let _ = d.cmd_tx.send(DeckCmd::Stop);
        emit_deck_snapshot(&self.app, &snap);
        Ok(())
    }

    pub fn set_volume(&self, deck: usize, volume: f32) -> Result<(), String> {
        let d = self.decks.get(deck).ok_or_else(|| format!("Invalid deck {deck}"))?;
        if let Ok(mut g) = d.audio.lock() {
            g.gain = volume.clamp(0.0, 1.0);
        }
        Ok(())
    }

    pub fn set_filters(&self, deck: usize, lowpass_hz: f32, highpass_hz: f32) -> Result<(), String> {
        let d = self.decks.get(deck).ok_or_else(|| format!("Invalid deck {deck}"))?;
        let sr = self.output_sample_rate;
        if let Ok(mut g) = d.audio.lock() {
            g.lowpass.set_lowpass(lowpass_hz, sr);
            g.highpass.set_highpass(highpass_hz, sr);
        }
        Ok(())
    }

    pub fn state(&self, deck: usize) -> Result<DeckSnapshot, String> {
        let d = self.decks.get(deck).ok_or_else(|| format!("Invalid deck {deck}"))?;
        let g = d.audio.lock().map_err(|_| "deck lock poisoned".to_string())?;
        Ok(g.snapshot(deck))
    }
}

fn emit_deck_snapshot(app: &AppHandle, snap: &DeckSnapshot) {
    auth::emit_bridge_event(app, "audio.state", &serde_json::to_value(snap).unwrap_or(json!({})));
}

fn spawn_deck_worker(deck_idx: usize, output_sample_rate: u32, app: AppHandle) -> DeckHandle {
    let audio = Arc::new(Mutex::new(DeckAudioBuffer::new(output_sample_rate)));
    let (cmd_tx, cmd_rx) = mpsc::channel::<DeckCmd>();
    let latest_load_id = Arc::new(AtomicU64::new(0));
    let cancel_io = Arc::new(Mutex::new(Arc::new(AtomicBool::new(false))));

    let audio_w = Arc::clone(&audio);
    let latest_w = Arc::clone(&latest_load_id);
    let cancel_w = Arc::clone(&cancel_io);

    std::thread::Builder::new()
        .name(format!("aura-audio-deck-{deck_idx}"))
        .spawn(move || {
            let max_ring_samples = output_sample_rate as usize * 2 * RING_SECONDS;
            let mut active_spec: Option<AudioSourceSpec> = None;
            let mut active_track: Option<OpenedTrack> = None;
            let mut active_load_id = 0u64;
            let mut resampler = StereoResampler::new();
            let mut interleaved_scratch = Vec::<f32>::with_capacity(8192);
            let mut resampled_scratch = Vec::<f32>::with_capacity(8192);
            let mut last_decoded_sec = 0.0f64;
            let mut last_error_sec: Option<f64> = None;
            let mut reopen_retries = 0u32;

            loop {
                let cmd = if active_track.is_some() {
                    cmd_rx.try_recv().ok()
                } else {
                    match cmd_rx.recv() {
                        Ok(c) => Some(c),
                        Err(_) => break,
                    }
                };

                if let Some(cmd) = cmd {
                    match cmd {
                        DeckCmd::Stop => {
                            active_track = None;
                            active_spec = None;
                            active_load_id = 0;
                            last_error_sec = None;
                            resampler.reset();
                            continue;
                        }
                        DeckCmd::Load {
                            load_id,
                            spec,
                            start_sec,
                            autoplay,
                            duration_hint,
                        } => {
                            if load_id != latest_w.load(Ordering::SeqCst) {
                                continue;
                            }
                            active_track = None;
                            active_spec = Some(spec.clone());
                            active_load_id = load_id;
                            resampler.reset();
                            last_decoded_sec = start_sec;
                            last_error_sec = None;
                            reopen_retries = 0;

                            let stop_flag = cancel_w.lock().map(|g| Arc::clone(&*g)).unwrap_or_else(|_| Arc::new(AtomicBool::new(false)));
                            match open_symphonia_source(&spec, &stop_flag) {
                                Ok(mut track) => {
                                    if load_id != latest_w.load(Ordering::SeqCst) {
                                        continue;
                                    }
                                    native_log(&format!(
                                        "deck {deck_idx} load {load_id} opened: sr={} dur={:?}",
                                        track.src_sample_rate, track.duration_sec
                                    ));
                                    if start_sec > 0.25 {
                                        if let Some(time) = Time::try_from_secs_f64(start_sec) {
                                            let seek_res = track
                                                .format
                                                .seek(
                                                    SeekMode::Accurate,
                                                    SeekTo::Time {
                                                        time,
                                                        track_id: Some(track.track_id),
                                                    },
                                                )
                                                .or_else(|_| {
                                                    track.format.seek(
                                                        SeekMode::Coarse,
                                                        SeekTo::Time {
                                                            time,
                                                            track_id: Some(track.track_id),
                                                        },
                                                    )
                                                });
                                            if let Ok(seeked) = seek_res {
                                                track.decoder.reset();
                                                let actual = track
                                                    .time_base
                                                    .and_then(|tb| tb.calc_time(seeked.actual_ts))
                                                    .map(|t| t.as_secs_f64())
                                                    .unwrap_or(start_sec);
                                                last_decoded_sec = actual;
                                                if let Ok(mut g) = audio_w.lock() {
                                                    if g.active_load_id == load_id {
                                                        g.seek_base_sec = actual;
                                                        g.played_frames = 0;
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    let dur = track.duration_sec.or(duration_hint).unwrap_or(0.0);
                                    let snap = {
                                        let mut g = audio_w.lock().unwrap();
                                        if g.active_load_id == load_id {
                                            g.duration_sec = dur;
                                            g.playing = autoplay;
                                        }
                                        g.snapshot(deck_idx)
                                    };
                                    emit_deck_snapshot(&app, &snap);
                                    active_track = Some(track);
                                }
                                Err(err) => {
                                    native_log(&format!("deck {deck_idx} load {load_id} open FAILED: {err}"));
                                    if load_id == latest_w.load(Ordering::SeqCst) {
                                        let snap = {
                                            let mut g = audio_w.lock().unwrap();
                                            if g.active_load_id == load_id {
                                                g.playing = false;
                                                g.buffering = false;
                                                g.last_error = Some(err);
                                            }
                                            g.snapshot(deck_idx)
                                        };
                                        emit_deck_snapshot(&app, &snap);
                                    }
                                }
                            }
                            continue;
                        }
                        DeckCmd::Seek { load_id, sec } => {
                            if load_id != active_load_id {
                                continue;
                            }
                            if let Some(ref mut track) = active_track {
                                if let Some(time) = Time::try_from_secs_f64(sec.max(0.0)) {
                                    let res = track
                                        .format
                                        .seek(
                                            SeekMode::Accurate,
                                            SeekTo::Time {
                                                time,
                                                track_id: Some(track.track_id),
                                            },
                                        )
                                        .or_else(|_| {
                                            track.format.seek(
                                                SeekMode::Coarse,
                                                SeekTo::Time {
                                                    time,
                                                    track_id: Some(track.track_id),
                                                },
                                            )
                                        });
                                    if let Ok(seeked) = res {
                                        track.decoder.reset();
                                        resampler.reset();
                                        let actual = track
                                            .time_base
                                            .and_then(|tb| tb.calc_time(seeked.actual_ts))
                                            .map(|t| t.as_secs_f64())
                                            .unwrap_or(sec);
                                        last_decoded_sec = actual;
                                        last_error_sec = None;
                                        reopen_retries = 0;
                                        let mut g = audio_w.lock().unwrap();
                                        if g.active_load_id == load_id {
                                            g.ring.clear();
                                            g.seek_base_sec = actual;
                                            g.played_frames = 0;
                                            g.decoder_eof = false;
                                            g.ended = false;
                                            g.buffering = false;
                                        }
                                        let snap = g.snapshot(deck_idx);
                                        drop(g);
                                        emit_deck_snapshot(&app, &snap);
                                    }
                                }
                            }
                            continue;
                        }
                    }
                }

                let Some(ref mut track) = active_track else {
                    continue;
                };
                if active_load_id != latest_w.load(Ordering::SeqCst) {
                    active_track = None;
                    continue;
                }

                let ring_len = { audio_w.lock().map(|g| g.ring.len()).unwrap_or(0) };
                if ring_len >= max_ring_samples {
                    std::thread::sleep(Duration::from_millis(15));
                    continue;
                }

                match track.format.next_packet() {
                    Ok(Some(pkt)) => {
                        if pkt.track_id != track.track_id {
                            continue;
                        }
                        if let Some(tb) = track.time_base {
                            if let Some(t) = tb.calc_time(pkt.pts) {
                                last_decoded_sec = t.as_secs_f64();
                            }
                        }
                        if last_error_sec.is_none_or(|es| last_decoded_sec > es + 5.0) {
                            reopen_retries = 0;
                            last_error_sec = None;
                        }
                        if let Ok(decoded) = track.decoder.decode_ref(&pkt.as_packet_ref()) {
                            let frames = decoded.frames();
                            if frames > 0 {
                                let spec = decoded.spec();
                                let sr = spec.rate().max(8_000);
                                let ch = spec.channels().count().max(1);
                                track.src_sample_rate = sr;
                                interleaved_scratch.clear();
                                decoded.copy_to_vec_interleaved(&mut interleaved_scratch);
                                let needed = frames * ch;
                                resampler.push_interleaved(
                                    &interleaved_scratch[..needed.min(interleaved_scratch.len())],
                                    ch,
                                    sr,
                                    output_sample_rate,
                                    &mut resampled_scratch,
                                );
                                if !resampled_scratch.is_empty() {
                                    let emit_ready = {
                                        let mut g = audio_w.lock().unwrap();
                                        if g.active_load_id == active_load_id {
                                            let first = !g.has_audio_ready;
                                            g.ring.extend(resampled_scratch.iter().copied());
                                            g.buffering = false;
                                            g.underrun_callbacks = 0;
                                            g.has_audio_ready = true;
                                            if first {
                                                Some(g.snapshot(deck_idx))
                                            } else {
                                                None
                                            }
                                        } else {
                                            None
                                        }
                                    };
                                    if let Some(snap) = emit_ready {
                                        emit_deck_snapshot(&app, &snap);
                                    }
                                }
                            }
                        }
                    }
                    Ok(None) => {
                        native_log(&format!(
                            "deck {deck_idx} load {active_load_id} EOF at {last_decoded_sec:.2}s"
                        ));
                        let snap = {
                            let mut g = audio_w.lock().unwrap();
                            if g.active_load_id == active_load_id {
                                g.decoder_eof = true;
                                g.buffering = false;
                                g.has_audio_ready = true;
                                Some(g.snapshot(deck_idx))
                            } else {
                                None
                            }
                        };
                        if let Some(s) = snap {
                            emit_deck_snapshot(&app, &s);
                        }
                        active_track = None;
                    }
                    Err(SymphoniaError::ResetRequired) => {
                        track.decoder.reset();
                    }
                    Err(SymphoniaError::IoError(ref e))
                        if e.kind() == io::ErrorKind::UnexpectedEof
                            && track.duration_sec.is_none_or(|d| last_decoded_sec + 3.0 >= d) =>
                    {
                        native_log(&format!(
                            "deck {deck_idx} load {active_load_id} natural UnexpectedEof at {last_decoded_sec:.2}s"
                        ));
                        let snap = {
                            let mut g = audio_w.lock().unwrap();
                            if g.active_load_id == active_load_id {
                                g.decoder_eof = true;
                                g.buffering = false;
                                g.has_audio_ready = true;
                                Some(g.snapshot(deck_idx))
                            } else {
                                None
                            }
                        };
                        if let Some(s) = snap {
                            emit_deck_snapshot(&app, &s);
                        }
                        active_track = None;
                    }
                    Err(e) => {
                        if active_load_id != latest_w.load(Ordering::SeqCst) {
                            active_track = None;
                            continue;
                        }
                        let err_msg = e.to_string();
                        let is_auth_denied = err_msg.contains("HTTP 403") || err_msg.contains("HTTP 401");
                        last_error_sec = Some(last_decoded_sec);
                        native_log(&format!(
                            "deck {deck_idx} load {active_load_id} packet error at {last_decoded_sec:.2}s (retry={reopen_retries}): {err_msg}"
                        ));
                        if !is_auth_denied && reopen_retries < 3 {
                            if let Some(ref spec) = active_spec {
                                reopen_retries += 1;
                                std::thread::sleep(Duration::from_millis(250 * u64::from(reopen_retries)));
                                let stop_flag = cancel_w
                                    .lock()
                                    .map(|g| Arc::clone(&*g))
                                    .unwrap_or_else(|_| Arc::new(AtomicBool::new(false)));
                                if let Ok(mut reopened) = open_symphonia_source(spec, &stop_flag) {
                                    if last_decoded_sec > 0.25 {
                                        if let Some(time) = Time::try_from_secs_f64(last_decoded_sec) {
                                            let seek_res = reopened
                                                .format
                                                .seek(
                                                    SeekMode::Accurate,
                                                    SeekTo::Time {
                                                        time,
                                                        track_id: Some(reopened.track_id),
                                                    },
                                                )
                                                .or_else(|_| {
                                                    reopened.format.seek(
                                                        SeekMode::Coarse,
                                                        SeekTo::Time {
                                                            time,
                                                            track_id: Some(reopened.track_id),
                                                        },
                                                    )
                                                });
                                            if seek_res.is_err() {
                                                // Non-seekable stream: skip packets forward to `last_decoded_sec`.
                                                while let Ok(Some(pkt)) = reopened.format.next_packet() {
                                                    if pkt.track_id != reopened.track_id {
                                                        continue;
                                                    }
                                                    if let Some(tb) = reopened.time_base {
                                                        if let Some(t) = tb.calc_time(pkt.pts) {
                                                            if t.as_secs_f64() >= last_decoded_sec {
                                                                break;
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                            reopened.decoder.reset();
                                        }
                                    }
                                    native_log(&format!(
                                        "deck {deck_idx} load {active_load_id} reopened at {last_decoded_sec:.2}s"
                                    ));
                                    active_track = Some(reopened);
                                    continue;
                                }
                            }
                        }
                        let snap = {
                            let mut g = audio_w.lock().unwrap();
                            if g.active_load_id == active_load_id {
                                g.last_error = Some(format!("Audio stream error: {e}"));
                                g.playing = false;
                                g.buffering = false;
                            }
                            g.snapshot(deck_idx)
                        };
                        native_log(&format!(
                            "deck {deck_idx} load {active_load_id} fatal error: {e}"
                        ));
                        emit_deck_snapshot(&app, &snap);
                        active_track = None;
                    }
                }
            }
        })
        .expect("failed to spawn native audio decoder thread");

    DeckHandle {
        audio,
        cmd_tx,
        latest_load_id,
        cancel_io,
    }
}

fn detect_default_output_sample_rate() -> Option<u32> {
    let host = cpal::default_host();
    let device = host.default_output_device()?;
    let config = device.default_output_config().ok()?;
    Some(config.sample_rate().0)
}

fn render_mixed_stereo(
    out: &mut [f32],
    channels: usize,
    deck0: &Arc<Mutex<DeckAudioBuffer>>,
    deck1: &Arc<Mutex<DeckAudioBuffer>>,
    dsp: &Arc<Mutex<MasterDspState>>,
    stereo_scratch: &mut Vec<f32>,
) {
    for s in out.iter_mut() {
        *s = 0.0;
    }
    if channels == 0 {
        return;
    }
    let frames = out.len() / channels;
    stereo_scratch.resize(frames * 2, 0.0);
    for s in stereo_scratch.iter_mut() {
        *s = 0.0;
    }

    for deck in [deck0, deck1] {
        let Ok(mut g) = deck.try_lock() else { continue };
        if !g.playing {
            continue;
        }
        let mut played = 0u64;
        let mut sq_sum = 0.0f32;
        let total_gain = g.gain * g.loudness_gain;
        for f in 0..frames {
            let (Some(raw_l), Some(raw_r)) = (g.ring.pop_front(), g.ring.pop_front()) else {
                if g.decoder_eof {
                    g.ended = true;
                    g.playing = false;
                    g.buffering = false;
                    g.underrun_callbacks = 0;
                } else {
                    g.underrun_callbacks = g.underrun_callbacks.saturating_add(1);
                    if g.underrun_callbacks >= 8 {
                        g.buffering = true;
                    }
                }
                break;
            };
            g.buffering = false;
            g.underrun_callbacks = 0;
            played += 1;
            let (l, r) = g.highpass.process(raw_l, raw_r);
            let (l, r) = g.lowpass.process(l, r);
            let gl = l * total_gain;
            let gr = r * total_gain;
            sq_sum += 0.5 * (gl * gl + gr * gr);

            stereo_scratch[f * 2] += gl;
            stereo_scratch[f * 2 + 1] += gr;
        }
        if played > 0 {
            g.played_frames += played;
            let avg = sq_sum / played as f32;
            g.rms_sq_avg = g.rms_sq_avg * 0.7 + avg * 0.3;
        }
    }

    if let Ok(mut d) = dsp.try_lock() {
        d.eq.process_buffer(stereo_scratch);
        d.spectrum.push_stereo(stereo_scratch);
    }

    for f in 0..frames {
        let l = stereo_scratch[f * 2].clamp(-1.0, 1.0);
        let r = stereo_scratch[f * 2 + 1].clamp(-1.0, 1.0);
        let base = f * channels;
        if channels == 1 {
            out[base] = 0.5 * (l + r);
        } else {
            out[base] = l;
            out[base + 1] = r;
        }
    }
}

fn start_cpal_output(
    deck0: Arc<Mutex<DeckAudioBuffer>>,
    deck1: Arc<Mutex<DeckAudioBuffer>>,
    dsp: Arc<Mutex<MasterDspState>>,
    expected_sr: u32,
    device_id: Option<&str>,
) -> Result<(cpal::Stream, String), String> {
    let host = cpal::default_host();
    let device = if let Some(target_name) = device_id.filter(|s| !s.is_empty()) {
        host.output_devices()
            .ok()
            .and_then(|mut devs| devs.find(|d| d.name().ok().as_deref() == Some(target_name)))
            .or_else(|| host.default_output_device())
    } else {
        host.default_output_device()
    }
    .ok_or_else(|| "No audio output device available".to_string())?;
    let device_name = device.name().unwrap_or_else(|_| "Audio Output".to_string());
    let default_cfg = device
        .default_output_config()
        .map_err(|e| format!("Failed querying audio device config: {e}"))?;
    let sample_format = default_cfg.sample_format();
    let mut cfg: cpal::StreamConfig = default_cfg.into();
    cfg.sample_rate = cpal::SampleRate(expected_sr);
    let channels = cfg.channels as usize;

    let err_fn = |err| {
        let _ = err;
    };

    let mut stereo_scratch = Vec::<f32>::with_capacity(4096);
    let stream = match sample_format {
        cpal::SampleFormat::F32 => device
            .build_output_stream(
                &cfg,
                move |data: &mut [f32], _| {
                    render_mixed_stereo(data, channels, &deck0, &deck1, &dsp, &mut stereo_scratch);
                },
                err_fn,
                None,
            )
            .map_err(|e| format!("build_output_stream(f32): {e}"))?,
        cpal::SampleFormat::I16 => {
            let mut f32_buf = Vec::<f32>::new();
            device
                .build_output_stream(
                    &cfg,
                    move |data: &mut [i16], _| {
                        f32_buf.resize(data.len(), 0.0);
                        render_mixed_stereo(
                            &mut f32_buf,
                            channels,
                            &deck0,
                            &deck1,
                            &dsp,
                            &mut stereo_scratch,
                        );
                        for (dst, &src) in data.iter_mut().zip(f32_buf.iter()) {
                            *dst = (src * i16::MAX as f32).clamp(i16::MIN as f32, i16::MAX as f32) as i16;
                        }
                    },
                    err_fn,
                    None,
                )
                .map_err(|e| format!("build_output_stream(i16): {e}"))?
        }
        cpal::SampleFormat::U16 => {
            let mut f32_buf = Vec::<f32>::new();
            device
                .build_output_stream(
                    &cfg,
                    move |data: &mut [u16], _| {
                        f32_buf.resize(data.len(), 0.0);
                        render_mixed_stereo(
                            &mut f32_buf,
                            channels,
                            &deck0,
                            &deck1,
                            &dsp,
                            &mut stereo_scratch,
                        );
                        for (dst, &src) in data.iter_mut().zip(f32_buf.iter()) {
                            *dst = ((src * 0.5 + 0.5) * u16::MAX as f32).clamp(0.0, u16::MAX as f32) as u16;
                        }
                    },
                    err_fn,
                    None,
                )
                .map_err(|e| format!("build_output_stream(u16): {e}"))?
        }
        other => return Err(format!("Unsupported cpal sample format: {other:?}")),
    };

    stream
        .play()
        .map_err(|e| format!("Failed starting audio output stream: {e}"))?;
    Ok((stream, device_name))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioLoadParams {
    pub deck: usize,
    pub url: Option<String>,
    pub data_base64: Option<String>,
    #[serde(default)]
    pub mime: String,
    #[serde(default)]
    pub headers: HashMap<String, String>,
    #[serde(default)]
    pub start_sec: f64,
    #[serde(default = "default_true")]
    pub autoplay: bool,
    pub duration_hint: Option<f64>,
    pub loudness_db: Option<f64>,
}

fn default_true() -> bool {
    true
}

pub fn handle_audio_bridge(
    svc: &NativeAudioService,
    method: &str,
    params: Value,
) -> Result<Value, String> {
    match method {
        "audio.load" => {
            let p: AudioLoadParams =
                serde_json::from_value(params).map_err(|e| format!("Invalid audio.load params: {e}"))?;
            let load_id = if let Some(b64) = p.data_base64 {
                svc.load_bytes(
                    p.deck,
                    b64,
                    p.mime,
                    p.start_sec,
                    p.autoplay,
                    p.duration_hint,
                    p.loudness_db,
                )?
            } else if let Some(url) = p.url {
                svc.load(
                    p.deck,
                    url,
                    p.mime,
                    p.headers,
                    p.start_sec,
                    p.autoplay,
                    p.duration_hint,
                    p.loudness_db,
                )?
            } else {
                return Err("audio.load requires url or dataBase64".to_string());
            };
            Ok(json!({ "loadId": load_id }))
        }
        "audio.loadFile" => {
            let deck = params.get("deck").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            let path = params
                .get("path")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "audio.loadFile requires path".to_string())?
                .to_string();
            let start_sec = params.get("startSec").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let autoplay = params.get("autoplay").and_then(|v| v.as_bool()).unwrap_or(true);
            let duration_hint = params.get("durationHint").and_then(|v| v.as_f64());
            let load_id = svc.load(
                deck,
                path,
                String::new(),
                HashMap::new(),
                start_sec,
                autoplay,
                duration_hint,
                None,
            )?;
            Ok(json!({ "loadId": load_id }))
        }
        "audio.play" => {
            let deck = params.get("deck").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            Ok(serde_json::to_value(svc.play(deck)?).unwrap_or(json!({})))
        }
        "audio.pause" => {
            let deck = params.get("deck").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            Ok(serde_json::to_value(svc.pause(deck)?).unwrap_or(json!({})))
        }
        "audio.seek" => {
            let deck = params.get("deck").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            let sec = params.get("sec").and_then(|v| v.as_f64()).unwrap_or(0.0);
            Ok(serde_json::to_value(svc.seek(deck, sec)?).unwrap_or(json!({})))
        }
        "audio.stop" => {
            let deck = params.get("deck").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            svc.stop(deck)?;
            Ok(json!({}))
        }
        "audio.setVolume" => {
            let deck = params.get("deck").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            let vol = params.get("volume").and_then(|v| v.as_f64()).unwrap_or(1.0) as f32;
            svc.set_volume(deck, vol)?;
            Ok(json!({}))
        }
        "audio.setFilters" => {
            let deck = params.get("deck").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            let lp = params.get("lowpassHz").and_then(|v| v.as_f64()).unwrap_or(20_000.0) as f32;
            let hp = params.get("highpassHz").and_then(|v| v.as_f64()).unwrap_or(20.0) as f32;
            svc.set_filters(deck, lp, hp)?;
            Ok(json!({}))
        }
        "audio.state" => {
            let deck = params.get("deck").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            Ok(serde_json::to_value(svc.state(deck)?).unwrap_or(json!({})))
        }
        "audio.listDevices" => {
            let devices = svc.list_output_devices();
            let active = svc.active_device_name();
            Ok(json!({ "devices": devices, "activeDevice": active }))
        }
        "audio.setDevice" => {
            let device_id = params
                .get("deviceId")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .filter(|s| !s.is_empty());
            let name = svc.set_output_device(device_id)?;
            Ok(json!({ "activeDevice": name }))
        }
        "audio.getEq" => Ok(serde_json::to_value(svc.get_eq_config()).unwrap_or(json!({}))),
        "audio.setEq" => {
            let cfg: EqConfig = serde_json::from_value(params)
                .map_err(|e| format!("Invalid EqConfig: {e}"))?;
            let updated = svc.set_eq_config(cfg);
            Ok(serde_json::to_value(updated).unwrap_or(json!({})))
        }
        "audio.listAutoEq" => {
            Ok(serde_json::to_value(builtin_autoeq_presets()).unwrap_or(json!([])))
        }
        "audio.spectrum" => {
            let bands = svc.spectrum_bands();
            Ok(json!({ "bands": bands.to_vec() }))
        }
        "audio.analyzeMix" => {
            let deck = params.get("deck").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            let d = svc.decks.get(deck).ok_or_else(|| format!("Invalid deck {deck}"))?;
            let pcm_slice: Vec<f32> = d
                .audio
                .lock()
                .map(|g| g.ring.iter().copied().collect())
                .unwrap_or_default();
            let (energy_db, bpm, crossfade_sec) =
                analyze_pcm_segment(&pcm_slice, svc.output_sample_rate(), false);
            let analysis = MixCueAnalysis {
                bpm,
                head_energy_db: energy_db,
                tail_energy_db: energy_db,
                mix_in_sec: 0.0,
                mix_out_before_end_sec: crossfade_sec,
                crossfade_sec,
            };
            Ok(serde_json::to_value(analysis).unwrap_or(json!({})))
        }
        _ => Err(format!("Unknown audio method: {method}")),
    }
}

pub async fn resolve_direct_youtube_audio(
    client: &reqwest::Client,
    video_id: &str,
    force_refresh: bool,
) -> Result<Value, String> {
    static VISITOR_CACHE: std::sync::OnceLock<tokio::sync::Mutex<Option<(String, std::time::Instant)>>> =
        std::sync::OnceLock::new();
    let cache = VISITOR_CACHE.get_or_init(|| tokio::sync::Mutex::new(None));

    let get_visitor = |force: bool| async move {
        let mut guard = cache.lock().await;
        if !force {
            if let Some((ref vd, at)) = *guard {
                if at.elapsed() < Duration::from_secs(1800) && !vd.is_empty() {
                    return Ok(vd.clone());
                }
            }
        }
        let html = tokio::time::timeout(
            Duration::from_secs(10),
            client
                .get("https://www.youtube.com/")
                .header("user-agent", CHROME_USER_AGENT)
                .send(),
        )
        .await
        .map_err(|_| "Timed out fetching YouTube visitorData".to_string())?
        .map_err(|e| format!("Failed fetching YouTube visitorData: {e}"))?
        .text()
        .await
        .map_err(|e| format!("Failed reading YouTube visitorData: {e}"))?;

        let vd = html
            .split("\"VISITOR_DATA\":\"")
            .nth(1)
            .and_then(|s| s.split('"').next())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .ok_or_else(|| "Missing VISITOR_DATA on youtube.com".to_string())?;
        *guard = Some((vd.clone(), std::time::Instant::now()));
        Ok::<String, String>(vd)
    };

    for attempt in 0..2u8 {
        let visitor_data = get_visitor(force_refresh || attempt > 0).await?;
        let body = json!({
            "context": {
                "client": {
                    "hl": "en",
                    "gl": "US",
                    "visitorData": visitor_data,
                    "clientName": "VISIONOS",
                    "clientVersion": "1.02",
                    "osName": "visionOS",
                    "osVersion": "26.5.23O471",
                    "deviceMake": "Apple",
                    "deviceModel": "RealityDevice17,1"
                }
            },
            "videoId": video_id,
            "contentCheckOk": true,
            "racyCheckOk": true
        });
        let resp = tokio::time::timeout(
            Duration::from_secs(10),
            client
                .post("https://www.youtube.com/youtubei/v1/player?prettyPrint=false")
                .header("content-type", "application/json")
                .header("user-agent", VISIONOS_USER_AGENT)
                .header("x-youtube-client-name", "101")
                .header("x-youtube-client-version", "1.02")
                .header("x-goog-visitor-id", &visitor_data)
                .json(&body)
                .send(),
        )
        .await
        .map_err(|_| "VISIONOS player request timed out".to_string())?
        .map_err(|e| format!("VISIONOS player request failed: {e}"))?;

        let root: Value = resp
            .json()
            .await
            .map_err(|e| format!("Invalid VISIONOS player JSON: {e}"))?;
        let status = root
            .pointer("/playabilityStatus/status")
            .and_then(|v| v.as_str())
            .unwrap_or("UNKNOWN");
        if status == "LOGIN_REQUIRED" && attempt == 0 {
            continue;
        }
        if status != "OK" {
            let reason = root
                .pointer("/playabilityStatus/reason")
                .and_then(|v| v.as_str())
                .unwrap_or(status);
            return Err(format!("VISIONOS unplayable: {reason}"));
        }

        let formats = root
            .pointer("/streamingData/adaptiveFormats")
            .and_then(|v| v.as_array())
            .ok_or_else(|| "VISIONOS returned no adaptiveFormats".to_string())?;

        let mut candidates: Vec<(i64, bool, i64, String, String)> = Vec::new();
        for f in formats {
            let Some(mime) = f.get("mimeType").and_then(|v| v.as_str()) else {
                continue;
            };
            if !mime.starts_with("audio/") || f.get("isDrc").and_then(|v| v.as_bool()) == Some(true) {
                continue;
            }
            let Some(url) = f.get("url").and_then(|v| v.as_str()) else {
                continue;
            };
            let bitrate = f.get("bitrate").and_then(|v| v.as_i64()).unwrap_or(0);
            let itag = f.get("itag").and_then(|v| v.as_i64()).unwrap_or(0);
            let is_mp4a = mime.contains("mp4a");
            candidates.push((bitrate, is_mp4a, itag, mime.to_string(), url.to_string()));
        }
        candidates.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.0.cmp(&a.0)));
        let Some((bitrate, is_mp4a, itag, mime, url)) = candidates.into_iter().next() else {
            return Err("VISIONOS returned no direct audio URLs".to_string());
        };

        let details = root.get("videoDetails");
        let title = details
            .and_then(|d| d.get("title"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let author = details
            .and_then(|d| d.get("author"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let duration_sec = details
            .and_then(|d| d.get("lengthSeconds"))
            .and_then(|v| v.as_str().and_then(|s| s.parse::<f64>().ok()).or_else(|| v.as_f64()))
            .unwrap_or(0.0);
        let thumbnails = details
            .and_then(|d| d.get("thumbnail"))
            .and_then(|t| t.get("thumbnails"))
            .cloned()
            .unwrap_or_else(|| json!([]));
        let loudness_db = root
            .pointer("/playerConfig/audioConfig/loudnessDb")
            .and_then(|v| v.as_f64());

        native_log(&format!(
            "yt.resolveDirect {video_id} ok: itag={itag} br={} {}",
            bitrate / 1000,
            summarize_url(&url)
        ));

        return Ok(json!({
            "videoId": video_id,
            "url": url,
            "mime": mime,
            "itag": itag,
            "codec": if is_mp4a { "mp4a" } else { "opus" },
            "bitrate": bitrate,
            "durationSec": duration_sec,
            "title": title,
            "author": author,
            "thumbnails": thumbnails,
            "loudnessDb": loudness_db,
            "client": "VISIONOS",
        }));
    }
    Err("VISIONOS direct resolution exhausted".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_and_seeks_youtube_itag140_fixture_to_end() {
        let fixture = PathBuf::from("/Users/spandandhage/.gemini/antigravity/brain/2d9f671c-7f81-4ea8-81c1-a0c3e9793a01/scratch/ashke_140.m4a");
        if !fixture.exists() {
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let spec = AudioSourceSpec::Url {
            url: fixture.to_string_lossy().into_owned(),
            mime: "audio/mp4".to_string(),
            headers: HashMap::new(),
        };
        let mut track = open_symphonia_source(&spec, &stop).expect("open ashke_140.m4a");
        assert_eq!(track.src_sample_rate, 44_100);

        // Seek past the 1:09 mark (75.0s) and verify timestamps advance to end-of-track (> 215s).
        let seek_time = Time::try_from_secs_f64(75.0).unwrap();
        let seeked = track
            .format
            .seek(
                SeekMode::Accurate,
                SeekTo::Time {
                    time: seek_time,
                    track_id: Some(track.track_id),
                },
            )
            .expect("seek to 75s");
        track.decoder.reset();
        let seek_sec = track
            .time_base
            .and_then(|tb| tb.calc_time(seeked.actual_ts))
            .map(|t| t.as_secs_f64())
            .unwrap_or(0.0);
        assert!(seek_sec >= 74.0 && seek_sec <= 76.0, "seeked to {seek_sec}s");

        let mut decoded_frames = 0usize;
        let mut last_sec = seek_sec;
        loop {
            match track.format.next_packet() {
                Ok(Some(pkt)) => {
                    if pkt.track_id != track.track_id {
                        continue;
                    }
                    if let Some(tb) = track.time_base {
                        if let Some(t) = tb.calc_time(pkt.pts) {
                            last_sec = t.as_secs_f64();
                        }
                    }
                    let decoded = track.decoder.decode_ref(&pkt.as_packet_ref()).expect("decode frame");
                    decoded_frames += decoded.frames();
                }
                Ok(None) => break,
                Err(SymphoniaError::IoError(ref e)) if e.kind() == io::ErrorKind::UnexpectedEof => break,
                Err(e) => panic!("unexpected decode error: {e}"),
            }
        }
        assert!(decoded_frames > 44_100 * 130, "expected >130s decoded after 75s, got {decoded_frames} frames");
        assert!(last_sec > 215.0, "expected full track past 215s, ended at {last_sec}s");
    }

    #[test]
    fn decodes_and_resamples_full_youtube_itag140_to_48khz() {
        let fixture = PathBuf::from("/Users/spandandhage/.gemini/antigravity/brain/2d9f671c-7f81-4ea8-81c1-a0c3e9793a01/scratch/ashke_140.m4a");
        if !fixture.exists() {
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let spec = AudioSourceSpec::Url {
            url: fixture.to_string_lossy().into_owned(),
            mime: "audio/mp4".to_string(),
            headers: HashMap::new(),
        };
        let mut track = open_symphonia_source(&spec, &stop).expect("open ashke_140.m4a");
        let mut resampler = StereoResampler::new();
        let mut interleaved = Vec::new();
        let mut resampled = Vec::new();
        let mut out_frames_48k = 0usize;
        loop {
            match track.format.next_packet() {
                Ok(Some(pkt)) => {
                    if pkt.track_id != track.track_id {
                        continue;
                    }
                    let decoded = track.decoder.decode_ref(&pkt.as_packet_ref()).expect("decode frame");
                    let frames = decoded.frames();
                    if frames > 0 {
                        let spec = decoded.spec();
                        let sr = spec.rate();
                        let ch = spec.channels().count();
                        interleaved.clear();
                        decoded.copy_to_vec_interleaved(&mut interleaved);
                        resampler.push_interleaved(&interleaved[..frames * ch], ch, sr, 48_000, &mut resampled);
                        out_frames_48k += resampled.len() / 2;
                    }
                }
                Ok(None) => break,
                Err(SymphoniaError::IoError(ref e)) if e.kind() == io::ErrorKind::UnexpectedEof => break,
                Err(e) => panic!("unexpected decode error: {e}"),
            }
        }
        let resampled_secs = out_frames_48k as f64 / 48_000.0;
        assert!(
            resampled_secs > 215.0 && resampled_secs < 220.0,
            "expected ~217s of 48kHz audio, got {resampled_secs:.2}s ({out_frames_48k} frames)"
        );
    }

    #[test]
    fn stereo_resampler_preserves_frame_count_across_multiple_packets() {
        let mut r = StereoResampler::new();
        let mut out = Vec::new();
        let pkt: Vec<f32> = (0..1024).flat_map(|i| [i as f32 * 0.001, -(i as f32 * 0.001)]).collect();
        let mut total_up = 0usize;
        for _ in 0..100 {
            r.push_interleaved(&pkt, 2, 44_100, 48_000, &mut out);
            total_up += out.len() / 2;
        }
        // 100 * 1024 * 48000 / 44100 ≈ 111455
        assert!(total_up >= 111_400 && total_up <= 111_500, "got {total_up} upsampled frames");

        r.reset();
        let mut total_down = 0usize;
        for _ in 0..100 {
            r.push_interleaved(&pkt, 2, 48_000, 44_100, &mut out);
            total_down += out.len() / 2;
        }
        // 100 * 1024 * 44100 / 48000 = 94080
        assert!(total_down >= 94_050 && total_down <= 94_110, "got {total_down} downsampled frames");
    }

    #[test]
    fn live_http_media_source_streams_to_end_when_env_set() {
        let Ok(url) = std::env::var("AURA_TEST_URL") else {
            return;
        };
        let stop = Arc::new(AtomicBool::new(false));
        let spec = AudioSourceSpec::Url {
            url,
            mime: "audio/mp4".to_string(),
            headers: HashMap::new(),
        };
        let mut track = open_symphonia_source(&spec, &stop).expect("open live HTTP stream");
        let mut last_sec = 0.0;
        let mut pkts = 0usize;
        loop {
            match track.format.next_packet() {
                Ok(Some(pkt)) => {
                    if pkt.track_id != track.track_id {
                        continue;
                    }
                    pkts += 1;
                    if let Some(tb) = track.time_base {
                        if let Some(t) = tb.calc_time(pkt.pts) {
                            last_sec = t.as_secs_f64();
                        }
                    }
                    let _ = track.decoder.decode_ref(&pkt.as_packet_ref());
                }
                Ok(None) => break,
                Err(SymphoniaError::IoError(ref e)) if e.kind() == io::ErrorKind::UnexpectedEof => break,
                Err(e) => panic!("live HTTP stream failed at {last_sec:.2}s after {pkts} pkts: {e}"),
            }
        }
        assert!(last_sec > 200.0, "ended early at {last_sec:.2}s");
    }

    #[test]
    fn resolves_direct_visionos_audio_with_fresh_visitor_data() {
        let rt = audio_tokio_rt().unwrap();
        let client = crate::http_client();
        rt.block_on(async {
            let resolved = resolve_direct_youtube_audio(client, "ufCaQrNCUC4", true)
                .await
                .expect("resolve VISIONOS stream");
            let url = resolved.get("url").and_then(|v| v.as_str()).expect("url");
            assert!(url.contains("c=VISIONOS"), "expected c=VISIONOS, got {url}");
            // Verify page 4 (> 1 MB) returns 206 Partial Content without 403 cutoff.
            let s4 = client
                .get(url)
                .header("user-agent", VISIONOS_USER_AGENT)
                .header("x-youtube-client-name", "101")
                .header("x-youtube-client-version", "1.02")
                .header("range", "bytes=1048576-1310719")
                .send()
                .await
                .unwrap()
                .status();
            assert_eq!(s4, StatusCode::PARTIAL_CONTENT, "expected 206 at 1MB offset");
        });
    }
}
