//! Google account connection, sharing the recorder's token store: tokens live
//! in the Windows Credential Manager under the same names.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

mod embedded {
    include!(concat!(env!("OUT_DIR"), "/credentials.rs"));
}

const AUTH_URL: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const API: &str = "https://www.googleapis.com/drive/v3";
const MAIN_SLOT: &str = "google-tokens";
const YOUTUBE_SLOT: &str = "youtube-tokens";
const DRIVE_SCOPE: &str = "https://www.googleapis.com/auth/drive.file";
const YOUTUBE_SCOPE: &str = "https://www.googleapis.com/auth/youtube.upload https://www.googleapis.com/auth/youtube https://www.googleapis.com/auth/userinfo.email";

type Result<T> = std::result::Result<T, String>;

fn config_dir() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("APPDATA")?).join("dev.xacnio.capcove"))
}

#[derive(Serialize, Deserialize)]
struct Tokens {
    access_token: String,
    refresh_token: String,
    expires_at: i64,
    account_email: Option<String>,
    #[serde(default)]
    account_name: Option<String>,
    #[serde(default)]
    account_photo: Option<String>,
}

impl Drop for Tokens {
    fn drop(&mut self) {
        wipe(std::mem::take(&mut self.access_token).into_bytes());
        wipe(std::mem::take(&mut self.refresh_token).into_bytes());
    }
}

fn wipe(mut bytes: Vec<u8>) {
    bytes.iter_mut().for_each(|b| unsafe { std::ptr::write_volatile(b, 0) });
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

mod store {
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::Security::Credentials::{
        CredDeleteW, CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC,
    };

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain([0]).collect()
    }

    pub fn read(slot: &str) -> Option<Vec<u8>> {
        let target = wide(&format!("Capcove/{slot}"));
        unsafe {
            let mut cred: *mut CREDENTIALW = std::ptr::null_mut();
            CredReadW(PCWSTR(target.as_ptr()), CRED_TYPE_GENERIC, 0, &mut cred).ok()?;
            let data = std::slice::from_raw_parts((*cred).CredentialBlob, (*cred).CredentialBlobSize as usize).to_vec();
            CredFree(cred as *const core::ffi::c_void);
            Some(data)
        }
    }

    pub fn write(slot: &str, data: &[u8]) -> Result<(), String> {
        let target = wide(&format!("Capcove/{slot}"));
        let user = wide(slot);
        let cred = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: PWSTR(target.as_ptr() as *mut u16),
            CredentialBlobSize: data.len() as u32,
            CredentialBlob: data.as_ptr() as *mut u8,
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            UserName: PWSTR(user.as_ptr() as *mut u16),
            ..Default::default()
        };
        unsafe { CredWriteW(&cred, 0) }.map_err(|err| format!("Could not save the sign-in: {err}"))
    }

    pub fn delete(slot: &str) {
        let target = wide(&format!("Capcove/{slot}"));
        unsafe {
            let _ = CredDeleteW(PCWSTR(target.as_ptr()), CRED_TYPE_GENERIC, 0);
        }
    }
}

fn load(slot: &str) -> Option<Tokens> {
    let bytes = store::read(slot)?;
    let tokens = serde_json::from_slice(&bytes).ok();
    wipe(bytes);
    tokens
}

fn save(slot: &str, tokens: &Tokens) -> Result<()> {
    let bytes = serde_json::to_vec(tokens).map_err(|err| err.to_string())?;
    let result = store::write(slot, &bytes);
    wipe(bytes);
    result
}

#[derive(Clone)]
pub struct Account {
    pub email: Option<String>,
    pub name: Option<String>,
    /// A separate YouTube channel token is connected.
    pub youtube: bool,
}

pub fn account() -> Option<Account> {
    let tokens = load(MAIN_SLOT)?;
    Some(Account {
        email: tokens.account_email.clone(),
        name: tokens.account_name.clone(),
        youtube: store::read(YOUTUBE_SLOT).map(wipe).is_some(),
    })
}

/// Avatar bytes cached at connect time.
pub fn photo() -> Option<Vec<u8>> {
    let url = std::fs::read_to_string(config_dir()?.join("profile_photo.cache")).ok()?;
    base64_decode(url.split_once("base64,")?.1)
}

fn unmask(data: &[u8]) -> String {
    data.iter().zip(embedded::KEY.iter().cycle()).map(|(b, k)| (b ^ k) as char).collect()
}

pub fn has_builtin_credentials() -> bool {
    !embedded::CLIENT_ID.is_empty()
}

#[derive(Clone)]
pub struct Client {
    id: String,
    secret: String,
}

impl Client {
    /// The custom OAuth client when one is set, otherwise the built-in one.
    pub fn new(custom_id: &str, custom_secret: &str) -> Self {
        let id = custom_id.trim();
        let secret = custom_secret.trim();
        Client {
            id: if id.is_empty() { unmask(embedded::CLIENT_ID) } else { id.to_owned() },
            secret: if secret.is_empty() { unmask(embedded::CLIENT_SECRET) } else { secret.to_owned() },
        }
    }

    pub fn is_usable(&self) -> bool {
        !self.id.is_empty() && !self.secret.is_empty()
    }
}

fn error_text(err: ureq::Error) -> String {
    match err {
        ureq::Error::Status(code, resp) => {
            let body = resp.into_string().unwrap_or_default();
            let message = serde_json::from_str::<Value>(&body)
                .ok()
                .and_then(|v| v["error"]["message"].as_str().or(v["error_description"].as_str()).map(str::to_owned));
            format!("{code}: {}", message.unwrap_or(body))
        }
        other => other.to_string(),
    }
}

fn json(resp: ureq::Response) -> Result<Value> {
    serde_json::from_str(&resp.into_string().map_err(|err| err.to_string())?).map_err(|err| err.to_string())
}

fn get(url: &str, token: &str, query: &[(&str, &str)]) -> Result<Value> {
    let mut request = ureq::get(url).timeout(Duration::from_secs(20)).set("Authorization", &format!("Bearer {token}"));
    for (key, value) in query {
        request = request.query(key, value);
    }
    json(request.call().map_err(error_text)?)
}

fn download(url: &str) -> Option<(Vec<u8>, String)> {
    let resp = ureq::get(url).timeout(Duration::from_secs(20)).call().ok()?;
    let mime = resp.header("content-type").unwrap_or("image/jpeg").to_owned();
    let mut bytes = Vec::new();
    resp.into_reader().take(8 << 20).read_to_end(&mut bytes).ok()?;
    Some((bytes, mime))
}

/// A valid access token for `slot`, refreshed and stored back when expired.
fn access_token(client: &Client, slot: &str) -> Result<String> {
    let mut tokens = load(slot).ok_or("Google account not connected")?;
    if tokens.expires_at > now() {
        return Ok(tokens.access_token.clone());
    }
    let resp = ureq::post(TOKEN_URL)
        .timeout(Duration::from_secs(20))
        .send_form(&[
            ("client_id", client.id.as_str()),
            ("client_secret", client.secret.as_str()),
            ("refresh_token", tokens.refresh_token.as_str()),
            ("grant_type", "refresh_token"),
        ])
        .map_err(|err| format!("Token refresh failed, reconnect the account ({})", error_text(err)))?;
    let body = json(resp)?;
    tokens.access_token = body["access_token"].as_str().ok_or("Token refresh failed")?.to_owned();
    tokens.expires_at = now() + body["expires_in"].as_i64().unwrap_or(3600) - 60;
    save(slot, &tokens)?;
    Ok(tokens.access_token.clone())
}

pub fn random_bytes(len: usize) -> Vec<u8> {
    use windows::Win32::Security::Cryptography::{BCryptGenRandom, BCRYPT_ALG_HANDLE, BCRYPT_USE_SYSTEM_PREFERRED_RNG};
    let mut bytes = vec![0u8; len];
    unsafe {
        let _ = BCryptGenRandom(BCRYPT_ALG_HANDLE::default(), &mut bytes, BCRYPT_USE_SYSTEM_PREFERRED_RNG);
    }
    bytes
}

fn sha256(data: &[u8]) -> [u8; 32] {
    use windows::Win32::Security::Cryptography::{BCryptHash, BCRYPT_SHA256_ALG_HANDLE};
    let mut out = [0u8; 32];
    unsafe {
        let _ = BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, data, &mut out);
    }
    out
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn base64(data: &[u8], url_safe: bool) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |acc, (i, &b)| acc | ((b as u32) << (16 - 8 * i)));
        for i in 0..=chunk.len() {
            let ch = B64[((n >> (18 - 6 * i)) & 63) as usize];
            out.push(match (url_safe, ch) {
                (true, b'+') => '-',
                (true, b'/') => '_',
                _ => ch as char,
            });
        }
        if !url_safe {
            (chunk.len()..3).for_each(|_| out.push('='));
        }
    }
    out
}

fn base64_decode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for byte in text.bytes() {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            _ => continue,
        };
        acc = (acc << 6) | value as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    (!out.is_empty()).then_some(out)
}

fn urlencode(text: &str) -> String {
    text.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// A browser sign-in waiting for Google's redirect to the loopback port.
pub struct Authorization {
    pub url: String,
    listener: TcpListener,
    redirect: String,
    verifier: String,
    state: String,
    youtube: bool,
}

/// Prepares the consent URL for the main account (Drive) or a YouTube channel.
pub fn authorize(client: &Client, youtube: bool, login_hint: Option<&str>) -> Result<Authorization> {
    if !client.is_usable() {
        return Err("No Google OAuth client is set. Enter your own client ID and secret below.".into());
    }
    let verifier = base64(&random_bytes(48), true);
    let challenge = base64(&sha256(verifier.as_bytes()), true);
    let state = base64(&random_bytes(12), true);
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|err| err.to_string())?;
    let redirect = format!("http://127.0.0.1:{}", listener.local_addr().map_err(|err| err.to_string())?.port());
    let scope = if youtube { YOUTUBE_SCOPE } else { DRIVE_SCOPE };
    let mut url = format!(
        "{AUTH_URL}?client_id={}&redirect_uri={}&response_type=code&scope={}&code_challenge={challenge}&code_challenge_method=S256&state={state}&access_type=offline&prompt=consent",
        urlencode(&client.id),
        urlencode(&redirect),
        urlencode(scope),
    );
    if let Some(hint) = login_hint {
        url.push_str(&format!("&login_hint={}", urlencode(hint)));
    }
    Ok(Authorization { url, listener, redirect, verifier, state, youtube })
}

impl Authorization {
    /// Waits for the browser redirect, exchanges the code and stores the tokens.
    pub fn finish(self, client: &Client, cancel: &AtomicBool) -> Result<()> {
        let code = self.wait_for_code(cancel)?;
        let resp = ureq::post(TOKEN_URL)
            .timeout(Duration::from_secs(20))
            .send_form(&[
                ("client_id", client.id.as_str()),
                ("client_secret", client.secret.as_str()),
                ("code", code.as_str()),
                ("code_verifier", self.verifier.as_str()),
                ("grant_type", "authorization_code"),
                ("redirect_uri", self.redirect.as_str()),
            ])
            .map_err(|err| format!("Sign-in failed: {}", error_text(err)))?;
        let body = json(resp)?;
        let mut tokens = Tokens {
            access_token: body["access_token"].as_str().ok_or("Sign-in failed: no access token")?.to_owned(),
            refresh_token: body["refresh_token"].as_str().ok_or("Sign-in failed: no refresh token")?.to_owned(),
            expires_at: now() + body["expires_in"].as_i64().unwrap_or(3600) - 60,
            account_email: None,
            account_name: None,
            account_photo: None,
        };
        if self.youtube {
            tokens.account_email = get("https://www.googleapis.com/oauth2/v2/userinfo", &tokens.access_token, &[])
                .ok()
                .and_then(|info| info["email"].as_str().map(str::to_owned));
            return save(YOUTUBE_SLOT, &tokens);
        }

        let user = get(&format!("{API}/about"), &tokens.access_token, &[("fields", "user(emailAddress,displayName,photoLink)")])
            .map(|about| about["user"].clone())
            .unwrap_or_default();
        tokens.account_email = user["emailAddress"].as_str().map(str::to_owned);
        tokens.account_name = user["displayName"].as_str().map(str::to_owned);
        let photo = user["photoLink"].as_str().and_then(|link| {
            let base = link.rfind("=s").map_or(link, |pos| &link[..pos]);
            download(&format!("{base}=s96"))
        });
        if let Some(path) = config_dir().map(|dir| dir.join("profile_photo.cache")) {
            match photo {
                Some((bytes, mime)) => {
                    let _ = std::fs::write(path, format!("data:{mime};base64,{}", base64(&bytes, false)));
                }
                None => {
                    let _ = std::fs::remove_file(path);
                }
            }
        }
        save(MAIN_SLOT, &tokens)
    }

    fn wait_for_code(&self, cancel: &AtomicBool) -> Result<String> {
        self.listener.set_nonblocking(true).map_err(|err| err.to_string())?;
        let deadline = Instant::now() + Duration::from_secs(300);
        let mut stream = loop {
            if cancel.load(Ordering::Relaxed) {
                return Err("cancelled".into());
            }
            if Instant::now() >= deadline {
                return Err("Timed out waiting for browser approval".into());
            }
            match self.listener.accept() {
                Ok((stream, _)) => break stream,
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(200)),
                Err(err) => return Err(err.to_string()),
            }
        };
        let _ = stream.set_nonblocking(false);
        let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
        let mut buf = [0u8; 4096];
        let n = stream.read(&mut buf).map_err(|err| err.to_string())?;
        let request = String::from_utf8_lossy(&buf[..n]);
        let path = request.lines().next().and_then(|line| line.split_whitespace().nth(1)).unwrap_or_default();
        let query = path.split_once('?').map_or("", |(_, q)| q);
        let param = |name: &str| query.split('&').filter_map(|pair| pair.split_once('=')).find(|(k, _)| *k == name).map(|(_, v)| v.to_owned());

        let body = "<html><body style=\"font-family:sans-serif;background:#1e1e1e;color:#eee;display:flex;align-items:center;justify-content:center;height:100vh\"><div><h2>Capcove connected \u{2713}</h2><p>You can close this window.</p></div></body></html>";
        let _ = stream.write_all(
            format!("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
                .as_bytes(),
        );
        if param("state").as_deref() != Some(self.state.as_str()) {
            return Err("Sign-in failed: state mismatch".into());
        }
        param("code").ok_or_else(|| "Sign-in was denied".into())
    }
}

/// Forgets the account locally, including the YouTube channel.
pub fn disconnect() {
    store::delete(MAIN_SLOT);
    if let Some(dir) = config_dir() {
        let _ = std::fs::remove_file(dir.join("profile_photo.cache"));
        let _ = std::fs::remove_file(dir.join("cache").join("drive_list.json"));
    }
    disconnect_youtube();
}

pub fn disconnect_youtube() {
    store::delete(YOUTUBE_SLOT);
}

pub struct Folder {
    pub name: String,
    pub empty: bool,
    /// Holds files named like Capcove recordings.
    pub capcove: bool,
}

/// "2024-05-01_12-30-45…"
fn is_capcove_file(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).as_bytes();
    stem.len() >= 19
        && stem[..19].iter().enumerate().all(|(i, &c)| match i {
            4 | 7 | 13 | 16 => c == b'-',
            10 => c == b'_',
            _ => c.is_ascii_digit(),
        })
}

/// Folders at the root of the connected Drive.
pub fn folders(client: &Client) -> Result<Vec<Folder>> {
    let token = access_token(client, MAIN_SLOT)?;
    let list = get(
        &format!("{API}/files"),
        &token,
        &[
            ("q", "mimeType='application/vnd.google-apps.folder' and 'root' in parents and trashed=false"),
            ("fields", "files(id,name)"),
            ("pageSize", "100"),
            ("orderBy", "name"),
        ],
    )?;
    let folders = list["files"].as_array().cloned().unwrap_or_default();
    Ok(folders
        .iter()
        .filter_map(|folder| {
            let id = folder["id"].as_str()?;
            let query = format!("'{id}' in parents and trashed=false and mimeType!='application/vnd.google-apps.folder'");
            let files = get(&format!("{API}/files"), &token, &[("q", &query), ("fields", "files(name)"), ("pageSize", "20")])
                .ok()
                .and_then(|v| v["files"].as_array().cloned())
                .unwrap_or_default();
            let names: Vec<&str> = files.iter().filter_map(|f| f["name"].as_str()).collect();
            Some(Folder {
                name: folder["name"].as_str()?.to_owned(),
                empty: names.is_empty(),
                capcove: names.iter().any(|name| is_capcove_file(name)),
            })
        })
        .collect())
}

pub struct Channel {
    pub title: String,
    pub thumbnail: Option<Vec<u8>>,
}

/// The YouTube channel uploads go to.
/// The channel token when one is connected, otherwise the main account's.
fn youtube_token(client: &Client) -> Result<String> {
    let slot = if store::read(YOUTUBE_SLOT).map(wipe).is_some() { YOUTUBE_SLOT } else { MAIN_SLOT };
    access_token(client, slot)
}

/// Counts bytes as the request body is read.
struct Progress<R, F> {
    inner: R,
    sent: u64,
    total: u64,
    report: F,
}

impl<R: Read, F: Fn(u64, u64)> Read for Progress<R, F> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.sent += n as u64;
        (self.report)(self.sent, self.total);
        Ok(n)
    }
}

/// Uploads `path` as a new YouTube video and returns its id.
pub fn upload_youtube(
    client: &Client,
    path: &std::path::Path,
    title: &str,
    description: &str,
    privacy: &str,
    report: impl Fn(u64, u64),
) -> Result<String> {
    let privacy = if matches!(privacy, "public" | "unlisted" | "private") { privacy } else { "private" };
    let total = std::fs::metadata(path).map_err(|err| err.to_string())?.len();
    let meta = serde_json::json!({
        "snippet": { "title": title, "description": description, "categoryId": "22" },
        "status": { "privacyStatus": privacy },
    })
    .to_string();
    let mut attempt = 0;
    let location = loop {
        let token = youtube_token(client)?;
        let init = ureq::post("https://www.googleapis.com/upload/youtube/v3/videos")
            .timeout(Duration::from_secs(30))
            .query("uploadType", "resumable")
            .query("part", "snippet,status")
            .set("Authorization", &format!("Bearer {token}"))
            .set("X-Upload-Content-Type", "video/*")
            .set("X-Upload-Content-Length", &total.to_string())
            .set("Content-Type", "application/json; charset=UTF-8")
            .send_string(&meta);
        match init {
            Ok(resp) => break resp.header("location").ok_or("YouTube did not return an upload URL")?.to_owned(),
            Err(ureq::Error::Status(code, _)) if (code >= 500 || code == 403) && attempt < 4 => {
                std::thread::sleep(Duration::from_secs(1 << attempt));
                attempt += 1;
            }
            Err(err) => return Err(format!("Failed to start the upload: {}", error_text(err))),
        }
    };
    let file = std::fs::File::open(path).map_err(|err| err.to_string())?;
    let body = Progress { inner: std::io::BufReader::with_capacity(256 << 10, file), sent: 0, total, report };
    let agent = ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(30)).build();
    let resp = agent
        .put(&location)
        .set("Content-Type", "video/*")
        .set("Content-Length", &total.to_string())
        .send(body)
        .map_err(|err| format!("Upload failed: {}", error_text(err)))?;
    json(resp)?["id"].as_str().map(str::to_owned).ok_or_else(|| "YouTube did not return a video id".to_owned())
}

pub fn youtube_channel(client: &Client) -> Result<Channel> {
    let token = youtube_token(client)?;
    let body = get("https://www.googleapis.com/youtube/v3/channels", &token, &[("part", "snippet"), ("mine", "true")])?;
    let snippet = &body["items"][0]["snippet"];
    Ok(Channel {
        title: snippet["title"].as_str().ok_or("No YouTube channel on this account")?.to_owned(),
        thumbnail: snippet["thumbnails"]["default"]["url"].as_str().and_then(download).map(|(bytes, _)| bytes),
    })
}

/// The key the recorder stores Drive records under.
pub fn sanitize_filename(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for ch in name.chars() {
        match ch {
            '\\' | '/' | ':' | '*' | '?' | '<' | '>' | '|' | '"' => out.push('_'),
            c if (c as u32) < 32 || c as u32 == 127 => out.push('_'),
            '\u{200B}' | '\u{200C}' | '\u{200D}' | '\u{FEFF}' | '\u{00AD}' => {}
            '\u{2018}' | '\u{2019}' => out.push('\''),
            '\u{201C}' | '\u{201D}' => out.push('"'),
            c => out.push(c),
        }
    }
    let trimmed = out.trim_end_matches(['.', ' ']).trim_start_matches(' ');
    if trimmed.is_empty() { "file".to_owned() } else { trimmed.to_owned() }
}

pub fn file_url(id: &str) -> String {
    format!("https://drive.google.com/file/d/{id}/view")
}

pub struct DriveFile {
    pub id: String,
    /// Path below the app folder, with `/` separators.
    pub rel: String,
    pub created_ms: Option<i64>,
    pub size: Option<u64>,
    pub duration_secs: Option<f64>,
    pub resolution: Option<(u32, u32)>,
}

const FOLDER_MIME: &str = "application/vnd.google-apps.folder";

/// Every recording under the app folder, recursing into subfolders. Never creates anything.
pub fn list_files(client: &Client, folder_name: &str) -> Result<Vec<DriveFile>> {
    let token = access_token(client, MAIN_SLOT)?;
    let query = format!("name='{}' and mimeType='{FOLDER_MIME}' and trashed=false", folder_name.replace('\'', "\\'"));
    let found = get(&format!("{API}/files"), &token, &[("q", &query), ("fields", "files(id)")])?;
    let Some(root) = found["files"][0]["id"].as_str() else { return Ok(Vec::new()) };

    let mut out = Vec::new();
    let mut stack = vec![(root.to_owned(), String::new())];
    while let Some((folder, prefix)) = stack.pop() {
        let query = format!("'{folder}' in parents and trashed=false");
        let mut page: Option<String> = None;
        loop {
            let mut params = vec![
                ("q", query.as_str()),
                (
                    "fields",
                    "nextPageToken,files(id,name,createdTime,size,mimeType,videoMediaMetadata(width,height,durationMillis))",
                ),
                ("pageSize", "1000"),
            ];
            if let Some(token) = &page {
                params.push(("pageToken", token));
            }
            let list = get(&format!("{API}/files"), &token, &params)?;
            for file in list["files"].as_array().into_iter().flatten() {
                let (Some(id), Some(name)) = (file["id"].as_str(), file["name"].as_str()) else { continue };
                let rel = if prefix.is_empty() { name.to_owned() } else { format!("{prefix}/{name}") };
                if file["mimeType"].as_str() == Some(FOLDER_MIME) {
                    if !(prefix.is_empty() && name == "data") {
                        stack.push((id.to_owned(), rel));
                    }
                    continue;
                }
                let ext = name.rsplit('.').next().unwrap_or_default().to_ascii_lowercase();
                if !matches!(ext.as_str(), "mp4" | "mkv" | "mov") {
                    continue;
                }
                let media = &file["videoMediaMetadata"];
                let number = |v: &Value| v.as_str().and_then(|s| s.parse::<u64>().ok()).or_else(|| v.as_u64());
                out.push(DriveFile {
                    id: id.to_owned(),
                    rel,
                    created_ms: file["createdTime"]
                        .as_str()
                        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                        .map(|d| d.timestamp_millis()),
                    size: number(&file["size"]),
                    duration_secs: number(&media["durationMillis"]).map(|ms| ms as f64 / 1000.),
                    resolution: number(&media["width"]).zip(number(&media["height"])).map(|(w, h)| (w as u32, h as u32)),
                });
            }
            page = list["nextPageToken"].as_str().map(str::to_owned);
            if page.is_none() {
                break;
            }
        }
    }
    Ok(out)
}

const UPLOAD_API: &str = "https://www.googleapis.com/upload/drive/v3";

fn uploaded_path() -> Option<PathBuf> {
    Some(config_dir()?.join("uploaded.json"))
}

/// Updates `uploaded.json`, the recorder's record of relative name -> Drive id.
fn edit_uploaded(change: impl FnOnce(&mut serde_json::Map<String, Value>)) -> Result<()> {
    let path = uploaded_path().ok_or("no config folder")?;
    let mut map = std::fs::read_to_string(&path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    change(&mut map);
    let tmp = path.with_extension("json.tmp");
    let text = serde_json::to_string_pretty(&map).map_err(|err| err.to_string())?;
    std::fs::write(&tmp, text).map_err(|err| err.to_string())?;
    std::fs::rename(tmp, path).map_err(|err| err.to_string())
}

pub fn record_upload(rel: &str, id: &str) -> Result<()> {
    edit_uploaded(|map| {
        map.insert(sanitize_filename(rel), Value::from(id));
    })
}

fn forget_upload(rel: &str) -> Result<()> {
    edit_uploaded(|map| {
        map.remove(&sanitize_filename(rel));
        map.remove(rel);
    })
}

/// Id of a non-trashed item called `name`, under `parent` when given.
fn find_item(token: &str, parent: Option<&str>, name: &str, folder: bool) -> Result<Option<String>> {
    let mut query = format!("name='{}' and trashed=false", name.replace('\\', "\\\\").replace('\'', "\\'"));
    if let Some(parent) = parent {
        query.push_str(&format!(" and '{parent}' in parents"));
    }
    if folder {
        query.push_str(&format!(" and mimeType='{FOLDER_MIME}'"));
    }
    let list = get(&format!("{API}/files"), token, &[("q", &query), ("fields", "files(id)")])?;
    Ok(list["files"][0]["id"].as_str().map(str::to_owned))
}

fn ensure_folder(token: &str, parent: Option<&str>, name: &str) -> Result<String> {
    if let Some(id) = find_item(token, parent, name, true)? {
        return Ok(id);
    }
    let mut body = serde_json::json!({ "name": name, "mimeType": FOLDER_MIME });
    if let Some(parent) = parent {
        body["parents"] = serde_json::json!([parent]);
    }
    let resp = ureq::post(&format!("{API}/files"))
        .timeout(Duration::from_secs(20))
        .set("Authorization", &format!("Bearer {token}"))
        .set("Content-Type", "application/json; charset=UTF-8")
        .send_string(&body.to_string())
        .map_err(|err| format!("Could not create the Drive folder: {}", error_text(err)))?;
    json(resp)?["id"].as_str().map(str::to_owned).ok_or_else(|| "Drive did not return a folder id".into())
}

fn mime_of(path: &std::path::Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref() {
        Some("mkv") => "video/x-matroska",
        Some("mov") => "video/quicktime",
        _ => "video/mp4",
    }
}

/// Uploads a local recording into the mirrored Drive folder and records it.
pub fn upload_file(
    client: &Client,
    folder_name: &str,
    rel: &str,
    path: &std::path::Path,
    report: impl Fn(u64, u64),
) -> Result<String> {
    let token = access_token(client, MAIN_SLOT)?;
    let mut segments: Vec<&str> = rel.split('/').collect();
    let file_name = sanitize_filename(segments.pop().unwrap_or(rel));
    let parent = {
        // Parallel uploads into a new folder would otherwise each create their own copy of it.
        static RESOLVING: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = RESOLVING.lock().unwrap_or_else(|e| e.into_inner());
        let mut parent = ensure_folder(&token, None, folder_name)?;
        for segment in segments {
            parent = ensure_folder(&token, Some(&parent), &sanitize_filename(segment))?;
        }
        parent
    };
    if let Some(id) = find_item(&token, Some(&parent), &file_name, false)? {
        record_upload(rel, &id)?;
        return Ok(id);
    }

    let file_meta = std::fs::metadata(path).map_err(|err| err.to_string())?;
    let total = file_meta.len();
    let mut meta = serde_json::json!({ "name": file_name, "parents": [parent] });
    if let Some(modified) = file_meta.modified().ok().map(chrono::DateTime::<chrono::Utc>::from) {
        meta["modifiedTime"] = Value::from(modified.to_rfc3339_opts(chrono::SecondsFormat::Millis, true));
    }
    let mime = mime_of(path);
    let init = ureq::post(&format!("{UPLOAD_API}/files"))
        .timeout(Duration::from_secs(30))
        .query("uploadType", "resumable")
        .query("fields", "id")
        .set("Authorization", &format!("Bearer {token}"))
        .set("X-Upload-Content-Type", mime)
        .set("X-Upload-Content-Length", &total.to_string())
        .set("Content-Type", "application/json; charset=UTF-8")
        .send_string(&meta.to_string())
        .map_err(|err| format!("Failed to start the upload: {}", error_text(err)))?;
    let location = init.header("location").ok_or("Drive did not return an upload URL")?.to_owned();
    let file = std::fs::File::open(path).map_err(|err| err.to_string())?;
    let body = Progress { inner: std::io::BufReader::with_capacity(256 << 10, file), sent: 0, total, report };
    let agent = ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(30)).build();
    let sent = agent
        .put(&location)
        .set("Content-Type", mime)
        .set("Content-Length", &total.to_string())
        .send(body);
    let id = match sent {
        Ok(resp) => json(resp)?["id"].as_str().map(str::to_owned).ok_or("Drive did not return a file id")?,
        // The upload may have finished even though the response was lost.
        Err(err) => match find_item(&token, Some(&parent), &file_name, false).ok().flatten() {
            Some(id) => id,
            None => return Err(format!("Upload failed: {}", error_text(err))),
        },
    };
    record_upload(rel, &id)?;
    Ok(id)
}

/// Deletes a Drive file and forgets its record. A file already gone counts as deleted.
pub fn delete_file(client: &Client, id: &str, rel: &str) -> Result<()> {
    let token = access_token(client, MAIN_SLOT)?;
    match ureq::delete(&format!("{API}/files/{id}"))
        .timeout(Duration::from_secs(20))
        .set("Authorization", &format!("Bearer {token}"))
        .call()
    {
        Ok(_) | Err(ureq::Error::Status(404, _)) => {}
        Err(err) => return Err(format!("Could not delete from Drive: {}", error_text(err))),
    }
    forget_upload(rel)
}

/// Streams a Drive file to `dest`; a partial file is removed on failure.
pub fn download_file(client: &Client, id: &str, dest: &std::path::Path, report: impl Fn(u64, u64)) -> Result<()> {
    let token = access_token(client, MAIN_SLOT)?;
    let agent = ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(30)).build();
    let resp = agent
        .get(&format!("{API}/files/{id}"))
        .query("alt", "media")
        .set("Authorization", &format!("Bearer {token}"))
        .call()
        .map_err(|err| format!("Download failed: {}", error_text(err)))?;
    let total = resp.header("content-length").and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    let result = (|| {
        let mut file = std::fs::File::create(dest)?;
        let mut reader = Progress { inner: resp.into_reader(), sent: 0, total, report };
        std::io::copy(&mut reader, &mut file)?;
        file.flush()
    })();
    if let Err(err) = result {
        let _ = std::fs::remove_file(dest);
        return Err(format!("Download failed: {err}"));
    }
    Ok(())
}

/// Drive's own preview image for a file, when it has made one.
pub fn thumbnail(client: &Client, id: &str, size: u32) -> Option<Vec<u8>> {
    let token = access_token(client, MAIN_SLOT).ok()?;
    let meta = get(&format!("{API}/files/{id}"), &token, &[("fields", "thumbnailLink")]).ok()?;
    let mut link = meta["thumbnailLink"].as_str()?.to_owned();
    if let Some(pos) = link.rfind("=s") {
        link.truncate(pos);
    }
    link.push_str(&format!("=s{size}"));
    let resp = ureq::get(&link)
        .timeout(Duration::from_secs(20))
        .set("Authorization", &format!("Bearer {token}"))
        .call()
        .ok()?;
    let mut bytes = Vec::new();
    resp.into_reader().take(8 << 20).read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_round_trip() {
        assert_eq!(base64(b"hello", false), "aGVsbG8=");
        assert_eq!(base64(&[0xfb, 0xff], true), "-_8");
        assert_eq!(base64_decode("aGVsbG8="), Some(b"hello".to_vec()));
    }

    #[test]
    fn capcove_names() {
        assert!(is_capcove_file("2024-05-01_12-30-45.mp4"));
        assert!(!is_capcove_file("holiday.mp4"));
    }
}
