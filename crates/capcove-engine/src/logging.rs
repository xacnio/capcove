//! File logging. Packaged builds have no console, so every line is mirrored to a log file.

use std::io::{Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::Mutex;

/// Size cap for one session; past it the file restarts from the top.
const MAX_LOG_BYTES: u64 = 5 * 1024 * 1024;

/// Log file path. Packaged (MSIX) writes to `%LOCALAPPDATA%` are redirected into the package
/// LocalCache, so resolve that location directly.
pub fn log_file_path() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from)?;
        if let Some(pfn) = crate::win_util::package_family_name() {
            return Some(
                local.join("Packages").join(pfn)
                    .join("LocalCache").join("Local").join("Capcove").join("capcove.log"),
            );
        }
        Some(local.join("Capcove").join("capcove.log"))
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share/Capcove/capcove.log"))
    }
}

/// Writes each line to stderr and the log file, restarting the file past `MAX_LOG_BYTES`.
struct Tee(Mutex<(std::fs::File, u64)>);

impl Write for Tee {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let _ = std::io::stderr().write_all(buf);
        if let Ok(mut guard) = self.0.lock() {
            let (file, written) = &mut *guard;
            if *written + buf.len() as u64 > MAX_LOG_BYTES && file.set_len(0).is_ok() {
                let _ = file.seek(SeekFrom::Start(0));
                *written = 0;
            }
            if file.write_all(buf).is_ok() {
                *written += buf.len() as u64;
            }
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        let _ = std::io::stderr().flush();
        if let Ok(mut guard) = self.0.lock() {
            let _ = guard.0.flush();
        }
        Ok(())
    }
}

/// Installs the global logger at `info` by default (overridable with `RUST_LOG`).
/// Falls back to stderr if the file can't be opened.
pub fn init() {
    let mut builder =
        env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"));

    if let Some(path) = log_file_path() {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        // Truncate per launch so the file shows only the current session.
        if let Ok(file) = std::fs::OpenOptions::new().create(true).write(true).truncate(true).open(&path) {
            builder.target(env_logger::Target::Pipe(Box::new(Tee(Mutex::new((file, 0))))));
        }
    }

    let _ = builder.try_init();
    log::info!("Capcove {} starting", env!("CARGO_PKG_VERSION"));
}
