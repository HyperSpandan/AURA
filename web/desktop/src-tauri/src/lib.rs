mod app_database;
mod auth;
mod automix_analyzer;
mod desktop_shell;
mod discord;
mod dsp;
mod lastfm;
mod local_library;
mod log_bundle;
mod media_controls;
mod native_audio;
mod network_monitor;
mod offline;
mod quickjs_cipher;
mod secure_store;
mod stream_proxy;
mod yt_session_keeper;

use auth::{
    fetch_spotify_auth_state, fetch_yt_auth_state, open_spotify_signin, open_yt_signin,
    spotify_canvas, spotify_playlist_meta, spotify_playlists, spotify_search_tracks,
    spotify_tracks, yt_auth_headers, SessionState,
};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use tauri::{AppHandle, Manager};

static HTTP_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
static STREAM_TASKS: OnceLock<Mutex<HashMap<String, tokio::task::AbortHandle>>> = OnceLock::new();
static LOOPBACK_SERVER: OnceLock<stream_proxy::LocalLoopbackStreamServer> = OnceLock::new();

fn stream_tasks() -> &'static Mutex<HashMap<String, tokio::task::AbortHandle>> {
    STREAM_TASKS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(crate) fn http_client() -> &'static reqwest::Client {
    HTTP_CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(15))
            .tcp_keepalive(std::time::Duration::from_secs(30))
            .build()
            .expect("failed to build reqwest client")
    })
}

#[derive(Deserialize)]
pub struct BridgeCall {
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HttpRequestParams {
    id: Option<String>,
    url: String,
    method: Option<String>,
    headers: Option<HashMap<String, String>>,
    body: Option<String>,
    body_encoding: Option<String>,
    #[serde(default)]
    auth: bool,
}

#[derive(Serialize)]
pub struct BridgeResult {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

fn build_http_request(app: &AppHandle, req: HttpRequestParams) -> Result<reqwest::RequestBuilder, String> {
    let method_str = req.method.as_deref().unwrap_or("GET").to_uppercase();
    let method = reqwest::Method::from_bytes(method_str.as_bytes())
        .map_err(|e| format!("Invalid HTTP method {method_str}: {e}"))?;

    let mut builder = http_client().request(method, &req.url);

    let mut header_map = HeaderMap::new();
    if let Some(hdrs) = req.headers {
        for (k, v) in hdrs {
            if let (Ok(name), Ok(val)) = (
                HeaderName::from_bytes(k.as_bytes()),
                HeaderValue::from_str(&v),
            ) {
                header_map.insert(name, val);
            }
        }
    }
    if req.url.contains("music.youtube.com/") {
        if !header_map.contains_key("origin") {
            header_map.insert("origin", HeaderValue::from_static("https://music.youtube.com"));
        }
        if !header_map.contains_key("referer") {
            header_map.insert("referer", HeaderValue::from_static("https://music.youtube.com/"));
        }
        if req.url.contains("/youtubei/") && !header_map.contains_key("x-origin") {
            header_map.insert("x-origin", HeaderValue::from_static("https://music.youtube.com"));
        }
    } else if req.url.contains("www.youtube.com/") {
        if !header_map.contains_key("origin") {
            header_map.insert("origin", HeaderValue::from_static("https://www.youtube.com"));
        }
        if !header_map.contains_key("referer") {
            header_map.insert("referer", HeaderValue::from_static("https://www.youtube.com/"));
        }
        if req.url.contains("/youtubei/") && !header_map.contains_key("x-origin") {
            header_map.insert("x-origin", HeaderValue::from_static("https://www.youtube.com"));
        }
    } else if req.url.contains("googlevideo.com/") && !req.url.contains("c=VISIONOS") {
        if !header_map.contains_key("origin") {
            header_map.insert("origin", HeaderValue::from_static("https://www.youtube.com"));
        }
        if !header_map.contains_key("referer") {
            header_map.insert("referer", HeaderValue::from_static("https://www.youtube.com/"));
        }
    }
    if req.url.contains("googlevideo.com/") && req.url.contains("c=VISIONOS") {
        header_map.remove("origin");
        header_map.remove("referer");
        if !header_map.contains_key("user-agent") {
            header_map.insert(
                "user-agent",
                HeaderValue::from_static("Mozilla/5.0 (Macintosh; Intel Mac OS X 15_7_3) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15"),
            );
        }
        if !header_map.contains_key("x-youtube-client-name") {
            header_map.insert("x-youtube-client-name", HeaderValue::from_static("101"));
        }
        if !header_map.contains_key("x-youtube-client-version") {
            header_map.insert("x-youtube-client-version", HeaderValue::from_static("1.02"));
        }
    } else if (req.url.contains("youtube.com") || req.url.contains("googlevideo.com")) && !header_map.contains_key("user-agent") {
        let is_visionos_player = req.url.contains("youtubei/v1/player")
            && req.body.as_deref().is_some_and(|b| b.contains("\"VISIONOS\""));
        if is_visionos_player {
            header_map.insert(
                "user-agent",
                HeaderValue::from_static("Mozilla/5.0 (Macintosh; Intel Mac OS X 15_7_3) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15"),
            );
            header_map.insert("x-youtube-client-name", HeaderValue::from_static("101"));
            header_map.insert("x-youtube-client-version", HeaderValue::from_static("1.02"));
        } else {
            header_map.insert(
                "user-agent",
                HeaderValue::from_static("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36"),
            );
        }
    }
    if req.auth && req.url.contains("youtube.com") {
        let session = app.state::<SessionState>();
        let (cookies, connected) = {
            let g = session.data.lock().unwrap();
            (g.yt_cookies.clone(), g.yt_connected)
        };
        if connected {
            let origin = if req.url.contains("www.youtube.com") {
                "https://www.youtube.com"
            } else {
                "https://music.youtube.com"
            };
            if let Some((cookie_hdr, auth_hdr)) = yt_auth_headers(&cookies, origin) {
                if let Ok(v) = HeaderValue::from_str(&cookie_hdr) {
                    header_map.insert("cookie", v);
                }
                if let Ok(v) = HeaderValue::from_str(&auth_hdr) {
                    header_map.insert("authorization", v);
                }
                header_map.insert("x-goog-authuser", HeaderValue::from_static("0"));
            }
        }
    }
    builder = builder.headers(header_map);

    if let Some(body) = req.body {
        if req.body_encoding.as_deref() == Some("base64") {
            let bytes = BASE64
                .decode(body.as_bytes())
                .map_err(|e| format!("Invalid base64 request body: {e}"))?;
            builder = builder.body(bytes);
        } else {
            builder = builder.body(body);
        }
    }
    Ok(builder)
}

fn collect_response_headers(response: &reqwest::Response) -> (HashMap<String, String>, String) {
    let mut res_headers = HashMap::new();
    let mut content_type = String::new();
    for (k, v) in response.headers() {
        let key = k.as_str().to_ascii_lowercase();
        if let Ok(val) = v.to_str() {
            if key == "content-type" {
                content_type = val.to_ascii_lowercase();
            }
            res_headers.insert(key, val.to_string());
        }
    }
    (res_headers, content_type)
}

async fn execute_http_fetch(builder: reqwest::RequestBuilder) -> Result<Value, String> {
    let response = tokio::time::timeout(std::time::Duration::from_secs(30), builder.send())
        .await
        .map_err(|_| "HTTP request timed out".to_string())?
        .map_err(|e| format!("HTTP request failed: {e}"))?;

    let status = response.status().as_u16();
    let final_url = response.url().to_string();
    let (res_headers, content_type) = collect_response_headers(&response);

    let bytes = tokio::time::timeout(std::time::Duration::from_secs(30), response.bytes())
        .await
        .map_err(|_| "HTTP response body timed out".to_string())?
        .map_err(|e| format!("Failed reading HTTP response body: {e}"))?;

    let is_binary_mime = content_type.starts_with("audio/")
        || content_type.starts_with("video/")
        || content_type.starts_with("image/")
        || content_type.contains("octet-stream");

    let (body, body_encoding) = if !is_binary_mime {
        match String::from_utf8(bytes.to_vec()) {
            Ok(text) => (text, "text"),
            Err(_) => (BASE64.encode(&bytes), "base64"),
        }
    } else {
        (BASE64.encode(&bytes), "base64")
    };

    Ok(json!({
        "status": status,
        "headers": res_headers,
        "body": body,
        "bodyEncoding": body_encoding,
        "url": final_url,
    }))
}

async fn handle_http_fetch(app: &AppHandle, params: Value) -> Result<Value, String> {
    let req: HttpRequestParams =
        serde_json::from_value(params).map_err(|e| format!("Invalid http request params: {e}"))?;
    let fetch_id = req.id.clone().filter(|s| !s.is_empty());
    let builder = build_http_request(app, req)?;

    let Some(fid) = fetch_id else {
        return execute_http_fetch(builder).await;
    };

    let task = tokio::spawn(execute_http_fetch(builder));
    if let Some(prev) = stream_tasks().lock().unwrap().insert(fid.clone(), task.abort_handle()) {
        prev.abort();
    }
    let result = task.await;
    stream_tasks().lock().unwrap().remove(&fid);
    match result {
        Ok(res) => res,
        Err(e) if e.is_cancelled() => Err("HTTP request aborted".to_string()),
        Err(e) => Err(format!("HTTP request failed: {e}")),
    }
}

async fn handle_http_fetch_stream(app: &AppHandle, params: Value) -> Result<Value, String> {
    let req: HttpRequestParams =
        serde_json::from_value(params).map_err(|e| format!("Invalid stream request params: {e}"))?;
    let stream_id = req
        .id
        .clone()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Missing stream id".to_string())?;
    let builder = build_http_request(app, req)?;

    let mut response = tokio::time::timeout(std::time::Duration::from_secs(30), builder.send())
        .await
        .map_err(|_| "HTTP stream request timed out".to_string())?
        .map_err(|e| format!("HTTP stream request failed: {e}"))?;

    let status = response.status().as_u16();
    let final_url = response.url().to_string();
    let (res_headers, _) = collect_response_headers(&response);

    let app_handle = app.clone();
    let sid = stream_id.clone();
    let handle = tokio::spawn(async move {
        loop {
            match tokio::time::timeout(std::time::Duration::from_secs(30), response.chunk()).await {
                Ok(Ok(Some(chunk))) => {
                    if !chunk.is_empty() {
                        auth::emit_bridge_event(
                            &app_handle,
                            "yt.stream",
                            &json!({ "id": sid, "chunk": BASE64.encode(&chunk) }),
                        );
                    }
                }
                Ok(Ok(None)) => {
                    auth::emit_bridge_event(
                        &app_handle,
                        "yt.stream",
                        &json!({ "id": sid, "end": true }),
                    );
                    break;
                }
                Ok(Err(e)) => {
                    auth::emit_bridge_event(
                        &app_handle,
                        "yt.stream",
                        &json!({ "id": sid, "error": format!("{e}") }),
                    );
                    break;
                }
                Err(_) => {
                    auth::emit_bridge_event(
                        &app_handle,
                        "yt.stream",
                        &json!({ "id": sid, "error": "HTTP stream chunk timed out" }),
                    );
                    break;
                }
            }
        }
        stream_tasks().lock().unwrap().remove(&sid);
    });

    if let Some(prev) = stream_tasks().lock().unwrap().insert(stream_id, handle.abort_handle()) {
        prev.abort();
    }

    Ok(json!({
        "status": status,
        "headers": res_headers,
        "url": final_url,
    }))
}

#[tauri::command]
async fn bridge_call(app: AppHandle, call: BridgeCall) -> BridgeResult {
    let ok = |result: Value| BridgeResult {
        ok: true,
        result: Some(result),
        error: None,
    };
    let err = |msg: String| BridgeResult {
        ok: false,
        result: None,
        error: Some(msg),
    };
    let client = http_client();

    match call.method.as_str() {
        "ping" => ok(json!({
            "version": env!("CARGO_PKG_VERSION"),
            "protocol": 1,
            "browser": "unknown",
            "capabilities": ["yt", "yt.auth", "addon", "lyrics", "spotify", "discord"],
            "desktop": true,
            "platform": std::env::consts::OS,
            "loopbackPort": LOOPBACK_SERVER.get().map(|s| s.port()),
            "nativeAudio": app.try_state::<native_audio::NativeAudioService>().is_some_and(|s| s.is_available())
        })),
        "audio.load"
        | "audio.loadFile"
        | "audio.play"
        | "audio.pause"
        | "audio.seek"
        | "audio.stop"
        | "audio.setVolume"
        | "audio.setFilters"
        | "audio.state"
        | "audio.listDevices"
        | "audio.setDevice"
        | "audio.getEq"
        | "audio.setEq"
        | "audio.listAutoEq"
        | "audio.spectrum"
        | "audio.analyzeMix" => {
            let svc = app.state::<native_audio::NativeAudioService>();
            match native_audio::handle_audio_bridge(&svc, call.method.as_str(), call.params) {
                Ok(v) => ok(v),
                Err(e) => err(e),
            }
        }
        "media.update" => {
            if let Some(mc) = app.try_state::<media_controls::MediaControlsService>() {
                if let Ok(meta) = serde_json::from_value::<media_controls::MediaMetadataPayload>(
                    call.params.clone(),
                ) {
                    mc.update_metadata(meta);
                }
                if let Some(playing) = call.params.get("playing").and_then(|v| v.as_bool()) {
                    let pos = call
                        .params
                        .get("positionSec")
                        .and_then(|v| v.as_f64())
                        .unwrap_or(0.0);
                    mc.update_playback(Some(playing), pos, true);
                }
            }
            ok(json!({}))
        }
        "yt.decipher" => {
            let script = call
                .params
                .get("script")
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            let fn_name = call
                .params
                .get("fnName")
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            let input = call
                .params
                .get("input")
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            match quickjs_cipher::eval_js_transform(script, fn_name, input) {
                Ok(output) => ok(json!({ "output": output })),
                Err(e) => err(e),
            }
        }
        "lastfm.state" => {
            let session = app.state::<SessionState>();
            match lastfm::load_session(&session.secure) {
                Some(s) => ok(json!({
                    "connected": true,
                    "enabled": s.enabled,
                    "username": s.username,
                })),
                None => ok(json!({
                    "connected": false,
                    "enabled": false,
                    "username": null,
                })),
            }
        }
        "lastfm.exchangeToken" => {
            let api_key = call.params.get("apiKey").and_then(|v| v.as_str()).unwrap_or_default();
            let api_secret = call.params.get("apiSecret").and_then(|v| v.as_str()).unwrap_or_default();
            let token = call.params.get("token").and_then(|v| v.as_str()).unwrap_or_default();
            let session = app.state::<SessionState>();
            match lastfm::exchange_token(client, &session.secure, api_key, api_secret, token).await {
                Ok(s) => ok(json!({ "connected": true, "enabled": s.enabled, "username": s.username })),
                Err(e) => err(e),
            }
        }
        "lastfm.setEnabled" => {
            let enabled = call.params.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true);
            let session = app.state::<SessionState>();
            if let Some(mut s) = lastfm::load_session(&session.secure) {
                s.enabled = enabled;
                lastfm::save_session(&session.secure, &s);
            }
            ok(json!({ "enabled": enabled }))
        }
        "lastfm.disconnect" => {
            let session = app.state::<SessionState>();
            lastfm::clear_session(&session.secure);
            ok(json!({ "connected": false }))
        }
        "lastfm.nowPlaying" => {
            let artist = call.params.get("artist").and_then(|v| v.as_str()).unwrap_or_default();
            let track = call.params.get("track").and_then(|v| v.as_str()).unwrap_or_default();
            let album = call.params.get("album").and_then(|v| v.as_str());
            let dur = call.params.get("durationSec").and_then(|v| v.as_u64());
            let session = app.state::<SessionState>();
            match lastfm::update_now_playing(client, &session.secure, artist, track, album, dur).await {
                Ok(v) => ok(v),
                Err(e) => err(e),
            }
        }
        "lastfm.scrobble" => {
            let artist = call.params.get("artist").and_then(|v| v.as_str()).unwrap_or_default();
            let track = call.params.get("track").and_then(|v| v.as_str()).unwrap_or_default();
            let album = call.params.get("album").and_then(|v| v.as_str());
            let ts = call.params.get("timestamp").and_then(|v| v.as_u64()).unwrap_or_else(|| {
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0)
            });
            let session = app.state::<SessionState>();
            match lastfm::scrobble_track(client, &session.secure, artist, track, album, ts).await {
                Ok(v) => ok(v),
                Err(e) => err(e),
            }
        }
        "library.scanLocal" => {
            let folders: Vec<String> = call
                .params
                .get("folders")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.as_str().map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default();
            let db = app.state::<app_database::AppDatabase>();
            if let Ok(json_str) = serde_json::to_string(&folders) {
                db.set_pref("local_folders", &json_str);
            }
            let tracks = local_library::scan_local_folders(&db, &folders);
            ok(json!({ "tracks": tracks, "folders": folders }))
        }
        "library.listLocal" => {
            let db = app.state::<app_database::AppDatabase>();
            let folders: Vec<String> = db
                .get_pref("local_folders")
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default();
            let tracks = db.list_local_tracks();
            ok(json!({ "tracks": tracks, "folders": folders }))
        }
        "library.localArtwork" => {
            let path = call.params.get("path").and_then(|v| v.as_str()).unwrap_or_default();
            ok(json!({ "dataUrl": local_library::extract_local_artwork_data_url(path) }))
        }
        "diag.exportBundle" => match log_bundle::export_diagnostic_bundle(&app) {
            Ok(path) => ok(json!({ "path": path })),
            Err(e) => err(e),
        },
        "network.status" => ok(json!({ "online": network_monitor::is_online() })),
        "yt.resolveDirect" => {
            let video_id = call
                .params
                .get("videoId")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            let force = call
                .params
                .get("forceRefresh")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if video_id.is_empty() {
                return err("Missing videoId".to_string());
            }
            if !force {
                if let Some(db) = app.try_state::<app_database::AppDatabase>() {
                    if let Some(cached) = db.get_cached_stream(&video_id) {
                        db.record_play_diag(&video_id, "resolve_cache_hit", "VISIONOS", &cached.codec, cached.bitrate);
                        return ok(json!({
                            "videoId": cached.video_id,
                            "url": cached.url,
                            "mime": cached.mime,
                            "itag": cached.itag,
                            "codec": cached.codec,
                            "bitrate": cached.bitrate,
                            "durationSec": cached.duration_sec,
                            "title": cached.title,
                            "author": cached.author,
                            "thumbnails": [],
                            "loudnessDb": cached.loudness_db,
                            "client": "VISIONOS",
                            "cached": true
                        }));
                    }
                }
            }
            match native_audio::resolve_direct_youtube_audio(client, &video_id, force).await {
                Ok(v) => {
                    if let Some(db) = app.try_state::<app_database::AppDatabase>() {
                        let now = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_secs() as i64)
                            .unwrap_or(0);
                        let rec = app_database::CachedStreamRecord {
                            video_id: video_id.clone(),
                            url: v.get("url").and_then(|x| x.as_str()).unwrap_or_default().to_string(),
                            mime: v.get("mime").and_then(|x| x.as_str()).unwrap_or_default().to_string(),
                            itag: v.get("itag").and_then(|x| x.as_u64()).unwrap_or(0) as u32,
                            codec: v.get("codec").and_then(|x| x.as_str()).unwrap_or_default().to_string(),
                            bitrate: v.get("bitrate").and_then(|x| x.as_u64()).unwrap_or(0),
                            duration_sec: v.get("durationSec").and_then(|x| x.as_f64()).unwrap_or(0.0),
                            title: v.get("title").and_then(|x| x.as_str()).unwrap_or_default().to_string(),
                            author: v.get("author").and_then(|x| x.as_str()).unwrap_or_default().to_string(),
                            loudness_db: v.get("loudnessDb").and_then(|x| x.as_f64()),
                            expires_at_unix: now + 14_400,
                        };
                        db.record_play_diag(&video_id, "resolve_ok", "VISIONOS", &rec.codec, rec.bitrate);
                        db.put_cached_stream(&rec);
                    }
                    ok(v)
                }
                Err(e) => {
                    if let Some(db) = app.try_state::<app_database::AppDatabase>() {
                        db.record_play_diag(&video_id, "resolve_err", &e, "", 0);
                    }
                    err(e)
                }
            }
        }
        "yt.registerProxy" => {
            let Some(server) = LOOPBACK_SERVER.get() else {
                return err("Loopback stream proxy not available".to_string());
            };
            let url = call.params.get("url").and_then(|v| v.as_str()).unwrap_or_default().to_string();
            if !url.starts_with("https://") && !url.starts_with("http://") {
                return err("Invalid stream URL for proxy".to_string());
            }
            let mut headers = HashMap::new();
            if let Some(obj) = call.params.get("headers").and_then(|v| v.as_object()) {
                for (k, v) in obj {
                    if let Some(s) = v.as_str() {
                        headers.insert(k.clone(), s.to_string());
                    }
                }
            }
            ok(json!({ "url": server.register(url, headers) }))
        }
        "yt.fetch" | "addon.fetch" | "lyrics.fetch" => match handle_http_fetch(&app, call.params).await {
            Ok(res) => ok(res),
            Err(e) => err(e),
        },
        "yt.fetchStream" => match handle_http_fetch_stream(&app, call.params).await {
            Ok(res) => ok(res),
            Err(e) => err(e),
        },
        "yt.fetchAbort" => {
            if let Some(id) = call.params.get("id").and_then(|v| v.as_str()) {
                if let Some(handle) = stream_tasks().lock().unwrap().remove(id) {
                    handle.abort();
                }
            }
            ok(json!({}))
        }
        "yt.authState" => ok(fetch_yt_auth_state(&app, client).await),
        "yt.signIn" => {
            let add_account = call.params.get("addAccount").and_then(|v| v.as_bool()).unwrap_or(false);
            match open_yt_signin(app.clone(), client.clone(), add_account) {
                Ok(()) => ok(json!({})),
                Err(e) => err(e),
            }
        }
        "yt.setConnected" => {
            let connected = call.params.get("connected").and_then(|v| v.as_bool()).unwrap_or(true);
            {
                let session = app.state::<SessionState>();
                session.data.lock().unwrap().yt_connected = connected;
                session.save();
            }
            ok(fetch_yt_auth_state(&app, client).await)
        }
        "yt.selectChannel" => {
            let ch_id = call.params.get("channelId").and_then(|v| v.as_str()).map(|s| s.to_string());
            {
                let session = app.state::<SessionState>();
                session.data.lock().unwrap().yt_channel_id = ch_id;
                session.save();
            }
            ok(fetch_yt_auth_state(&app, client).await)
        }
        "spotify.authState" => {
            let refresh = call.params.get("refresh").and_then(|v| v.as_bool()).unwrap_or(false);
            let res = fetch_spotify_auth_state(&app, client, refresh).await;
            crate::native_audio::native_log(&format!("spotify.authState -> {}", res));
            ok(res)
        }
        "spotify.signIn" => match open_spotify_signin(app.clone(), client.clone()) {
            Ok(()) => ok(json!({})),
            Err(e) => err(e),
        },
        "spotify.setConnected" => {
            let connected = call.params.get("connected").and_then(|v| v.as_bool()).unwrap_or(true);
            {
                let session = app.state::<SessionState>();
                {
                    let mut g = session.data.lock().unwrap();
                    g.spotify_connected = connected;
                    if !connected {
                        g.spotify_sp_dc = None;
                    }
                }
                if !connected {
                    *session.spotify_token.lock().unwrap() = None;
                    *session.spotify_user.lock().unwrap() = None;
                }
                session.save();
            }
            ok(fetch_spotify_auth_state(&app, client, false).await)
        }
        "spotify.playlists" => {
            let offset = call.params.get("offset").and_then(|v| v.as_u64()).unwrap_or(0);
            match spotify_playlists(&app, client, offset).await {
                Ok(v) => {
                    let count = v.get("items").and_then(|a| a.as_array()).map(|a| a.len()).unwrap_or(0);
                    crate::native_audio::native_log(&format!("spotify.playlists offset={offset} items={count} total={:?} raw={:?}", v.get("total"), v.get("raw")));
                    ok(v)
                }
                Err(e) => {
                    crate::native_audio::native_log(&format!("spotify.playlists offset={offset} ERR={e}"));
                    err(e)
                }
            }
        }
        "spotify.tracks" => {
            let id = call.params.get("playlistId").and_then(|v| v.as_str()).unwrap_or_default();
            let offset = call.params.get("offset").and_then(|v| v.as_u64()).unwrap_or(0);
            match spotify_tracks(&app, client, id, offset).await {
                Ok(v) => {
                    let count = v.get("items").and_then(|a| a.as_array()).map(|a| a.len()).unwrap_or(0);
                    crate::native_audio::native_log(&format!("spotify.tracks id={id} offset={offset} items={count} total={:?} raw={:?}", v.get("total"), v.get("raw")));
                    ok(v)
                }
                Err(e) => {
                    crate::native_audio::native_log(&format!("spotify.tracks id={id} offset={offset} ERR={e}"));
                    err(e)
                }
            }
        }
        "spotify.playlist" => {
            let id = call.params.get("playlistId").and_then(|v| v.as_str()).unwrap_or_default();
            match spotify_playlist_meta(&app, client, id).await {
                Ok(v) => ok(v),
                Err(e) => err(e),
            }
        }
        "spotify.searchTracks" => {
            let q = call.params.get("query").and_then(|v| v.as_str()).unwrap_or_default();
            match spotify_search_tracks(&app, client, q).await {
                Ok(v) => ok(v),
                Err(e) => err(e),
            }
        }
        "spotify.canvas" => {
            let id = call.params.get("trackId").and_then(|v| v.as_str()).unwrap_or_default();
            match spotify_canvas(&app, client, id).await {
                Ok(v) => ok(v),
                Err(e) => err(e),
            }
        }
        "addon.requestPermission" => ok(json!({})),
        "lyrics.permissions" => {
            let origins = call.params.get("origins").cloned().unwrap_or_else(|| json!([]));
            ok(json!({ "granted": origins }))
        }
        "discord.state" => ok(discord::discord_state(&app, client).await),
        "discord.connect" => match discord::discord_connect(app.clone(), client.clone()) {
            Ok(()) => ok(json!({})),
            Err(e) => err(e),
        },
        "discord.disconnect" => ok(discord::discord_disconnect(&app)),
        "discord.setEnabled" => {
            let enabled = call.params.get("enabled").and_then(|v| v.as_bool()).unwrap_or(false);
            ok(discord::discord_set_enabled(&app, enabled))
        }
        "discord.presence" => match discord::discord_presence(&app, &call.params) {
            Ok(()) => ok(json!({})),
            Err(e) => err(e),
        },
        "shell.open" => {
            let url = call.params.get("url").and_then(|v| v.as_str()).unwrap_or_default();
            if !url.starts_with("https://") && !url.starts_with("http://") {
                return err("Only http/https URLs can be opened externally".to_string());
            }
            #[cfg(target_os = "macos")]
            let status = std::process::Command::new("open").arg(url).spawn();
            #[cfg(target_os = "linux")]
            let status = std::process::Command::new("xdg-open").arg(url).spawn();
            #[cfg(target_os = "windows")]
            let status = std::process::Command::new("cmd").args(["/C", "start", "", url]).spawn();
            match status {
                Ok(_) => ok(json!({})),
                Err(e) => err(format!("Failed to open URL: {e}")),
            }
        }
        _ => err(format!("Desktop bridge method not implemented yet: {}", call.method)),
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            desktop_shell::show_main_window(app);
        }))
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .setup(|app| {
            if let Ok(server) = tauri::async_runtime::block_on(stream_proxy::LocalLoopbackStreamServer::start()) {
                let _ = LOOPBACK_SERVER.set(server);
            }
            if app.config().plugins.0.contains_key("updater") {
                let _ = app.handle().plugin(tauri_plugin_updater::Builder::new().build());
            }
            if let Ok(app_dir) = app.path().app_data_dir() {
                if let Ok(db) = app_database::AppDatabase::open(app_dir) {
                    app.manage(db);
                }
            }
            app.manage(SessionState::load(app.handle()));
            app.manage(discord::DiscordService::new());
            app.manage(media_controls::MediaControlsService::init(app.handle().clone()));
            app.manage(native_audio::NativeAudioService::start(app.handle().clone()));
            app.manage(desktop_shell::WindowStateStore::load(app.handle()));
            yt_session_keeper::spawn_yt_session_keeper(app.handle().clone());
            network_monitor::spawn_network_monitor(app.handle().clone());
            desktop_shell::restore_window_state(app.handle());
            desktop_shell::apply_window_vibrancy(app.handle());
            desktop_shell::spawn_memory_trimmer();
            #[cfg(target_os = "windows")]
            if let Some(win) = app.get_webview_window("main") {
                let _ = win.set_decorations(false);
            }
            let _ = desktop_shell::setup_menu_and_tray(app.handle());
            desktop_shell::setup_global_media_shortcuts(app.handle());
            Ok(())
        })
        .on_window_event(|win, event| {
            desktop_shell::handle_window_event(win.app_handle(), win.label(), event);
        })
        .invoke_handler(tauri::generate_handler![
            bridge_call,
            desktop_shell::desktop_check_updates,
            desktop_shell::desktop_window_control,
            offline::offline_save,
            offline::offline_download_url,
            offline::offline_list,
            offline::offline_has,
            offline::offline_get,
            offline::offline_get_meta,
            offline::offline_get_bytes,
            offline::offline_delete,
            offline::offline_clear,
        ])
        .build(tauri::generate_context!())
        .expect("error while building AURA desktop")
        .run(|app_handle, event| {
            #[cfg(target_os = "macos")]
            match &event {
                tauri::RunEvent::Reopen { .. } => {
                    desktop_shell::show_main_window(app_handle);
                }
                tauri::RunEvent::Opened { urls } => {
                    desktop_shell::show_main_window(app_handle);
                    for u in urls {
                        auth::emit_bridge_event(
                            app_handle,
                            "desktop.deepLink",
                            &json!({ "url": u.as_str() }),
                        );
                    }
                }
                _ => {}
            }
            let _ = (&app_handle, &event);
        });
}
