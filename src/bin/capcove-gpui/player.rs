//! Video playback: a decoder thread for frames and one for the selected audio track.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use anyhow::Context as _;
use std::time::{Duration, Instant};

use capcove::media::{AudioReader, AudioTrack, VideoReader};
use gpui::RenderImage;
use windows::Win32::Media::Audio::{
    waveOutClose, waveOutOpen, waveOutPause, waveOutPrepareHeader, waveOutReset, waveOutRestart,
    waveOutUnprepareHeader, waveOutWrite, CALLBACK_NULL, HWAVEOUT, WAVEFORMATEX, WAVEHDR, WAVE_MAPPER,
};

const IDLE_POLL: Duration = Duration::from_millis(15);

/// Playback position: `base` plus the time since `started` while playing.
#[derive(Clone, Copy)]
struct Clock {
    base: Duration,
    started: Option<Instant>,
}

impl Clock {
    fn position(self) -> Duration {
        self.base + self.started.map_or(Duration::ZERO, |at| at.elapsed())
    }
}

struct Shared {
    clock: Mutex<Clock>,
    duration: Duration,
    frame: Mutex<Option<Arc<RenderImage>>>,
    frame_seq: AtomicU64,
    seek_seq: AtomicU64,
    seek_target: Mutex<Duration>,
    /// The last seek only needs the nearest keyframe.
    seek_fast: AtomicBool,
    /// f32 bits; already includes mute.
    volume: AtomicU32,
    /// Bumped on a track switch; the old audio thread stops when it no longer matches.
    audio_seq: AtomicU64,
    stop: AtomicBool,
}

pub struct Player {
    shared: Arc<Shared>,
    pub size: (u32, u32),
    path: PathBuf,
    /// Audio streams in container order.
    tracks: Vec<AudioTrack>,
    track: usize,
}

impl Player {
    pub fn open(path: &Path, volume: f32, hardware: bool) -> anyhow::Result<Self> {
        // The reader is bound to the thread that opens it, so the decoder
        // thread opens the file and reports what it found.
        let (info_tx, info_rx) = std::sync::mpsc::sync_channel(1);
        let video_path = path.to_path_buf();
        thread::spawn(move || {
            let reader = match VideoReader::open_auto(&video_path, hardware) {
                Ok(reader) => reader,
                Err(err) => {
                    let _ = info_tx.send(Err(err));
                    return;
                }
            };
            let info = reader.info();
            let shared = Arc::new(Shared {
                clock: Mutex::new(Clock { base: Duration::ZERO, started: None }),
                duration: info.duration.unwrap_or_default(),
                frame: Mutex::new(None),
                frame_seq: AtomicU64::new(0),
                seek_seq: AtomicU64::new(0),
                seek_target: Mutex::new(Duration::ZERO),
                seek_fast: AtomicBool::new(false),
                volume: AtomicU32::new(volume.to_bits()),
                audio_seq: AtomicU64::new(0),
                stop: AtomicBool::new(false),
            });
            let found = ((info.width, info.height), info.audio_tracks.clone(), shared.clone());
            if info_tx.send(Ok(found)).is_err() {
                return;
            }
            if let Err(err) = video_loop(reader, &shared) {
                eprintln!("video playback stopped: {err:#}");
            }
        });
        let (size, tracks, shared) = info_rx.recv().context("Video decoder stopped")??;
        let player = Self { shared, size, path: path.to_path_buf(), tracks, track: 0 };
        player.start_audio();
        Ok(player)
    }

    /// Track titles for a picker, in container order.
    pub fn audio_tracks(&self) -> impl Iterator<Item = Option<&str>> {
        self.tracks.iter().map(|track| track.name.as_deref())
    }

    pub fn audio_track(&self) -> usize {
        self.track
    }

    pub fn set_audio_track(&mut self, track: usize) {
        if track != self.track && track < self.tracks.len() {
            self.track = track;
            self.start_audio();
        }
    }

    fn start_audio(&self) {
        let Some(stream) = self.tracks.get(self.track).map(|track| track.stream_index) else { return };
        let seq = self.shared.audio_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let (path, shared) = (self.path.clone(), self.shared.clone());
        thread::spawn(move || {
            if let Err(err) = audio_loop(&path, stream, seq, &shared) {
                eprintln!("audio playback stopped: {err:#}");
            }
        });
    }

    pub fn duration(&self) -> Duration {
        self.shared.duration
    }

    pub fn position(&self) -> Duration {
        self.shared.clock.lock().unwrap().position().min(self.shared.duration)
    }

    pub fn playing(&self) -> bool {
        self.shared.clock.lock().unwrap().started.is_some()
    }

    pub fn play(&self) {
        let mut clock = self.shared.clock.lock().unwrap();
        if clock.started.is_some() {
            return;
        }
        if clock.base >= self.shared.duration {
            drop(clock);
            self.seek(Duration::ZERO);
            clock = self.shared.clock.lock().unwrap();
        }
        clock.started = Some(Instant::now());
    }

    pub fn pause(&self) {
        let mut clock = self.shared.clock.lock().unwrap();
        *clock = Clock { base: clock.position().min(self.shared.duration), started: None };
    }

    pub fn seek(&self, target: Duration) {
        self.seek_with(target, false);
    }

    /// Like `seek`, but shows the nearest keyframe so dragging stays smooth.
    pub fn scrub(&self, target: Duration) {
        self.seek_with(target, true);
    }

    fn seek_with(&self, target: Duration, fast: bool) {
        let target = target.min(self.shared.duration);
        let mut clock = self.shared.clock.lock().unwrap();
        clock.base = target;
        if clock.started.is_some() {
            clock.started = Some(Instant::now());
        }
        *self.shared.seek_target.lock().unwrap() = target;
        self.shared.seek_fast.store(fast, Ordering::SeqCst);
        self.shared.seek_seq.fetch_add(1, Ordering::SeqCst);
    }

    pub fn set_volume(&self, volume: f32) {
        self.shared.volume.store(volume.clamp(0., 1.).to_bits(), Ordering::Relaxed);
    }

    /// The latest decoded frame and a counter that changes with it.
    pub fn frame(&self) -> (u64, Option<Arc<RenderImage>>) {
        (self.shared.frame_seq.load(Ordering::Acquire), self.shared.frame.lock().unwrap().clone())
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
    }
}

fn to_image(frame: capcove::media::VideoFrame) -> Option<Arc<RenderImage>> {
    let buffer = image::RgbaImage::from_raw(frame.width, frame.height, frame.pixels)?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(buffer)])))
}

fn publish(shared: &Shared, frame: capcove::media::VideoFrame) {
    if let Some(image) = to_image(frame) {
        *shared.frame.lock().unwrap() = Some(image);
        shared.frame_seq.fetch_add(1, Ordering::Release);
    }
}

/// Stops the clock at the end of the video.
fn finish(shared: &Shared) {
    let mut clock = shared.clock.lock().unwrap();
    *clock = Clock { base: shared.duration, started: None };
}

fn video_loop(mut reader: VideoReader, shared: &Shared) -> anyhow::Result<()> {
    if let Some(frame) = reader.next_frame()? {
        publish(shared, frame);
    }
    let mut seen_seek = 0;
    let mut pending = None;
    let mut ended = false;
    while !shared.stop.load(Ordering::Relaxed) {
        let seek = shared.seek_seq.load(Ordering::SeqCst);
        if seek != seen_seek {
            seen_seek = seek;
            let target = *shared.seek_target.lock().unwrap();
            pending = None;
            ended = false;
            let frame = if shared.seek_fast.load(Ordering::SeqCst) {
                reader.seek_keyframe(target)?
            } else {
                reader.seek(target)?
            };
            if let Some(frame) = frame {
                publish(shared, frame);
            }
            continue;
        }
        let clock = *shared.clock.lock().unwrap();
        if clock.started.is_none() || ended {
            thread::sleep(IDLE_POLL);
            continue;
        }
        if pending.is_none() {
            pending = reader.next_frame()?;
            if pending.is_none() {
                ended = true;
                finish(shared);
                continue;
            }
        }
        let due = pending.as_ref().map_or(Duration::ZERO, |frame| frame.timestamp);
        let now = clock.position();
        if due <= now {
            if let Some(frame) = pending.take() {
                publish(shared, frame);
            }
        } else {
            thread::sleep((due - now).min(IDLE_POLL));
        }
    }
    Ok(())
}

const BUFFERS: usize = 6;
const WHDR_DONE: u32 = 1;
const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;

struct Slot {
    header: WAVEHDR,
    data: Vec<f32>,
    queued: bool,
}

struct Device {
    handle: HWAVEOUT,
    slots: Vec<Slot>,
}

impl Device {
    fn open(channels: u32, rate: u32) -> anyhow::Result<Self> {
        let format = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_IEEE_FLOAT,
            nChannels: channels as u16,
            nSamplesPerSec: rate,
            nAvgBytesPerSec: rate * channels * 4,
            nBlockAlign: (channels * 4) as u16,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        let mut handle = HWAVEOUT::default();
        let result = unsafe { waveOutOpen(Some(&mut handle), WAVE_MAPPER, &format, 0, 0, CALLBACK_NULL) };
        anyhow::ensure!(result == 0, "waveOutOpen failed ({result})");
        let slots = (0..BUFFERS)
            .map(|_| Slot { header: WAVEHDR::default(), data: Vec::new(), queued: false })
            .collect();
        Ok(Self { handle, slots })
    }

    /// Unprepares finished buffers and returns the index of a free one.
    fn free_slot(&mut self) -> Option<usize> {
        for (ix, slot) in self.slots.iter_mut().enumerate() {
            if slot.queued && slot.header.dwFlags & WHDR_DONE != 0 {
                unsafe {
                    waveOutUnprepareHeader(self.handle, &mut slot.header, size_of::<WAVEHDR>() as u32);
                }
                slot.queued = false;
            }
            if !slot.queued {
                return Some(ix);
            }
        }
        None
    }

    fn write(&mut self, ix: usize, samples: Vec<f32>) {
        let slot = &mut self.slots[ix];
        slot.data = samples;
        slot.header = WAVEHDR {
            lpData: windows::core::PSTR(slot.data.as_mut_ptr().cast()),
            dwBufferLength: (slot.data.len() * 4) as u32,
            ..Default::default()
        };
        unsafe {
            waveOutPrepareHeader(self.handle, &mut slot.header, size_of::<WAVEHDR>() as u32);
            waveOutWrite(self.handle, &mut slot.header, size_of::<WAVEHDR>() as u32);
        }
        slot.queued = true;
    }

    fn reset(&mut self) {
        unsafe { waveOutReset(self.handle) };
        for slot in &mut self.slots {
            if slot.queued {
                unsafe {
                    waveOutUnprepareHeader(self.handle, &mut slot.header, size_of::<WAVEHDR>() as u32);
                }
                slot.queued = false;
            }
        }
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        self.reset();
        unsafe { waveOutClose(self.handle) };
    }
}

fn audio_loop(path: &Path, stream: u32, seq: u64, shared: &Shared) -> anyhow::Result<()> {
    let mut reader = AudioReader::open(path, stream)?;
    let Some(first) = reader.next_frame()? else { return Ok(()) };
    let (channels, rate) = (first.channels, first.sample_rate);
    let mut device = Device::open(channels, rate)?;
    let chunk = (rate / 25 * channels) as usize;
    let mut pending: VecDeque<f32> = first.samples.into();
    let mut skip_until: Option<Duration> = None;
    // A track switched in mid-playback starts where the video is.
    let mut seen_seek = shared.seek_seq.load(Ordering::SeqCst);
    let start = shared.clock.lock().unwrap().position().min(shared.duration);
    if !start.is_zero() {
        pending.clear();
        reader.seek(start)?;
        skip_until = Some(start);
    }
    let mut ended = false;
    unsafe { waveOutPause(device.handle) };
    let mut device_paused = true;

    while !shared.stop.load(Ordering::Relaxed) && shared.audio_seq.load(Ordering::SeqCst) == seq {
        let seek = shared.seek_seq.load(Ordering::SeqCst);
        if seek != seen_seek {
            seen_seek = seek;
            let target = *shared.seek_target.lock().unwrap();
            device.reset();
            // A reset also resumes a paused device.
            device_paused = false;
            pending.clear();
            reader.seek(target)?;
            skip_until = Some(target);
            ended = false;
        }

        let playing = shared.clock.lock().unwrap().started.is_some();
        if playing == device_paused {
            unsafe {
                if playing {
                    waveOutRestart(device.handle);
                } else {
                    waveOutPause(device.handle);
                }
            }
            device_paused = !playing;
        }

        while !ended && pending.len() < chunk {
            match reader.next_frame()? {
                Some(frame) => {
                    let mut samples = frame.samples.as_slice();
                    if let Some(target) = skip_until {
                        let frame_len = samples.len() / channels as usize;
                        let end = frame.timestamp + Duration::from_secs_f64(frame_len as f64 / rate as f64);
                        if end <= target {
                            continue;
                        }
                        let skip = target.saturating_sub(frame.timestamp).as_secs_f64() * rate as f64;
                        samples = &samples[(skip as usize * channels as usize).min(samples.len())..];
                        skip_until = None;
                    }
                    pending.extend(samples);
                }
                None => ended = true,
            }
        }

        match device.free_slot() {
            Some(ix) if !pending.is_empty() => {
                let volume = f32::from_bits(shared.volume.load(Ordering::Relaxed));
                let take = chunk.min(pending.len());
                let samples: Vec<f32> = pending.drain(..take).map(|s| s * volume).collect();
                device.write(ix, samples);
            }
            _ => thread::sleep(Duration::from_millis(5)),
        }
    }
    Ok(())
}

/// A silent, small slideshow of keyframes across a video, for hovering a card.
pub struct Preview {
    frame: Arc<Mutex<(u64, Option<Arc<RenderImage>>)>>,
    stop: Arc<AtomicBool>,
}

const PREVIEW_WIDTH: u32 = 384;
const PREVIEW_STEPS: u32 = 12;
const PREVIEW_INTERVAL: Duration = Duration::from_millis(450);

impl Preview {
    pub fn start(path: PathBuf) -> Self {
        let frame = Arc::new(Mutex::new((0, None)));
        let stop = Arc::new(AtomicBool::new(false));
        let (shared, done) = (frame.clone(), stop.clone());
        thread::spawn(move || {
            let Ok(mut reader) = VideoReader::open(&path) else { return };
            let duration = reader.info().duration.unwrap_or_default();
            for step in (0..PREVIEW_STEPS).cycle() {
                if done.load(Ordering::Relaxed) {
                    return;
                }
                let started = Instant::now();
                let at = duration.mul_f64((step as f64 + 0.5) / PREVIEW_STEPS as f64);
                let Ok(Some(frame)) = reader.seek_keyframe(at) else { return };
                if let Some(image) = to_image(frame.downscaled(PREVIEW_WIDTH)) {
                    let mut slot = shared.lock().unwrap();
                    *slot = (slot.0 + 1, Some(image));
                }
                thread::sleep(PREVIEW_INTERVAL.saturating_sub(started.elapsed()));
            }
        });
        Self { frame, stop }
    }

    /// The latest frame and a counter that changes with it.
    pub fn frame(&self) -> (u64, Option<Arc<RenderImage>>) {
        self.frame.lock().unwrap().clone()
    }
}

impl Drop for Preview {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Peak level per column across the main audio track, scaled to 0..=1.
pub fn waveform(path: &Path, columns: usize) -> anyhow::Result<Vec<f32>> {
    let reader = VideoReader::open(path)?;
    let duration = reader.info().duration.unwrap_or_default().as_secs_f64();
    let Some(stream) = reader.info().audio_tracks.first().map(|track| track.stream_index) else {
        return Ok(Vec::new());
    };
    drop(reader);
    anyhow::ensure!(duration > 0., "unknown duration");
    let mut audio = AudioReader::open(path, stream)?;
    let mut peaks = vec![0f32; columns];
    while let Some(frame) = audio.next_frame()? {
        let channels = frame.channels as usize;
        let start = frame.timestamp.as_secs_f64();
        for (ix, chunk) in frame.samples.chunks(channels).enumerate() {
            let at = start + ix as f64 / frame.sample_rate as f64;
            let column = ((at / duration) * columns as f64) as usize;
            if let Some(peak) = peaks.get_mut(column.min(columns - 1)) {
                *peak = chunk.iter().fold(*peak, |peak, sample| peak.max(sample.abs()));
            }
        }
    }
    let max = peaks.iter().copied().fold(0f32, f32::max);
    if max > 0. {
        peaks.iter_mut().for_each(|peak| *peak = (*peak / max).sqrt());
    }
    Ok(peaks)
}
