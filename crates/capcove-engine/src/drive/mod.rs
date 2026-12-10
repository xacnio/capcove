mod api;
mod auth;
pub mod youtube;

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Mutex;
use zeroize::{Zeroize, ZeroizeOnDrop};

pub(super) const AUTH_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
pub(super) const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
pub(super) const API: &str = "https://www.googleapis.com/drive/v3";
pub(super) const UPLOAD_API: &str = "https://www.googleapis.com/upload/drive/v3";

/// Shared client for Drive/YouTube calls. Only a connect timeout is set, since
/// transfer bodies can run for minutes.
fn build_http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(15))
        .build()
        .unwrap_or_default()
}

// Token structs

/// Full in-memory token set, wiped from the heap on drop.
#[derive(Debug, Clone, Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
pub struct Tokens {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_at: i64,
    pub account_email: Option<String>,
    #[serde(default)]
    pub account_name: Option<String>,
    /// Stored in the plain photo cache file, not sensitive.
    #[serde(default)]
    pub account_photo: Option<String>,
}

// Tokens go to the OS credential store (Credential Manager on Windows, `keyring`
// elsewhere), falling back to a plain local file when none is reachable.

/// `slot` names the credential entry: "google-tokens" for the main account,
/// "youtube-tokens" for the optional YouTube channel.
pub(super) fn token_store_write(slot: &str, data: &[u8], fallback_path: &std::path::Path) -> anyhow::Result<()> {
    platform::write(slot, data, fallback_path)
}

pub(super) fn token_store_read(slot: &str, fallback_path: &std::path::Path) -> anyhow::Result<Vec<u8>> {
    platform::read(slot, fallback_path)
}

pub(super) fn token_store_delete(slot: &str, fallback_path: &std::path::Path) {
    platform::delete(slot, fallback_path);
}

pub(super) const MAIN_TOKEN_SLOT: &str = "google-tokens";
pub(super) const YT_TOKEN_SLOT: &str = "youtube-tokens";

// Windows: Credential Manager

#[cfg(target_os = "windows")]
mod platform {
    use anyhow::Result;
    use std::path::Path;
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::Security::Credentials::{
        CredDeleteW, CredFree, CredReadW, CredWriteW,
        CREDENTIALW, CRED_FLAGS, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC,
    };

    // Generic credential target names, one per token slot.

    // Max blob for CRED_TYPE_GENERIC: 5 * 512 = 2560 bytes.
    const CRED_MAX_BLOB: usize = 2560;

    fn target_for(slot: &str) -> String {
        format!("Capcove/{slot}")
    }

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn write(slot: &str, data: &[u8], _fallback_path: &Path) -> Result<()> {
        if data.len() > CRED_MAX_BLOB {
            anyhow::bail!(
                "token data too large for Credential Manager ({} bytes, max {})",
                data.len(),
                CRED_MAX_BLOB
            );
        }
        let target = to_wide(&target_for(slot));
        let username = to_wide(slot);
        unsafe {
            let cred = CREDENTIALW {
                Flags: CRED_FLAGS(0),
                Type: CRED_TYPE_GENERIC,
                TargetName: PWSTR(target.as_ptr() as *mut u16),
                Comment: PWSTR::null(),
                CredentialBlobSize: data.len() as u32,
                CredentialBlob: data.as_ptr() as *mut u8,
                Persist: CRED_PERSIST_LOCAL_MACHINE,
                AttributeCount: 0,
                Attributes: std::ptr::null_mut(),
                TargetAlias: PWSTR::null(),
                UserName: PWSTR(username.as_ptr() as *mut u16),
                ..Default::default()
            };
            CredWriteW(&cred, 0)
                .map_err(|e| anyhow::anyhow!("CredWriteW failed: {e}"))?;
        }
        Ok(())
    }

    pub fn read(slot: &str, _fallback_path: &Path) -> Result<Vec<u8>> {
        read_target(&target_for(slot))
    }

    fn read_target(target_name: &str) -> Result<Vec<u8>> {
        let target = to_wide(target_name);
        unsafe {
            let mut pcred: *mut CREDENTIALW = std::ptr::null_mut();
            CredReadW(PCWSTR(target.as_ptr()), CRED_TYPE_GENERIC, 0, &mut pcred)
                .map_err(|e| anyhow::anyhow!("CredReadW failed: {e}"))?;
            let cred = &*pcred;
            let data = std::slice::from_raw_parts(
                cred.CredentialBlob,
                cred.CredentialBlobSize as usize,
            )
            .to_vec();
            CredFree(pcred as *const core::ffi::c_void);
            Ok(data)
        }
    }

    pub fn delete(slot: &str, _fallback_path: &Path) {
        let target = to_wide(&target_for(slot));
        unsafe {
            let _ = CredDeleteW(PCWSTR(target.as_ptr()), CRED_TYPE_GENERIC, 0);
        }
    }
}

// Non-Windows: OS credential store via the `keyring` crate.

#[cfg(not(target_os = "windows"))]
mod platform {
    use anyhow::Result;
    use keyring::Entry;
    use std::path::Path;

    const SERVICE: &str = "Capcove";

    fn entry(slot: &str) -> keyring::Result<Entry> {
        Entry::new(SERVICE, slot)
    }

    pub fn write(slot: &str, data: &[u8], fallback_path: &Path) -> Result<()> {
        match entry(slot).and_then(|e| e.set_secret(data)) {
            Ok(()) => Ok(()),
            Err(e) => {
                log::warn!("no OS credential store available ({e}); storing tokens in a local file instead");
                write_fallback(data, fallback_path)
            }
        }
    }

    pub fn read(slot: &str, fallback_path: &Path) -> Result<Vec<u8>> {
        match entry(slot).and_then(|e| e.get_secret()) {
            Ok(data) => Ok(data),
            Err(keyring::Error::NoEntry) => read_fallback(fallback_path),
            Err(e) => {
                log::warn!("no OS credential store available ({e}); reading tokens from a local file instead");
                read_fallback(fallback_path)
            }
        }
    }

    pub fn delete(slot: &str, fallback_path: &Path) {
        if let Ok(e) = entry(slot) {
            let _ = e.delete_credential();
        }
        let _ = std::fs::remove_file(fallback_path);
    }

    fn write_fallback(data: &[u8], path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, data)?;
        Ok(())
    }

    fn read_fallback(path: &Path) -> Result<Vec<u8>> {
        Ok(std::fs::read(path)?)
    }
}

// Other types

#[derive(Deserialize)]
pub(super) struct TokenResponse {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_in: i64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DriveFile {
    pub id: String,
    pub name: String,
    #[serde(rename = "createdTime")]
    pub created_time: Option<String>,
    #[serde(rename = "webViewLink")]
    pub web_view_link: Option<String>,
    pub size: Option<String>,
    #[serde(rename = "mimeType")]
    pub mime_type: Option<String>,
    #[serde(rename = "videoMediaMetadata")]
    pub video_media_metadata: Option<VideoMediaMetadata>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct VideoMediaMetadata {
    pub width: Option<u32>,
    pub height: Option<u32>,
    #[serde(rename = "durationMillis")]
    pub duration_millis: Option<String>,
}

/// Makes a filename compatible with all platforms.
pub fn sanitize_filename(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for ch in name.chars() {
        match ch {
            '\\' | '/' | ':' | '*' | '?' | '<' | '>' | '|' => out.push('_'),
            '"' => out.push('_'),
            c if (c as u32) < 32 || c as u32 == 127 => out.push('_'),
            '\u{200B}' | '\u{200C}' | '\u{200D}' | '\u{FEFF}' | '\u{00AD}' => {}
            '\u{2018}' | '\u{2019}' => out.push('\''),
            '\u{201C}' | '\u{201D}' => out.push('"'),
            c => out.push(c),
        }
    }
    let trimmed = out.trim_end_matches(|c: char| c == '.' || c == ' ');
    let trimmed = trimmed.trim_start_matches(' ');
    if trimmed.is_empty() { "file".to_string() } else { trimmed.to_string() }
}

// DriveClient

pub struct DriveClient {
    pub(super) http: reqwest::Client,
    /// Fallback token file path, used only off Windows.
    pub(super) tokens_file_path: PathBuf,
    /// Fallback path for the optional dedicated YouTube-channel token.
    pub(super) yt_tokens_file_path: PathBuf,
    /// Profile photo: large base64 blob, not sensitive, stored plain.
    pub(super) photo_cache_path: PathBuf,
    /// Disk cache for the Drive file list (cache/drive_list.json).
    pub(super) drive_list_cache_path: PathBuf,
    pub(super) tokens: Mutex<Option<Tokens>>,
    /// Never reads the real stored sign-in.
    pub(super) isolated: bool,
    /// Optional second OAuth identity used only for YouTube calls, so uploads and
    /// streams can target another channel. `None` means YouTube uses the main token.
    pub(super) yt_tokens: Mutex<Option<Tokens>>,
    pub(super) folder_id: Mutex<Option<String>>,
    pub(super) folder_init_lock: tokio::sync::Mutex<()>,
    /// Serializes `ensure_subfolder`'s find-or-create, since Drive allows duplicate
    /// names under one parent.
    pub(super) subfolder_init_lock: tokio::sync::Mutex<()>,
    pub(super) cached_files: Mutex<Option<(Vec<(DriveFile, String)>, std::time::Instant)>>,
    /// `ensure_subfolder` results keyed by `"{parent_id}/{name}"`.
    pub(super) subfolder_cache: Mutex<std::collections::HashMap<String, String>>,
    /// Set while `authorize()` waits for the browser redirect, so it can be cancelled.
    pub(super) auth_cancel: Mutex<Option<std::sync::Arc<std::sync::atomic::AtomicBool>>>,
    /// Set by `refresh_capacity` once Drive is about 90% full; the upload worker holds
    /// off while set. Cached quota and check time avoid hammering the quota API.
    pub(super) over_capacity: std::sync::atomic::AtomicBool,
    pub(super) quota_cache: Mutex<Option<((Option<u64>, u64), std::time::Instant)>>,
}

fn read_tokens(slot: &str, fallback_path: &std::path::Path) -> Option<Tokens> {
    token_store_read(slot, fallback_path).ok().and_then(|mut bytes| {
        let result = serde_json::from_slice::<Tokens>(&bytes).ok();
        bytes.zeroize();
        result
    })
}

impl DriveClient {
    pub fn new(config_dir: PathBuf) -> Self {
        let tokens_file_path      = config_dir.join("tokens.dat");
        let yt_tokens_file_path   = config_dir.join("yt_tokens.dat");
        let photo_cache_path      = config_dir.join("profile_photo.cache");
        let drive_list_cache_path = config_dir.join("cache").join("drive_list.json");

        let tokens = read_tokens(MAIN_TOKEN_SLOT, &tokens_file_path).map(|mut t| {
            t.account_photo = std::fs::read_to_string(&photo_cache_path).ok();
            t
        });
        let yt_tokens = read_tokens(YT_TOKEN_SLOT, &yt_tokens_file_path);

        Self {
            http: build_http_client(),
            tokens_file_path,
            yt_tokens_file_path,
            photo_cache_path,
            drive_list_cache_path,
            tokens: Mutex::new(tokens),
            isolated: false,
            yt_tokens: Mutex::new(yt_tokens),
            folder_id: Mutex::new(None),
            folder_init_lock: tokio::sync::Mutex::new(()),
            subfolder_init_lock: tokio::sync::Mutex::new(()),
            cached_files: Mutex::new(None),
            subfolder_cache: Mutex::new(std::collections::HashMap::new()),
            auth_cancel: Mutex::new(None),
            over_capacity: std::sync::atomic::AtomicBool::new(false),
            quota_cache: Mutex::new(None),
        }
    }

    /// Like `new`, but never reads saved tokens. The Credential Manager slot is
    /// machine-wide, so an isolated config dir alone would still expose the real account.
    #[cfg(debug_assertions)]
    pub fn new_isolated(config_dir: PathBuf) -> Self {
        Self {
            http: build_http_client(),
            tokens_file_path: config_dir.join("tokens.dat"),
            yt_tokens_file_path: config_dir.join("yt_tokens.dat"),
            photo_cache_path: config_dir.join("profile_photo.cache"),
            drive_list_cache_path: config_dir.join("cache").join("drive_list.json"),
            tokens: Mutex::new(None),
            isolated: true,
            yt_tokens: Mutex::new(None),
            folder_id: Mutex::new(None),
            folder_init_lock: tokio::sync::Mutex::new(()),
            subfolder_init_lock: tokio::sync::Mutex::new(()),
            cached_files: Mutex::new(None),
            subfolder_cache: Mutex::new(std::collections::HashMap::new()),
            auth_cancel: Mutex::new(None),
            over_capacity: std::sync::atomic::AtomicBool::new(false),
            quota_cache: Mutex::new(None),
        }
    }

    /// Re-reads the stored sign-in after another part of the app connected or disconnected.
    pub fn reload_tokens(&self) {
        if self.isolated {
            return;
        }
        let tokens = read_tokens(MAIN_TOKEN_SLOT, &self.tokens_file_path).map(|mut t| {
            t.account_photo = std::fs::read_to_string(&self.photo_cache_path).ok();
            t
        });
        let same_account = self.account_email() == tokens.as_ref().and_then(|t| t.account_email.clone());
        *self.tokens.lock().unwrap() = tokens;
        *self.yt_tokens.lock().unwrap() = read_tokens(YT_TOKEN_SLOT, &self.yt_tokens_file_path);
        if !same_account {
            *self.folder_id.lock().unwrap() = None;
            self.subfolder_cache.lock().unwrap().clear();
            self.clear_cache();
        }
    }

    /// Interrupts an in-flight `authorize()`, e.g. when the browser tab was closed
    /// without finishing.
    pub fn cancel_authorize(&self) {
        if let Some(flag) = self.auth_cancel.lock().unwrap().as_ref() {
            flag.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }

    pub fn is_connected(&self) -> bool {
        self.tokens.lock().unwrap().is_some()
    }

    pub fn account_email(&self) -> Option<String> {
        self.tokens.lock().unwrap().as_ref().and_then(|t| t.account_email.clone())
    }

    /// Account owning the connected YouTube channel: the channel token's email if set,
    /// else the main account's. Used to pin Studio links to the right account.
    pub fn youtube_account_email(&self) -> Option<String> {
        self.yt_tokens.lock().unwrap().as_ref()
            .and_then(|t| t.account_email.clone())
            .or_else(|| self.account_email())
    }

    pub fn account_name(&self) -> Option<String> {
        self.tokens.lock().unwrap().as_ref().and_then(|t| t.account_name.clone())
    }

    pub fn account_photo(&self) -> Option<String> {
        self.tokens.lock().unwrap().as_ref().and_then(|t| t.account_photo.clone())
    }

    // No server-side revocation: revoking kills the whole grant, which would also
    // invalidate the other token sharing the client id.

    pub fn disconnect(&self) {
        *self.tokens.lock().unwrap() = None; // ZeroizeOnDrop fires here
        *self.folder_id.lock().unwrap() = None;
        self.subfolder_cache.lock().unwrap().clear();
        token_store_delete(MAIN_TOKEN_SLOT, &self.tokens_file_path);
        let _ = std::fs::remove_file(&self.photo_cache_path);
        let _ = std::fs::remove_file(&self.drive_list_cache_path);
        // A dedicated YouTube token makes no sense without the main account.
        self.disconnect_youtube();
        self.clear_cache();
    }

    /// Whether a dedicated YouTube-channel token is connected (uploads and
    /// streams target it instead of the main account's channel).
    pub fn youtube_dedicated(&self) -> bool {
        self.yt_tokens.lock().unwrap().is_some()
    }

    /// Drops the dedicated YouTube token; YouTube features stay off until reconnected.
    pub fn disconnect_youtube(&self) {
        *self.yt_tokens.lock().unwrap() = None; // ZeroizeOnDrop fires here
        token_store_delete(YT_TOKEN_SLOT, &self.yt_tokens_file_path);
    }

    pub fn clear_cache(&self) {
        *self.cached_files.lock().unwrap() = None;
    }

    /// Drops one file from the in-memory Drive list cache after a delete. Drive's own
    /// `files.list` lags a delete, so a refetch could still return the file.
    pub fn forget_cached_file(&self, drive_id: &str) {
        if let Some((files, _)) = self.cached_files.lock().unwrap().as_mut() {
            files.retain(|(f, _)| f.id != drive_id);
        }
    }

    pub fn clear_folder_id(&self) {
        *self.folder_id.lock().unwrap() = None;
        self.subfolder_cache.lock().unwrap().clear();
    }
}

pub(super) fn urlencode(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}
