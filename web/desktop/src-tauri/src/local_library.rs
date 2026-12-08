use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use lofty::file::AudioFile;
use lofty::probe::Probe;
use lofty::tag::Accessor;
use sha1::{Digest, Sha1};
use std::path::Path;
use std::time::UNIX_EPOCH;
use walkdir::WalkDir;

use crate::app_database::{AppDatabase, LocalTrackRow};

const AUDIO_EXTS: &[&str] = &["mp3", "flac", "m4a", "mp4", "opus", "ogg", "wav", "aiff", "alac"];

fn is_audio_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|ext| AUDIO_EXTS.contains(&ext.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

fn hash_path_id(path: &str) -> String {
    let mut h = Sha1::new();
    h.update(path.as_bytes());
    let digest = h.finalize();
    format!(
        "local-{}",
        digest.iter().take(10).map(|b| format!("{b:02x}")).collect::<String>()
    )
}

pub fn scan_local_folders(db: &AppDatabase, folders: &[String]) -> Vec<LocalTrackRow> {
    let mut tracks = Vec::new();
    for folder in folders {
        let root = Path::new(folder);
        if !root.exists() {
            continue;
        }
        for entry in WalkDir::new(root).follow_links(false).into_iter().filter_map(|e| e.ok()) {
            let path = entry.path();
            if !path.is_file() || !is_audio_file(path) {
                continue;
            }
            let path_str = path.to_string_lossy().to_string();
            let meta = entry.metadata().ok();
            let size_bytes = meta.as_ref().map(|m| m.len()).unwrap_or(0);
            let modified_unix = meta
                .as_ref()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);

            let fallback_title = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("Unknown Track")
                .to_string();
            let ext_codec = path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("audio")
                .to_uppercase();

            let mut row = LocalTrackRow {
                id: hash_path_id(&path_str),
                path: path_str,
                title: fallback_title,
                artist: "Unknown Artist".to_string(),
                album: "Local Music".to_string(),
                duration_sec: 0.0,
                codec: ext_codec,
                bitrate: 0,
                sample_rate: 0,
                size_bytes,
                modified_unix,
            };

            if let Ok(tagged) = Probe::open(path).and_then(|p| p.read()) {
                let props = tagged.properties();
                row.duration_sec = props.duration().as_secs_f64();
                row.bitrate = props.audio_bitrate().unwrap_or(0);
                row.sample_rate = props.sample_rate().unwrap_or(0);

                if let Some(tag) = lofty::file::TaggedFileExt::primary_tag(&tagged)
                    .or_else(|| lofty::file::TaggedFileExt::first_tag(&tagged))
                {
                    if let Some(t) = tag.title().filter(|s| !s.trim().is_empty()) {
                        row.title = t.to_string();
                    }
                    if let Some(a) = tag.artist().filter(|s| !s.trim().is_empty()) {
                        row.artist = a.to_string();
                    }
                    if let Some(al) = tag.album().filter(|s| !s.trim().is_empty()) {
                        row.album = al.to_string();
                    }
                }
            }

            tracks.push(row);
        }
    }
    db.replace_local_tracks(&tracks);
    tracks
}

pub fn extract_local_artwork_data_url(path: &str) -> Option<String> {
    let tagged = Probe::open(path).ok()?.read().ok()?;
    let tag = lofty::file::TaggedFileExt::primary_tag(&tagged)
        .or_else(|| lofty::file::TaggedFileExt::first_tag(&tagged))?;
    let pic = tag.pictures().first()?;
    let mime = pic
        .mime_type()
        .map(|m| m.as_str())
        .unwrap_or("image/jpeg");
    Some(format!("data:{mime};base64,{}", BASE64.encode(pic.data())))
}
