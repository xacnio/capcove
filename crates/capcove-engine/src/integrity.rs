//! Integrity checks for the ffmpeg/ffprobe sidecars and game-art resource packs, which ship
//! as loose files next to the exe. Hashes are pinned per build and checked once at startup.
//! `ffmpeg_sidecar`/`ffprobe_sidecar` are the only way to get a sidecar `Command`.

#[cfg(windows)]
mod win {
    use sha2::{Digest, Sha256};
    use std::path::PathBuf;
    use std::sync::OnceLock;
    use crate::host::{AppHandle, Manager};

    // Pinned to the ffmpeg build the release workflow downloads; update both together.
    #[cfg(target_arch = "x86_64")]
    const FFMPEG_SHA256: &str = "b4072916713151c485cd4cb7cdb51687f0ad58c8d20638988019ee0597c20ade";
    #[cfg(target_arch = "x86_64")]
    const FFPROBE_SHA256: &str = "5744232691dde37c2429d90ad56edf221791b401166b5085586ec7948bd24a01";
    #[cfg(target_arch = "aarch64")]
    const FFMPEG_SHA256: &str = "19e67e71ad1e89a1380aba7c26078e33128844902cd991d77a3042a24540e60f";
    #[cfg(target_arch = "aarch64")]
    const FFPROBE_SHA256: &str = "30a19b01def556acf571ed52137b868ded952b2731254d1a69f67261b387a24e";

    fn sha256_hex(bytes: &[u8]) -> String {
        let digest = Sha256::digest(bytes);
        digest.iter().map(|b| format!("{b:02x}")).collect()
    }

    fn hash_matches(path: &std::path::Path, expected: &str) -> bool {
        match std::fs::read(path) {
            Ok(bytes) => {
                let actual = sha256_hex(&bytes);
                let ok = actual.eq_ignore_ascii_case(expected);
                if !ok {
                    log::error!("integrity check failed for {}: expected {expected}, got {actual}", path.display());
                }
                ok
            }
            Err(e) => {
                log::error!("integrity check: couldn't read {}: {e}", path.display());
                false
            }
        }
    }

    /// Sidecars live next to the current executable.
    fn sidecar_path(filename: &str) -> Option<PathBuf> {
        let exe = std::env::current_exe().ok()?;
        Some(exe.parent()?.join(filename))
    }

    /// Verified once and cached; hashing two ~140MB binaries per spawn is too costly.
    fn sidecars_trusted() -> bool {
        static RESULT: OnceLock<bool> = OnceLock::new();
        *RESULT.get_or_init(|| {
            let ffmpeg_ok = sidecar_path("ffmpeg.exe").is_some_and(|p| hash_matches(&p, FFMPEG_SHA256));
            let ffprobe_ok = sidecar_path("ffprobe.exe").is_some_and(|p| hash_matches(&p, FFPROBE_SHA256));
            if !ffmpeg_ok || !ffprobe_ok {
                log::error!("ffmpeg/ffprobe failed their integrity check — recording features are disabled this session");
            }
            ffmpeg_ok && ffprobe_ok
        })
    }

    pub fn sidecar(name: &'static str) -> Result<crate::host::process::Command, String> {
        if !sidecars_trusted() {
            return Err(format!(
                "{name} failed its integrity check (the installed copy doesn't match this app's build) — refusing to run it"
            ));
        }
        let path = sidecar_path(&format!("{name}.exe")).ok_or("no executable folder")?;
        Ok(crate::host::process::Command::new(path))
    }

    // Loose resource-pack files; a mismatch marks the pack unavailable.
    const RESOURCE_HASHES: &[(&str, &str)] = &[
        ("resources/game_icons.pack", "2a89913b3b59c2144f99aac5b12b147ddb303284304168c2acb5e474608c4e9d"),
        ("resources/game_covers.pack", "137f5252d68d888700daf84607f22e3ff15a24cfe82a6cdbb4b3d54d8adf9cfa"),
    ];

    /// True only when the file resolves and matches its pinned hash. Cached per path.
    pub fn resource_trusted(app: &AppHandle, resource_rel_path: &str) -> bool {
        static CACHE: OnceLock<std::sync::Mutex<std::collections::HashMap<String, bool>>> = OnceLock::new();
        let cache = CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
        if let Some(hit) = cache.lock().unwrap().get(resource_rel_path) {
            return *hit;
        }
        let Some((_, expected)) = RESOURCE_HASHES.iter().find(|(p, _)| *p == resource_rel_path) else {
            return true; // not a pinned file
        };
        let ok = app
            .path()
            .resolve(resource_rel_path, crate::host::path::BaseDirectory::Resource)
            .ok()
            .is_some_and(|p| hash_matches(&p, expected));
        cache.lock().unwrap().insert(resource_rel_path.to_string(), ok);
        ok
    }
}

#[cfg(windows)]
pub use win::{resource_trusted, sidecar};

pub fn ffmpeg_sidecar(_app: &crate::host::AppHandle) -> Result<crate::host::process::Command, String> {
    sidecar("ffmpeg")
}

pub fn ffprobe_sidecar(_app: &crate::host::AppHandle) -> Result<crate::host::process::Command, String> {
    sidecar("ffprobe")
}
