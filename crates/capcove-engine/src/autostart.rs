//! Start-with-Windows entries: a Run key value normally, a scheduled task
//! when the app runs as administrator. Same names as earlier releases, so
//! an updated install keeps or replaces the old entry.

use std::sync::{Arc, Mutex};

use crate::config::ConfigStore;
use crate::host::{AppHandle, Manager};

const NAME: &str = "Capcove";

fn launcher() -> Option<auto_launch::AutoLaunch> {
    let exe = std::env::current_exe().ok()?;
    Some(auto_launch::AutoLaunch::new(NAME, &exe.display().to_string(), &["--autostart"]))
}

/// Brings the entries in line with settings. Only release builds touch
/// them: a development build must not repoint the installed app's entry.
pub fn apply(app: &AppHandle) {
    if cfg!(debug_assertions) {
        return;
    }
    static LAST: Mutex<Option<(bool, bool)>> = Mutex::new(None);
    let settings = app.state::<Arc<ConfigStore>>().get();
    let wanted = (settings.autostart, settings.run_as_admin);
    let mut last = LAST.lock().unwrap();
    if *last == Some(wanted) {
        return;
    }
    *last = Some(wanted);
    drop(last);

    let (autostart, admin) = wanted;
    crate::win_util::update_start_menu_shortcut(admin);
    let Some(launcher) = launcher() else { return };
    if admin {
        let _ = launcher.disable();
        if autostart && crate::win_util::is_elevated() {
            if let Err(e) = crate::win_util::create_admin_autostart() {
                log::warn!("failed to create admin autostart task: {e}");
            }
        } else if !autostart {
            crate::win_util::remove_admin_autostart();
        }
    } else {
        crate::win_util::remove_admin_autostart();
        let result = if autostart { launcher.enable() } else { launcher.disable() };
        if let Err(e) = result {
            log::warn!("failed to set autostart: {e}");
        }
    }
}
