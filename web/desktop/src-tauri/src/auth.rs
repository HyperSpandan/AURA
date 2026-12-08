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
    pub secure: crate::secure_store::SecureStore,
    pub data: Mutex<DesktopSession>,
    pub spotify_token: Mutex<Option<(String, u64)>>,
    pub spotify_user: Mutex<Option<Value>>,
}

impl SessionState {
    pub fn load(app: &AppHandle) -> Self {
        let dir = app
            .path()
            .app_data_dir()
            .unwrap_or_else(|_| std::env::temp_dir().join("aura-desktop"));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("session.json");
        let secure = crate::secure_store::SecureStore::open(dir);

        let mut data = fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<DesktopSession>(&s).ok())
            .unwrap_or_default();

        let mut migrated = false;
        // Migrate plaintext secrets from session.json into OS Keychain (SecureStore)
        if !data.yt_cookies.is_empty() {
            if let Ok(json_str) = serde_json::to_string(&data.yt_cookies) {
                secure.set(crate::secure_store::KEY_YT_COOKIES, &json_str);
                migrated = true;
            }
        } else if let Some(raw) = secure.get(crate::secure_store::KEY_YT_COOKIES) {
            if let Ok(map) = serde_json::from_str::<HashMap<String, String>>(&raw) {
                data.yt_cookies = map;
            }
        }

        if let Some(ref sp) = data.spotify_sp_dc {
            if !sp.is_empty() {
                secure.set(crate::secure_store::KEY_SPOTIFY_SP_DC, sp);
                migrated = true;
            }
        } else {
            data.spotify_sp_dc = secure.get(crate::secure_store::KEY_SPOTIFY_SP_DC);
        }

        if let Some(ref dt) = data.discord_token {
            if !dt.is_empty() {
                secure.set(crate::secure_store::KEY_DISCORD_TOKEN, dt);
                migrated = true;
            }
        } else {
            data.discord_token = secure.get(crate::secure_store::KEY_DISCORD_TOKEN);
        }

        let inst = Self {
            path,
            secure,
            data: Mutex::new(data),
            spotify_token: Mutex::new(None),
            spotify_user: Mutex::new(None),
        };
        if migrated {
            inst.save();
        }
        inst
    }

    pub fn save(&self) {
        if let Ok(guard) = self.data.lock() {
            // Persist sensitive credentials to OS Keychain
            if guard.yt_cookies.is_empty() {
                self.secure.delete(crate::secure_store::KEY_YT_COOKIES);
            } else if let Ok(s) = serde_json::to_string(&guard.yt_cookies) {
                self.secure.set(crate::secure_store::KEY_YT_COOKIES, &s);
            }
            match guard.spotify_sp_dc.as_deref().filter(|s| !s.is_empty()) {
                Some(v) => self.secure.set(crate::secure_store::KEY_SPOTIFY_SP_DC, v),
                None => self.secure.delete(crate::secure_store::KEY_SPOTIFY_SP_DC),
            }
            match guard.discord_token.as_deref().filter(|s| !s.is_empty()) {
                Some(v) => self.secure.set(crate::secure_store::KEY_DISCORD_TOKEN, v),
                None => self.secure.delete(crate::secure_store::KEY_DISCORD_TOKEN),
            }

            // Write only non-secret flags to session.json
            let sanitized = DesktopSession {
                yt_cookies: HashMap::new(),
                yt_connected: guard.yt_connected,
                yt_channel_id: guard.yt_channel_id.clone(),
                spotify_sp_dc: None,
                spotify_connected: guard.spotify_connected,
                discord_token: None,
                discord_enabled: guard.discord_enabled,
            };
            if let Ok(json_str) = serde_json::to_string_pretty(&sanitized) {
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

async fn fetch_spotify_server_seconds(client: &reqwest::Client, sp_dc: &str) -> i64 {
    let fallback_now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    if let Ok(res) = client
        .get("https://open.spotify.com/api/server-time")
        .header("Cookie", format!("sp_dc={sp_dc}"))
        .header(
            "User-Agent",
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
        )
        .header("App-platform", "WebPlayer")
        .header("Spotify-App-Version", "1.2.62.476.g2ad6e7f3")
        .header("Origin", "https://open.spotify.com")
        .header("Referer", "https://open.spotify.com/")
        .send()
        .await
    {
        if res.status().is_success() {
            if let Ok(body) = res.json::<Value>().await {
                if let Some(t) = body.get("serverTime").and_then(|v| v.as_i64()) {
                    return t;
                }
            }
        }
    }
    fallback_now
}

fn generate_spotify_otp(secret_str: &str, timestamp_seconds: i64) -> String {
    use hmac::{Hmac, Mac};
    type HmacSha1 = Hmac<Sha1>;

    let mut key_text = String::new();
    for (i, b) in secret_str.bytes().enumerate() {
        let xored = b ^ (((i % 33) + 9) as u8);
        key_text.push_str(&xored.to_string());
    }
    let counter = (timestamp_seconds / 30) as u64;
    let mut mac = HmacSha1::new_from_slice(key_text.as_bytes()).expect("HMAC takes any key size");
    mac.update(&counter.to_be_bytes());
    let result = mac.finalize().into_bytes();
    let offset = (result[result.len() - 1] & 0x0f) as usize;
    let binary = (((result[offset] & 0x7f) as u32) << 24)
        | ((result[offset + 1] as u32) << 16)
        | ((result[offset + 2] as u32) << 8)
        | (result[offset + 3] as u32);
    format!("{:06}", binary % 1_000_000)
}

async fn fetch_spotify_totp_secrets(client: &reqwest::Client) -> Vec<(i32, String)> {
    const URLS: [&str; 2] = [
        "https://raw.githubusercontent.com/xyloflake/spot-secrets-go/refs/heads/main/secrets/secretDict.json",
        "https://cdn.jsdelivr.net/gh/xyloflake/spot-secrets-go@main/secrets/secretDict.json",
    ];
    for url in URLS {
        if let Ok(res) = client.get(url).timeout(std::time::Duration::from_secs(10)).send().await {
            if res.status().is_success() {
                if let Ok(Value::Object(map)) = res.json::<Value>().await {
                    let mut out = Vec::new();
                    for (k, v) in map {
                        if let (Ok(ver), Some(arr)) = (k.parse::<i32>(), v.as_array()) {
                            let s: String = arr
                                .iter()
                                .filter_map(|n| n.as_u64().and_then(|c| char::from_u32(c as u32)))
                                .collect();
                            if !s.is_empty() {
                                out.push((ver, s));
                            }
                        }
                    }
                    out.sort_by(|a, b| b.0.cmp(&a.0));
                    if !out.is_empty() {
                        return out;
                    }
                }
            }
        }
    }
    Vec::new()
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

    let server_sec = fetch_spotify_server_seconds(client, &sp_dc).await;
    let client_sec = (now_ms / 1000) as i64;
    let secrets = fetch_spotify_totp_secrets(client).await;

    let mut last_err = String::from("Spotify token HTTP 403");
    for (ver, secret) in secrets.into_iter().take(3) {
        let otp_client = generate_spotify_otp(&secret, client_sec);
        let otp_server = generate_spotify_otp(&secret, server_sec);
        let url = format!(
            "https://open.spotify.com/api/token?reason=transport&productType=web-player&totp={otp_client}&totpServer={otp_server}&totpVer={ver}"
        );
        let res = client
            .get(&url)
            .header("Cookie", format!("sp_dc={sp_dc}"))
            .header(
                "User-Agent",
                "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
            )
            .header("Accept", "application/json")
            .header("App-platform", "WebPlayer")
            .header("Spotify-App-Version", "1.2.62.476.g2ad6e7f3")
            .header("Origin", "https://open.spotify.com")
            .header("Referer", "https://open.spotify.com/")
            .send()
            .await;
        match res {
            Ok(r) if r.status().is_success() => {
                let body: Value = r.json().await.map_err(|e| format!("Invalid Spotify token JSON: {e}"))?;
                if body.get("isAnonymous").and_then(|v| v.as_bool()) == Some(true) {
                    last_err = "Spotify cookie expired (anonymous session)".to_string();
                    continue;
                }
                if let Some(tok) = body.get("accessToken").and_then(|v| v.as_str()) {
                    let exp = body
                        .get("accessTokenExpirationTimestampMs")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(now_ms + 300_000);
                    if let Ok(mut guard) = session.spotify_token.lock() {
                        *guard = Some((tok.to_string(), exp));
                    }
                    return Ok(tok.to_string());
                }
                last_err = "Spotify accessToken missing".to_string();
            }
            Ok(r) => {
                last_err = format!("Spotify token HTTP {}", r.status().as_u16());
            }
            Err(e) => {
                last_err = format!("Spotify token request failed: {e}");
            }
        }
    }

    Err(last_err)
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

    if !refresh {
        if let Ok(guard) = session.spotify_user.lock() {
            if let Some(ref user_val) = *guard {
                return json!({
                    "browserSignedIn": true,
                    "connected": true,
                    "signedIn": true,
                    "user": user_val,
                    "problem": null
                });
            }
        }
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

    let root = spotify_pathfinder_post(
        client,
        &token,
        "profileAttributes",
        json!({}),
        HASH_PROFILE_ATTRIBUTES,
    )
    .await;
    if let Some(profile) = root.as_ref().and_then(|r| r.pointer("/data/me/profile")) {
        let name = profile
            .get("name")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("Spotify")
            .to_string();
        let avatar_url = pathfinder_first_image(profile.get("avatar"))
            .map(Value::String)
            .unwrap_or(Value::Null);
        let user_val = json!({ "name": name, "avatarUrl": avatar_url });
        if let Ok(mut guard) = session.spotify_user.lock() {
            *guard = Some(user_val.clone());
        }
        return json!({
            "browserSignedIn": true,
            "connected": true,
            "signedIn": true,
            "user": user_val,
            "problem": null
        });
    }

    let me: Value = match client
        .get("https://api.spotify.com/v1/me")
        .bearer_auth(&token)
        .send()
        .await
    {
        Ok(r) if r.status().is_success() => r.json().await.unwrap_or(Value::Null),
        Ok(r) if r.status().as_u16() == 429 => {
            // get_spotify_token already succeeded with a valid non-anonymous personal token;
            // Spotify's public /v1/me endpoint rate-limits web-player tokens with 429.
            let user_val = session
                .spotify_user
                .lock()
                .ok()
                .and_then(|g| g.clone())
                .unwrap_or_else(|| json!({ "name": Value::Null, "avatarUrl": Value::Null }));
            return json!({
                "browserSignedIn": true,
                "connected": true,
                "signedIn": true,
                "user": user_val,
                "problem": null
            });
        }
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

    let user_val = json!({ "name": name, "avatarUrl": avatar_url });
    if let Ok(mut guard) = session.spotify_user.lock() {
        *guard = Some(user_val.clone());
    }

    json!({
        "browserSignedIn": true,
        "connected": true,
        "signedIn": true,
        "user": user_val,
        "problem": null
    })
}

pub fn open_spotify_signin(app: AppHandle, client: reqwest::Client) -> Result<(), String> {
    let app_main = app.clone();
    app.run_on_main_thread(move || {
        if let Some(existing) = app_main.get_webview_window("spotify-signin") {
            let _ = existing.show();
            let _ = existing.unminimize();
            let _ = existing.set_focus();
            return;
        }
        let Ok(url) = "https://accounts.spotify.com/en/login?continue=https%3A%2F%2Fopen.spotify.com%2F".parse() else {
            return;
        };
        let win = match apply_signin_user_agent(
            WebviewWindowBuilder::new(&app_main, "spotify-signin", WebviewUrl::External(url))
                .title("Sign in to Spotify")
                .inner_size(520.0, 720.0)
                .visible(true)
                .incognito(true),
        )
        .build()
        {
            Ok(w) => w,
            Err(e) => {
                crate::native_audio::native_log(&format!("Failed to open Spotify sign-in window: {e}"));
                return;
            }
        };
        let _ = win.show();
        let _ = win.set_focus();

        let app_handle = app_main.clone();
        let client_bg = client.clone();
        tauri::async_runtime::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(600)).await;
                if app_handle.get_webview_window("spotify-signin").is_none() {
                    break;
                }
                let current_url = win.url().ok().map(|u| u.to_string()).unwrap_or_default();
                let is_post_auth = current_url.starts_with("https://open.spotify.com")
                    || (current_url.starts_with("https://accounts.spotify.com/")
                        && !current_url.contains("/login")
                        && !current_url.contains("/signup")
                        && !current_url.contains("/reset"));
                if !is_post_auth {
                    continue;
                }
                let mut all_cookies = Vec::new();
                if let Ok(c) = win.cookies() {
                    all_cookies.extend(c);
                }
                if let Ok(c) = win.cookies_for_url("https://open.spotify.com/".parse().unwrap()) {
                    all_cookies.extend(c);
                }
                if let Ok(c) = win.cookies_for_url("https://accounts.spotify.com/".parse().unwrap()) {
                    all_cookies.extend(c);
                }
                if let Some(sp_dc) = all_cookies.into_iter().find(|c| {
                    let name = c.name().trim_end_matches('\0');
                    let dom = c.domain().unwrap_or_default().to_ascii_lowercase();
                    name == "sp_dc" && (dom.is_empty() || dom.contains("spotify.com"))
                }) {
                    let val = sp_dc.value().trim_end_matches('\0').trim().to_string();
                    if val.is_empty() {
                        continue;
                    }
                    crate::native_audio::native_log(&format!(
                        "Spotify sign-in captured sp_dc (len={}) at {current_url}",
                        val.len()
                    ));
                    {
                        let session = app_handle.state::<SessionState>();
                        let mut g = session.data.lock().unwrap();
                        g.spotify_sp_dc = Some(val);
                        g.spotify_connected = true;
                    }
                    *app_handle.state::<SessionState>().spotify_token.lock().unwrap() = None;
                    *app_handle.state::<SessionState>().spotify_user.lock().unwrap() = None;
                    app_handle.state::<SessionState>().save();
                    let _ = win.close();
                    let state = fetch_spotify_auth_state(&app_handle, &client_bg, true).await;
                    emit_bridge_event(&app_handle, "spotify.authState", &state);
                    break;
                }
            }
        });
    })
    .map_err(|e| format!("Failed scheduling Spotify sign-in window: {e}"))?;
    Ok(())
}

const SPOTIFY_WEB_UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const SPOTIFY_APP_VER: &str = "1.2.62.476.g2ad6e7f3";
const SPOTIFY_CLIENT_ID: &str = "d8a5ed958d274c2e8ee717e6a4b0971d";
const SPOTIFY_PATHFINDER_V1: &str = "https://api-partner.spotify.com/pathfinder/v1/query";
const SPOTIFY_PATHFINDER_V2: &str = "https://api-partner.spotify.com/pathfinder/v2/query";
const HASH_LIBRARY_V3: &str = "390c78e5b951029bad359785e69b07b536a509c581cbcd0aded5e5067f187455";
const HASH_FETCH_PLAYLIST: &str = "21ea11a6ac75a5f3e01fd365d29c18e0a4a8b7dc09f89bbb5d73910190c6acaf";
const HASH_LIKED_TRACKS: &str = "087278b20b743578a6262c2b0b4bcd20d879c503cc359a2285baf083ef944240";
const HASH_PROFILE_ATTRIBUTES: &str = "08ffb4730af3746e04a8301396f20875dbbce10c75243803091a9274eacc8ac0";
const HASH_SEARCH_TRACKS: &str = "b02683192a98dde7966b5e6655a79eeb62713eab703eda9902c932818dd52751";
const LIKED_COVER: &str = "https://misc.scdn.co/liked-songs/liked-songs-640.png";

async fn get_spotify_client_token(client: &reqwest::Client) -> Option<String> {
    static CLIENT_TOK: std::sync::OnceLock<Mutex<Option<(String, u64)>>> =
        std::sync::OnceLock::new();
    let cache = CLIENT_TOK.get_or_init(|| Mutex::new(None));
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    if let Ok(g) = cache.lock() {
        if let Some((ref tok, exp)) = *g {
            if exp > now_ms + 30_000 {
                return Some(tok.clone());
            }
        }
    }
    let body = json!({
        "client_data": {
            "client_version": SPOTIFY_APP_VER,
            "client_id": SPOTIFY_CLIENT_ID,
            "js_sdk_data": {
                "device_brand": "Apple",
                "device_model": "unknown",
                "os": "macOS",
                "os_version": "10_15_7",
                "device_id": "aura-desktop-webplayer",
                "device_type": "computer"
            }
        }
    });
    let res = client
        .post("https://clienttoken.spotify.com/v1/clienttoken")
        .header("Accept", "application/json")
        .header("Content-Type", "application/json")
        .header("User-Agent", SPOTIFY_WEB_UA)
        .json(&body)
        .send()
        .await
        .ok()?;
    if !res.status().is_success() {
        return None;
    }
    let root: Value = res.json().await.ok()?;
    let tok = root
        .pointer("/granted_token/token")
        .and_then(|v| v.as_str())?
        .to_string();
    let ttl_sec = root
        .pointer("/granted_token/expires_after_seconds")
        .and_then(|v| v.as_u64())
        .unwrap_or(3600);
    if let Ok(mut g) = cache.lock() {
        *g = Some((tok.clone(), now_ms + ttl_sec * 1000));
    }
    Some(tok)
}

async fn fetch_live_spotify_hash(client: &reqwest::Client, operation: &str, fallback: &str) -> String {
    use regex::Regex;
    static HASH_CACHE: std::sync::OnceLock<tokio::sync::Mutex<HashMap<String, String>>> =
        std::sync::OnceLock::new();
    let cache = HASH_CACHE.get_or_init(|| tokio::sync::Mutex::new(HashMap::new()));
    {
        let g = cache.lock().await;
        if let Some(h) = g.get(operation) {
            return h.clone();
        }
    }

    if let Ok(resp) = client
        .get("https://open.spotify.com/")
        .header("User-Agent", SPOTIFY_WEB_UA)
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await
    {
        if let Ok(html) = resp.text().await {
            let bundle_re = Regex::new(
                r"https://open\.spotifycdn\.com/cdn/build/web-player/[A-Za-z0-9._~-]+\.(?:js|mjs)",
            )
            .unwrap();
            let named_re = Regex::new(
                r#"name:\s*["'](\w+)["']\s*,\s*operation:\s*["']query["']\s*,\s*sha256Hash:\s*["']([0-9a-f]{64})["']"#,
            )
            .unwrap();
            let tuple_re = Regex::new(
                r#"["'](\w+)["']\s*,\s*["']query["']\s*,\s*["']([0-9a-f]{64})["']"#,
            )
            .unwrap();

            for m in bundle_re.find_iter(&html).take(8) {
                if let Ok(js_resp) = client
                    .get(m.as_str())
                    .header("User-Agent", SPOTIFY_WEB_UA)
                    .timeout(std::time::Duration::from_secs(10))
                    .send()
                    .await
                {
                    if let Ok(js) = js_resp.text().await {
                        let mut found_all = false;
                        let mut g = cache.lock().await;
                        for cap in named_re.captures_iter(&js) {
                            g.insert(cap[1].to_string(), cap[2].to_string());
                            if &cap[1] == operation {
                                found_all = true;
                            }
                        }
                        for cap in tuple_re.captures_iter(&js) {
                            g.insert(cap[1].to_string(), cap[2].to_string());
                            if &cap[1] == operation {
                                found_all = true;
                            }
                        }
                        if found_all {
                            if let Some(h) = g.get(operation) {
                                return h.clone();
                            }
                        }
                    }
                }
            }
        }
    }
    fallback.to_string()
}

async fn spotify_pathfinder_query(
    client: &reqwest::Client,
    token: &str,
    operation: &str,
    variables: Value,
    fallback_hash: &str,
) -> Option<Value> {
    let client_tok = get_spotify_client_token(client).await;
    let hash = fetch_live_spotify_hash(client, operation, fallback_hash).await;
    let ext = json!({ "persistedQuery": { "version": 1, "sha256Hash": hash } }).to_string();
    let vars = variables.to_string();
    let mut req = client
        .get(SPOTIFY_PATHFINDER_V1)
        .query(&[
            ("operationName", operation),
            ("variables", &vars),
            ("extensions", &ext),
        ])
        .bearer_auth(token)
        .header("User-Agent", SPOTIFY_WEB_UA)
        .header("Accept", "application/json")
        .header("App-platform", "WebPlayer")
        .header("Origin", "https://open.spotify.com")
        .header("Referer", "https://open.spotify.com/");
    if let Some(ref ct) = client_tok {
        req = req.header("Client-Token", ct);
    }
    let res = req.send().await.ok()?;
    let status = res.status().as_u16();
    let text = res.text().await.unwrap_or_default();
    if status / 100 != 2 {
        crate::native_audio::native_log(&format!(
            "spotify pathfinder op={operation} http={status} body={}",
            text.chars().take(160).collect::<String>()
        ));
        return None;
    }
    let val = serde_json::from_str::<Value>(&text).ok()?;
    if val.get("errors").is_some() {
        crate::native_audio::native_log(&format!(
            "spotify pathfinder op={operation} errors={}",
            val.get("errors").map(|e| e.to_string()).unwrap_or_default().chars().take(160).collect::<String>()
        ));
    }
    Some(val)
}

fn pathfinder_first_image(val: Option<&Value>) -> Option<String> {
    if let Some(arr) = val.and_then(|v| v.get("items")).and_then(|v| v.as_array()) {
        for item in arr {
            if let Some(u) = item
                .pointer("/sources/0/url")
                .and_then(|x| x.as_str())
                .filter(|s| !s.is_empty())
            {
                return Some(u.to_string());
            }
        }
    }
    if let Some(arr) = val.and_then(|v| v.get("sources")).and_then(|v| v.as_array()) {
        if let Some(u) = arr
            .first()
            .and_then(|x| x.get("url"))
            .and_then(|x| x.as_str())
            .filter(|s| !s.is_empty())
        {
            return Some(u.to_string());
        }
    }
    None
}

async fn spotify_pathfinder_post(
    client: &reqwest::Client,
    token: &str,
    operation: &str,
    variables: Value,
    fallback_hash: &str,
) -> Option<Value> {
    let client_tok = get_spotify_client_token(client).await;
    let hash = fetch_live_spotify_hash(client, operation, fallback_hash).await;
    let payload = json!({
        "variables": variables,
        "operationName": operation,
        "extensions": { "persistedQuery": { "version": 1, "sha256Hash": hash } }
    });
    let mut req = client
        .post(SPOTIFY_PATHFINDER_V2)
        .bearer_auth(token)
        .header("User-Agent", SPOTIFY_WEB_UA)
        .header("Accept", "application/json")
        .header("Content-Type", "application/json;charset=UTF-8")
        .header("App-platform", "WebPlayer")
        .header("Origin", "https://open.spotify.com")
        .header("Referer", "https://open.spotify.com/")
        .json(&payload);
    if let Some(ref ct) = client_tok {
        req = req.header("Client-Token", ct);
    }
    let res = req.send().await.ok()?;
    if !res.status().is_success() {
        return None;
    }
    res.json::<Value>().await.ok()
}

fn map_pathfinder_track(data: &Value, wrapper_uri: Option<&str>) -> Option<Value> {
    let title = data.get("name").and_then(|v| v.as_str())?.trim();
    if title.is_empty() {
        return None;
    }
    let uri = data
        .get("uri")
        .or_else(|| data.get("_uri"))
        .and_then(|v| v.as_str())
        .or(wrapper_uri)
        .unwrap_or_default();
    let id = uri.rsplit(':').next().unwrap_or(uri);
    if id.is_empty() {
        return None;
    }
    let artists = data
        .pointer("/artists/items")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|a| {
                    a.pointer("/profile/name")
                        .or_else(|| a.get("name"))
                        .and_then(|n| n.as_str())
                })
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default();
    let album_obj = data.get("albumOfTrack").or_else(|| data.get("album"));
    let album = album_obj
        .and_then(|a| a.get("name"))
        .and_then(|v| v.as_str());
    let image = album_obj.and_then(|a| {
        pathfinder_first_image(a.get("coverArt"))
            .or_else(|| pathfinder_first_image(a.get("images")))
    });
    let duration_ms = data
        .pointer("/trackDuration/totalMilliseconds")
        .or_else(|| data.pointer("/duration/totalMilliseconds"))
        .or_else(|| data.get("duration_ms"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    Some(json!({
        "id": id,
        "title": title,
        "artist": artists,
        "album": album,
        "imageUrl": image,
        "durationMs": duration_ms,
        "isrc": Value::Null
    }))
}

pub async fn spotify_playlists(app: &AppHandle, client: &reqwest::Client, offset: u64) -> Result<Value, String> {
    let token = get_spotify_token(app, client, false).await?;
    let mut items = Vec::new();

    if let Some(root) = spotify_pathfinder_query(
        client,
        &token,
        "libraryV3",
        json!({
            "filters": ["Playlists"],
            "order": Value::Null,
            "textFilter": "",
            "features": ["LIKED_SONGS", "YOUR_EPISODES_V2", "PRERELEASES", "EVENTS"],
            "limit": 50,
            "offset": offset,
            "flatten": true,
            "expandedFolders": [],
            "folderUri": Value::Null,
            "includeFoldersWhenFlattening": false
        }),
        HASH_LIBRARY_V3,
    )
    .await
    {
        if let Some(lib) = root.pointer("/data/me/libraryV3") {
            let total_count = lib.get("totalCount").and_then(|v| v.as_u64()).unwrap_or(0);
            let raw_arr = lib.get("items").and_then(|v| v.as_array());
            let raw_len = raw_arr.map(|a| a.len() as u64).unwrap_or(0);
            if offset == 0 {
                items.push(json!({
                    "id": "liked",
                    "name": "Liked Songs",
                    "owner": Value::Null,
                    "imageUrl": LIKED_COVER,
                }));
            }
            if let Some(arr) = raw_arr {
                for entry in arr {
                    let Some(wrapper) = entry.get("item") else {
                        continue;
                    };
                    let Some(data) = wrapper.get("data") else {
                        continue;
                    };
                    let uri = wrapper
                        .get("_uri")
                        .or_else(|| data.get("uri"))
                        .and_then(|v| v.as_str())
                        .unwrap_or_default();
                    let Some(id) = uri.strip_prefix("spotify:playlist:") else {
                        continue;
                    };
                    let name = data.get("name").and_then(|v| v.as_str()).unwrap_or("Playlist");
                    let owner = data.pointer("/ownerV2/data/name").and_then(|v| v.as_str());
                    let image = pathfinder_first_image(data.get("images"));
                    items.push(json!({
                        "id": id,
                        "name": name,
                        "owner": owner,
                        "imageUrl": image,
                    }));
                }
            }
            return Ok(json!({
                "items": items,
                "total": total_count,
                "raw": raw_len
            }));
        }
    }

    // Fallback to api.spotify.com
    let url = format!("https://api.spotify.com/v1/me/playlists?limit=50&offset={offset}");
    let res = client
        .get(&url)
        .bearer_auth(&token)
        .send()
        .await
        .map_err(|e| format!("Spotify playlists failed: {e}"))?;
    let body: Value = res.json().await.map_err(|e| format!("Spotify playlists JSON: {e}"))?;
    let arr = body.get("items").and_then(|v| v.as_array());
    let raw_len = arr.map(|a| a.len() as u64).unwrap_or(0);
    let total_count = body.get("total").and_then(|v| v.as_u64()).unwrap_or(raw_len);
    if offset == 0 {
        items.push(json!({
            "id": "liked",
            "name": "Liked Songs",
            "owner": Value::Null,
            "imageUrl": LIKED_COVER,
        }));
    }
    if let Some(arr) = arr {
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
            items.push(json!({
                "id": id,
                "name": name,
                "owner": owner,
                "imageUrl": image,
            }));
        }
    }

    Ok(json!({
        "items": items,
        "total": total_count,
        "raw": raw_len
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

    // 1. Pathfinder GraphQL primary
    if playlist_id == "liked" {
        if let Some(root) = spotify_pathfinder_query(
            client,
            &token,
            "fetchLibraryTracks",
            json!({ "offset": offset, "limit": 100 }),
            HASH_LIKED_TRACKS,
        )
        .await
        {
            if let Some(tracks_obj) = root.pointer("/data/me/library/tracks") {
                let raw_arr = tracks_obj.get("items").and_then(|v| v.as_array());
                let raw_len = raw_arr.map(|a| a.len() as u64).unwrap_or(0);
                let total = tracks_obj.get("totalCount").and_then(|v| v.as_u64()).unwrap_or(raw_len);
                let mut items = Vec::new();
                if let Some(arr) = raw_arr {
                    for it in arr {
                        let wrapper_uri = it.pointer("/track/_uri").and_then(|v| v.as_str());
                        if let Some(data) = it.pointer("/track/data").or_else(|| it.get("track")) {
                            if let Some(mapped) = map_pathfinder_track(data, wrapper_uri) {
                                items.push(mapped);
                            }
                        }
                    }
                    return Ok(json!({ "items": items, "total": total, "raw": raw_len }));
                }
            }
        }
    } else if let Some(root) = spotify_pathfinder_query(
        client,
        &token,
        "fetchPlaylist",
        json!({
            "uri": format!("spotify:playlist:{playlist_id}"),
            "offset": offset,
            "limit": 100,
            "enableWatchFeedEntrypoint": false
        }),
        HASH_FETCH_PLAYLIST,
    )
    .await
    {
        if let Some(content) = root.pointer("/data/playlistV2/content") {
            let raw_arr = content.get("items").and_then(|v| v.as_array());
            let raw_len = raw_arr.map(|a| a.len() as u64).unwrap_or(0);
            let total = content.get("totalCount").and_then(|v| v.as_u64()).unwrap_or(raw_len);
            let mut items = Vec::new();
            if let Some(arr) = raw_arr {
                for it in arr {
                    if let Some(data) = it.pointer("/itemV2/data").or_else(|| it.get("track")) {
                        if let Some(mapped) = map_pathfinder_track(data, None) {
                            items.push(mapped);
                        }
                    }
                }
                return Ok(json!({ "items": items, "total": total, "raw": raw_len }));
            }
        }
    }

    // 2. Fallback to api.spotify.com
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
    let raw_arr = body.get("items").and_then(|v| v.as_array());
    let raw_len = raw_arr.map(|a| a.len() as u64).unwrap_or(0);
    let total = body.get("total").and_then(|v| v.as_u64()).unwrap_or(raw_len);
    let mut items = Vec::new();
    if let Some(arr) = raw_arr {
        for entry in arr {
            if let Some(track) = entry.get("track").filter(|t| !t.is_null() && t.get("id").and_then(|i| i.as_str()).is_some()) {
                items.push(map_spotify_track(track));
            }
        }
    }
    Ok(json!({ "items": items, "total": total, "raw": raw_len }))
}

pub async fn spotify_playlist_meta(app: &AppHandle, client: &reqwest::Client, playlist_id: &str) -> Result<Value, String> {
    let token = get_spotify_token(app, client, false).await?;
    if playlist_id == "liked" {
        if let Some(root) = spotify_pathfinder_query(
            client,
            &token,
            "fetchLibraryTracks",
            json!({ "offset": 0, "limit": 1 }),
            HASH_LIKED_TRACKS,
        )
        .await
        {
            let total = root
                .pointer("/data/me/library/tracks/totalCount")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            return Ok(json!({ "name": "Liked Songs", "owner": null, "imageUrl": null, "total": total }));
        }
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

    if let Some(root) = spotify_pathfinder_query(
        client,
        &token,
        "fetchPlaylist",
        json!({
            "uri": format!("spotify:playlist:{playlist_id}"),
            "offset": 0,
            "limit": 1,
            "enableWatchFeedEntrypoint": false
        }),
        HASH_FETCH_PLAYLIST,
    )
    .await
    {
        if let Some(pl) = root.pointer("/data/playlistV2") {
            let name = pl.get("name").and_then(|v| v.as_str()).unwrap_or("Playlist");
            let owner = pl.pointer("/ownerV2/data/name").and_then(|v| v.as_str());
            let image = pathfinder_first_image(pl.get("images"));
            let total = pl.pointer("/content/totalCount").and_then(|v| v.as_u64()).unwrap_or(0);
            return Ok(json!({
                "name": name,
                "owner": owner,
                "imageUrl": image,
                "total": total,
            }));
        }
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
    if let Some(root) = spotify_pathfinder_query(
        client,
        &token,
        "searchTracks",
        json!({
            "searchTerm": query,
            "offset": 0,
            "limit": 20,
            "numberOfTopResults": 20,
            "includeAudiobooks": false
        }),
        HASH_SEARCH_TRACKS,
    )
    .await
    {
        if let Some(arr) = root.pointer("/data/searchV2/tracksV2/items").and_then(|v| v.as_array()) {
            let items: Vec<Value> = arr
                .iter()
                .filter_map(|e| e.pointer("/item/data"))
                .filter_map(|d| map_pathfinder_track(d, None))
                .collect();
            return Ok(Value::Array(items));
        }
    }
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
