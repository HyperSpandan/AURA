use serde::{Deserialize, Serialize};
use serde_json::json;
use souvlaki::{
    MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition, PlatformConfig,
    SeekDirection,
};
use std::cell::RefCell;
use std::sync::Mutex;
use std::time::Duration;
use tauri::{AppHandle, Manager};

use crate::auth::emit_bridge_event;
use crate::native_audio::NativeAudioService;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaMetadataPayload {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub artist: String,
    #[serde(default)]
    pub album: String,
    #[serde(default)]
    pub cover_url: Option<String>,
    #[serde(default)]
    pub duration_sec: Option<f64>,
}

thread_local! {
    static CONTROLS: RefCell<Option<MediaControls>> = const { RefCell::new(None) };
}

#[derive(Default)]
struct MediaStateCache {
    meta: Option<MediaMetadataPayload>,
    playing: Option<bool>,
    last_pos_sec: f64,
}

pub struct MediaControlsService {
    app: AppHandle,
    cache: Mutex<MediaStateCache>,
}

impl MediaControlsService {
    pub fn init(app: AppHandle) -> Self {
        let app_init = app.clone();
        let _ = app.run_on_main_thread(move || {
            #[cfg(target_os = "windows")]
            let hwnd = app_init
                .get_webview_window("main")
                .and_then(|win| win.hwnd().ok())
                .map(|h| h.0 as *mut std::ffi::c_void);
            #[cfg(not(target_os = "windows"))]
            let hwnd = None;

            #[cfg(target_os = "windows")]
            if hwnd.is_none() {
                crate::native_audio::native_log("souvlaki skipped: main window HWND unavailable");
                return;
            }

            let config = PlatformConfig {
                dbus_name: "com.aura.desktop",
                display_name: "AURA",
                hwnd,
            };
            match MediaControls::new(config) {
                Ok(mut controls) => {
                    let app_cb = app_init.clone();
                    if let Err(e) = controls.attach(move |event: MediaControlEvent| {
                        handle_os_media_event(&app_cb, event);
                    }) {
                        crate::native_audio::native_log(&format!(
                            "souvlaki attach failed: {e:?}"
                        ));
                    } else {
                        crate::native_audio::native_log("souvlaki MediaControls attached");
                    }
                    CONTROLS.with(|cell| {
                        *cell.borrow_mut() = Some(controls);
                    });
                }
                Err(e) => {
                    crate::native_audio::native_log(&format!(
                        "souvlaki MediaControls::new failed: {e:?}"
                    ));
                }
            }
        });

        Self {
            app,
            cache: Mutex::new(MediaStateCache::default()),
        }
    }

    pub fn update_metadata(&self, meta: MediaMetadataPayload) {
        {
            let mut g = self.cache.lock().unwrap();
            if g.meta.as_ref() == Some(&meta) {
                return;
            }
            g.meta = Some(meta.clone());
        }
        let _ = self.app.run_on_main_thread(move || {
            CONTROLS.with(|cell| {
                let mut guard = cell.borrow_mut();
                let Some(controls) = guard.as_mut() else {
                    return;
                };
                let dur = meta
                    .duration_sec
                    .filter(|d| d.is_finite() && *d > 0.0)
                    .map(Duration::from_secs_f64);
                let _ = controls.set_metadata(MediaMetadata {
                    title: if meta.title.is_empty() {
                        None
                    } else {
                        Some(meta.title.as_str())
                    },
                    artist: if meta.artist.is_empty() {
                        None
                    } else {
                        Some(meta.artist.as_str())
                    },
                    album: if meta.album.is_empty() {
                        None
                    } else {
                        Some(meta.album.as_str())
                    },
                    duration: dur,
                    cover_url: meta.cover_url.as_deref().filter(|s| !s.is_empty()),
                });
            });
        });
    }

    pub fn update_playback(&self, playing: Option<bool>, position_sec: f64, force: bool) {
        let pos = position_sec.max(0.0);
        {
            let mut g = self.cache.lock().unwrap();
            let jumped = (pos - g.last_pos_sec).abs() > 2.0;
            if !force && g.playing == playing && !jumped {
                return;
            }
            g.playing = playing;
            g.last_pos_sec = pos;
        }
        let _ = self.app.run_on_main_thread(move || {
            CONTROLS.with(|cell| {
                let mut guard = cell.borrow_mut();
                let Some(controls) = guard.as_mut() else {
                    return;
                };
                let progress = Some(MediaPosition(Duration::from_secs_f64(pos)));
                let state = match playing {
                    Some(true) => MediaPlayback::Playing { progress },
                    Some(false) => MediaPlayback::Paused { progress },
                    None => MediaPlayback::Stopped,
                };
                let _ = controls.set_playback(state);
            });
        });
    }
}

fn handle_os_media_event(app: &AppHandle, event: MediaControlEvent) {
    match event {
        MediaControlEvent::Play => {
            emit_bridge_event(app, "desktop.action", &json!({ "action": "player.play" }));
        }
        MediaControlEvent::Pause => {
            emit_bridge_event(app, "desktop.action", &json!({ "action": "player.pause" }));
        }
        MediaControlEvent::Toggle => {
            emit_bridge_event(app, "desktop.action", &json!({ "action": "player.toggle" }));
        }
        MediaControlEvent::Next => {
            emit_bridge_event(app, "desktop.action", &json!({ "action": "player.next" }));
        }
        MediaControlEvent::Previous => {
            emit_bridge_event(app, "desktop.action", &json!({ "action": "player.prev" }));
        }
        MediaControlEvent::Stop => {
            emit_bridge_event(app, "desktop.action", &json!({ "action": "player.pause" }));
        }
        MediaControlEvent::SetPosition(MediaPosition(dur)) => {
            let sec = dur.as_secs_f64();
            if let Some(svc) = app.try_state::<NativeAudioService>() {
                svc.seek_active(sec);
            }
            emit_bridge_event(
                app,
                "desktop.action",
                &json!({ "action": "player.seek", "timeSec": sec }),
            );
        }
        MediaControlEvent::SeekBy(dir, dur) => {
            let delta = match dir {
                SeekDirection::Forward => dur.as_secs_f64(),
                SeekDirection::Backward => -dur.as_secs_f64(),
            };
            if let Some(svc) = app.try_state::<NativeAudioService>() {
                let target = (svc.active_position_sec() + delta).max(0.0);
                svc.seek_active(target);
                emit_bridge_event(
                    app,
                    "desktop.action",
                    &json!({ "action": "player.seek", "timeSec": target }),
                );
            }
        }
        MediaControlEvent::Seek(dir) => {
            let delta = match dir {
                SeekDirection::Forward => 10.0,
                SeekDirection::Backward => -10.0,
            };
            if let Some(svc) = app.try_state::<NativeAudioService>() {
                let target = (svc.active_position_sec() + delta).max(0.0);
                svc.seek_active(target);
                emit_bridge_event(
                    app,
                    "desktop.action",
                    &json!({ "action": "player.seek", "timeSec": target }),
                );
            }
        }
        _ => {}
    }
}
