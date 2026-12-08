use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder};

use crate::auth::{fetch_yt_auth_state, SessionState};

const ROTATION_INTERVAL: Duration = Duration::from_secs(10 * 60);

/// Periodically refreshes YouTube Music session cookies via a short-lived hidden WebView
/// so `__Secure-*PSIDTS` tokens stay fresh without user intervention.
pub fn spawn_yt_session_keeper(app: AppHandle) {
    static STARTED: AtomicBool = AtomicBool::new(false);
    if STARTED.swap(true, Ordering::AcqRel) {
        return;
    }

    std::thread::Builder::new()
        .name("aura-yt-session-keeper".to_string())
        .spawn(move || loop {
            std::thread::sleep(ROTATION_INTERVAL);
            let should_refresh = app
                .try_state::<SessionState>()
                .and_then(|s| s.data.lock().ok().map(|d| d.yt_connected && !d.yt_cookies.is_empty()))
                .unwrap_or(false);
            if !should_refresh {
                continue;
            }
            let app_clone = app.clone();
            tauri::async_runtime::spawn(async move {
                let _ = silent_refresh_once(&app_clone).await;
            });
        })
        .ok();
}

pub async fn silent_refresh_once(app: &AppHandle) -> Result<bool, String> {
    if app.get_webview_window("yt-keeper").is_some() {
        return Ok(false);
    }
    let url = WebviewUrl::External(
        "https://music.youtube.com/"
            .parse()
            .map_err(|e| format!("URL parse error: {e}"))?,
    );
    let win = WebviewWindowBuilder::new(app, "yt-keeper", url)
        .visible(false)
        .skip_taskbar(true)
        .focused(false)
        .build()
        .map_err(|e| format!("Failed creating hidden keeper webview: {e}"))?;

    tokio::time::sleep(Duration::from_secs(6)).await;

    let yt_url: url::Url = "https://music.youtube.com/".parse().unwrap();
    let mut updated = false;
    if let Ok(cookies) = win.cookies_for_url(yt_url) {
        if !cookies.is_empty() {
            let session = app.state::<SessionState>();
            {
                let mut g = session.data.lock().unwrap();
                for c in cookies {
                    g.yt_cookies.insert(c.name().to_string(), c.value().to_string());
                }
            }
            session.save();
            updated = true;
        }
    }
    let _ = win.close();
    if updated {
        let client = crate::http_client();
        let _ = fetch_yt_auth_state(app, client).await;
    }
    Ok(updated)
}
