use crate::auth::{emit_bridge_event, SessionState};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder};
use tokio::sync::mpsc;
use tokio_tungstenite::{connect_async, tungstenite::Message};

const GATEWAY_URL: &str = "wss://gateway.discord.gg/?v=9&encoding=json";
const DISCORD_API: &str = "https://discord.com/api/v9";
const PROJECT_URL: &str = "https://github.com/HyperSpandan/AURA";
const DEFAULT_BUTTON_1: &str = "Listen on YouTube Music";
const DEFAULT_BUTTON_2: &str = "Visit AURA";
const APP_NAME: &str = "AURA";
const LABEL_MAX: usize = 32;
const TEXT_MAX: usize = 128;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscordUser {
    pub id: String,
    pub name: String,
    pub username: String,
    pub avatar_url: Option<String>,
}

#[derive(Debug, Clone)]
enum GatewayCmd {
    Connect(String),
    Presence(Value),
    Clear,
    Disconnect,
}

struct DiscordInner {
    user: Option<DiscordUser>,
    gateway: String,
    problem: Option<String>,
    cmd_tx: Option<mpsc::UnboundedSender<GatewayCmd>>,
}

pub struct DiscordService {
    inner: Arc<Mutex<DiscordInner>>,
}

impl DiscordService {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(DiscordInner {
                user: None,
                gateway: "off".to_string(),
                problem: None,
                cmd_tx: None,
            })),
        }
    }

    fn ensure_worker(&self, app: &AppHandle) -> mpsc::UnboundedSender<GatewayCmd> {
        let mut g = self.inner.lock().unwrap();
        if let Some(tx) = &g.cmd_tx {
            if !tx.is_closed() {
                return tx.clone();
            }
        }
        let (tx, rx) = mpsc::unbounded_channel();
        g.cmd_tx = Some(tx.clone());
        let inner = self.inner.clone();
        let app_handle = app.clone();
        tauri::async_runtime::spawn(run_gateway_worker(app_handle, inner, rx));
        tx
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn os_name() -> &'static str {
    if cfg!(target_os = "windows") {
        "Windows"
    } else if cfg!(target_os = "macos") {
        "Mac OS X"
    } else {
        "Linux"
    }
}

fn super_properties_b64() -> String {
    let props = json!({
        "os": os_name(),
        "browser": "Chrome",
        "device": "",
        "system_locale": "en-US",
        "browser_user_agent": "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
        "browser_version": "131.0.0.0",
        "os_version": "",
        "referrer": "",
        "referring_domain": "",
        "release_channel": "stable",
        "client_build_number": 352675,
        "client_event_source": null
    });
    BASE64.encode(props.to_string().as_bytes())
}

async fn fetch_discord_user(client: &reqwest::Client, token: &str) -> Result<DiscordUser, String> {
    let res = client
        .get(format!("{DISCORD_API}/users/@me"))
        .header("Authorization", token)
        .header("X-Super-Properties", super_properties_b64())
        .send()
        .await
        .map_err(|e| format!("Discord /users/@me failed: {e}"))?;

    if res.status().as_u16() == 401 {
        return Err("Discord refused the token".to_string());
    }
    if !res.status().is_success() {
        return Err(format!("Discord /users/@me HTTP {}", res.status().as_u16()));
    }
    let me: Value = res
        .json()
        .await
        .map_err(|e| format!("Discord /users/@me JSON: {e}"))?;
    let id = me
        .get("id")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let username = me
        .get("username")
        .and_then(|v| v.as_str())
        .unwrap_or("discord")
        .to_string();
    let name = me
        .get("global_name")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(&username)
        .to_string();
    let avatar_url = me
        .get("avatar")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(|hash| format!("https://cdn.discordapp.com/avatars/{id}/{hash}.png"));

    Ok(DiscordUser {
        id,
        name,
        username,
        avatar_url,
    })
}

pub fn current_discord_state(app: &AppHandle) -> Value {
    let session = app.state::<SessionState>();
    let (has_token, enabled) = {
        let g = session.data.lock().unwrap();
        (g.discord_token.is_some(), g.discord_enabled)
    };
    let svc = app.state::<DiscordService>();
    let g = svc.inner.lock().unwrap();
    let user_val = g.user.as_ref().map(|u| {
        json!({
            "name": u.name,
            "username": u.username,
            "avatarUrl": u.avatar_url
        })
    });
    json!({
        "available": true,
        "connected": has_token,
        "enabled": has_token && enabled,
        "user": user_val,
        "gateway": g.gateway,
        "problem": g.problem,
    })
}

fn set_gateway_status(app: &AppHandle, inner: &Arc<Mutex<DiscordInner>>, status: &str, problem: Option<String>) {
    {
        let mut g = inner.lock().unwrap();
        g.gateway = status.to_string();
        if problem.is_some() || status != "error" {
            g.problem = problem;
        }
    }
    let state = current_discord_state(app);
    emit_bridge_event(app, "discord.state", &state);
}

pub async fn discord_state(app: &AppHandle, client: &reqwest::Client) -> Value {
    let token_opt = {
        let session = app.state::<SessionState>();
        let g = session.data.lock().unwrap();
        g.discord_token.clone()
    };
    if let Some(token) = token_opt {
        let need_user = {
            let svc = app.state::<DiscordService>();
            let g = svc.inner.lock().unwrap();
            g.user.is_none()
        };
        if need_user {
            match fetch_discord_user(client, &token).await {
                Ok(user) => {
                    let svc = app.state::<DiscordService>();
                    let mut g = svc.inner.lock().unwrap();
                    g.user = Some(user);
                    g.problem = None;
                }
                Err(err) => {
                    let svc = app.state::<DiscordService>();
                    let mut g = svc.inner.lock().unwrap();
                    g.problem = Some(err);
                }
            }
        }
    }
    current_discord_state(app)
}

pub fn discord_connect(app: AppHandle, client: reqwest::Client) -> Result<(), String> {
    if let Some(win) = app.get_webview_window("discord-signin") {
        let _ = win.set_focus();
        return Ok(());
    }

    let app_handle = app.clone();
    let init_script = r#"
(function() {
  if (window.__auraDiscordHooked) return;
  window.__auraDiscordHooked = true;
  var sent = false;
  setInterval(function() {
    if (sent) return;
    try {
      var raw = window.localStorage && window.localStorage.getItem('token');
      if (!raw) return;
      var token = raw;
      try { token = JSON.parse(raw); } catch (_) {}
      if (typeof token === 'string' && token.length > 20) {
        sent = true;
        window.location.href = 'https://aura.invalid/discord-token?t=' + encodeURIComponent(token);
      }
    } catch (_) {}
  }, 600);
})();
"#;

    let builder = WebviewWindowBuilder::new(
        &app,
        "discord-signin",
        WebviewUrl::External("https://discord.com/login".parse().unwrap()),
    )
    .title("Sign in to Discord — AURA")
    .inner_size(520.0, 720.0)
    .initialization_script(init_script)
    .on_navigation(move |url| {
        if url.host_str() == Some("aura.invalid") {
            let token = url
                .query_pairs()
                .find(|(k, _)| k == "t")
                .map(|(_, v)| v.to_string())
                .unwrap_or_default();
            if !token.is_empty() {
                let app2 = app_handle.clone();
                let client2 = client.clone();
                tauri::async_runtime::spawn(async move {
                    if let Some(win) = app2.get_webview_window("discord-signin") {
                        let _ = win.close();
                    }
                    match fetch_discord_user(&client2, &token).await {
                        Ok(user) => {
                            {
                                let session = app2.state::<SessionState>();
                                let mut g = session.data.lock().unwrap();
                                g.discord_token = Some(token.clone());
                                g.discord_enabled = true;
                            }
                            app2.state::<SessionState>().save();
                            {
                                let svc = app2.state::<DiscordService>();
                                let mut g = svc.inner.lock().unwrap();
                                g.user = Some(user);
                                g.problem = None;
                            }
                            let svc = app2.state::<DiscordService>();
                            let tx = svc.ensure_worker(&app2);
                            let _ = tx.send(GatewayCmd::Connect(token));
                            let state = current_discord_state(&app2);
                            emit_bridge_event(&app2, "discord.state", &state);
                        }
                        Err(e) => {
                            let svc = app2.state::<DiscordService>();
                            let mut g = svc.inner.lock().unwrap();
                            g.problem = Some(e);
                            let state = current_discord_state(&app2);
                            emit_bridge_event(&app2, "discord.state", &state);
                        }
                    }
                });
            }
            return false;
        }
        true
    });

    builder
        .build()
        .map_err(|e| format!("Failed to open Discord sign-in window: {e}"))?;
    Ok(())
}

pub fn discord_disconnect(app: &AppHandle) -> Value {
    {
        let session = app.state::<SessionState>();
        let mut g = session.data.lock().unwrap();
        g.discord_token = None;
        g.discord_enabled = false;
    }
    app.state::<SessionState>().save();

    let svc = app.state::<DiscordService>();
    {
        let mut g = svc.inner.lock().unwrap();
        g.user = None;
        g.gateway = "off".to_string();
        g.problem = None;
        if let Some(tx) = &g.cmd_tx {
            let _ = tx.send(GatewayCmd::Disconnect);
        }
    }
    let state = current_discord_state(app);
    emit_bridge_event(app, "discord.state", &state);
    state
}

pub fn discord_set_enabled(app: &AppHandle, enabled: bool) -> Value {
    let token_opt = {
        let session = app.state::<SessionState>();
        let mut g = session.data.lock().unwrap();
        g.discord_enabled = enabled;
        g.discord_token.clone()
    };
    app.state::<SessionState>().save();

    let svc = app.state::<DiscordService>();
    if !enabled {
        let g = svc.inner.lock().unwrap();
        if let Some(tx) = &g.cmd_tx {
            let _ = tx.send(GatewayCmd::Disconnect);
        }
    } else if let Some(token) = token_opt {
        let tx = svc.ensure_worker(app);
        let _ = tx.send(GatewayCmd::Connect(token));
    }

    let state = current_discord_state(app);
    emit_bridge_event(app, "discord.state", &state);
    state
}

fn fit(text: &str, max: usize) -> String {
    let t = text.trim();
    let count = t.chars().count();
    let mut clipped = if count > max {
        let prefix: String = t.chars().take(max.saturating_sub(1)).collect();
        format!("{}…", prefix.trim_end())
    } else {
        t.to_string()
    };
    while clipped.chars().count() < 2 {
        clipped.push('\u{00a0}');
    }
    clipped
}

fn is_link(text: &str) -> bool {
    let t = text.trim();
    (t.starts_with("http://") || t.starts_with("https://")) && !t.contains(char::is_whitespace)
}

fn button_label(text: &str, fallback: &str) -> String {
    let t = text.trim();
    if t.is_empty() || is_link(t) {
        fit(fallback, LABEL_MAX)
    } else {
        fit(t, LABEL_MAX)
    }
}

fn resolve_vars(text: &str, title: &str, artist: &str, album: &str) -> String {
    text.replace("{song_name}", title)
        .replace("{artist_name}", artist)
        .replace("{album_name}", album)
}

pub fn discord_presence(app: &AppHandle, params: &Value) -> Result<(), String> {
    let (token, enabled) = {
        let session = app.state::<SessionState>();
        let g = session.data.lock().unwrap();
        (g.discord_token.clone(), g.discord_enabled)
    };
    let Some(token) = token else {
        return Ok(());
    };
    if !enabled {
        return Ok(());
    }

    let svc = app.state::<DiscordService>();
    let tx = svc.ensure_worker(app);
    let _ = tx.send(GatewayCmd::Connect(token));

    let track = params.get("track").filter(|t| !t.is_null());
    let Some(track) = track else {
        let _ = tx.send(GatewayCmd::Clear);
        return Ok(());
    };

    let options = params.get("options").cloned().unwrap_or_else(|| json!({}));
    let video_id = track.get("videoId").and_then(|v| v.as_str()).unwrap_or_default();
    let title = track.get("title").and_then(|v| v.as_str()).unwrap_or("Unknown");
    let artist = track.get("artist").and_then(|v| v.as_str()).unwrap_or("Unknown artist");
    let album = track.get("album").and_then(|v| v.as_str()).unwrap_or("");
    let artwork_url = track
        .get("artworkUrl")
        .and_then(|v| v.as_str())
        .filter(|s| s.starts_with("http"));
    let position_ms = track.get("positionMs").and_then(|v| v.as_u64()).unwrap_or(0) as f64;
    let duration_ms = track.get("durationMs").and_then(|v| v.as_u64()).unwrap_or(0) as f64;
    let rate = track
        .get("playbackRate")
        .and_then(|v| v.as_f64())
        .filter(|r| *r > 0.0)
        .unwrap_or(1.0);

    let activity_type = match options.get("activityType").and_then(|v| v.as_str()) {
        Some("playing") => 0,
        Some("watching") => 3,
        Some("competing") => 5,
        _ => 2,
    };
    let status = options
        .get("status")
        .and_then(|v| v.as_str())
        .unwrap_or("online");
    let use_details = options
        .get("useDetails")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let activity_name = options
        .get("activityName")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    let button1_visible = options
        .get("button1Visible")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let button1_text = options
        .get("button1Text")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let button2_visible = options
        .get("button2Visible")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let button2_text = options
        .get("button2Text")
        .and_then(|v| v.as_str())
        .unwrap_or("");

    let watch_url = format!("https://music.youtube.com/watch?v={video_id}");
    let mut btn_labels = Vec::new();
    let mut btn_urls = Vec::new();
    if button1_visible {
        let resolved = resolve_vars(button1_text, title, artist, album);
        btn_labels.push(button_label(&resolved, DEFAULT_BUTTON_1));
        btn_urls.push(watch_url.clone());
    }
    if button2_visible {
        let trimmed = button2_text.trim();
        let resolved = resolve_vars(trimmed, title, artist, album);
        btn_labels.push(button_label(&resolved, DEFAULT_BUTTON_2));
        btn_urls.push(if is_link(trimmed) {
            trimmed.to_string()
        } else {
            PROJECT_URL.to_string()
        });
    }

    let now = now_ms() as f64;
    let start = (now - position_ms / rate).round() as u64;
    let end = (now + (duration_ms - position_ms).max(0.0) / rate).round() as u64;

    let details_text = if (rate - 1.0).abs() > f64::EPSILON {
        format!("{title} [{rate:.2}x]")
    } else {
        title.to_string()
    };

    let mut activity = json!({
        "name": fit(if activity_name.is_empty() { APP_NAME } else { activity_name }, TEXT_MAX),
        "details": fit(&details_text, TEXT_MAX),
        "details_url": watch_url,
        "state": fit(if artist.is_empty() { "Unknown artist" } else { artist }, TEXT_MAX),
        "state_url": null,
        "type": activity_type,
        "status_display_type": if use_details { 2 } else { 1 },
        "timestamps": {
            "start": start,
            "end": end
        },
        "assets": {
            "large_image": artwork_url,
            "small_image": null,
            "large_text": null,
            "small_text": null
        },
        "url": null
    });

    if !btn_labels.is_empty() {
        activity["buttons"] = json!(btn_labels);
        activity["metadata"] = json!({ "button_urls": btn_urls });
    }

    let presence = json!({
        "activities": [activity],
        "afk": true,
        "since": now as u64,
        "status": status
    });

    let _ = tx.send(GatewayCmd::Presence(presence));
    Ok(())
}

async fn run_gateway_worker(
    app: AppHandle,
    inner: Arc<Mutex<DiscordInner>>,
    mut rx: mpsc::UnboundedReceiver<GatewayCmd>,
) {
    let mut active_token: Option<String> = None;
    let mut last_presence: Option<Value> = None;
    let mut backoff_ms: u64 = 1000;

    loop {
        if active_token.is_none() {
            match rx.recv().await {
                Some(GatewayCmd::Connect(t)) => {
                    active_token = Some(t);
                    backoff_ms = 1000;
                }
                Some(GatewayCmd::Presence(p)) => {
                    last_presence = Some(p);
                }
                Some(GatewayCmd::Clear) => {
                    last_presence = Some(json!({ "activities": [], "afk": true, "since": 0, "status": "online" }));
                }
                Some(GatewayCmd::Disconnect) | None => {
                    set_gateway_status(&app, &inner, "off", None);
                    if rx.is_closed() {
                        break;
                    }
                }
            }
            continue;
        }

        let token = active_token.clone().unwrap();
        set_gateway_status(&app, &inner, "connecting", None);

        let conn = connect_async(GATEWAY_URL).await;
        let Ok((ws_stream, _)) = conn else {
            tokio::time::sleep(Duration::from_millis(backoff_ms)).await;
            backoff_ms = (backoff_ms * 2).min(60_000);
            while let Ok(cmd) = rx.try_recv() {
                match cmd {
                    GatewayCmd::Disconnect => {
                        active_token = None;
                        last_presence = None;
                    }
                    GatewayCmd::Presence(p) => last_presence = Some(p),
                    GatewayCmd::Clear => {
                        last_presence = Some(json!({ "activities": [], "afk": true, "since": 0, "status": "online" }));
                    }
                    GatewayCmd::Connect(t) => active_token = Some(t),
                }
            }
            continue;
        };

        backoff_ms = 1000;
        let (mut write, mut read) = ws_stream.split();
        let mut seq: Option<u64> = None;
        let mut heartbeat_ms: u64 = 41_250;
        let mut hb_interval = tokio::time::interval(Duration::from_millis(heartbeat_ms));
        hb_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut ready = false;
        let mut auth_failed = false;

        loop {
            tokio::select! {
                Some(cmd) = rx.recv() => {
                    match cmd {
                        GatewayCmd::Disconnect => {
                            active_token = None;
                            last_presence = None;
                            let _ = write.close().await;
                            set_gateway_status(&app, &inner, "off", None);
                            break;
                        }
                        GatewayCmd::Connect(t) => {
                            if t != token {
                                active_token = Some(t);
                                let _ = write.close().await;
                                break;
                            }
                        }
                        GatewayCmd::Presence(p) => {
                            last_presence = Some(p.clone());
                            if ready {
                                let msg = json!({ "op": 3, "d": p });
                                let _ = write.send(Message::Text(msg.to_string())).await;
                            }
                        }
                        GatewayCmd::Clear => {
                            let clear = json!({ "activities": [], "afk": true, "since": 0, "status": "online" });
                            last_presence = Some(clear.clone());
                            if ready {
                                let msg = json!({ "op": 3, "d": clear });
                                let _ = write.send(Message::Text(msg.to_string())).await;
                            }
                        }
                    }
                }
                _ = hb_interval.tick(), if ready => {
                    let hb = json!({ "op": 1, "d": seq });
                    if write.send(Message::Text(hb.to_string())).await.is_err() {
                        break;
                    }
                }
                msg_res = read.next() => {
                    let Some(msg_res) = msg_res else {
                        break;
                    };
                    match msg_res {
                        Ok(Message::Text(txt)) => {
                            let Ok(payload) = serde_json::from_str::<Value>(&txt) else {
                                continue;
                            };
                            if let Some(s) = payload.get("s").and_then(|v| v.as_u64()) {
                                seq = Some(s);
                            }
                            let op = payload.get("op").and_then(|v| v.as_i64()).unwrap_or(-1);
                            match op {
                                10 => {
                                    if let Some(iv) = payload.get("d").and_then(|d| d.get("heartbeat_interval")).and_then(|v| v.as_u64()) {
                                        heartbeat_ms = iv.max(5_000);
                                        hb_interval = tokio::time::interval(Duration::from_millis(heartbeat_ms));
                                    }
                                    let identify = json!({
                                        "op": 2,
                                        "d": {
                                            "token": token,
                                            "capabilities": 16381,
                                            "properties": {
                                                "os": os_name(),
                                                "browser": "Chrome",
                                                "device": ""
                                            },
                                            "presence": {
                                                "status": "online",
                                                "since": 0,
                                                "activities": [],
                                                "afk": false
                                            },
                                            "compress": false,
                                            "client_state": {
                                                "guild_versions": {},
                                                "highest_last_message_id": "0",
                                                "read_state_version": 0,
                                                "user_guild_settings_version": -1,
                                                "user_settings_version": -1,
                                                "private_channels_version": "0",
                                                "api_code_version": 0
                                            }
                                        }
                                    });
                                    let _ = write.send(Message::Text(identify.to_string())).await;
                                }
                                0 => {
                                    let t = payload.get("t").and_then(|v| v.as_str()).unwrap_or_default();
                                    if t == "READY" || t == "RESUMED" {
                                        ready = true;
                                        set_gateway_status(&app, &inner, "ready", None);
                                        if let Some(p) = &last_presence {
                                            let msg = json!({ "op": 3, "d": p });
                                            let _ = write.send(Message::Text(msg.to_string())).await;
                                        }
                                    }
                                }
                                1 => {
                                    let hb = json!({ "op": 1, "d": seq });
                                    let _ = write.send(Message::Text(hb.to_string())).await;
                                }
                                7 => {
                                    let _ = write.close().await;
                                    break;
                                }
                                9 => {
                                    let _ = write.close().await;
                                    break;
                                }
                                _ => {}
                            }
                        }
                        Ok(Message::Close(frame)) => {
                            if let Some(f) = frame {
                                if u16::from(f.code) == 4004 {
                                    auth_failed = true;
                                }
                            }
                            break;
                        }
                        Err(_) => break,
                        _ => {}
                    }
                }
            }
        }

        if auth_failed {
            active_token = None;
            set_gateway_status(
                &app,
                &inner,
                "error",
                Some("Discord refused the token. Connect the account again.".to_string()),
            );
        } else if active_token.is_some() {
            set_gateway_status(&app, &inner, "connecting", None);
            tokio::time::sleep(Duration::from_millis(backoff_ms)).await;
            backoff_ms = (backoff_ms * 2).min(60_000);
        }
    }
}
