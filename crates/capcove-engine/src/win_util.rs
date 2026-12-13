/// Disables DWM open/close transition animations so an overlay appears instantly.
#[cfg(windows)]
pub fn make_overlay_ghost(hwnd_u32: u32) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_TRANSITIONS_FORCEDISABLED};

    let hwnd = HWND(hwnd_u32 as usize as *mut _);
    let disable: i32 = 1; // BOOL TRUE
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_TRANSITIONS_FORCEDISABLED,
            &disable as *const _ as *const core::ffi::c_void,
            std::mem::size_of::<i32>() as u32,
        );
    }
}

#[cfg(not(windows))]
pub fn make_overlay_ghost(_hwnd_u32: u32) {}

/// Sets or clears `WDA_EXCLUDEFROMCAPTURE` (Win10 2004+) on an overlay window, hiding it
/// from other capture software. Controlled by `Settings::hide_overlays_from_capture`.
#[cfg(windows)]
pub fn set_capture_hidden(hwnd_u32: u32, hidden: bool) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE, WDA_NONE};

    let hwnd = HWND(hwnd_u32 as usize as *mut _);
    let affinity = if hidden { WDA_EXCLUDEFROMCAPTURE } else { WDA_NONE };
    unsafe {
        let _ = SetWindowDisplayAffinity(hwnd, affinity);
    }
}

#[cfg(not(windows))]
pub fn set_capture_hidden(_hwnd_u32: u32, _hidden: bool) {}

/// Restores and focuses a window, used when the Window-mode picker returns a target.
#[cfg(windows)]
pub fn bring_window_to_foreground(hwnd_u32: u32) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{IsIconic, SetForegroundWindow, ShowWindow, SW_RESTORE};

    let hwnd = HWND(hwnd_u32 as usize as *mut _);
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let _ = SetForegroundWindow(hwnd);
    }
}

#[cfg(not(windows))]
pub fn bring_window_to_foreground(_hwnd_u32: u32) {}

/// Waits up to `timeout_ms` for a process to exit, then force-kills it. Safety net for
/// ffmpeg's graceful stdin-close stop.
#[cfg(windows)]
pub fn wait_or_kill_process(pid: u32, timeout_ms: u32) {
    use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows::Win32::System::Threading::{OpenProcess, TerminateProcess, WaitForSingleObject, PROCESS_ACCESS_RIGHTS, PROCESS_TERMINATE};

    const SYNCHRONIZE: PROCESS_ACCESS_RIGHTS = PROCESS_ACCESS_RIGHTS(0x0010_0000);
    unsafe {
        let Ok(handle) = OpenProcess(PROCESS_TERMINATE | SYNCHRONIZE, false, pid) else { return };
        if WaitForSingleObject(handle, timeout_ms) != WAIT_OBJECT_0 {
            log::warn!("process {pid} didn't exit within {timeout_ms}ms of a graceful stop — force-killing it");
            let _ = TerminateProcess(handle, 1);
        }
        let _ = CloseHandle(handle);
    }
}

#[cfg(not(windows))]
pub fn wait_or_kill_process(_pid: u32, _timeout_ms: u32) {}

// 2 = unresolved, until a check or request completes once.
#[cfg(windows)]
static BORDERLESS_GRANTED: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(2);

#[cfg(windows)]
fn set_borderless_granted(granted: bool) {
    BORDERLESS_GRANTED.store(granted as u8, std::sync::atomic::Ordering::Relaxed);
}

/// Whether borderless capture is granted. Must never block, since capture setup gates
/// on it. Until resolved, unpackaged builds report `true` and packaged builds `false`
/// (record bordered rather than risk a failed start).
#[cfg(windows)]
pub fn borderless_capture_granted() -> bool {
    match BORDERLESS_GRANTED.load(std::sync::atomic::Ordering::Relaxed) {
        0 => false,
        1 => true,
        _ => !is_packaged(),
    }
}

#[cfg(not(windows))]
pub fn borderless_capture_granted() -> bool {
    true
}

/// Current state of an OS consent capability, for the settings warning in the UI.
#[derive(serde::Serialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityStatus {
    /// Unpackaged build; the capability doesn't apply.
    NotApplicable,
    /// Packaged, not decided yet; requesting access shows the OS prompt.
    NeedsPrompt,
    Granted,
    /// Packaged and denied by the user or policy. Windows won't prompt again; only
    /// Settings can change it.
    Denied,
}

/// Consent-gated capabilities, shown together under one permissions UI.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityKind {
    /// `graphicsCaptureWithoutBorder`: keeps the yellow capture border out of recordings.
    BorderlessCapture,
    /// `microphone`: capturing the mic as an audio track.
    Microphone,
}

impl CapabilityKind {
    pub const ALL: [CapabilityKind; 2] = [CapabilityKind::BorderlessCapture, CapabilityKind::Microphone];

    /// Name Windows tracks consent under; matches the manifest capability `Name`.
    fn capability_name(self) -> &'static str {
        match self {
            Self::BorderlessCapture => "graphicsCaptureWithoutBorder",
            Self::Microphone => "microphone",
        }
    }

    /// Windows Settings page for this capability, for after a denial.
    pub fn settings_uri(self) -> &'static str {
        match self {
            Self::BorderlessCapture => "ms-settings:privacy-graphicscapturewithoutborder",
            Self::Microphone => "ms-settings:privacy-microphone",
        }
    }
}

/// Checks OS consent for `kind` without prompting. Blocks on WinRT; run off the UI thread.
#[cfg(windows)]
pub fn capability_status(kind: CapabilityKind) -> CapabilityStatus {
    if !is_packaged() {
        return CapabilityStatus::NotApplicable;
    }
    use windows::Security::Authorization::AppCapabilityAccess::{AppCapability, AppCapabilityAccessStatus};
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
    use windows_core::HSTRING;

    unsafe { let _ = CoInitializeEx(None, COINIT_MULTITHREADED); }
    match AppCapability::Create(&HSTRING::from(kind.capability_name())).and_then(|cap| cap.CheckAccess()) {
        Ok(AppCapabilityAccessStatus::Allowed) => {
            if kind == CapabilityKind::BorderlessCapture { set_borderless_granted(true); }
            CapabilityStatus::Granted
        }
        Ok(AppCapabilityAccessStatus::UserPromptRequired) => CapabilityStatus::NeedsPrompt,
        Ok(status) => {
            log::info!("{kind:?}: denied (status {})", status.0);
            if kind == CapabilityKind::BorderlessCapture { set_borderless_granted(false); }
            CapabilityStatus::Denied
        }
        Err(e) => {
            log::warn!("{kind:?} status check failed: {e}");
            CapabilityStatus::NeedsPrompt
        }
    }
}

#[cfg(not(windows))]
pub fn capability_status(_kind: CapabilityKind) -> CapabilityStatus {
    CapabilityStatus::NotApplicable
}

/// Shows the OS consent prompt for `kind` if Windows hasn't recorded a decision yet.
/// Blocks on WinRT/WASAPI; run off the UI thread. Microphone consent has no request
/// API, so it is triggered by briefly opening a capture stream.
#[cfg(windows)]
pub fn request_capability(kind: CapabilityKind) -> CapabilityStatus {
    if !is_packaged() {
        return CapabilityStatus::NotApplicable;
    }
    match kind {
        CapabilityKind::BorderlessCapture => request_borderless_capture_access(),
        CapabilityKind::Microphone => match crate::recording::audio_capture::request_microphone_consent() {
            Ok(()) => CapabilityStatus::Granted,
            Err(e) => {
                log::warn!("microphone consent request failed: {e}");
                CapabilityStatus::Denied
            }
        },
    }
}

#[cfg(not(windows))]
pub fn request_capability(_kind: CapabilityKind) -> CapabilityStatus {
    CapabilityStatus::NotApplicable
}

/// Runs the request on an MTA thread: a blocking `.get()` on an STA thread deadlocks
/// because the completion needs a message pump that isn't running.
#[cfg(windows)]
fn request_borderless_capture_access() -> CapabilityStatus {
    use windows::Graphics::Capture::{GraphicsCaptureAccess, GraphicsCaptureAccessKind};
    use windows::Security::Authorization::AppCapabilityAccess::AppCapabilityAccessStatus;
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

    unsafe { let _ = CoInitializeEx(None, COINIT_MULTITHREADED); }
    match GraphicsCaptureAccess::RequestAccessAsync(GraphicsCaptureAccessKind::Borderless).and_then(|op| op.get()) {
        Ok(AppCapabilityAccessStatus::Allowed) => {
            log::info!("borderless screen capture: granted");
            set_borderless_granted(true);
            CapabilityStatus::Granted
        }
        Ok(status) => {
            log::info!("borderless screen capture: not granted (status {}) — recording with the OS capture border", status.0);
            set_borderless_granted(false);
            CapabilityStatus::Denied
        }
        Err(e) => {
            log::warn!("borderless screen capture request failed: {e} — recording with the OS capture border");
            set_borderless_granted(false);
            CapabilityStatus::Denied
        }
    }
}

/// Sets whole-window opacity (0-255). Needs `WS_EX_LAYERED` set first.
#[cfg(windows)]
pub fn set_window_opacity(hwnd_u32: u32, alpha: u8) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, SetLayeredWindowAttributes, SetWindowLongPtrW, GWL_EXSTYLE, LWA_ALPHA, WS_EX_LAYERED,
    };

    let hwnd = HWND(hwnd_u32 as usize as *mut _);
    unsafe {
        let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        if ex_style & (WS_EX_LAYERED.0 as isize) == 0 {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex_style | WS_EX_LAYERED.0 as isize);
        }
        let _ = SetLayeredWindowAttributes(hwnd, windows::Win32::Foundation::COLORREF(0), alpha, LWA_ALPHA);
    }
}

#[cfg(not(windows))]
pub fn set_window_opacity(_hwnd_u32: u32, _alpha: u8) {}


/// True if the process runs elevated.
#[cfg(windows)]
pub fn is_elevated() -> bool {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Security::{
        GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut return_len = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut elevation as *mut _ as *mut _),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut return_len,
        )
        .is_ok();
        let _ = CloseHandle(token);
        ok && elevation.TokenIsElevated != 0
    }
}

#[cfg(not(windows))]
pub fn is_elevated() -> bool {
    false
}

/// Starts an elevated copy of the app ("runas"). True once the new process is
/// running; false when the prompt was refused or nothing could be started.
#[cfg(windows)]
pub fn start_elevated() -> bool {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    // A packaged exe cannot be elevated by path; its app entry can.
    let target = if is_packaged() {
        match package_family_name() {
            Some(family) => format!("shell:AppsFolder\\{family}!CAPCOVE"),
            None => return false,
        }
    } else {
        std::env::current_exe().unwrap_or_default().to_string_lossy().into_owned()
    };
    let exe_wide: Vec<u16> = target.encode_utf16().chain([0u16]).collect();
    let verb: Vec<u16> = "runas".encode_utf16().chain([0u16]).collect();
    let started = unsafe {
        ShellExecuteW(
            None,
            windows::core::PCWSTR(verb.as_ptr()),
            windows::core::PCWSTR(exe_wide.as_ptr()),
            windows::core::PCWSTR(std::ptr::null()),
            windows::core::PCWSTR(std::ptr::null()),
            SW_SHOWNORMAL,
        )
    };
    // Values above 32 mean the new process was started.
    started.0 as usize > 32
}

#[cfg(not(windows))]
pub fn start_elevated() -> bool {
    false
}

/// Relaunches with UAC elevation, then exits; stays when the prompt is refused.
pub fn restart_as_admin() {
    if start_elevated() {
        std::process::exit(0);
    }
}


/// Creates a logon task that launches the app with highest privileges.
/// The caller must already be elevated.
#[cfg(windows)]
pub fn create_admin_autostart() -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    // Same flag as the Run value, so a logon start stays in the tray.
    let command = if is_packaged() {
        // The exe inside the package cannot be started by path; the app entry can,
        // and RunAs from this elevated task keeps it elevated.
        let family = package_family_name().ok_or("no package family name")?;
        format!(
            "powershell -NoProfile -WindowStyle Hidden -Command Start-Process 'shell:AppsFolder\\{family}!CAPCOVE' -ArgumentList '--autostart' -Verb RunAs"
        )
    } else {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        format!("\"{}\" --autostart", exe.to_string_lossy())
    };
    let status = std::process::Command::new("schtasks")
        .args([
            "/create",
            "/f",
            "/tn",
            "Capcove",
            "/tr",
            &command,
            "/sc",
            "onlogon",
            "/rl",
            "highest",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .map_err(|e| e.to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err("schtasks /create failed".into())
    }
}

#[cfg(not(windows))]
pub fn create_admin_autostart() -> Result<(), String> {
    Ok(())
}

/// Removes the app's logon task if it exists.
#[cfg(windows)]
pub fn remove_admin_autostart() {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let _ = std::process::Command::new("schtasks")
        .args(["/delete", "/f", "/tn", "Capcove"])
        .creation_flags(CREATE_NO_WINDOW)
        .status();
}

#[cfg(not(windows))]
pub fn remove_admin_autostart() {}

/// True when running from an installed MSIX/AppX package. Such installs get their
/// Start Menu entry from the manifest and are updated by the Store.
#[cfg(windows)]
pub fn is_packaged() -> bool {
    extern "system" {
        fn GetCurrentPackageFullName(length: *mut u32, full_name: *mut u16) -> u32;
    }
    const APPMODEL_ERROR_NO_PACKAGE: u32 = 15700;

    let mut length: u32 = 0;
    let result = unsafe { GetCurrentPackageFullName(&mut length, std::ptr::null_mut()) };
    result != APPMODEL_ERROR_NO_PACKAGE
}

#[cfg(not(windows))]
pub fn is_packaged() -> bool {
    false
}

/// Package family name (e.g. `Publisher.App_xxxxxxxxxxxxx`) when packaged, else `None`.
/// Used to find the package's real writable folders, which differ from the redirected
/// `%LOCALAPPDATA%` paths.
#[cfg(windows)]
pub fn package_family_name() -> Option<String> {
    extern "system" {
        fn GetCurrentPackageFamilyName(length: *mut u32, name: *mut u16) -> u32;
    }
    const ERROR_INSUFFICIENT_BUFFER: u32 = 122;

    let mut length: u32 = 0;
    // First call reports the required buffer length, including the null.
    if unsafe { GetCurrentPackageFamilyName(&mut length, std::ptr::null_mut()) } != ERROR_INSUFFICIENT_BUFFER
        || length == 0
    {
        return None; // not packaged, or no name
    }
    let mut buf = vec![0u16; length as usize];
    if unsafe { GetCurrentPackageFamilyName(&mut length, buf.as_mut_ptr()) } != 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&buf[..(length as usize).saturating_sub(1)]))
}

#[cfg(not(windows))]
pub fn package_family_name() -> Option<String> {
    None
}

#[cfg(all(windows, not(debug_assertions)))]
pub fn register_app_shortcut(run_as_admin: bool) -> Result<(), Box<dyn std::error::Error>> {
    use std::env;
    use std::path::PathBuf;

    if is_packaged() {
        log::info!("Running as a packaged app (MSIX); skipping Start Menu shortcut creation");
        return Ok(());
    }
    use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
        IPersistFile,
    };
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
    use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
    use windows::core::{Interface, PCWSTR, PROPVARIANT};

    let current_exe = env::current_exe()?;
    let appdata = env::var("APPDATA")?;
    let shortcut_dir = PathBuf::from(appdata).join("Microsoft\\Windows\\Start Menu\\Programs");
    let shortcut_path = shortcut_dir.join("Capcove.lnk");

    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let shell_link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        let exe_path_u16: Vec<u16> = current_exe
            .to_string_lossy()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        shell_link.SetPath(PCWSTR(exe_path_u16.as_ptr()))?;
        if let Some(parent) = current_exe.parent() {
            let working_dir_u16: Vec<u16> = parent
                .to_string_lossy()
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            shell_link.SetWorkingDirectory(PCWSTR(working_dir_u16.as_ptr()))?;
        }
        let prop_store: IPropertyStore = shell_link.cast()?;
        let app_id = PROPVARIANT::from("dev.xacnio.capcove");
        prop_store.SetValue(&PKEY_AppUserModel_ID, &app_id)?;
        prop_store.Commit()?;
        let persist_file: IPersistFile = shell_link.cast()?;
        let shortcut_path_u16: Vec<u16> = shortcut_path
            .to_string_lossy()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        persist_file.Save(PCWSTR(shortcut_path_u16.as_ptr()), true)?;
    }

    // SLDF_RUNAS_USER (0x2000) in the .lnk LinkFlags at offset 0x14 controls
    // "Run as administrator".
    if let Ok(mut data) = std::fs::read(&shortcut_path) {
        if data.len() >= 0x18 {
            let flags = u32::from_le_bytes([data[0x14], data[0x15], data[0x16], data[0x17]]);
            let new_flags = if run_as_admin { flags | 0x2000 } else { flags & !0x2000 };
            if new_flags != flags {
                data[0x14..0x18].copy_from_slice(&new_flags.to_le_bytes());
                std::fs::write(&shortcut_path, &data)?;
            }
        }
    }

    Ok(())
}

/// Creates or updates the Start Menu shortcut with the current exe path and admin flag.
/// No-op in debug builds or off Windows.
pub fn update_start_menu_shortcut(run_as_admin: bool) {
    let _ = run_as_admin;
    #[cfg(all(windows, not(debug_assertions)))]
    if let Err(e) = register_app_shortcut(run_as_admin) {
        log::warn!("failed to update start menu shortcut: {e}");
    }
}

/// Loopback port used to ask a running instance to open its gallery window.
const SINGLE_INSTANCE_PORT: u16 = 58312;

/// Claims a process-wide named mutex. Returns `true` for the first instance; otherwise
/// signals the running instance to open its gallery window and returns `false`.
#[cfg(windows)]
pub fn acquire_single_instance() -> bool {
    acquire_single_instance_with(true)
}

/// `notify` asks a running instance to show its window.
#[cfg(windows)]
pub fn acquire_single_instance_with(notify: bool) -> bool {
    use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows::Win32::System::Threading::CreateMutexW;

    // Reverse-DNS id, to avoid colliding with other builds of the same codebase.
    let Ok(handle) = (unsafe { CreateMutexW(None, true, windows::core::w!("Local\\dev.xacnio.capcove.SingleInstanceMutex")) }) else {
        return true; // don't block startup over it
    };
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        if notify {
            notify_running_instance();
        }
        return false;
    }
    // Never closed; Windows releases the mutex on process exit.
    let _ = handle;
    true
}

#[cfg(not(windows))]
pub fn acquire_single_instance() -> bool {
    true
}

/// Asks the running instance to open its gallery window. Short retries cover the
/// moment before its listener binds.
#[cfg(windows)]
fn notify_running_instance() {
    use std::net::{SocketAddr, TcpStream};
    use std::time::Duration;

    let addr: SocketAddr = ([127, 0, 0, 1], SINGLE_INSTANCE_PORT).into();
    for _ in 0..5 {
        if TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_ok() {
            return;
        }
        std::thread::sleep(Duration::from_millis(150));
    }
}

/// Background listener that opens the gallery window when a second instance signals.
pub fn start_single_instance_listener(app: crate::host::AppHandle) {
    std::thread::spawn(move || {
        use std::net::{Ipv4Addr, TcpListener};
        let Ok(listener) = TcpListener::bind((Ipv4Addr::LOCALHOST, SINGLE_INSTANCE_PORT)) else {
            return; // port unavailable; best effort only
        };
        for stream in listener.incoming() {
            if stream.is_err() {
                continue;
            }
            let app2 = app.clone();
            let _ = app.run_on_main_thread(move || {
                crate::tray::show_main(&app2);
            });
        }
    });
}

/// Sets this process's AppUserModelID for taskbar grouping. Toasts use
/// [`register_notification_aumid`] instead.
#[cfg(windows)]
pub fn set_app_user_model_id() {
    use windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
    unsafe {
        let _ = SetCurrentProcessExplicitAppUserModelID(windows::core::w!("dev.xacnio.capcove"));
    }
}

#[cfg(not(windows))]
pub fn set_app_user_model_id() {}

/// Registers the app's AppUserModelID with a display name and icon, so toasts show the
/// app instead of the host process. `icon_path` must be a real `.ico` on disk.
#[cfg(windows)]
pub fn register_notification_aumid(icon_path: &std::path::Path) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let key = r"HKCU\Software\Classes\AppUserModelId\dev.xacnio.capcove";
    let run = |args: &[&str]| {
        let _ = std::process::Command::new("reg")
            .args(args)
            .creation_flags(CREATE_NO_WINDOW)
            .status();
    };
    run(&["add", key, "/v", "DisplayName", "/t", "REG_SZ", "/d", "Capcove", "/f"]);
    if let Some(icon_str) = icon_path.to_str() {
        run(&["add", key, "/v", "IconUri", "/t", "REG_SZ", "/d", icon_str, "/f"]);
    }
}

#[cfg(not(windows))]
pub fn register_notification_aumid(_icon_path: &std::path::Path) {}

/// Opts a process out of EcoQoS so it stays on full-speed cores while a game has focus.
/// `None` means the current process.
#[cfg(windows)]
pub fn disable_power_throttling(pid: Option<u32>) {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        GetCurrentProcess, OpenProcess, ProcessPowerThrottling, SetProcessInformation, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_STATE, PROCESS_SET_INFORMATION,
    };

    let state = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        StateMask: 0,
    };
    unsafe {
        let (handle, owned) = match pid {
            Some(pid) => match OpenProcess(PROCESS_SET_INFORMATION, false, pid) {
                Ok(h) => (h, true),
                Err(_) => return,
            },
            None => (GetCurrentProcess(), false),
        };
        let _ = SetProcessInformation(
            handle,
            ProcessPowerThrottling,
            &state as *const _ as *const core::ffi::c_void,
            std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        );
        if owned {
            let _ = CloseHandle(handle);
        }
    }
}

#[cfg(not(windows))]
pub fn disable_power_throttling(_pid: Option<u32>) {}

/// Raises the calling thread one step above normal priority.
#[cfg(windows)]
pub fn raise_current_thread_priority() {
    use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL};
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
    }
}

#[cfg(not(windows))]
pub fn raise_current_thread_priority() {}
