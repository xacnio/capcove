mod advanced_export;
mod bulk;
mod card_menu;
mod chrome;
mod desktop;
mod picker;
mod recorder;
mod pending_clip;
mod session;
mod shell;
mod wheel;
mod tray_menu;
mod tray_popup;
mod drive_sync;
mod folder_edit;
mod folders;
mod gallery;
mod glass;
mod hover_preview;
mod legal_doc;
mod game_detail;
mod menus;
mod onboarding;
mod options;
mod player_view;
mod quality_wizard;
mod settings;
mod settings_alerts;
mod settings_audio;
mod settings_capture;
mod settings_drive;
mod settings_games;
mod settings_quality;
mod settings_shortcuts;
mod settings_storage;
mod settings_youtube;
#[cfg(debug_assertions)]
pub(crate) mod store_shots;
mod size_calculator;
mod storage_summary;
mod tag_manage;
mod update;
mod whats_new;
mod youtube_upload;

pub use desktop::has_tray as desktop_tray;
pub use shell::start;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use gpui::{
    div, prelude::*, px, svg, Context, FocusHandle, Image, ImageFormat, IntoElement, RenderImage,
    ScrollHandle, SharedString, Svg, Task, Window,
};

use crate::library::{self, Kind, Library};
use crate::theme::*;

/// UI typeface, bundled.
pub(crate) const FONT: &str = "Manrope";
use crate::thumbs;
use options::{Group, Sort};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Menu {
    Tag,
    Sort,
    Group,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum View {
    Folders,
    Gallery,
    Settings,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ViewMode {
    Xxl,
    Xl,
    Large,
    Medium,
    Small,
    List,
}

impl ViewMode {
    const ALL: [ViewMode; 6] = [
        ViewMode::Xxl,
        ViewMode::Xl,
        ViewMode::Large,
        ViewMode::Medium,
        ViewMode::Small,
        ViewMode::List,
    ];

    fn icon(self) -> &'static str {
        match self {
            ViewMode::Xxl => "grid-xxl",
            ViewMode::Xl => "grid-xl",
            ViewMode::Large => "grid-large",
            ViewMode::Medium => "layout-grid",
            ViewMode::Small => "grid-small",
            ViewMode::List => "rows",
        }
    }

    fn compact(self) -> bool {
        matches!(self, ViewMode::Medium | ViewMode::Small)
    }
}

#[derive(Default)]
pub(super) struct Probed {
    pub(super) image: Option<Arc<RenderImage>>,
    duration_secs: Option<f64>,
    resolution: Option<(u32, u32)>,
}

pub struct CapcoveApp {
    view: View,
    library: Option<Library>,
    kind_filter: Option<Kind>,
    favorites_only: bool,
    view_mode: ViewMode,
    sort: Sort,
    group: Group,
    tag_filter: Option<String>,
    search: String,
    search_focus: FocusHandle,
    menu: Option<Menu>,
    menu_closed: Option<(Menu, Instant)>,
    card_menu: Option<card_menu::CardMenu>,
    details: Option<String>,
    details_focus: FocusHandle,
    nav: Vec<folders::Location>,
    nav_index: usize,
    selected: HashSet<String>,
    probed: HashMap<String, Probed>,
    logo: Arc<Image>,
    avatar: Option<Arc<Image>>,
    scroll: ScrollHandle,
    settings: crate::settings::Settings,
    settings_page: settings::Page,
    settings_search: String,
    settings_search_focus: FocusHandle,
    settings_scroll: ScrollHandle,
    settings_error: Option<SharedString>,
    settings_popover: Option<SharedString>,
    popover_closed: Option<(SharedString, Instant)>,
    slider_drag: Option<&'static str>,
    quality_guide_open: bool,
    quality_capture_open: bool,
    guide_tab: settings_quality::GuideTab,
    hotkey_slot: Option<String>,
    hotkey_focus: FocusHandle,
    shortcut_label_focus: FocusHandle,
    yt_title_focus: FocusHandle,
    yt_advanced_open: bool,
    size_calc: Option<size_calculator::SizeCalculator>,
    size_calc_focus: FocusHandle,
    size_calc_minutes_focus: FocusHandle,
    wizard: Option<quality_wizard::QualityWizard>,
    games: Option<settings_games::GamesState>,
    games_task: Task<()>,
    games_search: String,
    games_search_focus: FocusHandle,
    games_grid: bool,
    /// Icon (done, total) while a catalog sync runs.
    games_sync: Option<(usize, usize)>,
    games_sync_task: Task<()>,
    drive: settings_drive::DriveState,
    tag_manage: Option<tag_manage::TagManage>,
    tile_menu: Option<folder_edit::TileMenu>,
    folder_edit: Option<folder_edit::FolderEdit>,
    storage_summary: Option<storage_summary::StorageSummary>,
    bulk_menu: Option<bulk::BulkMenu>,
    whats_new: Option<whats_new::WhatsNew>,
    youtube_upload: Option<youtube_upload::YoutubeUpload>,
    advanced_export: Option<advanced_export::AdvancedExport>,
    advanced_export_focus: FocusHandle,
    legal_doc: Option<legal_doc::LegalDoc>,
    legal_doc_focus: FocusHandle,
    legal_update: Option<legal_doc::LegalDoc>,
    /// Current step of the first-run wizard.
    onboarding: Option<usize>,
    _advanced_export: Task<()>,
    whats_new_task: Task<()>,
    release_history_loading: bool,
    update_status: update::UpdateStatus,
    update_modal: Option<crate::releases::Update>,
    update_task: Task<()>,
    confirm_delete: Option<bulk::ConfirmDelete>,
    /// Items whose files are being deleted.
    deleting: HashSet<String>,
    transfers: HashMap<String, drive_sync::Transfer>,
    transfer_history: Vec<drive_sync::Finished>,
    transfer_panel: bool,
    transfer_panel_closed: Option<Instant>,
    /// Deleted from Drive this session; the listing can lag behind.
    removed_drive_ids: HashSet<String>,
    drive_connected: bool,
    /// Text, when shown, and whether it reports an error.
    toast: Option<(SharedString, Instant, bool)>,
    _drive_thumbs: Task<()>,
    storage_summary_checked: bool,
    live: session::Live,
    prompt: Option<session::Prompt>,
    prompt_state: session::PromptState,
    _sessions: Option<Task<()>>,
    game_detail: Option<String>,
    game_detail_focus: FocusHandle,
    new_game: Option<game_detail::NewGame>,
    new_game_exe_focus: FocusHandle,
    new_game_name_focus: FocusHandle,
    game_art: HashMap<(String, bool), Option<Arc<Image>>>,
    wizard_focus: FocusHandle,
    encoders: Option<&'static [&'static str]>,
    _encoder_probe: Task<()>,
    audio_outputs: Vec<crate::audio_devices::Device>,
    audio_inputs: Vec<crate::audio_devices::Device>,
    audio_loaded: bool,
    audio_apps: Vec<String>,
    audio_label_focus: FocusHandle,
    audio_label_target: Option<usize>,
    audio_adding: bool,
    audio_poll: Task<()>,
    windows_sounds: Vec<(String, PathBuf)>,
    elevated: bool,
    flags: [Arc<Image>; 2],
    player: Option<gpui::Entity<player_view::PlayerView>>,
    /// Opened once the window is up again.
    pending_play: Option<String>,
    hover_preview: Option<hover_preview::HoverPreview>,
    retired_previews: Vec<Arc<gpui::RenderImage>>,
    player_volume: f32,
    player_muted: bool,
    _load: Task<()>,
    _engine_events: Option<Task<()>>,
    desktop: Option<desktop::Desktop>,
}

impl CapcoveApp {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            view: View::Gallery,
            library: None,
            kind_filter: None,
            favorites_only: false,
            view_mode: ViewMode::Xl,
            sort: Sort::DateDesc,
            group: Group::Day,
            tag_filter: None,
            search: String::new(),
            search_focus: cx.focus_handle(),
            menu: None,
            menu_closed: None,
            card_menu: None,
            details: None,
            details_focus: cx.focus_handle(),
            nav: vec![folders::Location::default()],
            nav_index: 0,
            selected: HashSet::new(),
            probed: HashMap::new(),
            logo: Arc::new(Image::from_bytes(
                ImageFormat::Png,
                crate::assets::LOGO.to_vec(),
            )),
            avatar: None,
            scroll: ScrollHandle::new(),
            settings: crate::settings::Settings::load(),
            settings_page: settings::Page::General,
            settings_search: String::new(),
            settings_search_focus: cx.focus_handle(),
            settings_scroll: ScrollHandle::new(),
            settings_error: None,
            settings_popover: None,
            popover_closed: None,
            slider_drag: None,
            quality_guide_open: false,
            quality_capture_open: false,
            guide_tab: Default::default(),
            hotkey_slot: None,
            hotkey_focus: cx.focus_handle(),
            shortcut_label_focus: cx.focus_handle(),
            yt_title_focus: cx.focus_handle(),
            yt_advanced_open: false,
            size_calc: None,
            size_calc_focus: cx.focus_handle(),
            size_calc_minutes_focus: cx.focus_handle(),
            wizard: None,
            games: None,
            games_task: Task::ready(()),
            games_search: String::new(),
            games_search_focus: cx.focus_handle(),
            games_grid: false,
            games_sync: None,
            games_sync_task: Task::ready(()),
            drive: settings_drive::DriveState::new(cx),
            tag_manage: None,
            tile_menu: None,
            folder_edit: None,
            storage_summary: None,
            bulk_menu: None,
            whats_new: None,
            youtube_upload: None,
            advanced_export: None,
            advanced_export_focus: cx.focus_handle(),
            legal_doc: None,
            legal_doc_focus: cx.focus_handle(),
            legal_update: None,
            onboarding: None,
            _advanced_export: Task::ready(()),
            whats_new_task: Task::ready(()),
            release_history_loading: false,
            update_status: update::UpdateStatus::Idle,
            update_modal: None,
            update_task: Task::ready(()),
            confirm_delete: None,
            deleting: HashSet::new(),
            transfers: HashMap::new(),
            transfer_history: Vec::new(),
            transfer_panel: false,
            transfer_panel_closed: None,
            removed_drive_ids: HashSet::new(),
            drive_connected: false,
            toast: None,
            _drive_thumbs: Self::retry_drive_thumbs(cx),
            storage_summary_checked: false,
            live: Default::default(),
            prompt: None,
            prompt_state: Default::default(),
            _sessions: Self::watch_sessions(cx),
            game_detail: None,
            game_detail_focus: cx.focus_handle(),
            new_game: None,
            new_game_exe_focus: cx.focus_handle(),
            new_game_name_focus: cx.focus_handle(),
            game_art: HashMap::new(),
            wizard_focus: cx.focus_handle(),
            encoders: None,
            _encoder_probe: Task::ready(()),
            audio_outputs: Vec::new(),
            audio_inputs: Vec::new(),
            audio_loaded: false,
            audio_apps: Vec::new(),
            audio_label_focus: cx.focus_handle(),
            audio_label_target: None,
            audio_adding: false,
            audio_poll: Task::ready(()),
            windows_sounds: crate::sound::windows_sounds(),
            elevated: settings::is_elevated(),
            flags: [crate::assets::FLAG_GB, crate::assets::FLAG_TR]
                .map(|bytes| Arc::new(Image::from_bytes(ImageFormat::Svg, bytes.to_vec()))),
            player: None,
            pending_play: None,
            hover_preview: None,
            retired_previews: Vec::new(),
            player_volume: 1.,
            player_muted: false,
            _load: Self::load(cx),
            _engine_events: Self::listen_engine(cx),
            desktop: desktop::init(cx),
        }
    }

    /// Reloads what the closed window let go of.
    fn window_opened(&mut self, cx: &mut Context<Self>) {
        self._load = Self::load(cx);
    }

    /// Drops what only the window needs; the tray keeps the library.
    fn window_closed(&mut self) {
        self.player = None;
        self.hover_preview = None;
        self.retired_previews.clear();
        self.probed = HashMap::new();
        self.game_art = HashMap::new();
        self.games = None;
        self.game_detail = None;
        self.new_game = None;
        self.size_calc = None;
        self.wizard = None;
        self.youtube_upload = None;
        self.advanced_export = None;
        self.whats_new = None;
        self.legal_doc = None;
        self.menu = None;
        self.card_menu = None;
    }

    /// Reloads the gallery when the engine saves or removes recordings and
    /// brings the window up when another launch asks for it.
    fn listen_engine(cx: &mut Context<Self>) -> Option<Task<()>> {
        let events = crate::engine::events()?;
        let mut generation = crate::settings::GENERATION.load(std::sync::atomic::Ordering::Relaxed);
        Some(cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(std::time::Duration::from_millis(200)).await;
            let (mut reload, mut show, mut transfers) = (false, false, false);
            let (mut recorded_bytes, mut frame) = (None, None);
            let mut desktop_events = Vec::new();
            while let Ok(event) = events.try_recv() {
                match event.name.as_str() {
                    "video-saved" | "library-changed" => reload = true,
                    "item-synced" => (reload, transfers) = (true, true),
                    "sync-transfers-changed" => transfers = true,
                    "show-main" => show = true,
                    "recording-stats" | "live-stats" => {
                        let stats = serde_json::from_str::<serde_json::Value>(event.payload()).unwrap_or_default();
                        let kbps = stats["bitrate_kbps"].as_u64();
                        let target = if event.name == "live-stats" { &wheel::STREAM_KBPS } else { &wheel::LOCAL_KBPS };
                        target.store(kbps.unwrap_or(0) as u32, std::sync::atomic::Ordering::Relaxed);
                        if event.name == "recording-stats" {
                            recorded_bytes = stats["total_bytes"].as_u64().or(recorded_bytes);
                        }
                    }
                    "recording-thumbnail" => {
                        let payload = serde_json::from_str::<serde_json::Value>(event.payload()).unwrap_or_default();
                        let data = payload["data_url"].as_str().and_then(|url| url.split_once("base64,")).map(|(_, data)| data.to_owned());
                        frame = data.or(frame);
                    }
                    "tray-recording" if event.payload() != "true" => {
                        wheel::LOCAL_KBPS.store(0, std::sync::atomic::Ordering::Relaxed);
                        wheel::STREAM_KBPS.store(0, std::sync::atomic::Ordering::Relaxed);
                        desktop_events.push(event);
                    }
                    "tray-refresh" | "tray-recording" | "tray-buffering" | "settings-changed" => desktop_events.push(event),
                    _ => {}
                }
            }
            let current = crate::settings::GENERATION.load(std::sync::atomic::Ordering::Relaxed);
            let settings_saved = current != generation;
            generation = current;
            if recorded_bytes.is_some() || frame.is_some() {
                let jpeg = match frame {
                    Some(data) => cx.background_spawn(async move {
                        use base64::Engine as _;
                        base64::engine::general_purpose::STANDARD.decode(data).ok()
                    })
                    .await,
                    None => None,
                };
                let alive = this.update(cx, |this, cx| {
                    this.recording_report(recorded_bytes, jpeg);
                    cx.notify();
                });
                if alive.is_err() {
                    return;
                }
            }
            if !reload && !show && !transfers && desktop_events.is_empty() && !settings_saved {
                continue;
            }
            let alive = this.update(cx, |this, cx| {
                if transfers {
                    this.refresh_transfers();
                    cx.notify();
                }
                if reload {
                    this._load = Self::load(cx);
                }
                for event in &desktop_events {
                    this.desktop_event(event);
                }
                if settings_saved {
                    this.settings_saved();
                }
                cx.notify();
            });
            if alive.is_err() {
                break;
            }
            if show {
                let _ = cx.update(shell::show);
            }
        }))
    }

    fn load(cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            let library = cx.background_spawn(async { library::load() }).await;
            let pending = this.update(cx, |this, cx| {
                let pending: Vec<(String, PathBuf, bool)> = library
                    .items
                    .iter()
                    .filter(|item| item.hosted.is_none())
                    .filter(|item| item.thumb.is_none() || item.duration_secs.is_none())
                    .filter(|item| !this.probed.contains_key(&item.name))
                    .map(|item| (item.name.clone(), item.path.clone(), item.thumb.is_none()))
                    .collect();
                let youtube_thumbs: Vec<String> = library
                    .items
                    .iter()
                    .filter(|item| item.on_youtube_only() && item.thumb.is_none())
                    .filter_map(|item| item.youtube_id.clone())
                    .collect();
                this.avatar = library
                    .profile_photo
                    .clone()
                    .map(|bytes| Arc::new(Image::from_bytes(ImageFormat::Png, bytes)));
                this.library = Some(library);
                this.refresh_transfers();
                if !this.storage_summary_checked {
                    this.check_storage_summary();
                    if !this.check_onboarding() && !this.check_legal_update() {
                        this.check_whats_new(cx);
                    }
                    if this.settings.bool(&["auto_update"], true) && !capcove_engine::win_util::is_packaged() {
                        this.check_for_update(true, cx);
                    }
                }
                cx.notify();
                if !shell::is_open() {
                    return None;
                }
                let drive = crate::drive::account().map(|_| (this.drive_client(), this.drive_folder_name()));
                this.drive_connected = drive.is_some();
                Some((pending, youtube_thumbs, drive))
            });
            let Ok(Some((pending, youtube_thumbs, drive))) = pending else { return };
            if let Some((client, folder)) = drive {
                let listed = cx.background_spawn({
                    let client = client.clone();
                    async move { crate::drive::list_files(&client, &folder) }
                })
                .await;
                let thumbs = this.update(cx, |this, cx| {
                    let library = this.library.as_mut()?;
                    let mut files = listed.ok()?;
                    files.retain(|file| !this.removed_drive_ids.contains(&file.id));
                    let added = library::drive_only_items(library, files);
                    let thumbs: Vec<String> =
                        added.iter().filter(|item| item.thumb.is_none()).filter_map(|item| item.drive_id.clone()).collect();
                    library.items.extend(added);
                    cx.notify();
                    Some(thumbs)
                });
                for id in thumbs.ok().flatten().unwrap_or_default() {
                    let Some(path) = cx.background_spawn({
                        let (client, id) = (client.clone(), id.clone());
                        async move { library::fetch_drive_thumb(&client, &id) }
                    })
                    .await
                    else {
                        continue;
                    };
                    let updated = this.update(cx, |this, cx| {
                        let items = this.library.iter_mut().flat_map(|library| library.items.iter_mut());
                        for item in items.filter(|item| item.drive_id.as_ref() == Some(&id) && item.hosted.is_some()) {
                            item.thumb = Some(path.clone());
                        }
                        cx.notify();
                    });
                    if updated.is_err() {
                        return;
                    }
                }
            }
            for id in youtube_thumbs {
                let Some(path) = cx.background_spawn({
                    let id = id.clone();
                    async move { library::fetch_youtube_thumb(&id) }
                })
                .await
                else {
                    continue;
                };
                let updated = this.update(cx, |this, cx| {
                    let items = this.library.iter_mut().flat_map(|library| library.items.iter_mut());
                    for item in items.filter(|item| item.youtube_id.as_ref() == Some(&id) && item.on_youtube_only()) {
                        item.thumb = Some(path.clone());
                    }
                    cx.notify();
                });
                if updated.is_err() {
                    return;
                }
            }
            for (name, path, want_image) in pending {
                let Ok(probe) = cx
                    .background_spawn(async move { thumbs::probe(&path, want_image) })
                    .await
                else {
                    continue;
                };
                let updated = this.update(cx, |this, cx| {
                    this.probed.insert(
                        name,
                        Probed {
                            image: probe.image,
                            duration_secs: probe.duration_secs,
                            resolution: probe.resolution,
                        },
                    );
                    cx.notify();
                });
                if updated.is_err() {
                    return;
                }
            }
        })
    }
}

pub(crate) fn icon(name: &str, size: f32, color: u32) -> Svg {
    svg()
        .path(SharedString::from(format!("icons/{name}.svg")))
        .size(px(size))
        .flex_none()
        .text_color(c(color))
}

impl Render for CapcoveApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.drop_retired_previews(window);
        if let Some(name) = self.pending_play.take() {
            self.open_player(&name, window, cx);
        }
        if let Some(player) = self.player.clone().filter(|p| p.read(cx).fullscreen) {
            return div().relative().size_full().bg(c(BLACK)).child(player).children(self.advanced_export_overlay(cx));
        }
        let content = match self.view {
            View::Settings => self.settings_view(window, cx),
            View::Folders | View::Gallery => div()
                .flex_1()
                .min_h(px(0.))
                .flex()
                .flex_col()
                .child(self.toolbar(window, cx))
                .child(self.breadcrumb(cx))
                .child(self.grid(window, cx))
                .into_any_element(),
        };
        div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(glass::backdrop())
            .text_color(c(STONE_100))
            .font_family(FONT)
            .child(self.titlebar(window, cx))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h(px(0.))
                    .child(self.rail(cx))
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                            .when(self.player.is_none(), |s| s.child(content))
                            .children(self.player.clone()),
                    ),
            )
            .when(matches!(self.view, View::Folders | View::Gallery), |s| s.children(self.selection_bar(cx)))
            .children(self.card_menu_overlay(window, cx))
            .children(self.bulk_menu_overlay(cx))
            .children(self.details_overlay(cx))
            .children(self.size_calculator_overlay(window, cx))
            .children(self.quality_wizard_overlay(cx))
            .children(self.game_detail_overlay(cx))
            .children(self.tag_manage_overlay(window, cx))
            .children(self.folder_edit_overlay(window, cx))
            .children(self.tile_menu_overlay(cx))
            .children(self.confirm_delete_overlay(cx))
            .children(self.youtube_upload_overlay(window, cx))
            .children(self.advanced_export_overlay(cx))
            .children(self.update_modal_overlay(cx))
            .children(self.whats_new_overlay(cx))
            .children(self.onboarding_overlay(window, cx))
            .children(self.legal_doc_overlay(cx))
            .children(self.storage_summary_overlay(cx))
            .children(self.prompt_overlay(cx))
            .children(self.legal_update_overlay(cx))
            .children(self.transfer_panel_overlay(cx))
            .children(self.toast_overlay())
    }
}
