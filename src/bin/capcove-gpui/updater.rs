//! Downloads, verifies and runs a release installer, with the same signing
//! key the earlier releases use.

use std::io::Read;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;

use base64::Engine as _;
use serde_json::Value;

/// Holds the public key updates are signed with.
const CONFIG: &str = include_str!("../../../packaging/bundle.json");

// The bundler overwrites this with the package type it is building.
#[used]
#[no_mangle]
static mut __TAURI_BUNDLE_TYPE: &str = "__TAURI_BUNDLE_TYPE_VAR_UNK";

#[derive(Clone, Copy, Debug, PartialEq)]
enum Installer {
    Nsis,
    Msi,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Package {
    installer: Installer,
    url: String,
    signature: String,
}

/// How this copy was installed; `None` for loose executables.
fn installer() -> Option<Installer> {
    // Volatile, because the value changes after compilation.
    let marker = unsafe { std::ptr::read_volatile(std::ptr::addr_of!(__TAURI_BUNDLE_TYPE)) };
    match marker.strip_prefix("__TAURI_BUNDLE_TYPE_VAR_") {
        Some("NSS") => Some(Installer::Nsis),
        Some("MSI") => Some(Installer::Msi),
        _ => None,
    }
}

/// The feed's download for this copy, if it can replace itself.
pub fn package(feed: &Value) -> Option<Package> {
    select(feed, installer()?)
}

fn select(feed: &Value, installer: Installer) -> Option<Package> {
    let key = match installer {
        Installer::Nsis => "nsis",
        Installer::Msi => "msi",
    };
    // Only the same package type: an MSI must not be replaced by an NSIS setup.
    let entry = feed["platforms"].get(format!("windows-{}-{key}", std::env::consts::ARCH))?;
    Some(Package {
        installer,
        url: entry["url"].as_str()?.to_owned(),
        signature: entry["signature"].as_str()?.to_owned(),
    })
}

fn decoded(text: &str) -> Result<String, String> {
    let bytes = base64::engine::general_purpose::STANDARD.decode(text.trim()).map_err(|e| e.to_string())?;
    String::from_utf8(bytes).map_err(|e| e.to_string())
}

fn verify(data: &[u8], signature: &str) -> Result<(), String> {
    let config: Value = serde_json::from_str(CONFIG).map_err(|e| e.to_string())?;
    let key = config["plugins"]["updater"]["pubkey"].as_str().ok_or("no updater public key")?;
    let key = minisign_verify::PublicKey::decode(&decoded(key)?).map_err(|e| e.to_string())?;
    let signature = minisign_verify::Signature::decode(&decoded(signature)?).map_err(|e| e.to_string())?;
    key.verify(data, &signature, true).map_err(|e| format!("update signature rejected: {e}"))
}

/// Downloads and checks the signature, reporting whole percentages. Blocking.
pub fn download(package: &Package, progress: &AtomicU8) -> Result<Vec<u8>, String> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        // A stalled connection fails instead of hanging.
        .timeout_read(Duration::from_secs(60))
        .build();
    let response = agent
        .get(&package.url)
        .set("User-Agent", "capcove-app")
        .call()
        .map_err(|e| e.to_string())?;
    let total: u64 = response.header("Content-Length").and_then(|v| v.parse().ok()).unwrap_or(0);
    let mut data = Vec::with_capacity(total as usize);
    let mut reader = response.into_reader();
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        let read = reader.read(&mut chunk).map_err(|e| e.to_string())?;
        if read == 0 {
            break;
        }
        data.extend_from_slice(&chunk[..read]);
        if let Some(percent) = (data.len() as u64 * 100).checked_div(total) {
            progress.store(percent.min(100) as u8, Ordering::Relaxed);
        }
    }
    verify(&data, &package.signature)?;
    Ok(data)
}

fn staged(extension: &str, data: &[u8]) -> Result<PathBuf, String> {
    let directory = std::env::temp_dir().join(format!("capcove-update-{}", std::process::id()));
    std::fs::create_dir_all(&directory).map_err(|e| e.to_string())?;
    let path = directory.join(format!("capcove-update.{extension}"));
    std::fs::write(&path, data).map_err(|e| e.to_string())?;
    Ok(path)
}

/// Starts the installer; the app has to quit so it can replace the files.
pub fn install(package: &Package, data: &[u8]) -> Result<(), String> {
    match package.installer {
        Installer::Nsis => Command::new(staged("exe", data)?).args(["/P", "/UPDATE", "/R"]).spawn(),
        Installer::Msi => Command::new("msiexec.exe")
            .arg("/i")
            .arg(staged("msi", data)?)
            .args(["/passive", "/promptrestart", "AUTOLAUNCHAPP=True"])
            .spawn(),
    }
    .map(drop)
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_a_wrong_signature() {
        assert!(verify(b"data", "bm90IGEgc2lnbmF0dXJl").is_err());
    }

    #[test]
    fn picks_only_its_own_package_type() {
        let key = format!("windows-{}-nsis", std::env::consts::ARCH);
        let feed = serde_json::json!({ "platforms": { key: { "url": "https://example.invalid/setup", "signature": "s" } } });
        assert!(select(&feed, Installer::Nsis).is_some());
        assert!(select(&feed, Installer::Msi).is_none());
        // A test binary was not installed from a package.
        assert!(package(&feed).is_none());
    }
}
