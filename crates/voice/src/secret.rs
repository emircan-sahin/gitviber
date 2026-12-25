//! Encrypted at-rest storage for the user's Gemini API key using AES-256-GCM (`ring`), plus
//! `GEMINI_API_KEY` environment variable fallback. Never writes plaintext keys to `settings.json`,
//! git repositories, or logs.

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use ring::rand::{SecureRandom as _, SystemRandom};
use serde::{Deserialize, Serialize};

const KEY_FILE: &str = ".voice.key";
const SECRET_FILE: &str = ".voice.secret";
const ALG: &str = "aes-256-gcm";
const AAD: &[u8] = b"gitviber.voice.gemini_api_key.v1";

#[derive(Serialize, Deserialize)]
struct SealedEnvelope {
    v: u8,
    alg: String,
    nonce: String,
    ct: String,
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn hex_decode(s: &str) -> Option<Vec<u8>> {
    let s = s.trim();
    if !s.len().is_multiple_of(2) {
        return None;
    }
    let val = |b: u8| match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    };
    let mut out = Vec::with_capacity(s.len() / 2);
    for &[hi, lo] in s.as_bytes().as_chunks::<2>().0 {
        out.push((val(hi)? << 4) | val(lo)?);
    }
    Some(out)
}

fn write_private(path: &Path, content: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("couldn't create config dir: {e}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }
    }
    let tmp = tmp_path(path);
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    let mut file = opts
        .open(&tmp)
        .map_err(|e| format!("couldn't open private file: {e}"))?;
    file.write_all(content.as_bytes())
        .map_err(|e| format!("couldn't write private file: {e}"))?;
    file.sync_all()
        .map_err(|e| format!("couldn't flush private file: {e}"))?;
    drop(file);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
    }
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("couldn't commit private file: {e}")
    })
}

fn tmp_path(path: &Path) -> PathBuf {
    let mut name = path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_default();
    name.push(format!(".tmp.{}", std::process::id()));
    path.with_file_name(name)
}

fn read_key(dir: &Path) -> Option<[u8; 32]> {
    let path = dir.join(KEY_FILE);
    let meta = fs::symlink_metadata(&path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let text = fs::read_to_string(&path).ok()?;
    hex_decode(&text)?.try_into().ok()
}

fn load_or_create_key(dir: &Path) -> Result<[u8; 32], String> {
    if let Some(key) = read_key(dir) {
        return Ok(key);
    }
    let mut key = [0u8; 32];
    SystemRandom::new()
        .fill(&mut key)
        .map_err(|_| "couldn't generate voice encryption key".to_string())?;
    write_private(&dir.join(KEY_FILE), &hex_encode(&key))?;
    Ok(key)
}

/// Saves the Gemini API key encrypted with AES-256-GCM inside `dir`.
pub fn save_api_key(dir: &Path, api_key: &str) -> Result<(), String> {
    let trimmed = api_key.trim();
    if trimmed.is_empty() {
        return Err("API key cannot be empty".into());
    }
    let key = load_or_create_key(dir)?;
    let unbound = UnboundKey::new(&AES_256_GCM, &key)
        .map_err(|_| "couldn't initialize cipher".to_string())?;
    let sealing = LessSafeKey::new(unbound);
    let mut nonce_bytes = [0u8; 12];
    SystemRandom::new()
        .fill(&mut nonce_bytes)
        .map_err(|_| "couldn't generate nonce".to_string())?;
    let nonce = Nonce::assume_unique_for_key(nonce_bytes);
    let mut buf = trimmed.as_bytes().to_vec();
    sealing
        .seal_in_place_append_tag(nonce, Aad::from(AAD), &mut buf)
        .map_err(|_| "couldn't encrypt API key".to_string())?;
    let env = SealedEnvelope {
        v: 1,
        alg: ALG.into(),
        nonce: hex_encode(&nonce_bytes),
        ct: hex_encode(&buf),
    };
    let json = serde_json::to_string(&env).map_err(|e| e.to_string())?;
    write_private(&dir.join(SECRET_FILE), &json)
}

/// Loads the saved encrypted Gemini API key, falling back to `GEMINI_API_KEY` env var.
pub fn load_api_key(dir: &Path) -> Option<String> {
    if let Some(saved) = load_saved_key(dir) {
        return Some(saved);
    }
    env_api_key()
}

/// Returns `true` if a saved key exists on disk (never reveals plaintext).
pub fn has_saved_key(dir: &Path) -> bool {
    load_saved_key(dir).is_some()
}

/// Returns `true` if `GEMINI_API_KEY` is set in the process environment.
pub fn has_env_key() -> bool {
    env_api_key().is_some()
}

fn env_api_key() -> Option<String> {
    std::env::var("GEMINI_API_KEY")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn load_saved_key(dir: &Path) -> Option<String> {
    let key = read_key(dir)?;
    let path = dir.join(SECRET_FILE);
    let meta = fs::symlink_metadata(&path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let raw = fs::read(&path).ok()?;
    let env: SealedEnvelope = serde_json::from_slice(&raw).ok()?;
    if env.v != 1 || env.alg != ALG {
        return None;
    }
    let nonce_bytes: [u8; 12] = hex_decode(&env.nonce)?.try_into().ok()?;
    let mut buf = hex_decode(&env.ct)?;
    let unbound = UnboundKey::new(&AES_256_GCM, &key).ok()?;
    let opening = LessSafeKey::new(unbound);
    let plain = opening
        .open_in_place(
            Nonce::assume_unique_for_key(nonce_bytes),
            Aad::from(AAD),
            &mut buf,
        )
        .ok()?;
    let text = std::str::from_utf8(plain).ok()?.trim().to_string();
    (!text.is_empty()).then_some(text)
}

/// Removes the stored encrypted key file.
pub fn clear_api_key(dir: &Path) -> Result<(), String> {
    let path = dir.join(SECRET_FILE);
    if path.exists() {
        fs::remove_file(&path).map_err(|e| format!("couldn't remove saved API key: {e}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "gitviber-voice-secret-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn save_load_clear_roundtrip() {
        let dir = temp_dir("roundtrip");
        assert!(!has_saved_key(&dir));
        assert!(save_api_key(&dir, "   ").is_err());

        save_api_key(&dir, "AIzaSyTestKey1234567890abcdef").unwrap();
        assert!(has_saved_key(&dir));
        assert_eq!(
            load_saved_key(&dir).as_deref(),
            Some("AIzaSyTestKey1234567890abcdef")
        );
        // Plaintext key must never appear on disk.
        let disk = fs::read_to_string(dir.join(SECRET_FILE)).unwrap();
        assert!(!disk.contains("AIzaSyTestKey"));

        clear_api_key(&dir).unwrap();
        assert!(!has_saved_key(&dir));
        let _ = fs::remove_dir_all(&dir);
    }
}
