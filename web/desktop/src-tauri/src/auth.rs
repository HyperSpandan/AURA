use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha1::{Digest, Sha1};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindowBuilder};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct DesktopSession {
    #[serde(default)]
    pub yt_cookies: HashMap<String, String>,
    #[serde(default = "default_true")]
    pub yt_connected: bool,
    #[serde(default)]
    pub yt_channel_id: Option<String>,
    #[serde(default)]
    pub spotify_sp_dc: Option<String>,
    #[serde(default = "default_true")]
    pub spotify_connected: bool,
    #[serde(default)]
    pub discord_token: Option<String>,
    #[serde(default)]
    pub discord_enabled: bool,
}

fn default_true() -> bool {
    true
}

pub struct SessionState {
    pub path: PathBuf,
    pub data: Mutex<DesktopSession>,
    pub spotify_token: Mutex<Option<(String, u64)>>,
}

impl SessionState {
    pub fn load(app: &AppHandle) -> Self {
        let dir = app
            .path()
            .app_data_dir()
            .unwrap_or_else(|_| std::env::temp_dir().join("aura-desktop"));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("session.json");
        let data = fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<DesktopSession>(&s).ok())
            .unwrap_or_default();
        Self {
            path,
            data: Mutex::new(data),
            spotify_token: Mutex::new(None),
        }
    }

    pub fn save(&self) {
        if let Ok(guard) = self.data.lock() {
            if let Ok(json_str) = serde_json::to_string_pretty(&*guard) {
                let _ = fs::write(&self.path, json_str);
            }
        }
    }
}

pub fn emit_bridge_event(app: &AppHandle, event_name: &str, data: &Value) {
    let payload = json!({ "event": event_name, "data": data });
    if let Some(win) = app.get_webview_window("main") {
        let js = format!(
            "window.dispatchEvent(new CustomEvent('aura-desktop-event', {{ detail: {} }}));",
            payload
        );
        let _ = win.eval(&js);
    }
    let _ = app.emit("aura-bridge-event", payload);
}

fn sha1_hex(input: &str) -> String {
    let mut hasher = Sha1::new();
    hasher.update(input.as_bytes());
    let result = hasher.finalize();
    result.iter().map(|b| format!("{:02x}", b)).collect()
}

pub fn yt_auth_headers(cookies: &HashMap<String, String>, origin: &str) -> Option<(String, String)> {
    let first = cookies
        .get("SAPISID")
        .or_else(|| cookies.get("__Secure-3PAPISID"))?;
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let mut parts = Vec::new();
    let schemes: [(&str, Option<&String>); 3] = [
        ("SAPISIDHASH", Some(first)),
        ("SAPISID1PHASH", cookies.get("__Secure-1PAPISID")),
        ("SAPISID3PHASH", cookies.get("__Secure-3PAPISID")),
    ];
    for (scheme, secret) in schemes {
        if let Some(sec) = secret {
            let hash = sha1_hex(&format!("{ts} {sec} {origin}"));
            parts.push(format!("{scheme} {ts}_{hash}"));
        }
    }
    let cookie_header = cookies
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("; ");
    Some((cookie_header, parts.join(" ")))
}

fn extract_runs_text(val: Option<&Value>) -> String {
    let Some(v) = val else {
        return String::new();
    };
    if let Some(s) = v.get("simpleText").and_then(|x| x.as_str()) {
        return s.to_string();
    }
    if let Some(runs) = v.get("runs").and_then(|x| x.as_array()) {
        return runs
            .iter()
            .filter_map(|r| r.get("text").and_then(|t| t.as_str()))
            .collect::<Vec<_>>()
            .join("");
    }
    String::new()
}

fn find_renderer<'a>(val: &'a Value, key: &str) -> Option<&'a Value> {
    match val {
        Value::Object(map) => {
            if let Some(found) = map.get(key) {
                return Some(found);
            }
            for v in map.values() {
                if let Some(found) = find_renderer(v, key) {
                    return Some(found);
                }
            }
            None
        }
        Value::Array(arr) => {
            for v in arr {
                if let Some(found) = find_renderer(v, key) {
                    return Some(found);
                }
            }
            None
        }
        _ => None,
    }
}

pub async fn fetch_yt_auth_state(app: &AppHandle, client: &reqwest::Client) -> Value {
    let session = app.state::<SessionState>();
    let (cookies, connected, selected_id) = {
        let g = session.data.lock().unwrap();
        (g.yt_cookies.clone(), g.yt_connected, g.yt_channel_id.clone())
    };

    let Some((cookie_hdr, auth_hdr)) = yt_auth_headers(&cookies, "https://music.youtube.com") else {
        return json!({
            "browserSignedIn": false,
            "connected": connected,
            "signedIn": false,
            "accounts": [],
            "active": null,
            "problem": null
        });
    };

    if !connected {
        return json!({
            "browserSignedIn": true,
            "connected": false,
            "signedIn": false,
            "accounts": [],
            "active": null,
            "problem": null
        });
    }

    let res = client
        .post("https://music.youtube.com/youtubei/v1/account/account_menu?prettyPrint=false")
        .header("Cookie", &cookie_hdr)
        .header("Authorization", &auth_hdr)
        .header("Origin", "https://music.youtube.com")
        .header("Referer", "https://music.youtube.com/")
        .header("X-Origin", "https://music.youtube.com")
        .header("X-Goog-AuthUser", "0")
        .header("Content-Type", "application/json")
        .header(
            "User-Agent",
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
        )
        .json(&json!({
            "context": {
                "client": {
                    "clientName": "WEB_REMIX",
                    "clientVersion": "1.20241106.01.00",
                    "hl": "en",
                    "gl": "US"
                }
            }
        }))
        .send()
        .await;

    let body: Value = match res {
        Ok(r) if r.status().is_success() => r.json().await.unwrap_or(Value::Null),
        Ok(r) => {
            return json!({
                "browserSignedIn": true,
                "connected": true,
                "signedIn": false,
                "accounts": [],
                "active": null,
                "problem": format!("YouTube account_menu returned HTTP {}", r.status().as_u16())
            });
        }
        Err(e) => {
            return json!({
                "browserSignedIn": true,
                "connected": true,
                "signedIn": false,
                "accounts": [],
                "active": null,
                "problem": format!("YouTube account_menu failed: {e}")
            });
        }
    };

    let Some(header) = find_renderer(&body, "activeAccountHeaderRenderer") else {
        return json!({
            "browserSignedIn": false,
            "connected": true,
            "signedIn": false,
            "accounts": [],
            "active": null,
            "problem": "YouTube session expired. Please sign in again."
        });
    };

    let name = {
        let n = extract_runs_text(header.get("accountName"));
        if n.is_empty() { "YouTube Music".to_string() } else { n }
    };
    let email = {
        let e = extract_runs_text(header.get("email"));
        if e.is_empty() { Value::Null } else { Value::String(e) }
    };
    let handle = {
        let h = extract_runs_text(header.get("channelHandle"));
        if h.is_empty() { Value::Null } else { Value::String(h) }
    };
    let avatar_url = header
        .get("accountPhoto")
        .and_then(|p| p.get("thumbnails"))
        .and_then(|t| t.as_array())
        .and_then(|arr| arr.last())
        .and_then(|t| t.get("url"))
        .and_then(|u| u.as_str())
        .map(|s| Value::String(s.to_string()))
        .unwrap_or(Value::Null);

    let ch_id = selected_id.unwrap_or_else(|| "0:default".to_string());
    let channel = json!({
        "id": ch_id,
        "name": name,
        "handle": handle,
        "avatarUrl": avatar_url,
        "brand": false
    });
    let account = json!({
        "authUser": "0",
        "name": name,
        "email": email,
        "avatarUrl": avatar_url,
        "channels": [channel]
    });
    let active = json!({
        "id": ch_id,
        "name": name,
        "handle": handle,
        "avatarUrl": avatar_url,
        "brand": false,
        "authUser": "0"
    });

    json!({
        "browserSignedIn": true,
        "connected": true,
        "signedIn": true,
        "accounts": [account],
        "active": active,
        "problem": null
    })
}

#[cfg(not(target_os = "windows"))]
const SIGNIN_USER_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Safari/605.1.15";

fn apply_signin_user_agent<'a, R: tauri::Runtime, M: tauri::Manager<R>>(
    builder: WebviewWindowBuilder<'a, R, M>,
) -> WebviewWindowBuilder<'a, R, M> {
    #[cfg(not(target_os = "windows"))]
    {
        builder.user_agent(SIGNIN_USER_AGENT)
    }
    #[cfg(target_os = "windows")]
    {
        // Keep WebView2's native Edge/Chromium User-Agent so Sec-CH-UA and navigator.platform match on Windows.
        builder
    }
}

pub fn open_yt_signin(app: AppHandle, client: reqwest::Client, add_account: bool) -> Result<(), String> {
    if let Some(existing) = app.get_webview_window("yt-signin") {
        let _ = existing.set_focus();
        return Ok(());
    }
    let target = if add_account {
        "https://accounts.google.com/AddSession?service=youtube&continue=https://www.youtube.com/"
    } else {
        "https://accounts.google.com/ServiceLogin?service=youtube&continue=https://www.youtube.com/"
    };
    let url = WebviewUrl::External(
        target
            .parse()
            .map_err(|e| format!("{e}"))?,
    );
    let win = apply_signin_user_agent(
        WebviewWindowBuilder::new(&app, "yt-signin", url)
            .title("Sign in to YouTube Music")
            .inner_size(520.0, 720.0),
    )
    .build()
    .map_err(|e| format!("Failed to open sign-in window: {e}"))?;

    let app_handle = app.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_millis(600)).await;
            if app_handle.get_webview_window("yt-signin").is_none() {
                break;
            }
            let current_url = win.url().ok().map(|u| u.to_string()).unwrap_or_default();
            if !current_url.starts_with("https://www.youtube.com") && !current_url.starts_with("https://music.youtube.com") {
                continue;
            }
            if let Ok(cookies) = win.cookies() {
                let mut map = HashMap::new();
                for c in cookies {
                    let domain = c.domain().unwrap_or_default();
                    if domain.ends_with("youtube.com") {
                        map.insert(c.name().to_string(), c.value().to_string());
                    }
                }
                if map.contains_key("SAPISID") || map.contains_key("__Secure-3PAPISID") || map.contains_key("__Secure-1PAPISID") {
                    {
                        let session = app_handle.state::<SessionState>();
                        let mut g = session.data.lock().unwrap();
                        g.yt_cookies = map;
                        g.yt_connected = true;
                    }
                    app_handle.state::<SessionState>().save();
                    let _ = win.close();
                    let state = fetch_yt_auth_state(&app_handle, &client).await;
                    emit_bridge_event(&app_handle, "yt.authState", &state);
                    break;
                }
            }
        }
    });
    Ok(())
}

async fn get_spotify_token(app: &AppHandle, client: &reqwest::Client, force_refresh: bool) -> Result<String, String> {
    let session = app.state::<SessionState>();
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);

    if !force_refresh {
        if let Ok(guard) = session.spotify_token.lock() {
            if let Some((tok, exp)) = &*guard {
                if *exp > now_ms + 30_000 {
                    return Ok(tok.clone());
                }
            }
        }
    }

    let sp_dc = {
        let g = session.data.lock().unwrap();
        g.spotify_sp_dc.clone()
    }
    .ok_or_else(|| "Not signed in to Spotify".to_string())?;

    let res = client
        .get("https://open.spotify.com/get_access_token?reason=transport&productType=web_player")
        .header("Cookie", format!("sp_dc={sp_dc}"))
        .header(
            "User-Agent",
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
        )
        .send()
        .await
        .map_err(|e| format!("Spotify token request failed: {e}"))?;

    if !res.status().is_success() {
        return Err(format!("Spotify token HTTP {}", res.status().as_u16()));
    }
    let body: Value = res.json().await.map_err(|e| format!("Invalid Spotify token JSON: {e}"))?;
    let tok = body
        .get("accessToken")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "Spotify accessToken missing".to_string())?
        .to_string();
    let exp = body
        .get("accessTokenExpirationTimestampMs")
        .and_then(|v| v.as_u64())
        .unwrap_or(now_ms + 300_000);

    if let Ok(mut guard) = session.spotify_token.lock() {
        *guard = Some((tok.clone(), exp));
    }
    Ok(tok)
}

pub async fn fetch_spotify_auth_state(
    app: &AppHandle,
    client: &reqwest::Client,
    refresh: bool,
) -> Value {
    let session = app.state::<SessionState>();
    let (has_cookie, connected) = {
        let g = session.data.lock().unwrap();
        (g.spotify_sp_dc.is_some(), g.spotify_connected)
    };

    if !has_cookie {
        return json!({
            "browserSignedIn": false,
            "connected": connected,
            "signedIn": false,
            "user": null,
            "problem": null
        });
    }
    if !connected {
        return json!({
            "browserSignedIn": true,
            "connected": false,
            "signedIn": false,
            "user": null,
            "problem": null
        });
    }

    let token = match get_spotify_token(app, client, refresh).await {
        Ok(t) => t,
        Err(err) => {
            return json!({
                "browserSignedIn": true,
                "connected": true,
                "signedIn": false,
                "user": null,
                "problem": err
            });
        }
    };

    let me: Value = match client
        .get("https://api.spotify.com/v1/me")
        .bearer_auth(&token)
        .send()
        .await
    {
        Ok(r) if r.status().is_success() => r.json().await.unwrap_or(Value::Null),
        Ok(r) => {
            return json!({
                "browserSignedIn": true,
                "connected": true,
                "signedIn": false,
                "user": null,
                "problem": format!("Spotify /v1/me HTTP {}", r.status().as_u16())
            });
        }
        Err(e) => {
            return json!({
                "browserSignedIn": true,
                "connected": true,
                "signedIn": false,
                "user": null,
                "problem": format!("Spotify /v1/me failed: {e}")
            });
        }
    };

    let name = me
        .get("display_name")
        .and_then(|v| v.as_str())
        .unwrap_or("Spotify")
        .to_string();
    let avatar_url = me
        .get("images")
        .and_then(|v| v.as_array())
        .and_then(|arr| arr.first())
        .and_then(|i| i.get("url"))
        .and_then(|u| u.as_str())
        .map(|s| Value::String(s.to_string()))
        .unwrap_or(Value::Null);

    json!({
        "browserSignedIn": true,
        "connected": true,
        "signedIn": true,
        "user": { "name": name, "avatarUrl": avatar_url },
        "problem": null
    })
}

pub fn open_spotify_signin(app: AppHandle, client: reqwest::Client) -> Result<(), String> {
    if let Some(existing) = app.get_webview_window("spotify-signin") {
        let _ = existing.set_focus();
        return Ok(());
    }
    let url = WebviewUrl::External(
        "https://accounts.spotify.com/en/login?continue=https%3A%2F%2Fopen.spotify.com%2F"
            .parse()
            .map_err(|e| format!("{e}"))?,
    );
    let win = apply_signin_user_agent(
        WebviewWindowBuilder::new(&app, "spotify-signin", url)
            .title("Sign in to Spotify")
            .inner_size(520.0, 720.0),
    )
    .build()
    .map_err(|e| format!("Failed to open Spotify sign-in window: {e}"))?;

    let app_handle = app.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_millis(600)).await;
            if app_handle.get_webview_window("spotify-signin").is_none() {
                break;
            }
            let current_url = win.url().ok().map(|u| u.to_string()).unwrap_or_default();
            if !current_url.starts_with("https://open.spotify.com") {
                continue;
            }
            if let Ok(cookies) = win.cookies() {
                if let Some(sp_dc) = cookies.into_iter().find(|c| {
                    c.name() == "sp_dc" && c.domain().unwrap_or_default().ends_with("spotify.com")
                }) {
                    {
                        let session = app_handle.state::<SessionState>();
                        let mut g = session.data.lock().unwrap();
                        g.spotify_sp_dc = Some(sp_dc.value().to_string());
                        g.spotify_connected = true;
                    }
                    app_handle.state::<SessionState>().save();
                    let _ = win.close();
                    let state = fetch_spotify_auth_state(&app_handle, &client, true).await;
                    emit_bridge_event(&app_handle, "spotify.authState", &state);
                    break;
                }
            }
        }
    });
    Ok(())
}

pub async fn spotify_playlists(app: &AppHandle, client: &reqwest::Client, offset: u64) -> Result<Value, String> {
    let token = get_spotify_token(app, client, false).await?;
    let mut items = Vec::new();
    let mut next_offset: Option<u64> = None;

    if offset == 0 {
        if let Ok(r) = client
            .get("https://api.spotify.com/v1/me/tracks?limit=1")
            .bearer_auth(&token)
            .send()
            .await
        {
            if let Ok(v) = r.json::<Value>().await {
                let total = v.get("total").and_then(|x| x.as_u64()).unwrap_or(0);
                if total > 0 {
                    items.push(json!({
                        "id": "liked",
                        "name": "Liked Songs",
                        "owner": null,
                        "imageUrl": null,
                        "trackCount": total,
                        "liked": true
                    }));
                }
            }
        }
    }

    let url = format!("https://api.spotify.com/v1/me/playlists?limit=50&offset={offset}");
    let res = client
        .get(&url)
        .bearer_auth(&token)
        .send()
        .await
        .map_err(|e| format!("Spotify playlists failed: {e}"))?;
    let body: Value = res.json().await.map_err(|e| format!("Spotify playlists JSON: {e}"))?;
    if let Some(arr) = body.get("items").and_then(|v| v.as_array()) {
        for p in arr {
            let id = p.get("id").and_then(|v| v.as_str()).unwrap_or_default();
            let name = p.get("name").and_then(|v| v.as_str()).unwrap_or_default();
            let owner = p.get("owner").and_then(|o| o.get("display_name")).and_then(|v| v.as_str());
            let image = p
                .get("images")
                .and_then(|i| i.as_array())
                .and_then(|a| a.first())
                .and_then(|i| i.get("url"))
                .and_then(|u| u.as_str());
            let total = p.get("tracks").and_then(|t| t.get("total")).and_then(|v| v.as_u64()).unwrap_or(0);
            items.push(json!({
                "id": id,
                "name": name,
                "owner": owner,
                "imageUrl": image,
                "trackCount": total,
                "liked": false
            }));
        }
    }
    if body.get("next").and_then(|v| v.as_str()).is_some() {
        next_offset = Some(offset + 50);
    }

    Ok(json!({
        "items": items,
        "nextOffset": next_offset
    }))
}

fn map_spotify_track(t: &Value) -> Value {
    let id = t.get("id").and_then(|v| v.as_str()).unwrap_or_default();
    let title = t.get("name").and_then(|v| v.as_str()).unwrap_or_default();
    let artists = t
        .get("artists")
        .and_then(|a| a.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.get("name").and_then(|n| n.as_str()))
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default();
    let album = t.get("album").and_then(|a| a.get("name")).and_then(|v| v.as_str());
    let image = t
        .get("album")
        .and_then(|a| a.get("images"))
        .and_then(|i| i.as_array())
        .and_then(|a| a.first())
        .and_then(|i| i.get("url"))
        .and_then(|u| u.as_str());
    let duration_ms = t.get("duration_ms").and_then(|v| v.as_u64()).unwrap_or(0);
    let isrc = t
        .get("external_ids")
        .and_then(|e| e.get("isrc"))
        .and_then(|v| v.as_str());
    json!({
        "id": id,
        "title": title,
        "artist": artists,
        "album": album,
        "imageUrl": image,
        "durationMs": duration_ms,
        "isrc": isrc
    })
}

pub async fn spotify_tracks(
    app: &AppHandle,
    client: &reqwest::Client,
    playlist_id: &str,
    offset: u64,
) -> Result<Value, String> {
    let token = get_spotify_token(app, client, false).await?;
    let url = if playlist_id == "liked" {
        format!("https://api.spotify.com/v1/me/tracks?limit=50&offset={offset}")
    } else {
        format!("https://api.spotify.com/v1/playlists/{playlist_id}/tracks?limit=100&offset={offset}")
    };
    let res = client
        .get(&url)
        .bearer_auth(&token)
        .send()
        .await
        .map_err(|e| format!("Spotify tracks failed: {e}"))?;
    let body: Value = res.json().await.map_err(|e| format!("Spotify tracks JSON: {e}"))?;
    let mut items = Vec::new();
    if let Some(arr) = body.get("items").and_then(|v| v.as_array()) {
        for entry in arr {
            if let Some(track) = entry.get("track").filter(|t| !t.is_null() && t.get("id").and_then(|i| i.as_str()).is_some()) {
                items.push(map_spotify_track(track));
            }
        }
    }
    let step = if playlist_id == "liked" { 50 } else { 100 };
    let next_offset = if body.get("next").and_then(|v| v.as_str()).is_some() {
        Some(offset + step)
    } else {
        None
    };
    Ok(json!({ "items": items, "nextOffset": next_offset }))
}

pub async fn spotify_playlist_meta(app: &AppHandle, client: &reqwest::Client, playlist_id: &str) -> Result<Value, String> {
    let token = get_spotify_token(app, client, false).await?;
    if playlist_id == "liked" {
        let res = client
            .get("https://api.spotify.com/v1/me/tracks?limit=1")
            .bearer_auth(&token)
            .send()
            .await
            .map_err(|e| format!("Spotify liked meta failed: {e}"))?;
        let v: Value = res.json().await.unwrap_or(Value::Null);
        let total = v.get("total").and_then(|x| x.as_u64()).unwrap_or(0);
        return Ok(json!({ "name": "Liked Songs", "owner": null, "imageUrl": null, "total": total }));
    }
    let url = format!("https://api.spotify.com/v1/playlists/{playlist_id}?fields=name,owner(display_name),images,tracks(total)");
    let res = client
        .get(&url)
        .bearer_auth(&token)
        .send()
        .await
        .map_err(|e| format!("Spotify playlist meta failed: {e}"))?;
    let p: Value = res.json().await.map_err(|e| format!("Spotify playlist JSON: {e}"))?;
    Ok(json!({
        "name": p.get("name").and_then(|v| v.as_str()).unwrap_or("Playlist"),
        "owner": p.get("owner").and_then(|o| o.get("display_name")).and_then(|v| v.as_str()),
        "imageUrl": p.get("images").and_then(|i| i.as_array()).and_then(|a| a.first()).and_then(|i| i.get("url")).and_then(|u| u.as_str()),
        "total": p.get("tracks").and_then(|t| t.get("total")).and_then(|v| v.as_u64()).unwrap_or(0),
    }))
}

pub async fn spotify_search_tracks(app: &AppHandle, client: &reqwest::Client, query: &str) -> Result<Value, String> {
    let token = get_spotify_token(app, client, false).await?;
    let res = client
        .get("https://api.spotify.com/v1/search")
        .query(&[("q", query), ("type", "track"), ("limit", "20")])
        .bearer_auth(&token)
        .send()
        .await
        .map_err(|e| format!("Spotify search failed: {e}"))?;
    let body: Value = res.json().await.map_err(|e| format!("Spotify search JSON: {e}"))?;
    let items = body
        .get("tracks")
        .and_then(|t| t.get("items"))
        .and_then(|i| i.as_array())
        .map(|arr| arr.iter().map(map_spotify_track).collect::<Vec<_>>())
        .unwrap_or_default();
    Ok(Value::Array(items))
}

const SPOTIFY_CANVAS_HASH: &str = "575138ab27cd5c1b3e54da54d0a7cc8d85485402de26340c2145f0f6bb5e7a9f";

pub async fn spotify_canvas(app: &AppHandle, client: &reqwest::Client, track_id: &str) -> Result<Value, String> {
    if track_id.trim().is_empty() {
        return Ok(json!({ "url": null }));
    }
    let token = match get_spotify_token(app, client, false).await {
        Ok(t) => t,
        Err(_) => return Ok(json!({ "url": null })),
    };

    let body = json!({
        "variables": { "trackUri": format!("spotify:track:{track_id}") },
        "operationName": "canvas",
        "extensions": {
            "persistedQuery": {
                "version": 1,
                "sha256Hash": SPOTIFY_CANVAS_HASH
            }
        }
    });

    let res = client
        .post("https://api-partner.spotify.com/pathfinder/v2/query")
        .bearer_auth(&token)
        .header("Accept", "application/json")
        .header("Content-Type", "application/json;charset=UTF-8")
        .header("App-Platform", "WebPlayer")
        .json(&body)
        .send()
        .await;

    let Ok(resp) = res else {
        return Ok(json!({ "url": null }));
    };
    if !resp.status().is_success() {
        return Ok(json!({ "url": null }));
    }
    let root: Value = resp.json().await.unwrap_or(Value::Null);
    let url = root
        .get("data")
        .and_then(|d| d.get("trackUnion"))
        .and_then(|t| t.get("canvas"))
        .and_then(|c| c.get("url"))
        .and_then(|u| u.as_str())
        .filter(|u| u.starts_with("https://") && u.to_ascii_lowercase().contains(".mp4"))
        .map(|u| Value::String(u.to_string()))
        .unwrap_or(Value::Null);

    Ok(json!({ "url": url }))
}
