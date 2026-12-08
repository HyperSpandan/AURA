use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;
use std::path::PathBuf;
use tauri::{AppHandle, Manager};

fn safe_id(video_id: &str) -> String {
    video_id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect()
}

fn offline_dir(app: &AppHandle) -> Result<PathBuf, String> {
    let base = app
        .path()
        .app_data_dir()
        .map_err(|e| format!("Could not resolve app data dir: {e}"))?;
    let dir = base.join("offline");
    fs::create_dir_all(&dir).map_err(|e| format!("Could not create offline dir: {e}"))?;
    Ok(dir)
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OfflineMeta {
    pub video_id: String,
    pub track: Value,
    pub mime_type: String,
    pub format: String,
    pub source: String,
    pub size_bytes: u64,
    pub downloaded_at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artwork_data_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lyrics: Option<Value>,
    pub audio_file: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OfflineTrackPayload {
    pub meta: OfflineMeta,
    pub audio_base64: String,
}

#[tauri::command]
pub fn offline_save(
    app: AppHandle,
    mut meta: OfflineMeta,
    audio_base64: String,
    ext: String,
) -> Result<OfflineMeta, String> {
    let dir = offline_dir(&app)?;
    let id = safe_id(&meta.video_id);
    let safe_ext = ext
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>();
    let safe_ext = if safe_ext.is_empty() { "m4a".to_string() } else { safe_ext };
    let audio_file = format!("{id}.{safe_ext}");
    let audio_path = dir.join(&audio_file);
    let meta_path = dir.join(format!("{id}.meta.json"));

    let bytes = BASE64
        .decode(audio_base64.as_bytes())
        .map_err(|e| format!("Invalid audio base64: {e}"))?;
    meta.size_bytes = bytes.len() as u64;
    meta.audio_file = audio_file;

    fs::write(&audio_path, &bytes).map_err(|e| format!("Failed to write audio file: {e}"))?;
    embed_lofty_tags(&audio_path, &meta);
    if let Ok(m) = fs::metadata(&audio_path) {
        meta.size_bytes = m.len();
    }
    let meta_json = serde_json::to_string(&meta).map_err(|e| format!("Failed to serialize metadata: {e}"))?;
    fs::write(&meta_path, meta_json).map_err(|e| format!("Failed to write metadata file: {e}"))?;

    Ok(meta)
}

#[tauri::command]
pub fn offline_list(app: AppHandle) -> Result<Vec<OfflineMeta>, String> {
    let dir = offline_dir(&app)?;
    let mut list = Vec::new();
    let entries = fs::read_dir(&dir).map_err(|e| format!("Failed to read offline dir: {e}"))?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.ends_with(".meta.json")) {
            if let Ok(raw) = fs::read_to_string(&path) {
                if let Ok(meta) = serde_json::from_str::<OfflineMeta>(&raw) {
                    if dir.join(&meta.audio_file).exists() {
                        list.push(meta);
                    }
                }
            }
        }
    }
    list.sort_by(|a, b| b.downloaded_at.cmp(&a.downloaded_at));
    Ok(list)
}

#[tauri::command]
pub fn offline_has(app: AppHandle, video_id: String) -> Result<bool, String> {
    let dir = offline_dir(&app)?;
    let id = safe_id(&video_id);
    let meta_path = dir.join(format!("{id}.meta.json"));
    if !meta_path.exists() {
        return Ok(false);
    }
    if let Ok(raw) = fs::read_to_string(&meta_path) {
        if let Ok(meta) = serde_json::from_str::<OfflineMeta>(&raw) {
            return Ok(dir.join(&meta.audio_file).exists());
        }
    }
    Ok(false)
}

#[tauri::command]
pub fn offline_get(app: AppHandle, video_id: String) -> Result<Option<OfflineTrackPayload>, String> {
    let dir = offline_dir(&app)?;
    let id = safe_id(&video_id);
    let meta_path = dir.join(format!("{id}.meta.json"));
    if !meta_path.exists() {
        return Ok(None);
    }
    let raw = fs::read_to_string(&meta_path).map_err(|e| format!("Failed to read metadata: {e}"))?;
    let meta: OfflineMeta = serde_json::from_str(&raw).map_err(|e| format!("Invalid metadata: {e}"))?;
    let audio_path = dir.join(&meta.audio_file);
    if !audio_path.exists() {
        return Ok(None);
    }
    let bytes = fs::read(&audio_path).map_err(|e| format!("Failed to read audio file: {e}"))?;
    Ok(Some(OfflineTrackPayload {
        meta,
        audio_base64: BASE64.encode(&bytes),
    }))
}

#[tauri::command]
pub fn offline_get_meta(app: AppHandle, video_id: String) -> Result<Option<OfflineMeta>, String> {
    let dir = offline_dir(&app)?;
    let id = safe_id(&video_id);
    let meta_path = dir.join(format!("{id}.meta.json"));
    if !meta_path.exists() {
        return Ok(None);
    }
    let raw = fs::read_to_string(&meta_path).map_err(|e| format!("Failed to read metadata: {e}"))?;
    let meta: OfflineMeta = serde_json::from_str(&raw).map_err(|e| format!("Invalid metadata: {e}"))?;
    if !dir.join(&meta.audio_file).exists() {
        return Ok(None);
    }
    Ok(Some(meta))
}

#[tauri::command]
pub fn offline_get_bytes(app: AppHandle, video_id: String) -> Result<tauri::ipc::Response, String> {
    let dir = offline_dir(&app)?;
    let id = safe_id(&video_id);
    let meta_path = dir.join(format!("{id}.meta.json"));
    let raw = fs::read_to_string(&meta_path).map_err(|e| format!("Failed to read metadata: {e}"))?;
    let meta: OfflineMeta = serde_json::from_str(&raw).map_err(|e| format!("Invalid metadata: {e}"))?;
    let audio_path = dir.join(&meta.audio_file);
    let bytes = fs::read(&audio_path).map_err(|e| format!("Failed to read audio file: {e}"))?;
    Ok(tauri::ipc::Response::new(bytes))
}

#[tauri::command]
pub fn offline_delete(app: AppHandle, video_id: String) -> Result<(), String> {
    let dir = offline_dir(&app)?;
    let id = safe_id(&video_id);
    let meta_path = dir.join(format!("{id}.meta.json"));
    if let Ok(raw) = fs::read_to_string(&meta_path) {
        if let Ok(meta) = serde_json::from_str::<OfflineMeta>(&raw) {
            let _ = fs::remove_file(dir.join(&meta.audio_file));
        }
    }
    let _ = fs::remove_file(&meta_path);
    Ok(())
}

#[tauri::command]
pub fn offline_clear(app: AppHandle) -> Result<(), String> {
    let dir = offline_dir(&app)?;
    let entries = fs::read_dir(&dir).map_err(|e| format!("Failed to read offline dir: {e}"))?;
    for entry in entries.flatten() {
        let _ = fs::remove_file(entry.path());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meta_deserializes_from_js_payload() {
        let json = r#"{
            "videoId": "abc123",
            "track": { "videoId": "abc123", "title": "Song", "artists": [] },
            "mimeType": "audio/mp4",
            "format": "AAC 128kbps",
            "source": "YouTube",
            "sizeBytes": 0,
            "downloadedAt": 1796130730000,
            "lyrics": null,
            "audioFile": ""
        }"#;
        let meta: OfflineMeta = serde_json::from_str(json).expect("should deserialize OfflineMeta");
        assert_eq!(meta.video_id, "abc123");
        assert_eq!(meta.mime_type, "audio/mp4");
        assert!(meta.artwork_data_url.is_none());
        assert_eq!(parse_content_range_total("bytes 0-524287/3342889"), Some(3342889));
    }
}

fn parse_content_range_total(header: &str) -> Option<u64> {
    let (_, total_part) = header.rsplit_once('/')?;
    total_part.trim().parse::<u64>().ok()
}

async fn download_chunked_range(client: &reqwest::Client, url: &str) -> Result<Vec<u8>, String> {
    const CHUNK_SIZE: u64 = 512 * 1024;
    let mut start: u64 = 0;
    let mut total: Option<u64> = None;
    let mut out: Vec<u8> = Vec::new();

    loop {
        let end = start + CHUNK_SIZE - 1;
        let mut req = client
            .get(url)
            .timeout(std::time::Duration::from_secs(20))
            .header("Range", format!("bytes={start}-{end}"));
        if url.contains("c=VISIONOS") {
            req = req.header(
                "User-Agent",
                "Mozilla/5.0 (Macintosh; Intel Mac OS X 15_7_3) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15",
            );
        } else {
            req = req
                .header("User-Agent", "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36")
                .header("Origin", "https://www.youtube.com")
                .header("Referer", "https://www.youtube.com/");
        }
        let resp = req
            .send()
            .await
            .map_err(|e| format!("Chunked download request failed: {e}"))?;
        let status = resp.status();
        if status.as_u16() == 416 && !out.is_empty() {
            break;
        }
        if !status.is_success() {
            return Err(format!("Download failed with HTTP {status}"));
        }
        if total.is_none() {
            total = resp
                .headers()
                .get("content-range")
                .and_then(|v| v.to_str().ok())
                .and_then(parse_content_range_total);
        }
        let chunk = resp
            .bytes()
            .await
            .map_err(|e| format!("Failed reading chunk body: {e}"))?;
        if chunk.is_empty() {
            break;
        }
        out.extend_from_slice(&chunk);
        start += chunk.len() as u64;
        if status.as_u16() == 200 {
            break;
        }
        if let Some(t) = total {
            if start >= t {
                break;
            }
        } else if (chunk.len() as u64) < CHUNK_SIZE {
            break;
        }
    }

    if out.is_empty() {
        return Err("Downloaded audio was empty".to_string());
    }
    Ok(out)
}

#[tauri::command]
pub async fn offline_download_url(
    app: AppHandle,
    url: String,
    mut meta: OfflineMeta,
    ext: String,
) -> Result<OfflineMeta, String> {
    let dir = offline_dir(&app)?;
    let id = safe_id(&meta.video_id);
    let safe_ext = ext
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>();
    let safe_ext = if safe_ext.is_empty() { "m4a".to_string() } else { safe_ext };
    let audio_file = format!("{id}.{safe_ext}");
    let audio_path = dir.join(&audio_file);
    let meta_path = dir.join(format!("{id}.meta.json"));

    let client = crate::http_client();
    let bytes = if url.contains("googlevideo.com/") {
        download_chunked_range(client, &url).await?
    } else {
        let mut req = client.get(&url).timeout(std::time::Duration::from_secs(45));
        if url.contains("c=VISIONOS") {
            req = req.header(
                "User-Agent",
                "Mozilla/5.0 (Macintosh; Intel Mac OS X 15_7_3) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15",
            );
        } else {
            req = req.header("User-Agent", "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36");
        }
        let response = req
            .send()
            .await
            .map_err(|e| format!("Download request failed: {e}"))?;
        if !response.status().is_success() {
            return Err(format!("Download failed with HTTP {}", response.status()));
        }
        let body = response
            .bytes()
            .await
            .map_err(|e| format!("Failed reading download body: {e}"))?;
        if body.is_empty() {
            return Err("Downloaded audio was empty".to_string());
        }
        body.to_vec()
    };

    meta.size_bytes = bytes.len() as u64;
    meta.audio_file = audio_file;

    fs::write(&audio_path, &bytes).map_err(|e| format!("Failed to write audio file: {e}"))?;
    embed_lofty_tags(&audio_path, &meta);
    if let Ok(m) = fs::metadata(&audio_path) {
        meta.size_bytes = m.len();
    }
    let meta_json = serde_json::to_string(&meta).map_err(|e| format!("Failed to serialize metadata: {e}"))?;
    fs::write(&meta_path, meta_json).map_err(|e| format!("Failed to write metadata file: {e}"))?;

    Ok(meta)
}

fn embed_lofty_tags(audio_path: &std::path::Path, meta: &OfflineMeta) {
    use lofty::config::WriteOptions;
    use lofty::file::AudioFile;
    use lofty::picture::{MimeType, Picture, PictureType};
    use lofty::prelude::{Accessor, TaggedFileExt};
    use lofty::probe::Probe;
    use lofty::tag::Tag;

    let Ok(mut tagged) = Probe::open(audio_path).and_then(|p| p.read()) else {
        return;
    };
    let tag_type = tagged.primary_tag_type();
    if tagged.tag(tag_type).is_none() {
        tagged.insert_tag(Tag::new(tag_type));
    }
    let Some(tag) = tagged.tag_mut(tag_type) else {
        return;
    };

    if let Some(title) = meta.track.get("title").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
        tag.set_title(title.to_string());
    }
    if let Some(artists) = meta.track.get("artists").and_then(|v| v.as_array()) {
        let names: Vec<&str> = artists
            .iter()
            .filter_map(|a| a.get("name").and_then(|n| n.as_str()))
            .collect();
        if !names.is_empty() {
            tag.set_artist(names.join(", "));
        }
    } else if let Some(artist) = meta.track.get("artist").and_then(|v| v.as_str()) {
        tag.set_artist(artist.to_string());
    }
    if let Some(album) = meta
        .track
        .get("album")
        .and_then(|v| v.get("title").or(Some(v)))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
    {
        tag.set_album(album.to_string());
    }

    if let Some(ref data_url) = meta.artwork_data_url {
        if let Some((header, b64)) = data_url.split_once(',') {
            if let Ok(img_bytes) = BASE64.decode(b64.as_bytes()) {
                let mime = if header.contains("png") {
                    MimeType::Png
                } else {
                    MimeType::Jpeg
                };
                let pic = Picture::new_unchecked(
                    PictureType::CoverFront,
                    Some(mime),
                    None,
                    img_bytes,
                );
                tag.set_picture(0, pic);
            }
        }
    }

    let _ = tagged.save_to_path(audio_path, WriteOptions::default());
}
