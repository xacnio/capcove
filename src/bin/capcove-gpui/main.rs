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
mod theme;
#[cfg(windows)]
mod thumbs;
#[cfg(windows)]
mod updater;

#[cfg(windows)]
fn main() {
    use gpui::{
        point, px, size, AppContext, Application, Bounds, TitlebarOptions, WindowBounds,
        WindowOptions,
    };

    if !engine::start() {
        return;
    }
    Application::new().with_assets(assets::Assets).run(|cx| {
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        cx.on_app_quit(|_| async { engine::shutdown() }).detach();
        let bounds = Bounds::centered(None, size(px(1280.), px(800.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("Capcove".into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(12.), px(12.))),
            }),
            window_min_size: Some(size(px(720.), px(480.))),
            ..Default::default()
        };
        // Started with Windows, or set not to open the gallery: stay in the tray.
        let hidden = engine::handle().is_some()
            && (std::env::args().any(|a| a == "--autostart") || !settings::Settings::load().bool(&["start_with_gallery"], true));
        let options = WindowOptions { show: !hidden, focus: !hidden, ..options };
        cx.open_window(options, |window, cx| cx.new(|cx| app::CapcoveApp::new(window, cx)))
            .expect("open the Capcove window");
        if !hidden {
            cx.activate(true);
        }
    });
}

#[cfg(not(windows))]
fn main() {
    eprintln!("This build of Capcove requires Windows.");
    std::process::exit(1);
}
