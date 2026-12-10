//! Audio endpoints and the apps currently playing sound.

use std::collections::HashSet;
use std::path::Path;

use windows::core::{Interface, PWSTR};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::{CloseHandle, FALSE};
use windows::Win32::Media::Audio::{
    eCapture, eConsole, eRender, AudioSessionStateActive, IAudioSessionControl2, IAudioSessionManager2,
    IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator, DEVICE_STATE_ACTIVE,
};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED, STGM_READ};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION,
};

#[derive(Clone)]
pub struct Device {
    pub id: String,
    pub label: String,
    pub is_default: bool,
}

fn enumerator() -> Option<IMMDeviceEnumerator> {
    unsafe {
        // Already-initialized threads report S_FALSE or a mode change; both are fine.
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()
    }
}

fn friendly_name(device: &IMMDevice) -> String {
    unsafe {
        let Ok(store) = device.OpenPropertyStore(STGM_READ) else { return String::new() };
        let Ok(value) = store.GetValue(&PKEY_Device_FriendlyName) else { return String::new() };
        const VT_LPWSTR: u16 = 31;
        let raw = value.as_raw();
        if raw.Anonymous.Anonymous.vt != VT_LPWSTR {
            return String::new();
        }
        let ptr = raw.Anonymous.Anonymous.Anonymous.pwszVal;
        if ptr.is_null() {
            return String::new();
        }
        PWSTR(ptr).to_string().unwrap_or_default()
    }
}

/// Active output (`capture == false`) or input endpoints.
pub fn list(capture: bool) -> Vec<Device> {
    let Some(enumerator) = enumerator() else { return Vec::new() };
    let flow = if capture { eCapture } else { eRender };
    unsafe {
        let Ok(collection) = enumerator.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE) else { return Vec::new() };
        let default_id = enumerator
            .GetDefaultAudioEndpoint(flow, eConsole)
            .ok()
            .and_then(|device| device.GetId().ok())
            .and_then(|id| id.to_string().ok());
        let count = collection.GetCount().unwrap_or(0);
        (0..count)
            .filter_map(|ix| {
                let device = collection.Item(ix).ok()?;
                let id = device.GetId().ok()?.to_string().ok()?;
                let label = friendly_name(&device);
                Some(Device {
                    is_default: default_id.as_deref() == Some(id.as_str()),
                    label: if label.is_empty() { format!("Device {}", ix + 1) } else { label },
                    id,
                })
            })
            .collect()
    }
}

fn exe_stem(pid: u32) -> Option<String> {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid).ok()?;
        let mut buf = [0u16; 512];
        let mut size = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(handle, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut size);
        let _ = CloseHandle(handle);
        ok.ok()?;
        let path = String::from_utf16_lossy(&buf[..size as usize]);
        Path::new(&path).file_stem()?.to_str().map(str::to_owned)
    }
}

/// Executable stems of processes with an audio session that is playing right now.
pub fn active_apps() -> Vec<String> {
    let Some(enumerator) = enumerator() else { return Vec::new() };
    let own_pid = unsafe { GetCurrentProcessId() };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    unsafe {
        let Ok(devices) = enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) else { return out };
        for ix in 0..devices.GetCount().unwrap_or(0) {
            let Ok(device) = devices.Item(ix) else { continue };
            let Ok(manager) = device.Activate::<IAudioSessionManager2>(CLSCTX_ALL, None) else { continue };
            let Ok(sessions) = manager.GetSessionEnumerator() else { continue };
            for session_ix in 0..sessions.GetCount().unwrap_or(0) {
                let Ok(session) = sessions.GetSession(session_ix) else { continue };
                if session.GetState() != Ok(AudioSessionStateActive) {
                    continue;
                }
                let Ok(session) = session.cast::<IAudioSessionControl2>() else { continue };
                let pid = session.GetProcessId().unwrap_or(0);
                if pid == 0 || pid == own_pid {
                    continue;
                }
                let Some(exe) = exe_stem(pid) else { continue };
                if seen.insert(exe.to_ascii_lowercase()) {
                    out.push(exe);
                }
            }
        }
    }
    out
}
