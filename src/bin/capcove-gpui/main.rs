#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(windows)]
mod app;
#[cfg(windows)]
mod assets;
#[cfg(windows)]
mod audio_devices;
#[cfg(windows)]
mod clip_export;
#[cfg(windows)]
mod drive;
mod encoders;
#[cfg(windows)]
mod engine;
#[cfg(windows)]
mod format;
#[cfg(windows)]
mod games;
#[cfg(windows)]
mod i18n;
#[cfg(windows)]
mod jsonfile;
#[cfg(windows)]
mod library;
#[cfg(windows)]
mod player;
#[cfg(windows)]
mod releases;
#[cfg(windows)]
mod settings;
#[cfg(windows)]
mod sound;
#[cfg(windows)]
mod splash;
#[cfg(windows)]
mod theme;
#[cfg(windows)]
mod thumbs;
#[cfg(windows)]
mod updater;

#[cfg(windows)]
fn main() {
    use gpui::Application;

    #[cfg(debug_assertions)]
    let shots = app::store_shots::requested();
    #[cfg(debug_assertions)]
    if shots {
        app::store_shots::prepare();
    }

    // Started with Windows, or set not to open the gallery: stay in the tray.
    let to_tray = std::env::args().any(|a| a == "--autostart")
        || !settings::Settings::load().bool(&["start_with_gallery"], true);
    if !engine::start(!to_tray) {
        return;
    }
    Application::new().with_assets(assets::Assets).run(move |cx| {
        let manrope = std::borrow::Cow::Borrowed(include_bytes!("../../../assets/fonts/Manrope.ttf").as_slice());
        if let Err(e) = cx.text_system().add_fonts(vec![manrope]) {
            log::warn!("cannot load Manrope: {e}");
        }
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() && !app::desktop_tray() {
                cx.quit();
            }
        })
        .detach();
        cx.on_app_quit(|_| async { engine::shutdown() }).detach();
        let hidden = engine::handle().is_some() && to_tray;
        app::start(!hidden, cx);
        #[cfg(debug_assertions)]
        if shots {
            app::store_shots::run(cx);
        }
    });
}

#[cfg(not(windows))]
fn main() {
    eprintln!("This build of Capcove requires Windows.");
    std::process::exit(1);
}
