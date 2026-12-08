use std::fs::{self, File};
use std::io::Write;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Manager};
use zip::write::SimpleFileOptions;
use zip::ZipWriter;

use crate::app_database::AppDatabase;
use crate::native_audio::NativeAudioService;

pub fn export_diagnostic_bundle(app: &AppHandle) -> Result<String, String> {
    let app_dir = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("app_data_dir error: {e}"))?;
    let export_dir = app
        .path()
        .download_dir()
        .or_else(|_| app.path().desktop_dir())
        .unwrap_or_else(|_| app_dir.clone());
    let _ = fs::create_dir_all(&export_dir);

    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let out_path: PathBuf = export_dir.join(format!("aura-diagnostics-{ts}.zip"));
    let file = File::create(&out_path).map_err(|e| format!("Failed creating zip: {e}"))?;
    let mut zip = ZipWriter::new(file);
    let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);

    // 1. native_audio.log
    let log_path = app_dir.join("native_audio.log");
    if let Ok(bytes) = fs::read(&log_path) {
        let _ = zip.start_file("native_audio.log", opts);
        let _ = zip.write_all(&bytes);
    }

    // 2. play_diag JSON from SQLite
    if let Some(db) = app.try_state::<AppDatabase>() {
        let diags = db.recent_play_diag(250);
        if let Ok(json_str) = serde_json::to_string_pretty(&diags) {
            let _ = zip.start_file("play_diag.json", opts);
            let _ = zip.write_all(json_str.as_bytes());
        }
    }

    // 3. Audio devices & DSP snapshot
    if let Some(svc) = app.try_state::<NativeAudioService>() {
        let devices = svc.list_output_devices();
        let eq = svc.get_eq_config();
        let summary = serde_json::json!({
            "outputSampleRate": svc.output_sample_rate(),
            "activeDevice": svc.active_device_name(),
            "devices": devices,
            "eqConfig": eq,
        });
        if let Ok(s) = serde_json::to_string_pretty(&summary) {
            let _ = zip.start_file("audio_system.json", opts);
            let _ = zip.write_all(s.as_bytes());
        }
    }

    zip.finish().map_err(|e| format!("Failed finalizing zip: {e}"))?;
    Ok(out_path.to_string_lossy().to_string())
}
