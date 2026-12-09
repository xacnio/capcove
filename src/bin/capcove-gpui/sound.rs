//! Sound effect previews: synthesized preset tones and audio files.

use std::path::{Path, PathBuf};

use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Media::Audio::{PlaySoundW, SND_MEMORY, SND_NODEFAULT, SND_SYNC};
use windows::Win32::Media::Multimedia::mciSendStringW;

const SAMPLE_RATE: u32 = 48_000;

pub const PRESETS: [(&str, &str); 9] = [
    ("soft_ping", "Soft Ping"),
    ("marimba", "Marimba"),
    ("glass", "Glass"),
    ("soft_bell", "Soft Bell"),
    ("two_tone_up", "Two-Tone Up"),
    ("two_tone_down", "Two-Tone Down"),
    ("coin", "Coin"),
    ("success", "Success"),
    ("alert", "Alert"),
];

pub enum Source {
    Preset(String),
    File(PathBuf),
}

impl Source {
    /// Reads a `{ "kind": "preset" | "custom", ... }` setting; `None` for a custom slot with no file.
    pub fn from_json(source: &serde_json::Value, default_preset: &str) -> Option<Self> {
        let text = |key: &str| source.get(key).and_then(serde_json::Value::as_str);
        match text("kind") {
            Some("custom") => text("path").filter(|p| !p.is_empty()).map(|p| Source::File(p.into())),
            _ => Some(Source::Preset(text("preset").unwrap_or(default_preset).to_owned())),
        }
    }
}

/// Plays the sound effect set for `event` (e.g. `clip_saved`) unless it is turned off.
pub fn play_event(settings: &crate::settings::Settings, event: &str) {
    let setting = settings.get(&["sound_effects", event]);
    if !setting.and_then(|s| s.get("enabled")).and_then(serde_json::Value::as_bool).unwrap_or(true) {
        return;
    }
    let default_preset = match event {
        "recording_started" => "two_tone_up",
        "recording_stopped" => "two_tone_down",
        "buffer_stopped" => "marimba",
        "clip_saved" => "success",
        _ => "soft_ping",
    };
    let source = setting.and_then(|s| s.get("source")).cloned().unwrap_or_default();
    if let Some(source) = Source::from_json(&source, default_preset) {
        preview(source);
    }
}

/// (overtone ratio, amplitude, decay rate)
type Partial = (f32, f32, f32);

const SOFT_PING: &[Partial] = &[(1.0, 0.9, 3.5), (2.0, 0.15, 6.0)];
const MARIMBA: &[Partial] = &[(1.0, 0.85, 4.5), (3.97, 0.35, 9.0)];
const GLASS: &[Partial] = &[(1.0, 0.6, 2.2), (1.006, 0.6, 2.2), (2.0, 0.2, 3.0)];
const SOFT_BELL: &[Partial] = &[(1.0, 0.7, 2.0), (2.4, 0.35, 3.2), (3.0, 0.2, 4.0)];
const TONE: &[Partial] = &[(1.0, 1.0, 1.5), (2.0, 0.25, 3.0)];

const C5: f32 = 523.25;
const E5: f32 = 659.25;
const G5: f32 = 783.99;
const A5: f32 = 880.0;
const B5: f32 = 987.77;
const E6: f32 = 1318.51;

fn tone(out: &mut Vec<f32>, freq: f32, partials: &[Partial], ms: u32, amp: f32) {
    let total = (SAMPLE_RATE * ms / 1000).max(1);
    let attack = (total / 20).max(1);
    // Fade the tail to silence so the cut doesn't click.
    let release = (SAMPLE_RATE * 12 / 1000).min(total / 2).max(1);
    out.extend((0..total).map(|n| {
        let t = n as f32 / SAMPLE_RATE as f32;
        let raw: f32 = partials
            .iter()
            .map(|&(ratio, a, decay)| (std::f32::consts::TAU * freq * ratio * t).sin() * a * (-decay * t).exp())
            .sum();
        let attack_env = (n as f32 / attack as f32).min(1.);
        let release_env = if n + release >= total { (total - n) as f32 / release as f32 } else { 1. };
        raw * attack_env * release_env * amp
    }));
}

fn rest(out: &mut Vec<f32>, ms: u32) {
    out.extend(std::iter::repeat_n(0., (SAMPLE_RATE * ms / 1000) as usize));
}

fn synthesize(preset: &str) -> Vec<f32> {
    let mut out = Vec::new();
    match preset {
        "marimba" => tone(&mut out, A5, MARIMBA, 280, 0.3),
        "glass" => tone(&mut out, C5 * 2., GLASS, 500, 0.28),
        "soft_bell" => tone(&mut out, A5, SOFT_BELL, 450, 0.3),
        "two_tone_up" => {
            tone(&mut out, 440., SOFT_PING, 120, 0.3);
            tone(&mut out, 660., SOFT_PING, 220, 0.3);
        }
        "two_tone_down" => {
            tone(&mut out, 660., SOFT_PING, 120, 0.3);
            tone(&mut out, 440., SOFT_PING, 220, 0.3);
        }
        "coin" => {
            tone(&mut out, B5, TONE, 60, 0.28);
            tone(&mut out, E6, TONE, 220, 0.28);
        }
        "success" => {
            tone(&mut out, C5, TONE, 80, 0.28);
            tone(&mut out, E5, TONE, 80, 0.28);
            tone(&mut out, G5, TONE, 200, 0.28);
        }
        "alert" => {
            tone(&mut out, A5, TONE, 80, 0.28);
            rest(&mut out, 60);
            tone(&mut out, A5, TONE, 80, 0.28);
        }
        _ => tone(&mut out, E6, SOFT_PING, 260, 0.3),
    }
    out
}

fn wav(samples: &[f32]) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let mut bytes = Vec::with_capacity(44 + data_len as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    bytes.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_len.to_le_bytes());
    for sample in samples {
        bytes.extend_from_slice(&((sample.clamp(-1., 1.) * i16::MAX as f32) as i16).to_le_bytes());
    }
    bytes
}

fn mci(command: &str) -> bool {
    unsafe { mciSendStringW(&HSTRING::from(command), None, None) == 0 }
}

fn play_file(path: &Path) {
    let alias = "capcove_preview";
    mci(&format!("close {alias}"));
    if mci(&format!("open \"{}\" type mpegvideo alias {alias}", path.display())) {
        mci(&format!("play {alias} wait"));
        mci(&format!("close {alias}"));
    }
}

/// Plays on a background thread; returns immediately.
pub fn preview(source: Source) {
    std::thread::spawn(move || match source {
        Source::Preset(preset) => {
            let bytes = wav(&synthesize(&preset));
            unsafe {
                let _ = PlaySoundW(PCWSTR(bytes.as_ptr().cast()), None, SND_MEMORY | SND_SYNC | SND_NODEFAULT);
            }
        }
        Source::File(path) => play_file(&path),
    });
}

/// `%SystemRoot%\Media\*.wav`, sorted by name.
pub fn windows_sounds() -> Vec<(String, PathBuf)> {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
    let mut sounds: Vec<(String, PathBuf)> = std::fs::read_dir(Path::new(&root).join("Media"))
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("wav")))
                .filter_map(|path| Some((path.file_stem()?.to_str()?.to_owned(), path)))
                .collect()
        })
        .unwrap_or_default();
    sounds.sort_by(|a, b| a.0.cmp(&b.0));
    sounds
}
