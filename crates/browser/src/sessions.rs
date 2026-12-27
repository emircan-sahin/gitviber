//! Logins an agent saved from a tab (`session save`), auto-saved on handoff return, or imported
//! from another browser (`session import`): its cookies, and the storage and IndexedDB of the
//! page's origin. They hold login tokens: they're encrypted at rest with AES-256-GCM in the app's
//! data folder, either in one folder per repository (`Scope::Project`) or shared across all
//! repositories and worktrees (`Scope::Global`), readable by this user alone, and never printed
//! in full nor sent anywhere.

use super::root_key;
use ring::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_256_GCM};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use url::Url;

/// Whether a saved session belongs to one repository (and its worktrees) or is shared globally
/// across every project and worktree in GitViber.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Scope {
    Project,
    Global,
}

impl Scope {
    pub fn as_str(self) -> &'static str {
        match self {
            Scope::Project => "project",
            Scope::Global => "global",
        }
    }
}

/// Default scope for newly auto-saved handoff sessions (from Settings → Browser).
static GLOBAL_BY_DEFAULT: AtomicBool = AtomicBool::new(false);

pub fn set_global_by_default(enabled: bool) {
    GLOBAL_BY_DEFAULT.store(enabled, Ordering::Relaxed);
}

pub fn global_by_default() -> bool {
    GLOBAL_BY_DEFAULT.load(Ordering::Relaxed)
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Session {
    /// The page's origin as saved, where its storage is written back.
    pub origin: String,
    /// Seconds since 1970.
    pub saved: u64,
    pub cookies: Vec<Cookie>,
    pub local: Vec<(String, String)>,
    pub session: Vec<(String, String)>,
    /// The page's IndexedDB; absent from a session saved before it was carried.
    #[serde(default)]
    pub indexed: Vec<Database>,
}

/// One IndexedDB database as scripts/indexeddb.js read it, to put back as it was.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Database {
    pub name: String,
    pub version: u64,
    /// Each object store: its key path, indexes and records, values in the script's own JSON.
    pub stores: Vec<serde_json::Value>,
}

impl Database {
    pub fn records(&self) -> usize {
        let records = |s: &serde_json::Value| s["records"].as_array().map_or(0, Vec::len);
        self.stores.iter().map(records).sum()
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Cookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
    /// Seconds since 1970; None for one that ends with the browsing session.
    pub expires: Option<f64>,
    pub secure: bool,
    pub http_only: bool,
    /// "lax", "strict", or "none"; None for WebKit's default.
    pub same_site: Option<String>,
}

/// What a worktree's sessions are kept by: its repository, so its other worktrees share them
/// (git's common folder); the folder itself outside one. Any other failure is said, not taken
/// for no repository, where the sessions saved would seem gone.
pub fn repository(root: &str) -> Result<String, String> {
    let root = Path::new(root);
    let common = gitviber_core::git::run(root, &["rev-parse", "--git-common-dir"])
        .map(|out| String::from_utf8_lossy(&out).into_owned());
    match common {
        Ok(common) => root
            .join(common.trim())
            .canonicalize()
            .map(|p| p.to_string_lossy().into_owned())
            .map_err(|e| format!("Couldn't find the repository's sessions: {e}")),
        Err(e) if gitviber_core::git::outside_any_repository(&e) => {
            Ok(root_key(&root.to_string_lossy()))
        }
        Err(e) => Err(format!("Couldn't find the repository's sessions: {e}")),
    }
}

/// The sessions saved for one repository (or the shared global shelf). Names are one whatever
/// their case, as the Mac's folders take them.
pub struct Shelf {
    dir: PathBuf,
    repo_key: String,
}

const GLOBAL_SHELF_KEY: &str = "global";

impl Shelf {
    /// `data`: the app's data folder; `repository`: what `repository` gave.
    pub fn of(data: &Path, repository: &str) -> Self {
        let key = format!("{:x}", Sha256::digest(repository));
        let repo_key = key[..32].to_string();
        Self {
            dir: shelves(data).join(&repo_key),
            repo_key,
        }
    }

    /// The global shelf shared across every repository and worktree. Its folder name (`global`)
    /// cannot collide with a repository shelf's 32-hex-char SHA-256 prefix, and its AEAD AAD
    /// prevents cross-shelf ciphertext transplant.
    pub fn global(data: &Path) -> Self {
        Self {
            dir: shelves(data).join(GLOBAL_SHELF_KEY),
            repo_key: GLOBAL_SHELF_KEY.to_string(),
        }
    }

    pub fn is_global(&self) -> bool {
        self.repo_key == GLOBAL_SHELF_KEY
    }

    fn file(&self, name: &str) -> Result<PathBuf, String> {
        let valid = validate_name(name)?;
        Ok(self.dir.join(format!("{valid}.json")))
    }

    fn aad(&self, normalized_name: &str) -> Vec<u8> {
        format!("{}/{normalized_name}", self.repo_key).into_bytes()
    }

    /// Lightweight check whether a session file exists (no decryption).
    pub fn exists(&self, name: &str) -> bool {
        self.file(name)
            .ok()
            .and_then(|p| std::fs::symlink_metadata(p).ok())
            .is_some_and(|m| m.is_file())
    }

    /// Encrypted with AES-256-GCM and written whole or not at all, readable by this user alone;
    /// over one of the same name only when `force`.
    pub fn save(&self, name: &str, session: &Session, force: bool) -> Result<(), String> {
        let valid = validate_name(name)?;
        let path = self.dir.join(format!("{valid}.json"));
        let failed = |e: std::io::Error| format!("Couldn't save the session: {e}");
        private_dirs(&self.dir).map_err(failed)?;
        let key = load_or_create_key(self.dir.parent().unwrap_or(&self.dir))?;
        let plain = serde_json::to_vec(session).map_err(|e| e.to_string())?;
        let sealed = seal_session(&key, &self.aad(&valid), &plain)?;
        let placed = crate::files::place_private(&path, &sealed, force);
        match placed {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(format!(
                "A session {name} is saved already: `session save {name} --force` replaces it"
            )),
            placed => placed.map_err(failed),
        }
    }

    pub fn load(&self, name: &str) -> Result<Session, String> {
        let valid = validate_name(name)?;
        let path = self.dir.join(format!("{valid}.json"));
        let meta = std::fs::symlink_metadata(&path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                format!("No session {name}: `gitviber browser session list` names those saved")
            } else {
                format!("Session {name} isn't readable.")
            }
        })?;
        if !meta.is_file() {
            return Err(format!("Session {name} isn't readable."));
        }
        let text = std::fs::read(&path).map_err(|_| format!("Session {name} isn't readable."))?;
        let key = read_key(self.dir.parent().unwrap_or(&self.dir));
        open_session(key.as_ref(), &self.aad(&valid), &text)
            .map_err(|_| format!("Session {name} isn't readable."))
    }

    /// By name, those that read.
    pub fn list(&self) -> Vec<(String, Session)> {
        let Ok(entries) = std::fs::read_dir(&self.dir) else {
            return vec![];
        };
        let key = read_key(self.dir.parent().unwrap_or(&self.dir));
        let mut all: Vec<(String, Session)> = entries
            .flatten()
            .filter_map(|e| {
                let file_type = e.file_type().ok()?;
                if !file_type.is_file() {
                    return None;
                }
                let raw = e.file_name();
                let name = raw.to_str()?.strip_suffix(".json")?;
                let normalized = validate_name(name).ok()?;
                let text = std::fs::read(e.path()).ok()?;
                let session = open_session(key.as_ref(), &self.aad(&normalized), &text).ok()?;
                Some((normalized, session))
            })
            .collect();
        all.sort_by(|a, b| a.0.cmp(&b.0));
        all
    }

    pub fn delete(&self, name: &str) -> Result<(), String> {
        let path = self.file(name)?;
        let meta = std::fs::symlink_metadata(&path).map_err(|_| format!("No session {name}"))?;
        if !meta.is_file() {
            return Err(format!("No session {name}"));
        }
        std::fs::remove_file(&path).map_err(|_| format!("No session {name}"))
    }

    /// Moves a saved session from this shelf to `dest`, re-encrypting under `dest`'s AAD.
    /// Leaves the source untouched if `dest` already has `name` and `!force`.
    pub fn move_to(&self, name: &str, dest: &Shelf, force: bool) -> Result<Session, String> {
        let session = self.load(name)?;
        if self.dir == dest.dir {
            return Ok(session);
        }
        dest.save(name, &session, force)?;
        let _ = self.delete(name);
        Ok(session)
    }

    /// Every repository's (and global's), as Clear Browsing Data empties the browser.
    pub fn clear_all(data: &Path) -> std::io::Result<()> {
        match std::fs::remove_dir_all(shelves(data)) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            done => done,
        }
    }
}

/// Loads `name` from the project shelf first, falling back to the global shelf when not saved
/// in the project.
pub fn load_any(project: &Shelf, global: &Shelf, name: &str) -> Result<(Session, Scope), String> {
    if project.exists(name) {
        return project.load(name).map(|s| (s, Scope::Project));
    }
    if global.exists(name) {
        return global.load(name).map(|s| (s, Scope::Global));
    }
    // Produce the standard missing/invalid-name error message.
    project.load(name).map(|s| (s, Scope::Project))
}

/// Returns which shelf holds `name` (project takes precedence over global).
pub fn exists_any(project: &Shelf, global: &Shelf, name: &str) -> Option<Scope> {
    if project.exists(name) {
        Some(Scope::Project)
    } else if global.exists(name) {
        Some(Scope::Global)
    } else {
        None
    }
}

/// Lists all readable sessions across the project shelf and the global shelf, sorted by name
/// (project before global when both have the same name).
pub fn list_all(project: &Shelf, global: &Shelf) -> Vec<(String, Scope, Session)> {
    let mut all: Vec<(String, Scope, Session)> = project
        .list()
        .into_iter()
        .map(|(n, s)| (n, Scope::Project, s))
        .chain(
            global
                .list()
                .into_iter()
                .map(|(n, s)| (n, Scope::Global, s)),
        )
        .collect();
    all.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    all
}

/// Validates a session name (matching `control::session_name`: 1..=32 ASCII letters, digits,
/// `-` and `_`, never starting with `-`) and returns its lowercase file stem. Rejects path
/// traversal (`../`), separators, hidden dotfiles, NUL bytes, and empty names.
fn validate_name(name: &str) -> Result<String, String> {
    let valid = (1..=32).contains(&name.len())
        && !name.starts_with('-')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if valid {
        Ok(name.to_ascii_lowercase())
    } else {
        Err(format!(
            "A session's name is letters, digits, - and _, 32 at most: not {name:?}"
        ))
    }
}

fn shelves(data: &Path) -> PathBuf {
    data.join("browser-sessions")
}

/// The app's data folder made if it isn't there, and below it the sessions' folder and the
/// repository's, each this user's alone.
fn private_dirs(dir: &Path) -> std::io::Result<()> {
    let shelf = dir.parent().unwrap_or(dir);
    std::fs::create_dir_all(shelf.parent().unwrap_or(shelf))?;
    for dir in [shelf, dir] {
        #[cfg(unix)]
        gitviber_core::local_socket::private_dir(dir)
            .ok_or_else(|| std::io::Error::other(format!("{} isn't ours alone", dir.display())))?;
        #[cfg(not(unix))]
        std::fs::create_dir_all(dir)?;
    }
    Ok(())
}

const KEY_FILE: &str = ".key";
const ALG_AES_256_GCM: &str = "aes-256-gcm";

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

fn read_key(shelves_dir: &Path) -> Option<[u8; 32]> {
    let path = shelves_dir.join(KEY_FILE);
    let meta = std::fs::symlink_metadata(&path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let text = std::fs::read_to_string(&path).ok()?;
    let bytes = hex_decode(&text)?;
    bytes.try_into().ok()
}

fn load_or_create_key(shelves_dir: &Path) -> Result<[u8; 32], String> {
    if let Some(key) = read_key(shelves_dir) {
        return Ok(key);
    }
    let mut key = [0u8; 32];
    SystemRandom::new()
        .fill(&mut key)
        .map_err(|_| "Couldn't generate session encryption key".to_string())?;
    let path = shelves_dir.join(KEY_FILE);
    match crate::files::place_private(&path, &hex_encode(&key), false) {
        Ok(()) => Ok(key),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            read_key(shelves_dir).ok_or_else(|| "Couldn't read session encryption key".to_string())
        }
        Err(e) => Err(format!("Couldn't store session encryption key: {e}")),
    }
}

fn seal_session(key: &[u8; 32], aad: &[u8], plain: &[u8]) -> Result<String, String> {
    let unbound = UnboundKey::new(&AES_256_GCM, key)
        .map_err(|_| "Couldn't initialize session cipher".to_string())?;
    let sealing = LessSafeKey::new(unbound);
    let mut nonce_bytes = [0u8; 12];
    SystemRandom::new()
        .fill(&mut nonce_bytes)
        .map_err(|_| "Couldn't generate session nonce".to_string())?;
    let nonce = Nonce::assume_unique_for_key(nonce_bytes);
    let mut buf = plain.to_vec();
    sealing
        .seal_in_place_append_tag(nonce, Aad::from(aad), &mut buf)
        .map_err(|_| "Couldn't encrypt session".to_string())?;
    let envelope = SealedEnvelope {
        v: 1,
        alg: ALG_AES_256_GCM.into(),
        nonce: hex_encode(&nonce_bytes),
        ct: hex_encode(&buf),
    };
    serde_json::to_string(&envelope).map_err(|e| e.to_string())
}

fn open_session(key: Option<&[u8; 32]>, aad: &[u8], raw: &[u8]) -> Result<Session, String> {
    if let Ok(env) = serde_json::from_slice::<SealedEnvelope>(raw) {
        if env.v != 1 || env.alg != ALG_AES_256_GCM {
            return Err("Unsupported session encryption format".into());
        }
        let key = key.ok_or_else(|| "Missing session encryption key".to_string())?;
        let nonce_vec =
            hex_decode(&env.nonce).ok_or_else(|| "Invalid session nonce".to_string())?;
        let nonce_arr: [u8; 12] = nonce_vec
            .try_into()
            .map_err(|_| "Invalid session nonce length".to_string())?;
        let mut ct = hex_decode(&env.ct).ok_or_else(|| "Invalid session ciphertext".to_string())?;
        let unbound = UnboundKey::new(&AES_256_GCM, key)
            .map_err(|_| "Couldn't initialize session cipher".to_string())?;
        let opening = LessSafeKey::new(unbound);
        let plain = opening
            .open_in_place(
                Nonce::assume_unique_for_key(nonce_arr),
                Aad::from(aad),
                &mut ct,
            )
            .map_err(|_| "Couldn't decrypt session".to_string())?;
        return serde_json::from_slice(plain).map_err(|_| "Corrupt decrypted session".to_string());
    }
    // Backwards compatibility: read legacy unencrypted session files (re-encrypted on next save).
    serde_json::from_slice(raw).map_err(|_| "Corrupt session file".to_string())
}

/// Derives a safe session name for auto-saving a tab: uses the tab's own name when it was
/// explicitly named (like `gads`), or a sanitized host slug from `origin` (like `ads-google-com`)
/// when the tab has an auto-generated name (`t1`, `t2`, ...).
pub fn auto_session_name(tab_name: &str, origin: &str) -> String {
    let auto_tab = tab_name
        .strip_prefix('t')
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()));
    if !auto_tab {
        if let Ok(valid) = validate_name(tab_name) {
            return valid;
        }
    }
    if let Ok(url) = Url::parse(origin) {
        if let Some(host) = url.host_str() {
            let host = host.trim_start_matches("www.");
            let mut slug = String::new();
            let mut prev_dash = false;
            for c in host.chars() {
                if c.is_ascii_alphanumeric() {
                    slug.push(c.to_ascii_lowercase());
                    prev_dash = false;
                } else if !slug.is_empty() && !prev_dash {
                    slug.push('-');
                    prev_dash = true;
                }
                if slug.len() >= 32 {
                    break;
                }
            }
            let slug = slug.trim_matches('-').to_string();
            if let Ok(valid) = validate_name(&slug) {
                return valid;
            }
        }
    }
    validate_name(tab_name).unwrap_or_else(|_| "session".into())
}

/// Parses cookies/session JSON exported from Chrome, Safari, Firefox, Edge, Brave, Arc
/// (Cookie-Editor, EditThisCookie, J2TEAM), Playwright/Puppeteer `storageState`, or GitViber's
/// own Session JSON. Returns the normalized `Session` and the number of skipped malformed entries.
pub fn parse_import_json(
    text: &str,
    origin_override: Option<&str>,
    now: u64,
) -> Result<(Session, usize), String> {
    let val: serde_json::Value =
        serde_json::from_str(text).map_err(|_| "Import file isn't valid JSON.".to_string())?;

    let (raw_cookies, mut json_origin, mut local) = if let Some(arr) = val.as_array() {
        (arr.as_slice(), None, vec![])
    } else if let Some(obj) = val.as_object() {
        // Native GitViber Session JSON (has origin + cookies + local/session arrays of pairs).
        if obj.contains_key("origin") && obj.contains_key("cookies") && obj.contains_key("local") {
            if let Ok(mut native) = serde_json::from_value::<Session>(val.clone()) {
                if let Some(ov) = origin_override {
                    native.origin = normalize_origin(ov)?;
                } else {
                    native.origin = normalize_origin(&native.origin)?;
                }
                native.saved = now;
                return Ok((native, 0));
            }
        }
        let cookies = obj
            .get("cookies")
            .and_then(|c| c.as_array())
            .ok_or_else(|| {
                "JSON must be a cookie array `[...]` or an object with a `cookies` array."
                    .to_string()
            })?;
        let origin = obj
            .get("origin")
            .and_then(|v| v.as_str())
            .map(String::from)
            .or_else(|| {
                obj.get("origins")
                    .and_then(|v| v.as_array())
                    .and_then(|a| a.first())
                    .and_then(|o| o.get("origin"))
                    .and_then(|v| v.as_str())
                    .map(String::from)
            });
        let mut local = vec![];
        if let Some(origins) = obj.get("origins").and_then(|v| v.as_array()) {
            let target = origin_override
                .and_then(|o| normalize_origin(o).ok())
                .or_else(|| origin.as_deref().and_then(|o| normalize_origin(o).ok()));
            for entry in origins {
                let entry_origin = entry
                    .get("origin")
                    .and_then(|v| v.as_str())
                    .and_then(|o| normalize_origin(o).ok());
                if target.is_some() && entry_origin != target {
                    continue;
                }
                if let Some(items) = entry.get("localStorage").and_then(|v| v.as_array()) {
                    for item in items {
                        if let (Some(k), Some(v)) = (
                            item.get("name").and_then(|s| s.as_str()),
                            item.get("value").and_then(|s| s.as_str()),
                        ) {
                            local.push((k.to_string(), v.to_string()));
                        }
                    }
                }
                break;
            }
        }
        (cookies.as_slice(), origin, local)
    } else {
        return Err(
            "JSON must be a cookie array `[...]` or an object with a `cookies` array.".into(),
        );
    };

    let mut cookies = Vec::with_capacity(raw_cookies.len());
    let mut skipped = 0usize;
    let mut domain_counts: HashMap<String, usize> = HashMap::new();

    for entry in raw_cookies {
        let Some(obj) = entry.as_object() else {
            skipped += 1;
            continue;
        };
        let Some(name) = obj
            .get("name")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        else {
            skipped += 1;
            continue;
        };
        let Some(domain) = obj
            .get("domain")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            skipped += 1;
            continue;
        };
        let value = obj
            .get("value")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let path = obj
            .get("path")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("/")
            .to_string();
        let is_session = obj
            .get("session")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let raw_exp = obj
            .get("expirationDate")
            .or_else(|| obj.get("expires"))
            .and_then(|v| v.as_f64());
        let expires = if is_session {
            None
        } else {
            raw_exp.and_then(|e| {
                if !e.is_finite() || e <= 0.0 {
                    None
                } else if e > 1e12 {
                    // Milliseconds timestamp -> seconds
                    Some(e / 1000.0)
                } else {
                    Some(e)
                }
            })
        };
        let secure = obj.get("secure").and_then(|v| v.as_bool()).unwrap_or(false);
        let http_only = obj
            .get("httpOnly")
            .or_else(|| obj.get("http_only"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let same_site = obj
            .get("sameSite")
            .or_else(|| obj.get("same_site"))
            .and_then(|v| v.as_str())
            .and_then(normalize_same_site);

        let clean_host = domain.trim_start_matches('.').to_ascii_lowercase();
        if !clean_host.is_empty() {
            *domain_counts.entry(clean_host).or_insert(0) += 1;
        }
        cookies.push(Cookie {
            name: name.to_string(),
            value,
            domain: domain.to_string(),
            path,
            expires,
            secure,
            http_only,
            same_site,
        });
    }

    if cookies.is_empty() && local.is_empty() {
        return Err("No valid cookies found in the JSON.".into());
    }

    let origin = if let Some(ov) = origin_override {
        normalize_origin(ov)?
    } else if let Some(orig) = json_origin.take() {
        normalize_origin(&orig)?
    } else {
        // Pick the most frequent domain (tie-break deterministically by shortest, then alphabetical).
        let primary = domain_counts
            .into_iter()
            .max_by(|(da, ca), (db, cb)| {
                ca.cmp(cb)
                    .then_with(|| db.len().cmp(&da.len()))
                    .then_with(|| db.cmp(da))
            })
            .map(|(d, _)| d)
            .ok_or_else(|| "Couldn't infer origin: pass `--origin https://...`.".to_string())?;
        normalize_origin(&format!("https://{primary}"))?
    };

    // Keep storage deterministic.
    local.sort_by(|a, b| a.0.cmp(&b.0));

    Ok((
        Session {
            origin,
            saved: now,
            cookies,
            local,
            session: vec![],
            indexed: vec![],
        },
        skipped,
    ))
}

fn normalize_same_site(raw: &str) -> Option<String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "lax" => Some("lax".into()),
        "strict" => Some("strict".into()),
        "none" | "no_restriction" => Some("none".into()),
        _ => None,
    }
}

fn normalize_origin(raw: &str) -> Result<String, String> {
    let url = Url::parse(raw)
        .map_err(|_| format!("Invalid origin {raw:?}: expected http:// or https:// URL"))?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err(format!(
            "Origin must be an http:// or https:// URL: not {raw:?}"
        ));
    }
    Ok(url.origin().ascii_serialization())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(origin: &str) -> Session {
        Session {
            origin: origin.into(),
            saved: 1_700_000_000,
            cookies: vec![Cookie {
                name: "sid".into(),
                value: "s3cret".into(),
                domain: ".app.test".into(),
                path: "/".into(),
                expires: Some(1_800_000_000.5),
                secure: true,
                http_only: true,
                same_site: Some("lax".into()),
            }],
            local: vec![("token".into(), "abc".into())],
            session: vec![],
            indexed: vec![],
        }
    }

    #[test]
    fn sessions_keep_to_their_repository_and_to_this_user() {
        let data = std::env::temp_dir().join(format!("gitviber-sessions-{}", std::process::id()));
        let one = Shelf::of(&data, "/w/one");
        let two = Shelf::of(&data, "/w/two");
        assert!(one.list().is_empty());
        one.save("mert", &session("http://localhost:3000"), false)
            .unwrap();
        one.save("ayse", &session("https://app.test"), false)
            .unwrap();
        assert_eq!(one.load("mert"), Ok(session("http://localhost:3000")));
        // Saved again: refused, unless forced; then the newer one, whole.
        let again = one.save("mert", &session("https://app.test"), false);
        assert!(again.unwrap_err().contains("--force"));
        assert_eq!(one.load("mert").unwrap().origin, "http://localhost:3000");
        one.save("mert", &session("https://app.test"), true)
            .unwrap();
        assert_eq!(one.load("mert").unwrap().origin, "https://app.test");
        let names: Vec<String> = one.list().into_iter().map(|s| s.0).collect();
        assert_eq!(names, ["ayse", "mert"]);
        assert!(two.list().is_empty() && two.load("mert").is_err());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&one.file("mert").unwrap()), 0o600);
            assert_eq!(mode(&one.dir), 0o700);
            assert_eq!(mode(one.dir.parent().unwrap()), 0o700);
        }
        one.delete("mert").unwrap();
        assert!(one.delete("mert").is_err() && one.load("mert").is_err());
        std::fs::write(one.file("broken").unwrap(), "{").unwrap();
        assert_eq!(one.list().len(), 1, "one that doesn't read is left out");
        let left: Vec<_> = std::fs::read_dir(&one.dir).unwrap().flatten().collect();
        assert_eq!(left.len(), 2, "no part of a save left behind");
        // Clear Browsing Data: every repository's go.
        Shelf::clear_all(&data).unwrap();
        assert!(one.list().is_empty() && !shelves(&data).exists());
        Shelf::clear_all(&data).unwrap();
        let _ = std::fs::remove_dir_all(&data);
    }

    /// IndexedDB came later: a session saved before it reads with none, and one with it round-trips.
    #[test]
    fn a_session_saved_before_indexeddb_reads_without_it_and_one_with_it_comes_back_whole() {
        let old = serde_json::to_value(session("https://app.test")).unwrap();
        let mut old = old.as_object().unwrap().clone();
        old.remove("indexed");
        let read: Session = serde_json::from_value(old.into()).unwrap();
        assert!(read.indexed.is_empty());

        let mut with = session("https://app.test");
        with.indexed = vec![Database {
            name: "firebaseLocalStorageDb".into(),
            version: 1,
            stores: vec![
                serde_json::json!({"name": "firebaseLocalStorage", "keyPath": "fbase_key",
                    "autoIncrement": false, "indexes": [],
                    "records": [{"key": "k1", "value": {"fbase_key": "k1", "value": {"$": "obj", "v": {"$": "x"}}}},
                                {"key": "k2", "value": 2}]}),
                serde_json::json!({"name": "empty", "keyPath": null, "autoIncrement": true,
                    "indexes": [], "records": []}),
            ],
        }];
        assert_eq!(with.indexed[0].records(), 2);
        let again: Session = serde_json::from_str(&serde_json::to_string(&with).unwrap()).unwrap();
        assert_eq!(again, with);
    }

    /// Two tabs saving under one name at once (each tab has its own turn, so nothing orders
    /// them): the file reads as one of them whole, never a mix.
    #[test]
    fn saves_under_one_name_at_once_leave_one_whole_session() {
        let data =
            std::env::temp_dir().join(format!("gitviber-sessions-race-{}", std::process::id()));
        let shelf = std::sync::Arc::new(Shelf::of(&data, "/w/race"));
        let mut long = session("https://app.test");
        long.local = (0..400)
            .map(|i| (format!("k{i}"), "v".repeat(64)))
            .collect();
        let short = session("https://b.test");
        let (rounds, mut torn, mut failed) = (300, 0, 0);
        for _ in 0..rounds {
            let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
            let saves: Vec<_> = [long.clone(), short.clone()]
                .into_iter()
                .map(|s| {
                    let (shelf, barrier) = (shelf.clone(), barrier.clone());
                    std::thread::spawn(move || {
                        barrier.wait();
                        shelf.save("same", &s, true)
                    })
                })
                .collect();
            let said: Vec<_> = saves.into_iter().map(|t| t.join().unwrap()).collect();
            let got = shelf.load("same");
            if got != Ok(long.clone()) && got != Ok(short.clone()) {
                torn += 1;
            }
            failed += said.iter().filter(|s| s.is_err()).count();
        }
        let _ = std::fs::remove_dir_all(&data);
        assert_eq!(
            (torn, failed),
            (0, 0),
            "of {rounds} rounds, {torn} left a file neither save wrote, and {failed} saves failed"
        );
    }

    /// macOS folders ignore case by default: names apart only in case are one session, whatever
    /// the folder does.
    #[test]
    fn names_that_differ_only_in_case_are_one_session() {
        let data =
            std::env::temp_dir().join(format!("gitviber-sessions-case-{}", std::process::id()));
        let shelf = Shelf::of(&data, "/w/case");
        shelf
            .save("Prod", &session("https://prod.test"), false)
            .unwrap();
        let taken = shelf.save("prod", &session("http://localhost:3000"), false);
        let kept = shelf.load("PROD").map(|s| s.origin);
        shelf
            .save("prod", &session("http://localhost:3000"), true)
            .unwrap();
        let replaced = shelf.load("Prod").map(|s| s.origin);
        let names: Vec<String> = shelf.list().into_iter().map(|s| s.0).collect();
        let _ = std::fs::remove_dir_all(&data);
        assert!(taken.is_err(), "prod is Prod");
        assert_eq!(kept, Ok("https://prod.test".into()));
        assert_eq!(replaced, Ok("http://localhost:3000".into()));
        assert_eq!(names, ["prod"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_repositorys_worktrees_share_its_sessions() {
        let base =
            std::env::temp_dir().join(format!("gitviber-sessions-repo-{}", std::process::id()));
        let (main, linked, plain) = (base.join("main"), base.join("linked"), base.join("plain"));
        std::fs::create_dir_all(&main).unwrap();
        std::fs::create_dir_all(&plain).unwrap();
        let git = |args: &[&str]| {
            let ok = std::process::Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@example.test"])
                .args(args)
                .current_dir(&main)
                .output()
                .unwrap()
                .status
                .success();
            assert!(ok, "git {args:?}");
        };
        git(&["init", "-q"]);
        git(&["commit", "-q", "--allow-empty", "-m", "first"]);
        git(&["worktree", "add", "-q", "../linked"]);
        let key = |p: &Path| repository(&p.to_string_lossy()).unwrap();
        let shared = key(&main);
        assert_eq!(key(&linked), shared);
        assert_eq!(key(&main.join(".")), shared);
        // Outside a repository, the folder itself.
        assert_eq!(key(&plain), root_key(&plain.to_string_lossy()));
        // Outside it through a symlink: the folder it leads to.
        std::os::unix::fs::symlink(&plain, base.join("alias")).unwrap();
        assert_eq!(key(&base.join("alias")), key(&plain));
        // A folder git can't even start in isn't taken for one outside a repository, nor is a
        // worktree whose repository moved away.
        assert!(repository("/no/such/folder").is_err());
        std::fs::rename(&main, base.join("moved")).unwrap();
        assert!(repository(&linked.to_string_lossy()).is_err());
        let _ = std::fs::remove_dir_all(&base);
    }

    /// git answers a subfolder with a path relative to it (`../../.git`), and a symlinked one
    /// with its own spelling: both still reach the repository's sessions.
    #[cfg(unix)]
    #[test]
    fn a_pane_in_a_subfolder_or_through_a_symlink_keeps_to_its_repositorys_sessions() {
        let base =
            std::env::temp_dir().join(format!("gitviber-sessions-sub-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (main, deeper) = (base.join("main"), base.join("main/app/src"));
        std::fs::create_dir_all(&deeper).unwrap();
        let ok = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&main)
            .status()
            .unwrap()
            .success();
        assert!(ok, "git init");
        std::os::unix::fs::symlink(&main, base.join("alias")).unwrap();
        let key = |p: &Path| repository(&p.to_string_lossy()).unwrap();
        let shared = key(&main);
        assert_eq!(key(&deeper), shared);
        assert_eq!(key(&base.join("alias")), shared);
        assert_eq!(key(&base.join("alias/app")), shared);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn invalid_and_traversal_session_names_are_rejected() {
        let dir = crate::files::ScratchDir::new("sessions-names").unwrap();
        let shelf = Shelf::of(dir.path(), "/w/names");
        shelf
            .save("valid_1-a", &session("https://ok.test"), false)
            .unwrap();
        // Put a decoy JSON file in the parent directory to verify traversal cannot read/overwrite/delete it.
        let outside = shelf.dir.parent().unwrap().join("escape.json");
        std::fs::write(&outside, r#"{"keep":true}"#).unwrap();
        let long_name = "a".repeat(33);
        let bad_names = [
            "",
            ".",
            "..",
            "../escape",
            "../../etc/passwd",
            "sub/name",
            "sub\\name",
            ".hidden",
            "-flag",
            "has space",
            "null\0byte",
            "name.json",
            long_name.as_str(),
        ];
        for bad in bad_names {
            assert!(
                shelf.save(bad, &session("https://x.test"), true).is_err(),
                "save should reject {bad:?}"
            );
            assert!(shelf.load(bad).is_err(), "load should reject {bad:?}");
            assert!(shelf.delete(bad).is_err(), "delete should reject {bad:?}");
        }
        // Outside decoy file was never modified or removed.
        assert_eq!(
            std::fs::read_to_string(&outside).unwrap(),
            r#"{"keep":true}"#
        );
        assert_eq!(shelf.list().len(), 1);
    }

    #[test]
    fn corrupt_non_file_and_symlink_entries_are_handled_safely() {
        let dir = crate::files::ScratchDir::new("sessions-corrupt").unwrap();
        let shelf = Shelf::of(dir.path(), "/w/corrupt");
        shelf
            .save("good", &session("https://good.test"), false)
            .unwrap();
        // Corrupt JSON variants and stray temp part file.
        std::fs::write(shelf.dir.join("empty.json"), "").unwrap();
        std::fs::write(shelf.dir.join("truncated.json"), r#"{"origin":"https://a""#).unwrap();
        std::fs::write(shelf.dir.join("wrongshape.json"), r#"{"not_a_session":1}"#).unwrap();
        std::fs::write(shelf.dir.join(".good.deadbeef.part"), "{").unwrap();
        std::fs::write(shelf.dir.join(".hidden.json"), "{}").unwrap();
        // Directory masquerading as a session file.
        std::fs::create_dir(shelf.dir.join("adir.json")).unwrap();
        assert!(shelf.load("empty").is_err());
        assert!(shelf.load("truncated").is_err());
        assert!(shelf.load("wrongshape").is_err());
        assert!(shelf.load("adir").is_err());
        assert!(shelf.delete("adir").is_err());

        #[cfg(unix)]
        {
            // Symlink pointing at a valid session JSON outside the shelf must not be loaded/listed/deleted.
            let external = dir.path().join("external.json");
            let json = serde_json::to_string(&session("https://ext.test")).unwrap();
            std::fs::write(&external, json).unwrap();
            std::os::unix::fs::symlink(&external, shelf.dir.join("linked.json")).unwrap();
            assert!(shelf.load("linked").is_err());
            assert!(shelf.delete("linked").is_err());
            assert!(external.exists());
        }

        let listed: Vec<String> = shelf.list().into_iter().map(|(n, _)| n).collect();
        assert_eq!(listed, ["good"]);
    }

    #[test]
    fn cookie_non_finite_expires_and_malformed_database_records_are_safe() {
        let mut s = session("https://app.test");
        s.cookies[0].expires = Some(f64::NAN);
        let serialized = serde_json::to_string(&s).unwrap();
        let decoded: Session = serde_json::from_str(&serialized).unwrap();
        assert_eq!(decoded.cookies[0].expires, None);

        let db = Database {
            name: "db".into(),
            version: 1,
            stores: vec![
                serde_json::json!({}),
                serde_json::json!({"records": "not-an-array"}),
                serde_json::json!({"records": [1, 2, 3]}),
            ],
        };
        assert_eq!(db.records(), 3);
    }

    #[test]
    fn sessions_are_encrypted_at_rest_and_tamper_or_transplant_fails() {
        let dir = crate::files::ScratchDir::new("sessions-crypto").unwrap();
        let one = Shelf::of(dir.path(), "/w/one");
        let two = Shelf::of(dir.path(), "/w/two");
        let s = session("https://ads.google.com");
        one.save("gads", &s, false).unwrap();
        assert!(one.exists("gads"));
        assert!(!one.exists("other"));

        // Raw file on disk must NOT contain plaintext secrets or origin.
        let raw = std::fs::read_to_string(one.file("gads").unwrap()).unwrap();
        assert!(!raw.contains("s3cret"), "cookie value must be encrypted");
        assert!(!raw.contains("ads.google.com"), "origin must be encrypted");
        assert!(raw.contains(ALG_AES_256_GCM));
        assert_eq!(one.load("gads"), Ok(s.clone()));

        // Copying ciphertext to another session name or another repo must fail AAD verification.
        std::fs::write(one.file("renamed").unwrap(), &raw).unwrap();
        assert!(one.load("renamed").is_err());
        private_dirs(&two.dir).unwrap();
        std::fs::write(two.file("gads").unwrap(), &raw).unwrap();
        assert!(two.load("gads").is_err());

        // Tampering with ciphertext must fail authentication.
        let mut tampered: serde_json::Value = serde_json::from_str(&raw).unwrap();
        let ct = tampered["ct"].as_str().unwrap();
        let flipped = format!(
            "{}{}",
            if ct.starts_with('0') { '1' } else { '0' },
            &ct[1..]
        );
        tampered["ct"] = serde_json::Value::String(flipped);
        std::fs::write(one.file("gads").unwrap(), tampered.to_string()).unwrap();
        assert!(one.load("gads").is_err());

        // Legacy plaintext JSON still loads seamlessly.
        let legacy = serde_json::to_string(&s).unwrap();
        std::fs::write(one.file("legacy").unwrap(), &legacy).unwrap();
        assert_eq!(one.load("legacy"), Ok(s));
    }

    #[test]
    fn auto_session_name_keeps_explicit_names_and_slugs_default_tabs() {
        assert_eq!(auto_session_name("gads", "https://ads.google.com"), "gads");
        assert_eq!(auto_session_name("My_App", "https://example.com"), "my_app");
        assert_eq!(
            auto_session_name("t1", "https://ads.google.com"),
            "ads-google-com"
        );
        assert_eq!(
            auto_session_name("t42", "https://www.github.com"),
            "github-com"
        );
        assert_eq!(
            auto_session_name("t1", "http://localhost:3000"),
            "localhost"
        );
    }

    #[test]
    fn import_parses_browser_extension_playwright_and_native_json() {
        // Chrome / Firefox / Safari Cookie-Editor / EditThisCookie JSON array
        let ext_json = r#"[
            {
                "name": "SID",
                "value": "tok_123",
                "domain": ".google.com",
                "path": "/",
                "expirationDate": 1900000000.5,
                "secure": true,
                "httpOnly": true,
                "sameSite": "no_restriction"
            },
            {
                "name": "SESS",
                "value": "ephem",
                "domain": ".google.com",
                "path": "/ads",
                "session": true,
                "expirationDate": 1900000000000,
                "sameSite": "Lax"
            },
            {
                "name": "MS",
                "value": "millis",
                "domain": "ads.google.com",
                "expirationDate": 1900000000000,
                "sameSite": "Strict"
            },
            { "name": "", "domain": ".google.com" }
        ]"#;
        let (s, skipped) = parse_import_json(ext_json, None, 1234).unwrap();
        assert_eq!(skipped, 1);
        assert_eq!(s.origin, "https://google.com");
        assert_eq!(s.saved, 1234);
        assert_eq!(s.cookies.len(), 3);
        assert!(s.cookies[0].http_only);
        assert_eq!(s.cookies[0].same_site.as_deref(), Some("none"));
        assert_eq!(s.cookies[1].expires, None);
        assert_eq!(s.cookies[1].same_site.as_deref(), Some("lax"));
        assert_eq!(s.cookies[2].expires, Some(1_900_000_000.0));
        assert_eq!(s.cookies[2].same_site.as_deref(), Some("strict"));

        // Explicit --origin override
        let (s2, _) =
            parse_import_json(ext_json, Some("https://ads.google.com/aw/overview"), 1234).unwrap();
        assert_eq!(s2.origin, "https://ads.google.com");

        // Playwright storageState
        let pw_json = r#"{
            "cookies": [
                { "name": "auth", "value": "pw", "domain": "app.test", "path": "/", "expires": -1, "httpOnly": true, "secure": true, "sameSite": "Lax" }
            ],
            "origins": [
                { "origin": "https://app.test", "localStorage": [{ "name": "jwt", "value": "xyz" }] }
            ]
        }"#;
        let (pw, skipped) = parse_import_json(pw_json, None, 5678).unwrap();
        assert_eq!(skipped, 0);
        assert_eq!(pw.origin, "https://app.test");
        assert_eq!(pw.cookies.len(), 1);
        assert_eq!(pw.cookies[0].expires, None);
        assert_eq!(pw.local, vec![("jwt".into(), "xyz".into())]);

        // Reject non-web origin and invalid JSON
        assert!(parse_import_json(ext_json, Some("file:///etc/passwd"), 0).is_err());
        assert!(parse_import_json("not json", None, 0).is_err());
        assert!(parse_import_json("[]", None, 0).is_err());
    }

    #[test]
    fn global_sessions_are_shared_across_repos_with_project_precedence_and_safe_promotion() {
        let dir = crate::files::ScratchDir::new("sessions-global").unwrap();
        let proj_a = Shelf::of(dir.path(), "/w/repo-a");
        let proj_b = Shelf::of(dir.path(), "/w/repo-b");
        let global = Shelf::global(dir.path());
        assert!(global.is_global());
        assert!(!proj_a.is_global());

        let gads = session("https://ads.google.com");
        let local_a = session("http://localhost:3000");

        // Save in repo-a, then promote to global: repo-b sees it automatically.
        proj_a.save("gads", &gads, false).unwrap();
        proj_a.save("admin", &local_a, false).unwrap();
        assert_eq!(exists_any(&proj_b, &global, "gads"), None);

        proj_a.move_to("gads", &global, false).unwrap();
        assert!(!proj_a.exists("gads"));
        assert!(global.exists("gads"));
        assert_eq!(exists_any(&proj_a, &global, "gads"), Some(Scope::Global));
        assert_eq!(exists_any(&proj_b, &global, "gads"), Some(Scope::Global));
        assert_eq!(
            load_any(&proj_b, &global, "gads"),
            Ok((gads.clone(), Scope::Global))
        );

        // Copying raw ciphertext from global into a project shelf must fail AEAD AAD check.
        let raw_global = std::fs::read_to_string(global.file("gads").unwrap()).unwrap();
        private_dirs(&proj_b.dir).unwrap();
        std::fs::write(proj_b.file("gads").unwrap(), &raw_global).unwrap();
        assert!(proj_b.load("gads").is_err());
        proj_b.delete("gads").unwrap();

        // Project session of the same name overrides global in that project without touching global.
        let override_s = session("https://sandbox.ads.google.com");
        proj_a.save("gads", &override_s, false).unwrap();
        assert_eq!(
            load_any(&proj_a, &global, "gads"),
            Ok((override_s.clone(), Scope::Project))
        );
        assert_eq!(
            load_any(&proj_b, &global, "gads"),
            Ok((gads.clone(), Scope::Global))
        );

        // move_to refuses overwrite unless force is true, leaving source intact.
        assert!(proj_a.move_to("gads", &global, false).is_err());
        assert!(proj_a.exists("gads"));
        assert_eq!(global.load("gads"), Ok(gads));
        proj_a.move_to("gads", &global, true).unwrap();
        assert!(!proj_a.exists("gads"));
        assert_eq!(global.load("gads"), Ok(override_s.clone()));

        // list_all combines project + global sorted deterministically.
        let listed: Vec<(String, Scope)> = list_all(&proj_a, &global)
            .into_iter()
            .map(|(n, sc, _)| (n, sc))
            .collect();
        assert_eq!(
            listed,
            vec![
                ("admin".into(), Scope::Project),
                ("gads".into(), Scope::Global),
            ]
        );

        // Demote back from global to repo-b: disappears from global and repo-a.
        global.move_to("gads", &proj_b, false).unwrap();
        assert!(!global.exists("gads"));
        assert_eq!(exists_any(&proj_a, &global, "gads"), None);
        assert_eq!(
            load_any(&proj_b, &global, "gads"),
            Ok((override_s, Scope::Project))
        );

        // Clear Browsing Data wipes both project and global shelves.
        Shelf::clear_all(dir.path()).unwrap();
        assert!(list_all(&proj_a, &global).is_empty());
        assert!(list_all(&proj_b, &global).is_empty());
    }
}
