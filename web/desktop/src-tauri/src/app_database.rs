use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::dsp::EqConfig;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CachedStreamRecord {
    pub video_id: String,
    pub url: String,
    pub mime: String,
    pub itag: u32,
    pub codec: String,
    pub bitrate: u64,
    pub duration_sec: f64,
    pub title: String,
    pub author: String,
    pub loudness_db: Option<f64>,
    pub expires_at_unix: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayDiagEvent {
    pub ts_unix: i64,
    pub video_id: String,
    pub event: String,
    pub detail: String,
    pub codec: String,
    pub bitrate: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalTrackRow {
    pub id: String,
    pub path: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_sec: f64,
    pub codec: String,
    pub bitrate: u32,
    pub sample_rate: u32,
    pub size_bytes: u64,
    pub modified_unix: i64,
}

pub struct AppDatabase {
    conn: Mutex<Connection>,
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

impl AppDatabase {
    pub fn open(app_data_dir: PathBuf) -> Result<Self, String> {
        let _ = std::fs::create_dir_all(&app_data_dir);
        let db_path = app_data_dir.join("aura.db");
        let conn = Connection::open(db_path).map_err(|e| format!("SQLite open failed: {e}"))?;
        let _ = conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             CREATE TABLE IF NOT EXISTS app_prefs (
                 key TEXT PRIMARY KEY,
                 value TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS stream_cache (
                 video_id TEXT PRIMARY KEY,
                 url TEXT NOT NULL,
                 mime TEXT NOT NULL,
                 itag INTEGER NOT NULL,
                 codec TEXT NOT NULL,
                 bitrate INTEGER NOT NULL,
                 duration_sec REAL NOT NULL,
                 title TEXT NOT NULL,
                 author TEXT NOT NULL,
                 loudness_db REAL,
                 expires_at INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS play_diag (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 ts_unix INTEGER NOT NULL,
                 video_id TEXT NOT NULL,
                 event TEXT NOT NULL,
                 detail TEXT NOT NULL,
                 codec TEXT NOT NULL,
                 bitrate INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS local_tracks (
                 id TEXT PRIMARY KEY,
                 path TEXT NOT NULL UNIQUE,
                 title TEXT NOT NULL,
                 artist TEXT NOT NULL,
                 album TEXT NOT NULL,
                 duration_sec REAL NOT NULL,
                 codec TEXT NOT NULL,
                 bitrate INTEGER NOT NULL,
                 sample_rate INTEGER NOT NULL,
                 size_bytes INTEGER NOT NULL,
                 modified_unix INTEGER NOT NULL
             );",
        );
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    pub fn get_pref(&self, key: &str) -> Option<String> {
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT value FROM app_prefs WHERE key = ?1",
            params![key],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .ok()
        .flatten()
    }

    pub fn set_pref(&self, key: &str, value: &str) {
        let conn = self.conn.lock().unwrap();
        let _ = conn.execute(
            "INSERT INTO app_prefs(key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        );
    }

    pub fn load_eq_config(&self) -> EqConfig {
        self.get_pref("eq_config")
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save_eq_config(&self, cfg: &EqConfig) {
        if let Ok(s) = serde_json::to_string(cfg) {
            self.set_pref("eq_config", &s);
        }
    }

    pub fn get_cached_stream(&self, video_id: &str) -> Option<CachedStreamRecord> {
        let now = now_unix();
        let conn = self.conn.lock().unwrap();
        conn.query_row(
            "SELECT video_id, url, mime, itag, codec, bitrate, duration_sec, title, author, loudness_db, expires_at
             FROM stream_cache WHERE video_id = ?1 AND expires_at > ?2",
            params![video_id, now + 90],
            |row| {
                Ok(CachedStreamRecord {
                    video_id: row.get(0)?,
                    url: row.get(1)?,
                    mime: row.get(2)?,
                    itag: row.get::<_, i64>(3)? as u32,
                    codec: row.get(4)?,
                    bitrate: row.get::<_, i64>(5)? as u64,
                    duration_sec: row.get(6)?,
                    title: row.get(7)?,
                    author: row.get(8)?,
                    loudness_db: row.get(9)?,
                    expires_at_unix: row.get(10)?,
                })
            },
        )
        .optional()
        .ok()
        .flatten()
    }

    pub fn put_cached_stream(&self, rec: &CachedStreamRecord) {
        let conn = self.conn.lock().unwrap();
        let _ = conn.execute(
            "INSERT INTO stream_cache(video_id, url, mime, itag, codec, bitrate, duration_sec, title, author, loudness_db, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             ON CONFLICT(video_id) DO UPDATE SET
               url = excluded.url, mime = excluded.mime, itag = excluded.itag,
               codec = excluded.codec, bitrate = excluded.bitrate, duration_sec = excluded.duration_sec,
               title = excluded.title, author = excluded.author, loudness_db = excluded.loudness_db,
               expires_at = excluded.expires_at",
            params![
                rec.video_id,
                rec.url,
                rec.mime,
                rec.itag as i64,
                rec.codec,
                rec.bitrate as i64,
                rec.duration_sec,
                rec.title,
                rec.author,
                rec.loudness_db,
                rec.expires_at_unix
            ],
        );
    }

    pub fn record_play_diag(&self, video_id: &str, event: &str, detail: &str, codec: &str, bitrate: u64) {
        let conn = self.conn.lock().unwrap();
        let _ = conn.execute(
            "INSERT INTO play_diag(ts_unix, video_id, event, detail, codec, bitrate)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![now_unix(), video_id, event, detail, codec, bitrate as i64],
        );
        // Keep last 500 diagnostic events
        let _ = conn.execute(
            "DELETE FROM play_diag WHERE id NOT IN (SELECT id FROM play_diag ORDER BY id DESC LIMIT 500)",
            [],
        );
    }

    pub fn recent_play_diag(&self, limit: usize) -> Vec<PlayDiagEvent> {
        let conn = self.conn.lock().unwrap();
        let Ok(mut stmt) = conn.prepare(
            "SELECT ts_unix, video_id, event, detail, codec, bitrate
             FROM play_diag ORDER BY id DESC LIMIT ?1",
        ) else {
            return Vec::new();
        };
        let rows = stmt.query_map(params![limit as i64], |row| {
            Ok(PlayDiagEvent {
                ts_unix: row.get(0)?,
                video_id: row.get(1)?,
                event: row.get(2)?,
                detail: row.get(3)?,
                codec: row.get(4)?,
                bitrate: row.get::<_, i64>(5)? as u64,
            })
        });
        match rows {
            Ok(iter) => iter.filter_map(|r| r.ok()).collect(),
            Err(_) => Vec::new(),
        }
    }

    pub fn replace_local_tracks(&self, tracks: &[LocalTrackRow]) {
        let mut conn = self.conn.lock().unwrap();
        let Ok(tx) = conn.transaction() else { return };
        let _ = tx.execute("DELETE FROM local_tracks", []);
        for t in tracks {
            let _ = tx.execute(
                "INSERT INTO local_tracks(id, path, title, artist, album, duration_sec, codec, bitrate, sample_rate, size_bytes, modified_unix)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    t.id,
                    t.path,
                    t.title,
                    t.artist,
                    t.album,
                    t.duration_sec,
                    t.codec,
                    t.bitrate as i64,
                    t.sample_rate as i64,
                    t.size_bytes as i64,
                    t.modified_unix
                ],
            );
        }
        let _ = tx.commit();
    }

    pub fn list_local_tracks(&self) -> Vec<LocalTrackRow> {
        let conn = self.conn.lock().unwrap();
        let Ok(mut stmt) = conn.prepare(
            "SELECT id, path, title, artist, album, duration_sec, codec, bitrate, sample_rate, size_bytes, modified_unix
             FROM local_tracks ORDER BY artist COLLATE NOCASE, album COLLATE NOCASE, title COLLATE NOCASE",
        ) else {
            return Vec::new();
        };
        let rows = stmt.query_map([], |row| {
            Ok(LocalTrackRow {
                id: row.get(0)?,
                path: row.get(1)?,
                title: row.get(2)?,
                artist: row.get(3)?,
                album: row.get(4)?,
                duration_sec: row.get(5)?,
                codec: row.get(6)?,
                bitrate: row.get::<_, i64>(7)? as u32,
                sample_rate: row.get::<_, i64>(8)? as u32,
                size_bytes: row.get::<_, i64>(9)? as u64,
                modified_unix: row.get(10)?,
            })
        });
        match rows {
            Ok(iter) => iter.filter_map(|r| r.ok()).collect(),
            Err(_) => Vec::new(),
        }
    }
}
