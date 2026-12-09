use crate::auth::emit_bridge_event;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, LogicalPosition, LogicalSize, Manager, PhysicalPosition, PhysicalSize, Position, Size, WindowEvent};
use tauri_plugin_global_shortcut::{Code, GlobalShortcutExt, Shortcut, ShortcutState};
use tauri_plugin_updater::UpdaterExt;

const WINDOW_STATE_VERSION: u32 = 2;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedWindowState {
    #[serde(default)]
    pub version: u32,
    pub width: f64,
    pub height: f64,
    pub x: Option<f64>,
    pub y: Option<f64>,
    pub maximized: bool,
}

impl Default for SavedWindowState {
    fn default() -> Self {
        Self {
            version: WINDOW_STATE_VERSION,
            width: 1280.0,
            height: 820.0,
            x: None,
            y: None,
            maximized: false,
        }
    }
}

pub struct WindowStateStore {
    pub path: PathBuf,
    pub state: Mutex<SavedWindowState>,
}

impl WindowStateStore {
    pub fn load(app: &AppHandle) -> Self {
        let dir = app
            .path()
            .app_data_dir()
            .unwrap_or_else(|_| std::env::temp_dir().join("aura-desktop"));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("window_state.json");
        let state = fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<SavedWindowState>(&s).ok())
            .filter(|s| s.version == WINDOW_STATE_VERSION && s.width >= 900.0 && s.height >= 620.0)
            .unwrap_or_default();
        Self {
            path,
            state: Mutex::new(state),
        }
    }

    pub fn save(&self) {
        if let Ok(guard) = self.state.lock() {
            if let Ok(json_str) = serde_json::to_string_pretty(&*guard) {
                let _ = fs::write(&self.path, json_str);
            }
        }
    }
}

pub fn restore_window_state(app: &AppHandle) {
    let Some(win) = app.get_webview_window("main") else {
        return;
    };
    let store = app.state::<WindowStateStore>();
    let saved = store.state.lock().unwrap().clone();

    if saved.width >= 900.0 && saved.height >= 620.0 {
        let _ = win.set_size(Size::Logical(LogicalSize::new(saved.width, saved.height)));
    }
    if let (Some(x), Some(y)) = (saved.x, saved.y) {
        if x > -2000.0 && y > -2000.0 && x < 10000.0 && y < 10000.0 {
            let _ = win.set_position(Position::Logical(LogicalPosition::new(x, y)));
        }
    }
    if saved.maximized {
        let _ = win.maximize();
    }
    clamp_to_work_area(&win);
}

/// On Windows, frameless (`decorations: false`) windows sized to default `1280x820` or
/// maximized via Win32 can overlap the taskbar. Clamp them to the monitor's work area.
#[cfg(target_os = "windows")]
fn clamp_to_work_area(win: &tauri::WebviewWindow) {
    let Ok(Some(monitor)) = win.current_monitor().or_else(|_| win.primary_monitor()) else {
        return;
    };
    let work = monitor.work_area();
    if work.size.width == 0 || work.size.height == 0 {
        return;
    }
    if win.is_maximized().unwrap_or(false) {
        if let (Ok(pos), Ok(size)) = (win.outer_position(), win.outer_size()) {
            if pos != work.position || size != work.size {
                let _ = win.set_position(Position::Physical(work.position));
                let _ = win.set_size(Size::Physical(work.size));
            }
        }
        return;
    }
    if let (Ok(pos), Ok(size)) = (win.outer_position(), win.outer_size()) {
        let new_w = size.width.min(work.size.width);
        let new_h = size.height.min(work.size.height);
        let max_x = work.position.x + (work.size.width.saturating_sub(new_w)) as i32;
        let max_y = work.position.y + (work.size.height.saturating_sub(new_h)) as i32;
        let new_x = pos.x.clamp(work.position.x, max_x.max(work.position.x));
        let new_y = pos.y.clamp(work.position.y, max_y.max(work.position.y));
        if new_w != size.width || new_h != size.height {
            let _ = win.set_size(Size::Physical(PhysicalSize::new(new_w, new_h)));
        }
        if new_x != pos.x || new_y != pos.y {
            let _ = win.set_position(Position::Physical(PhysicalPosition::new(new_x, new_y)));
        }
    }
}

#[cfg(not(target_os = "windows"))]
fn clamp_to_work_area(_win: &tauri::WebviewWindow) {}

#[cfg(target_os = "windows")]
fn is_alt_f4_pressed() -> bool {
    const VK_MENU: i32 = 0x12;
    const VK_F4: i32 = 0x73;
    unsafe extern "system" {
        fn GetAsyncKeyState(v_key: i32) -> i16;
        fn GetKeyState(n_virt_key: i32) -> i16;
    }
    unsafe {
        let alt = GetAsyncKeyState(VK_MENU) < 0 || GetKeyState(VK_MENU) < 0;
        let f4 = GetAsyncKeyState(VK_F4) < 0 || GetKeyState(VK_F4) < 0;
        alt && f4
    }
}

#[cfg(not(target_os = "windows"))]
fn is_alt_f4_pressed() -> bool {
    false
}

/// Applies OS-native window vibrancy (macOS NSVisualEffectView, Windows Mica) so
/// translucent surfaces are composited by WindowServer/DWM with minimal WebView GPU cost.
pub fn apply_window_vibrancy(app: &AppHandle) {
    let Some(win) = app.get_webview_window("main") else {
        return;
    };
    #[cfg(target_os = "macos")]
    {
        use window_vibrancy::{apply_vibrancy, NSVisualEffectMaterial, NSVisualEffectState};
        let _ = apply_vibrancy(
            &win,
            NSVisualEffectMaterial::UnderWindowBackground,
            Some(NSVisualEffectState::FollowsWindowActiveState),
            Some(12.0),
        );
    }
    #[cfg(target_os = "windows")]
    {
        if window_vibrancy::apply_mica(&win, None).is_err() {
            let _ = window_vibrancy::apply_acrylic(&win, None);
        }
    }
}

/// Trims the Windows process working set (`SetProcessWorkingSetSize(-1, -1)`).
#[cfg(target_os = "windows")]
pub fn trim_working_set() {
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut std::ffi::c_void;
        fn SetProcessWorkingSetSize(
            h_process: *mut std::ffi::c_void,
            dw_minimum_working_set_size: usize,
            dw_maximum_working_set_size: usize,
        ) -> i32;
    }
    unsafe {
        let proc = GetCurrentProcess();
        let _ = SetProcessWorkingSetSize(proc, usize::MAX, usize::MAX);
    }
}

#[cfg(not(target_os = "windows"))]
pub fn trim_working_set() {}

/// Periodically trims idle working-set memory every 45s on Windows.
pub fn spawn_memory_trimmer() {
    #[cfg(target_os = "windows")]
    tauri::async_runtime::spawn(async {
        let mut interval = tokio::time::interval(std::time::Duration::from_secs(45));
        loop {
            interval.tick().await;
            trim_working_set();
        }
    });
}

pub fn handle_window_event(app: &AppHandle, label: &str, event: &WindowEvent) {
    if label != "main" {
        return;
    }
    let scale = app
        .get_webview_window("main")
        .and_then(|w| w.scale_factor().ok())
        .filter(|s| *s > 0.0)
        .unwrap_or(1.0);
    match event {
        WindowEvent::Resized(size) => {
            let lw = (size.width as f64) / scale;
            let lh = (size.height as f64) / scale;
            if lw >= 900.0 && lh >= 620.0 {
                let store = app.state::<WindowStateStore>();
                {
                    let mut g = store.state.lock().unwrap();
                    g.version = WINDOW_STATE_VERSION;
                    g.width = lw;
                    g.height = lh;
                    if let Some(win) = app.get_webview_window("main") {
                        g.maximized = win.is_maximized().unwrap_or(false);
                    }
                }
                store.save();
            }
            if let Some(win) = app.get_webview_window("main") {
                clamp_to_work_area(&win);
            }
        }
        WindowEvent::Moved(pos) => {
            let lx = (pos.x as f64) / scale;
            let ly = (pos.y as f64) / scale;
            let store = app.state::<WindowStateStore>();
            {
                let mut g = store.state.lock().unwrap();
                g.version = WINDOW_STATE_VERSION;
                g.x = Some(lx);
                g.y = Some(ly);
            }
            store.save();
        }
        WindowEvent::CloseRequested { api, .. } => {
            if is_alt_f4_pressed() {
                app.exit(0);
            } else {
                api.prevent_close();
                if let Some(win) = app.get_webview_window("main") {
                    let _ = win.hide();
                    trim_working_set();
                }
            }
        }
        _ => {}
    }
}

pub fn show_main_window(app: &AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.show();
        let _ = win.unminimize();
        let _ = win.set_focus();
    }
}

fn emit_desktop_action(app: &AppHandle, action: &str) {
    emit_bridge_event(app, "desktop.action", &json!({ "action": action }));
}

fn check_for_updates(app: &AppHandle) {
    let app_handle = app.clone();
    tauri::async_runtime::spawn(async move {
        match check_updates_inner(&app_handle, true).await {
            Ok(val) => {
                let status = val.get("status").and_then(|v| v.as_str()).unwrap_or("");
                let msg = match status {
                    "installed" => return,
                    "available" => {
                        let ver = val.get("latestVersion").and_then(|v| v.as_str()).unwrap_or("");
                        format!("AURA {ver} is available on GitHub Releases.")
                    }
                    "up_to_date" => format!("You have the latest version ({}).", env!("CARGO_PKG_VERSION")),
                    "no_releases" => "No desktop releases are published yet.".to_string(),
                    _ => "AURA is up to date.".to_string(),
                };
                emit_bridge_event(
                    &app_handle,
                    "desktop.action",
                    &json!({ "action": "notice", "message": msg }),
                );
            }
            Err(e) => emit_bridge_event(
                &app_handle,
                "desktop.action",
                &json!({ "action": "notice", "message": format!("Update check failed: {e}") }),
            ),
        }
    });
}

fn parse_semver(v: &str) -> Option<(u64, u64, u64)> {
    let clean = v.trim().trim_start_matches('v').split('-').next()?;
    let mut parts = clean.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    Some((major, minor, patch))
}

async fn check_updates_inner(app_handle: &AppHandle, auto_install: bool) -> Result<Value, String> {
    let current = env!("CARGO_PKG_VERSION");
    if let Ok(updater) = app_handle.updater() {
        if let Ok(Some(update)) = updater.check().await {
            let ver = update.version.clone();
            if auto_install {
                emit_bridge_event(
                    app_handle,
                    "desktop.action",
                    &json!({ "action": "notice", "message": format!("Downloading AURA v{ver}…") }),
                );
                update
                    .download_and_install(|_, _| {}, || {})
                    .await
                    .map_err(|e| format!("Install failed: {e}"))?;
                app_handle.restart();
            }
            return Ok(json!({
                "status": "available",
                "currentVersion": current,
                "latestVersion": ver,
                "canAutoInstall": true,
                "releaseUrl": "https://github.com/HyperSpandan/AURA/releases/latest"
            }));
        }
    }

    // Fallback: check GitHub Releases directly so manual update checks always work.
    let res = crate::http_client()
        .get("https://api.github.com/repos/HyperSpandan/AURA/releases/latest")
        .header("User-Agent", "AURA-Desktop")
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| format!("Network error: {e}"))?;

    if res.status().as_u16() == 404 {
        return Ok(json!({
            "status": "no_releases",
            "currentVersion": current,
            "latestVersion": null,
            "canAutoInstall": false,
            "releaseUrl": "https://github.com/HyperSpandan/AURA/releases"
        }));
    }
    if !res.status().is_success() {
        return Err(format!("GitHub returned HTTP {}", res.status().as_u16()));
    }

    let body: Value = res.json().await.map_err(|e| format!("Invalid GitHub JSON: {e}"))?;
    let tag = body
        .get("tag_name")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let html_url = body
        .get("html_url")
        .and_then(|v| v.as_str())
        .unwrap_or("https://github.com/HyperSpandan/AURA/releases/latest");

    let is_newer = match (parse_semver(tag), parse_semver(current)) {
        (Some(latest), Some(cur)) => latest > cur,
        _ => false,
    };

    Ok(json!({
        "status": if is_newer { "available" } else { "up_to_date" },
        "currentVersion": current,
        "latestVersion": tag,
        "canAutoInstall": false,
        "releaseUrl": html_url
    }))
}

#[tauri::command]
pub async fn desktop_check_updates(app: AppHandle, install: Option<bool>) -> Result<Value, String> {
    check_updates_inner(&app, install.unwrap_or(false)).await
}

#[tauri::command]
pub fn desktop_window_control(app: AppHandle, action: String) {
    let Some(win) = app.get_webview_window("main") else {
        return;
    };
    match action.as_str() {
        "minimize" => {
            let _ = win.minimize();
        }
        "toggleMaximize" => {
            if win.is_maximized().unwrap_or(false) {
                let _ = win.unmaximize();
            } else {
                let _ = win.maximize();
                clamp_to_work_area(&win);
            }
        }
        "close" => {
            let _ = win.hide();
        }
        _ => {}
    }
}

pub fn setup_menu_and_tray(app: &AppHandle) -> Result<(), String> {
    // 1. Application Menu (cross-platform macOS + Windows)
    let update_item = MenuItem::with_id(app, "app.check_updates", "Check for Updates…", true, None::<&str>)
        .map_err(|e| e.to_string())?;
    let settings_item = MenuItem::with_id(app, "nav.settings", "Settings…", true, Some("CmdOrCtrl+,"))
        .map_err(|e| e.to_string())?;
    let quit_item = MenuItem::with_id(app, "app.quit", "Quit AURA", true, Some("CmdOrCtrl+Q"))
        .map_err(|e| e.to_string())?;

    let app_submenu = Submenu::with_items(
        app,
        "AURA",
        true,
        &[
            &PredefinedMenuItem::about(app, Some("About AURA"), None).map_err(|e| e.to_string())?,
            &update_item,
            &PredefinedMenuItem::separator(app).map_err(|e| e.to_string())?,
            &settings_item,
            &PredefinedMenuItem::separator(app).map_err(|e| e.to_string())?,
            &quit_item,
        ],
    )
    .map_err(|e| e.to_string())?;

    let edit_submenu = Submenu::with_items(
        app,
        "Edit",
        true,
        &[
            &PredefinedMenuItem::undo(app, None).map_err(|e| e.to_string())?,
            &PredefinedMenuItem::redo(app, None).map_err(|e| e.to_string())?,
            &PredefinedMenuItem::separator(app).map_err(|e| e.to_string())?,
            &PredefinedMenuItem::cut(app, None).map_err(|e| e.to_string())?,
            &PredefinedMenuItem::copy(app, None).map_err(|e| e.to_string())?,
            &PredefinedMenuItem::paste(app, None).map_err(|e| e.to_string())?,
            &PredefinedMenuItem::select_all(app, None).map_err(|e| e.to_string())?,
        ],
    )
    .map_err(|e| e.to_string())?;

    let play_pause = MenuItem::with_id(app, "player.toggle", "Play / Pause", true, None::<&str>)
        .map_err(|e| e.to_string())?;
    let next_track = MenuItem::with_id(app, "player.next", "Next Track", true, Some("CmdOrCtrl+Right"))
        .map_err(|e| e.to_string())?;
    let prev_track = MenuItem::with_id(app, "player.prev", "Previous Track", true, Some("CmdOrCtrl+Left"))
        .map_err(|e| e.to_string())?;

    let playback_submenu = Submenu::with_items(
        app,
        "Playback",
        true,
        &[&play_pause, &next_track, &prev_track],
    )
    .map_err(|e| e.to_string())?;

    let window_submenu = Submenu::with_items(
        app,
        "Window",
        true,
        &[
            &PredefinedMenuItem::minimize(app, None).map_err(|e| e.to_string())?,
            &PredefinedMenuItem::maximize(app, None).map_err(|e| e.to_string())?,
            &PredefinedMenuItem::close_window(app, None).map_err(|e| e.to_string())?,
        ],
    )
    .map_err(|e| e.to_string())?;

    let app_menu = Menu::with_items(app, &[&app_submenu, &edit_submenu, &playback_submenu, &window_submenu])
        .map_err(|e| e.to_string())?;
    #[cfg(target_os = "macos")]
    {
        let _ = app.set_menu(app_menu);
    }
    #[cfg(not(target_os = "macos"))]
    let _ = app_menu;

    app.on_menu_event(|app_handle, event| {
        match event.id().as_ref() {
            "app.quit" | "tray.quit" => app_handle.exit(0),
            "app.check_updates" => check_for_updates(app_handle),
            "tray.show" => show_main_window(app_handle),
            "nav.settings" | "tray.settings" => {
                show_main_window(app_handle);
                emit_desktop_action(app_handle, "nav.settings");
            }
            "player.toggle" | "tray.toggle" => emit_desktop_action(app_handle, "player.toggle"),
            "player.next" | "tray.next" => emit_desktop_action(app_handle, "player.next"),
            "player.prev" | "tray.prev" => emit_desktop_action(app_handle, "player.prev"),
            _ => {}
        }
    });

    // 2. System Tray / Menu Bar Icon
    let tray_show = MenuItem::with_id(app, "tray.show", "Open AURA", true, None::<&str>)
        .map_err(|e| e.to_string())?;
    let tray_toggle = MenuItem::with_id(app, "tray.toggle", "Play / Pause", true, None::<&str>)
        .map_err(|e| e.to_string())?;
    let tray_next = MenuItem::with_id(app, "tray.next", "Next Track", true, None::<&str>)
        .map_err(|e| e.to_string())?;
    let tray_prev = MenuItem::with_id(app, "tray.prev", "Previous Track", true, None::<&str>)
        .map_err(|e| e.to_string())?;
    let tray_settings = MenuItem::with_id(app, "tray.settings", "Settings…", true, None::<&str>)
        .map_err(|e| e.to_string())?;
    let tray_quit = MenuItem::with_id(app, "tray.quit", "Quit AURA", true, None::<&str>)
        .map_err(|e| e.to_string())?;

    let tray_menu = Menu::with_items(
        app,
        &[
            &tray_show,
            &PredefinedMenuItem::separator(app).map_err(|e| e.to_string())?,
            &tray_toggle,
            &tray_next,
            &tray_prev,
            &PredefinedMenuItem::separator(app).map_err(|e| e.to_string())?,
            &tray_settings,
            &PredefinedMenuItem::separator(app).map_err(|e| e.to_string())?,
            &tray_quit,
        ],
    )
    .map_err(|e| e.to_string())?;

    let mut tray_builder = TrayIconBuilder::with_id("aura-tray")
        .menu(&tray_menu)
        .tooltip("AURA")
        .show_menu_on_left_click(cfg!(target_os = "macos"))
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                if !cfg!(target_os = "macos") {
                    show_main_window(tray.app_handle());
                }
            }
        });

    #[cfg(target_os = "macos")]
    {
        tray_builder = tray_builder.icon_templated(tauri::include_image!("icons/tray-icon.png"));
    }
    #[cfg(not(target_os = "macos"))]
    {
        if let Some(icon) = app.default_window_icon().cloned() {
            tray_builder = tray_builder.icon(icon);
        }
    }

    let _ = tray_builder.build(app);
    Ok(())
}

pub fn setup_global_media_shortcuts(app: &AppHandle) {
    // On macOS, MPRemoteCommandCenter (via souvlaki in media_controls.rs) handles F7/F8/F9
    // media keys natively; registering global shortcuts for them on macOS double-fires Toggle.
    #[cfg(not(target_os = "macos"))]
    {
        let play_pause = Shortcut::new(None, Code::MediaPlayPause);
        let next = Shortcut::new(None, Code::MediaTrackNext);
        let prev = Shortcut::new(None, Code::MediaTrackPrevious);

        let gs = app.global_shortcut();
        let _ = gs.on_shortcut(play_pause, |app_handle, _shortcut, event| {
            if event.state() == ShortcutState::Pressed {
                emit_desktop_action(app_handle, "player.toggle");
            }
        });
        let _ = gs.on_shortcut(next, |app_handle, _shortcut, event| {
            if event.state() == ShortcutState::Pressed {
                emit_desktop_action(app_handle, "player.next");
            }
        });
        let _ = gs.on_shortcut(prev, |app_handle, _shortcut, event| {
            if event.state() == ShortcutState::Pressed {
                emit_desktop_action(app_handle, "player.prev");
            }
        });
    }
    #[cfg(target_os = "macos")]
    let _ = app;
}
