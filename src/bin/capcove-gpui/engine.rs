//! The recording engine running in this process, when this is the only
//! Capcove instance.

use std::sync::OnceLock;

pub use capcove_engine::host::Event;
use capcove_engine::AppHandle;

static ENGINE: OnceLock<AppHandle> = OnceLock::new();

/// When the process started, for startup timing.
pub static LAUNCHED: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

/// Starts the engine unless another instance owns it. A release build hands
/// over to that instance and returns false; a debug build runs the UI alone.
pub fn start(splash: bool) -> bool {
    LAUNCHED.get_or_init(std::time::Instant::now);
    // Screenshot runs keep to their own temp data, so they may run beside the installed app.
    let shots = cfg!(debug_assertions) && std::env::var_os("CAPCOVE_STORE_SCREENSHOTS").is_some();
    let alone = shots || capcove_engine::win_util::acquire_single_instance_with(!cfg!(debug_assertions));
    if !alone {
        return cfg!(debug_assertions);
    }
    // Before the splash, so its taskbar button groups with the gallery's.
    capcove_engine::win_util::set_app_user_model_id();
    if splash {
        crate::splash::show();
    }
    gpui::prepare_gpu();
    capcove_engine::logging::init();
    capcove_engine::toast::set_translator(crate::i18n::t_message);
    let app = capcove_engine::start(capcove_engine::host::Paths::standard());
    let _ = ENGINE.set(app);
    if let Some(launched) = LAUNCHED.get() {
        log::info!("Engine started {:?} after launch", launched.elapsed());
    }
    true
}

pub fn handle() -> Option<&'static AppHandle> {
    ENGINE.get()
}

/// One of the engine's shared stores. Files the engine owns are written
/// through these so its cached copy and the file never drift apart.
pub fn store<T: Send + Sync + 'static>() -> Option<std::sync::Arc<T>> {
    use capcove_engine::host::Manager;
    Some(handle()?.state::<std::sync::Arc<T>>().inner().clone())
}

/// Lets the engine pick up a sign-in change made in the settings.
pub fn reload_drive() {
    use capcove_engine::host::Manager;
    if let Some(app) = handle() {
        app.state::<std::sync::Arc<capcove_engine::drive::DriveClient>>().reload_tokens();
    }
}

/// Engine events, forwarded from its threads.
pub fn events() -> Option<std::sync::mpsc::Receiver<Event>> {
    Some(handle()?.subscribe())
}

/// Closes an active recording cleanly before the process exits.
pub fn shutdown() {
    if let Some(app) = handle() {
        capcove_engine::shutdown(app);
    }
}
