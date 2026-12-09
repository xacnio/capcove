//! The recording engine running in this process, when this is the only
//! Capcove instance.

use std::sync::OnceLock;

pub use capcove_engine::host::Event;
use capcove_engine::AppHandle;

static ENGINE: OnceLock<AppHandle> = OnceLock::new();

/// Starts the engine unless another instance owns it. A release build hands
/// over to that instance and returns false; a debug build runs the UI alone.
pub fn start() -> bool {
    let alone = capcove_engine::win_util::acquire_single_instance_with(!cfg!(debug_assertions));
    if !alone {
        return cfg!(debug_assertions);
    }
    capcove_engine::logging::init();
    capcove_engine::win_util::set_app_user_model_id();
    let app = capcove_engine::start(capcove_engine::host::Paths::standard());
    let _ = ENGINE.set(app);
    true
}

pub fn handle() -> Option<&'static AppHandle> {
    ENGINE.get()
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
