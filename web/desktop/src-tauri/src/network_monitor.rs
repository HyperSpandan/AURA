use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tauri::AppHandle;

use crate::auth::emit_bridge_event;

static IS_ONLINE: AtomicBool = AtomicBool::new(true);

pub fn is_online() -> bool {
    IS_ONLINE.load(Ordering::Acquire)
}

pub fn spawn_network_monitor(app: AppHandle) {
    static STARTED: AtomicBool = AtomicBool::new(false);
    if STARTED.swap(true, Ordering::AcqRel) {
        return;
    }
    tauri::async_runtime::spawn(async move {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(4))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        loop {
            let online = client
                .head("https://music.youtube.com/generate_204")
                .send()
                .await
                .map(|r| r.status().as_u16() < 500)
                .unwrap_or(false);
            let prev = IS_ONLINE.swap(online, Ordering::AcqRel);
            if prev != online {
                emit_bridge_event(&app, "network.status", &json!({ "online": online }));
            }
            tokio::time::sleep(Duration::from_secs(15)).await;
        }
    });
}
