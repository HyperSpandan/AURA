use md5::{Digest, Md5};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;

use crate::secure_store::{SecureStore, KEY_LASTFM_SESSION};

const LASTFM_API_URL: &str = "https://ws.audioscrobbler.com/2.0/";

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct LastFmSession {
    pub api_key: String,
    pub api_secret: String,
    pub session_key: String,
    pub username: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_true() -> bool {
    true
}

fn sign_params(params: &BTreeMap<&str, String>, secret: &str) -> String {
    let mut raw = String::new();
    for (k, v) in params {
        if *k == "format" || *k == "callback" {
            continue;
        }
        raw.push_str(k);
        raw.push_str(v);
    }
    raw.push_str(secret);
    let mut hasher = Md5::new();
    hasher.update(raw.as_bytes());
    let digest = hasher.finalize();
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn load_session(store: &SecureStore) -> Option<LastFmSession> {
    store
        .get(KEY_LASTFM_SESSION)
        .and_then(|s| serde_json::from_str::<LastFmSession>(&s).ok())
}

pub fn save_session(store: &SecureStore, sess: &LastFmSession) {
    if let Ok(s) = serde_json::to_string(sess) {
        store.set(KEY_LASTFM_SESSION, &s);
    }
}

pub fn clear_session(store: &SecureStore) {
    store.delete(KEY_LASTFM_SESSION);
}

pub async fn exchange_token(
    client: &reqwest::Client,
    store: &SecureStore,
    api_key: &str,
    api_secret: &str,
    token: &str,
) -> Result<LastFmSession, String> {
    let mut params = BTreeMap::new();
    params.insert("api_key", api_key.to_string());
    params.insert("method", "auth.getSession".to_string());
    params.insert("token", token.to_string());
    let sig = sign_params(&params, api_secret);
    params.insert("api_sig", sig);
    params.insert("format", "json".to_string());

    let res = client
        .get(LASTFM_API_URL)
        .query(&params)
        .send()
        .await
        .map_err(|e| format!("Last.fm request failed: {e}"))?;
    let val: Value = res
        .json()
        .await
        .map_err(|e| format!("Last.fm invalid JSON: {e}"))?;
    if let Some(msg) = val.get("message").and_then(|v| v.as_str()) {
        return Err(format!("Last.fm error: {msg}"));
    }
    let session = val
        .get("session")
        .ok_or_else(|| "Missing session in Last.fm response".to_string())?;
    let key = session
        .get("key")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "Missing Last.fm session key".to_string())?
        .to_string();
    let username = session
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("Last.fm User")
        .to_string();
    let sess = LastFmSession {
        api_key: api_key.to_string(),
        api_secret: api_secret.to_string(),
        session_key: key,
        username,
        enabled: true,
    };
    save_session(store, &sess);
    Ok(sess)
}

pub async fn update_now_playing(
    client: &reqwest::Client,
    store: &SecureStore,
    artist: &str,
    track: &str,
    album: Option<&str>,
    duration_sec: Option<u64>,
) -> Result<Value, String> {
    let sess = load_session(store).ok_or_else(|| "Last.fm not connected".to_string())?;
    if !sess.enabled {
        return Ok(json!({ "skipped": true }));
    }
    let mut params = BTreeMap::new();
    params.insert("api_key", sess.api_key.clone());
    params.insert("artist", artist.to_string());
    params.insert("method", "track.updateNowPlaying".to_string());
    params.insert("sk", sess.session_key.clone());
    params.insert("track", track.to_string());
    if let Some(al) = album.filter(|s| !s.is_empty()) {
        params.insert("album", al.to_string());
    }
    if let Some(dur) = duration_sec.filter(|&d| d > 0) {
        params.insert("duration", dur.to_string());
    }
    let sig = sign_params(&params, &sess.api_secret);
    params.insert("api_sig", sig);
    params.insert("format", "json".to_string());

    let res = client
        .post(LASTFM_API_URL)
        .form(&params)
        .send()
        .await
        .map_err(|e| format!("Last.fm nowPlaying failed: {e}"))?;
    res.json::<Value>()
        .await
        .map_err(|e| format!("Last.fm JSON error: {e}"))
}

pub async fn scrobble_track(
    client: &reqwest::Client,
    store: &SecureStore,
    artist: &str,
    track: &str,
    album: Option<&str>,
    timestamp_unix: u64,
) -> Result<Value, String> {
    let sess = load_session(store).ok_or_else(|| "Last.fm not connected".to_string())?;
    if !sess.enabled {
        return Ok(json!({ "skipped": true }));
    }
    let mut params = BTreeMap::new();
    params.insert("api_key", sess.api_key.clone());
    params.insert("artist", artist.to_string());
    params.insert("method", "track.scrobble".to_string());
    params.insert("sk", sess.session_key.clone());
    params.insert("timestamp", timestamp_unix.to_string());
    params.insert("track", track.to_string());
    if let Some(al) = album.filter(|s| !s.is_empty()) {
        params.insert("album", al.to_string());
    }
    let sig = sign_params(&params, &sess.api_secret);
    params.insert("api_sig", sig);
    params.insert("format", "json".to_string());

    let res = client
        .post(LASTFM_API_URL)
        .form(&params)
        .send()
        .await
        .map_err(|e| format!("Last.fm scrobble failed: {e}"))?;
    res.json::<Value>()
        .await
        .map_err(|e| format!("Last.fm JSON error: {e}"))
}
