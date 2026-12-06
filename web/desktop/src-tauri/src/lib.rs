mod auth;
mod desktop_shell;
mod discord;
mod native_audio;
mod offline;
mod stream_proxy;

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
        "audio.load" | "audio.play" | "audio.pause" | "audio.seek" | "audio.stop"
        | "audio.setVolume" | "audio.setFilters" | "audio.state" => {
            let svc = app.state::<native_audio::NativeAudioService>();
            match native_audio::handle_audio_bridge(&svc, call.method.as_str(), call.params) {
                Ok(v) => ok(v),
                Err(e) => err(e),
            }
        }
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
            match native_audio::resolve_direct_youtube_audio(client, &video_id, force).await {
                Ok(v) => ok(v),
                Err(e) => err(e),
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
            ok(fetch_spotify_auth_state(&app, client, refresh).await)
        }
        "spotify.signIn" => match open_spotify_signin(app.clone(), client.clone()) {
            Ok(()) => ok(json!({})),
            Err(e) => err(e),
        },
        "spotify.setConnected" => {
            let connected = call.params.get("connected").and_then(|v| v.as_bool()).unwrap_or(true);
            {
                let session = app.state::<SessionState>();
                session.data.lock().unwrap().spotify_connected = connected;
                session.save();
            }
            ok(fetch_spotify_auth_state(&app, client, false).await)
        }
        "spotify.playlists" => {
            let offset = call.params.get("offset").and_then(|v| v.as_u64()).unwrap_or(0);
            match spotify_playlists(&app, client, offset).await {
                Ok(v) => ok(v),
                Err(e) => err(e),
            }
        }
        "spotify.tracks" => {
            let id = call.params.get("playlistId").and_then(|v| v.as_str()).unwrap_or_default();
            let offset = call.params.get("offset").and_then(|v| v.as_u64()).unwrap_or(0);
            match spotify_tracks(&app, client, id, offset).await {
                Ok(v) => ok(v),
                Err(e) => err(e),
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
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .setup(|app| {
            if let Ok(server) = tauri::async_runtime::block_on(stream_proxy::LocalLoopbackStreamServer::start()) {
                let _ = LOOPBACK_SERVER.set(server);
            }
            if app.config().plugins.0.contains_key("updater") {
                let _ = app.handle().plugin(tauri_plugin_updater::Builder::new().build());
            }
            app.manage(SessionState::load(app.handle()));
            app.manage(discord::DiscordService::new());
            app.manage(native_audio::NativeAudioService::start(app.handle().clone()));
            app.manage(desktop_shell::WindowStateStore::load(app.handle()));
            desktop_shell::restore_window_state(app.handle());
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
            if let tauri::RunEvent::Reopen { .. } = event {
                desktop_shell::show_main_window(app_handle);
            }
            let _ = (&app_handle, &event);
        });
}
