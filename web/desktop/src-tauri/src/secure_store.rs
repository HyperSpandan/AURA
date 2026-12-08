use sha1::{Digest, Sha1};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;

const KEYRING_SERVICE: &str = "com.aura.desktop";

pub const KEY_YT_COOKIES: &str = "aura.yt_cookies";
pub const KEY_SPOTIFY_SP_DC: &str = "aura.spotify_sp_dc";
pub const KEY_DISCORD_TOKEN: &str = "aura.discord_token";
pub const KEY_LASTFM_SESSION: &str = "aura.lastfm_session";

fn derive_vault_key(app_data_dir: &PathBuf) -> [u8; 20] {
    let mut hasher = Sha1::new();
    hasher.update(b"aura-desktop-vault-v1:");
    hasher.update(app_data_dir.to_string_lossy().as_bytes());
    if let Ok(user) = std::env::var("USER") {
        hasher.update(user.as_bytes());
    }
    hasher.finalize().into()
}

fn xor_stream(data: &[u8], key: &[u8; 20]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut block = *key;
    let mut idx = 0usize;
    while idx < data.len() {
        let mut h = Sha1::new();
        h.update(block);
        h.update(&(idx as u64).to_le_bytes());
        block = h.finalize().into();
        for kb in block {
            if idx >= data.len() {
                break;
            }
            out.push(data[idx] ^ kb);
            idx += 1;
        }
    }
    out
}

/// Credential store: uses OS keyring on Windows/Linux, and a `0600`-permission
/// encrypted local vault on macOS so ad-hoc rebuilds never trigger Keychain password prompts.
pub struct SecureStore {
    use_keyring: bool,
    vault_path: PathBuf,
    vault_key: [u8; 20],
    cache: Mutex<HashMap<String, String>>,
}

impl SecureStore {
    pub fn open(app_data_dir: PathBuf) -> Self {
        let _ = fs::create_dir_all(&app_data_dir);
        let vault_path = app_data_dir.join("secure_vault.bin");
        let legacy_fallback = app_data_dir.join("secure_fallback.json");
        let vault_key = derive_vault_key(&app_data_dir);

        let mut map: HashMap<String, String> = fs::read(&vault_path)
            .ok()
            .and_then(|enc| {
                let dec = xor_stream(&enc, &vault_key);
                serde_json::from_slice(&dec).ok()
            })
            .unwrap_or_default();

        if map.is_empty() {
            if let Ok(raw) = fs::read_to_string(&legacy_fallback) {
                if let Ok(parsed) = serde_json::from_str::<HashMap<String, String>>(&raw) {
                    map = parsed;
                }
            }
        }

        // Skip macOS Keychain on ad-hoc builds so rebuilds don't prompt for login password.
        let use_keyring = !cfg!(test) && !cfg!(target_os = "macos");

        let store = Self {
            use_keyring,
            vault_path,
            vault_key,
            cache: Mutex::new(map),
        };
        if !store.cache.lock().unwrap().is_empty() && !store.vault_path.exists() {
            store.persist_vault();
        }
        store
    }

    fn persist_vault(&self) {
        let g = self.cache.lock().unwrap();
        if let Ok(json_bytes) = serde_json::to_vec(&*g) {
            let enc = xor_stream(&json_bytes, &self.vault_key);
            if fs::write(&self.vault_path, enc).is_ok() {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = fs::set_permissions(&self.vault_path, fs::Permissions::from_mode(0o600));
                }
            }
        }
    }

    pub fn get(&self, key: &str) -> Option<String> {
        if let Some(v) = self.cache.lock().unwrap().get(key).cloned() {
            if !v.is_empty() {
                return Some(v);
            }
        }
        if self.use_keyring {
            if let Ok(entry) = keyring::Entry::new(KEYRING_SERVICE, key) {
                if let Ok(val) = entry.get_password() {
                    if !val.is_empty() {
                        self.cache.lock().unwrap().insert(key.to_string(), val.clone());
                        return Some(val);
                    }
                }
            }
        }
        None
    }

    pub fn set(&self, key: &str, value: &str) {
        if value.is_empty() {
            self.delete(key);
            return;
        }
        if self.use_keyring {
            if let Ok(entry) = keyring::Entry::new(KEYRING_SERVICE, key) {
                let _ = entry.set_password(value);
            }
        }
        self.cache.lock().unwrap().insert(key.to_string(), value.to_string());
        self.persist_vault();
    }

    pub fn delete(&self, key: &str) {
        if self.use_keyring {
            if let Ok(entry) = keyring::Entry::new(KEYRING_SERVICE, key) {
                let _ = entry.delete_credential();
            }
        }
        if self.cache.lock().unwrap().remove(key).is_some() {
            self.persist_vault();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vault_round_trips_encrypted_secrets() {
        let dir = std::env::temp_dir().join("aura_secure_store_test");
        let _ = fs::remove_dir_all(&dir);
        {
            let store = SecureStore::open(dir.clone());
            store.set(KEY_SPOTIFY_SP_DC, "secret-cookie-123");
            assert_eq!(store.get(KEY_SPOTIFY_SP_DC).as_deref(), Some("secret-cookie-123"));
        }
        let reopened = SecureStore::open(dir.clone());
        assert_eq!(reopened.get(KEY_SPOTIFY_SP_DC).as_deref(), Some("secret-cookie-123"));
        let raw = fs::read(dir.join("secure_vault.bin")).unwrap();
        assert!(!String::from_utf8_lossy(&raw).contains("secret-cookie-123"));
        let _ = fs::remove_dir_all(&dir);
    }
}
