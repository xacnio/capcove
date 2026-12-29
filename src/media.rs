use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr;
use std::rc::Rc;
use std::slice;
use std::time::Duration;

use anyhow::{bail, ensure, Context, Result};
use windows::core::{Interface, GUID, PCWSTR, PROPVARIANT};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11Multithread, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
    D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION,
};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

mod audio;
pub use audio::{AudioFrame, AudioReader};

const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
const TICKS_PER_SEC: u64 = 10_000_000;

#[derive(Debug)]
pub struct VideoInfo {
    pub duration: Option<Duration>,
    pub width: u32,
    pub height: u32,
    pub audio_tracks: Vec<AudioTrack>,
}

#[derive(Debug, Clone)]
pub struct AudioTrack {
    pub stream_index: u32,
    pub channels: Option<u32>,
    pub sample_rate: Option<u32>,
    /// Track title from the container, if any.
    pub name: Option<String>,
}

pub struct VideoFrame {
    pub timestamp: Duration,
    pub width: u32,
    pub height: u32,
    /// Opaque BGRA, top row first, without row padding.
    pub pixels: Vec<u8>,
}

impl VideoFrame {
    /// Shrinks the frame to at most `max_width`, averaging each block of pixels.
    pub fn downscaled(self, max_width: u32) -> VideoFrame {
        let step = self.width.div_ceil(max_width.max(1)).max(1) as usize;
        if step == 1 {
            return self;
        }
        let (width, height) = (self.width as usize / step, self.height as usize / step);
        let row = self.width as usize * 4;
        let mut pixels = Vec::with_capacity(width * height * 4);
        for y in 0..height {
            for x in 0..width {
                let mut sum = [0u32; 3];
                for dy in 0..step {
                    let start = (y * step + dy) * row + x * step * 4;
                    for px in self.pixels[start..start + step * 4].as_chunks::<4>().0 {
                        sum[0] += px[0] as u32;
                        sum[1] += px[1] as u32;
                        sum[2] += px[2] as u32;
                    }
                }
                let n = (step * step) as u32;
                pixels.extend_from_slice(&[(sum[0] / n) as u8, (sum[1] / n) as u8, (sum[2] / n) as u8, 255]);
            }
        }
        VideoFrame { timestamp: self.timestamp, width: width as u32, height: height as u32, pixels }
    }
}

/// A synchronous preview decoder. Open and use it on a playback worker thread.
pub struct VideoReader {
    video: Video,
    info: VideoInfo,
}

/// Media Foundation, or the GPU decoders (NVDEC, D3D11 for HEVC) for what it has no decoder for.
enum Video {
    Media { source: MediaSource, layout: FrameLayout },
    Nvdec {
        frames: telecine::NvdecFrames,
        // Keeps COM and Media Foundation up for it.
        _source: MediaSource,
    },
}

impl VideoReader {
    /// Decodes on the CPU, or on the GPU decoders when Media Foundation can't.
    pub fn open(path: &Path) -> Result<Self> {
        Self::open_with(path, Decode::Software).or_else(|error| Self::open_nvdec(path).map_err(|_| error))
    }

    /// Decodes on the GPU when `hardware` is set and the GPU can handle the
    /// file, otherwise on the CPU.
    pub fn open_auto(path: &Path, hardware: bool) -> Result<Self> {
        if hardware {
            if let Ok(reader) = Self::open_with(path, Decode::Hardware) {
                return Ok(reader);
            }
        }
        Self::open(path)
    }

    pub fn is_hardware(&self) -> bool {
        match &self.video {
            Video::Media { source, .. } => source._gpu.is_some(),
            Video::Nvdec { .. } => true,
        }
    }

    /// Length, audio tracks and size of `path` from Media Foundation's demuxer.
    fn describe(source: &MediaSource, path: &Path, (width, height): (u32, u32)) -> Result<VideoInfo> {
        // SAFETY: `source` keeps Media Foundation and COM alive on this thread.
        unsafe {
            let duration = source
                .reader
                .GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)
                .ok()
                .and_then(|value| u64::try_from(&value).ok())
                .map(duration_from_ticks);
            // Media Foundation misses the last fragment of a fragmented MP4 without an `mehd`.
            let duration = match (duration, telecine::media::fragmented_length(path)) {
                (Some(read), Some(fragments)) => Some(read.max(fragments)),
                (read, fragments) => read.or(fragments),
            };
            Ok(VideoInfo { duration, width, height, audio_tracks: audio_tracks(&source.reader, path)? })
        }
    }

    fn open_nvdec(path: &Path) -> Result<Self> {
        let source = MediaSource::open(path, Decode::Plain)?;
        let frames = telecine::NvdecFrames::open(path).context("Decoding on the GPU")?;
        let info = Self::describe(&source, path, frames.size())?;
        Ok(Self { video: Video::Nvdec { frames, _source: source }, info })
    }

    fn open_with(path: &Path, decode: Decode) -> Result<Self> {
        let source = MediaSource::open(path, decode)?;
        let mut info = Self::describe(&source, path, (0, 0))?;
        source.select_format(VIDEO, &MFMediaType_Video, &MFVideoFormat_RGB32).context("Decoding video to RGB32")?;
        let layout = FrameLayout::read(&source.reader)?;
        (info.width, info.height) = (layout.width, layout.height);
        Ok(Self { video: Video::Media { source, layout }, info })
    }

    pub fn info(&self) -> &VideoInfo {
        &self.info
    }

    pub fn next_frame(&mut self) -> Result<Option<VideoFrame>> {
        match &mut self.video {
            Video::Media { .. } => self
                .read_sample()?
                .map(|(sample, ticks)| self.layout().frame(&sample, ticks))
                .transpose(),
            Video::Nvdec { frames, .. } => Ok(frames.read()?.map(|(timestamp, picture)| VideoFrame {
                timestamp,
                width: picture.width,
                height: picture.height,
                pixels: picture.pixels,
            })),
        }
    }

    /// Returns the first frame at or after the seek. At EOF the last decoded
    /// frame is returned, if the source gave us one.
    pub fn seek(&mut self, position: Duration) -> Result<Option<VideoFrame>> {
        let ticks = self.go_to(position)?;
        if let Video::Nvdec { .. } = self.video {
            let mut last = None;
            while let Some(frame) = self.next_frame()? {
                if frame.timestamp >= position {
                    return Ok(Some(frame));
                }
                last = Some(frame);
            }
            return Ok(last);
        }
        // The source can seek to a keyframe before the request. Skip earlier
        // samples without copying their pixels into CPU memory.
        let mut last = None;
        while let Some((sample, timestamp)) = self.read_sample()? {
            if timestamp >= ticks {
                return Ok(Some(self.layout().frame(&sample, timestamp)?));
            }
            last = Some((sample, timestamp, self.layout()));
        }
        last.map(|(sample, timestamp, layout)| layout.frame(&sample, timestamp))
            .transpose()
    }

    /// Jumps to the keyframe at or before `position` and returns it. Much
    /// cheaper than `seek`, for scrubbing and previews.
    pub fn seek_keyframe(&mut self, position: Duration) -> Result<Option<VideoFrame>> {
        self.go_to(position)?;
        self.next_frame()
    }

    /// Moves to the keyframe at or before `position`, in 100 ns ticks.
    fn go_to(&mut self, position: Duration) -> Result<i64> {
        let ticks = i64::try_from(position.as_nanos() / 100).context("Video seek out of range")?;
        match &mut self.video {
            // SAFETY: GUID_NULL selects 100 ns ticks represented by VT_I8.
            Video::Media { source, .. } => unsafe {
                source.reader.SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from(ticks))
            }
            .context("Seeking video")?,
            Video::Nvdec { frames, .. } => frames.seek(position).context("Seeking video")?,
        }
        Ok(ticks)
    }

    fn layout(&self) -> FrameLayout {
        match &self.video {
            Video::Media { layout, .. } => *layout,
            Video::Nvdec { .. } => unreachable!("NVDEC frames need no layout"),
        }
    }

    fn read_sample(&mut self) -> Result<Option<(IMFSample, i64)>> {
        let Video::Media { source, layout } = &mut self.video else { return Ok(None) };
        loop {
            let (sample, timestamp, flags) = source.read(VIDEO)?;
            if flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0 {
                *layout = FrameLayout::read(&source.reader)?;
                self.info.width = layout.width;
                self.info.height = layout.height;
            }
            if let Some(sample) = sample {
                return Ok(Some((sample, timestamp)));
            }
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                return Ok(None);
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Decode {
    /// No format conversion; for audio.
    Plain,
    Software,
    Hardware,
}

struct MediaSource {
    reader: IMFSourceReader,
    _gpu: Option<IMFDXGIDeviceManager>,
    // Fields drop in declaration order. Release the reader before COM and MF.
    _runtime: MediaRuntime,
}

impl MediaSource {
    fn open(path: &Path, decode: Decode) -> Result<Self> {
        let path = std::path::absolute(path)?;
        ensure!(path.is_file(), "{} is not a readable file", path.display());
        let mut wide_path: Vec<u16> = path.as_os_str().encode_wide().collect();
        ensure!(!wide_path.contains(&0), "Invalid media path");
        wide_path.push(0);

        let runtime = MediaRuntime::start()?;
        // SAFETY: COM/MF are initialized on this thread. The path is NUL terminated.
        let gpu = match decode {
            Decode::Hardware => Some(gpu_manager().context("Creating the video decoding device")?),
            _ => None,
        };
        let reader = unsafe {
            let mut attributes = None;
            MFCreateAttributes(&mut attributes, 3)?;
            let attributes = attributes.context("Media Foundation returned no attributes")?;
            match &gpu {
                Some(manager) => {
                    attributes.SetUnknown(&MF_SOURCE_READER_D3D_MANAGER, manager)?;
                    attributes.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)?;
                    attributes.SetUINT32(&MF_SOURCE_READER_ENABLE_ADVANCED_VIDEO_PROCESSING, 1)?;
                }
                None if decode == Decode::Software => {
                    attributes.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)?;
                }
                None => {}
            }
            MFCreateSourceReaderFromURL(PCWSTR(wide_path.as_ptr()), &attributes)
                .with_context(|| format!("Opening {} in Media Foundation", path.display()))?
        };
        Ok(Self {
            reader,
            _gpu: gpu,
            _runtime: runtime,
        })
    }

    fn select_format(&self, stream_index: u32, kind: &GUID, subtype: &GUID) -> Result<()> {
        // SAFETY: The synchronous reader is still on its initializing thread.
        unsafe {
            self.reader
                .SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
            self.reader.SetStreamSelection(stream_index, true)?;
            let format = MFCreateMediaType()?;
            format.SetGUID(&MF_MT_MAJOR_TYPE, kind)?;
            format.SetGUID(&MF_MT_SUBTYPE, subtype)?;
            self.reader
                .SetCurrentMediaType(stream_index, None, &format)?;
        }
        Ok(())
    }

    fn read(&self, stream_index: u32) -> Result<(Option<IMFSample>, i64, u32)> {
        let (mut flags, mut timestamp, mut sample) = (0, 0, None);
        // SAFETY: The reader is synchronous and each supplied output is writable.
        unsafe {
            self.reader.ReadSample(
                stream_index,
                0,
                None,
                Some(&mut flags),
                Some(&mut timestamp),
                Some(&mut sample),
            )?;
        }
        ensure!(
            flags & MF_SOURCE_READERF_ERROR.0 as u32 == 0,
            "Media Foundation could not read the next sample"
        );
        Ok((sample, timestamp, flags))
    }
}

/// A D3D11 device shared with Media Foundation's decoder and converter.
fn gpu_manager() -> Result<IMFDXGIDeviceManager> {
    // SAFETY: Plain D3D11/MF object creation; every out pointer is valid.
    unsafe {
        let mut device: Option<ID3D11Device> = None;
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )?;
        let device = device.context("No D3D11 device")?;
        // The decoder and the reader use the device from different threads.
        let _ = device.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
        let (mut token, mut manager) = (0, None);
        MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
        let manager = manager.context("No DXGI device manager")?;
        manager.ResetDevice(&device, token)?;
        Ok(manager)
    }
}

/// Audio tracks in container order. Media Foundation lists the streams of an MP4 in reverse,
/// so its order is checked against the file's own track list.
unsafe fn audio_tracks(source: &IMFSourceReader, path: &Path) -> Result<Vec<AudioTrack>> {
    let mut kinds = Vec::new();
    let mut tracks = Vec::new();
    for stream_index in 0.. {
        let format = match unsafe { source.GetNativeMediaType(stream_index, 0) } {
            Ok(format) => format,
            Err(error) if error.code() == MF_E_INVALIDSTREAMNUMBER => break,
            Err(error) => return Err(error).context("Enumerating media streams"),
        };
        let kind = unsafe { format.GetGUID(&MF_MT_MAJOR_TYPE)? };
        kinds.push(kind);
        if kind == MFMediaType_Audio {
            let name = unsafe { source.GetPresentationAttribute(stream_index, &MF_SD_STREAM_NAME) }
                .ok()
                .and_then(|value| windows::core::BSTR::try_from(&value).ok().map(|name| name.to_string()))
                .filter(|name| !name.trim().is_empty());
            tracks.push(AudioTrack {
                stream_index,
                channels: unsafe { format.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS) }.ok(),
                sample_rate: unsafe { format.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND) }.ok(),
                name,
            });
        }
    }
    if let Some(mp4) = mp4_tracks(path) {
        let order: Vec<GUID> = mp4
            .iter()
            .map(|(handler, _)| match handler {
                b"soun" => MFMediaType_Audio,
                b"vide" => MFMediaType_Video,
                _ => GUID::zeroed(),
            })
            .collect();
        let reversed: Vec<GUID> = order.iter().rev().copied().collect();
        if kinds != order && kinds == reversed {
            tracks.reverse();
        }
        // Media Foundation only reads the older `name` box, not the `titl` newer muxers write.
        let names = mp4.into_iter().filter(|(handler, _)| handler == b"soun").map(|(_, name)| name);
        if kinds == order || kinds == reversed {
            for (track, name) in tracks.iter_mut().zip(names) {
                if name.is_some() {
                    track.name = name;
                }
            }
        }
    }
    Ok(tracks)
}

/// Handler type (`vide`, `soun`, ...) and title of an MP4/MOV's tracks in file order.
fn mp4_tracks(path: &Path) -> Option<Vec<([u8; 4], Option<String>)>> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let mut offset = 0;
    let moov = loop {
        if offset + 8 > len {
            return None;
        }
        file.seek(SeekFrom::Start(offset)).ok()?;
        let mut header = [0; 16];
        file.read_exact(&mut header[..8]).ok()?;
        let (mut size, mut header_len) = (u32::from_be_bytes(header[..4].try_into().ok()?) as u64, 8);
        if size == 1 {
            file.read_exact(&mut header[8..]).ok()?;
            size = u64::from_be_bytes(header[8..].try_into().ok()?);
            header_len = 16;
        } else if size == 0 {
            size = len - offset;
        }
        if size < header_len {
            return None;
        }
        if &header[4..8] == b"moov" {
            // The track list is small; anything bigger is not a sane header.
            let body = usize::try_from(size - header_len).ok().filter(|&n| n <= 64 << 20)?;
            let mut moov = vec![0; body];
            file.read_exact(&mut moov).ok()?;
            break moov;
        }
        offset += size;
    };
    let tracks: Vec<_> = boxes(&moov)
        .filter(|(kind, _)| kind == b"trak")
        .filter_map(|(_, trak)| {
            let (_, mdia) = boxes(trak).find(|(kind, _)| kind == b"mdia")?;
            let (_, hdlr) = boxes(mdia).find(|(kind, _)| kind == b"hdlr")?;
            Some((hdlr.get(8..12)?.try_into().ok()?, track_title(trak)))
        })
        .collect();
    (!tracks.is_empty()).then_some(tracks)
}

/// `udta/titl` (version, flags and a language code before the text) or `udta/name`.
fn track_title(trak: &[u8]) -> Option<String> {
    let (_, udta) = boxes(trak).find(|(kind, _)| kind == b"udta")?;
    let text = boxes(udta).find_map(|(kind, body)| match &kind {
        b"titl" => body.get(6..),
        b"name" => Some(body),
        _ => None,
    })?;
    let text = text.split(|&b| b == 0).next()?;
    let title = String::from_utf8_lossy(text).trim().to_string();
    (!title.is_empty()).then_some(title)
}

/// Child boxes of an in-memory MP4 box body.
fn boxes(mut data: &[u8]) -> impl Iterator<Item = ([u8; 4], &[u8])> {
    std::iter::from_fn(move || {
        let size = u32::from_be_bytes(data.get(..4)?.try_into().ok()?) as usize;
        let kind: [u8; 4] = data.get(4..8)?.try_into().ok()?;
        let body = data.get(8..size.max(8))?;
        data = &data[size.max(8)..];
        Some((kind, body))
    })
}

struct MediaRuntime(std::marker::PhantomData<Rc<()>>);

impl MediaRuntime {
    fn start() -> Result<Self> {
        // SAFETY: Each successful initialization is paired with shutdown on this thread.
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok() }.context("Initializing COM")?;
        if let Err(error) = unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) } {
            unsafe { CoUninitialize() };
            return Err(error).context("Starting Media Foundation");
        }
        Ok(Self(std::marker::PhantomData))
    }
}

impl Drop for MediaRuntime {
    fn drop(&mut self) {
        // SAFETY: This guard can only be destroyed on its initializing thread.
        unsafe {
            let _ = MFShutdown();
            CoUninitialize();
        }
    }
}

#[derive(Clone, Copy)]
struct FrameLayout {
    /// The visible area. Decoders can return padded frames, e.g. 1088 rows
    /// for 1080p H.264.
    width: u32,
    height: u32,
    left: u32,
    top: u32,
    coded_height: u32,
    stride: i32,
}

impl FrameLayout {
    fn read(source: &IMFSourceReader) -> Result<Self> {
        // SAFETY: The configured source uses RGB32 output.
        unsafe {
            let format = source.GetCurrentMediaType(VIDEO)?;
            ensure!(
                format.GetGUID(&MF_MT_SUBTYPE)? == MFVideoFormat_RGB32,
                "Expected RGB32 video output"
            );
            let size = format.GetUINT64(&MF_MT_FRAME_SIZE)?;
            let (coded_width, coded_height) = ((size >> 32) as u32, size as u32);
            let stride = match format.GetUINT32(&MF_MT_DEFAULT_STRIDE) {
                Ok(stride) => stride as i32,
                Err(_) => MFGetStrideForBitmapInfoHeader(MFVideoFormat_RGB32.data1, coded_width)?,
            };
            // The converted output can lose the file's aperture, as with HEVC in MP4 (1088 rows).
            let native = source.GetNativeMediaType(VIDEO, 0).ok();
            let (left, top, width, height) = visible_area(&format)
                .or_else(|| native.as_ref().and_then(|native| visible_area(native)))
                .filter(|&(left, top, width, height)| {
                    width > 0 && height > 0 && left + width <= coded_width && top + height <= coded_height
                })
                .unwrap_or((0, 0, coded_width, coded_height));
            Ok(Self {
                width,
                height,
                left,
                top,
                coded_height,
                stride,
            })
        }
    }

    fn frame(self, sample: &IMFSample, ticks: i64) -> Result<VideoFrame> {
        // SAFETY: Each successful lock is paired with an unlock. Row offsets
        // are checked against the locked allocation before accessing pixels.
        let pixels = unsafe {
            let buffer = sample.ConvertToContiguousBuffer()?;
            if let Ok(surface) = buffer.cast::<IMF2DBuffer2>() {
                let (mut scanline, mut stride, mut start, mut len) =
                    (ptr::null_mut(), 0, ptr::null_mut(), 0);
                surface.Lock2DSize(
                    MF2DBuffer_LockFlags_Read,
                    &mut scanline,
                    &mut stride,
                    &mut start,
                    &mut len,
                )?;
                let pixels = if start.is_null() || scanline.is_null() {
                    Err(anyhow::anyhow!("Decoder returned an empty surface"))
                } else {
                    (scanline as usize)
                        .checked_sub(start as usize)
                        .context("Invalid video row address")
                        .and_then(|top| {
                            self.copy_rows(slice::from_raw_parts(start, len as usize), top, stride)
                        })
                };
                let unlock = surface.Unlock2D();
                let pixels = pixels?;
                unlock?;
                pixels
            } else {
                let top = if self.stride < 0 {
                    (self.coded_height.saturating_sub(1) as usize)
                        .saturating_mul(self.stride.unsigned_abs() as usize)
                } else {
                    0
                };
                read_buffer(&buffer, |data| self.copy_rows(data, top, self.stride))?
            }
        };
        Ok(VideoFrame {
            timestamp: duration_from_ticks(ticks.max(0) as u64),
            width: self.width,
            height: self.height,
            pixels,
        })
    }

    fn copy_rows(self, data: &[u8], top: usize, stride: i32) -> Result<Vec<u8>> {
        let row_size = (self.width as usize)
            .checked_mul(4)
            .context("Invalid video width")?;
        let height = self.height as usize;
        let step = stride.unsigned_abs() as usize;
        // Move to the first visible row and column.
        let skip = (self.top as usize).checked_mul(step).context("Invalid video area")?;
        let top = if stride < 0 { top.checked_sub(skip) } else { top.checked_add(skip) }
            .and_then(|top| top.checked_add(self.left as usize * 4))
            .context("Invalid video area")?;
        ensure!(
            row_size > 0 && height > 0 && step >= row_size,
            "Invalid video stride"
        );
        let span = step
            .checked_mul(height - 1)
            .context("Video frame is too large")?;
        let (min, max) = if stride < 0 {
            (top.checked_sub(span), Some(top))
        } else {
            (Some(top), top.checked_add(span))
        };
        if min.is_none()
            || max
                .and_then(|last| last.checked_add(row_size))
                .is_none_or(|end| end > data.len())
        {
            bail!("Truncated video frame");
        }
        let mut pixels = Vec::with_capacity(row_size * height);
        for row in 0..height {
            let start = if stride < 0 {
                top - row * step
            } else {
                top + row * step
            };
            pixels.extend_from_slice(&data[start..start + row_size]);
        }
        for pixel in pixels.as_chunks_mut::<4>().0 {
            pixel[3] = 255;
        }
        Ok(pixels)
    }
}

/// The visible part of a frame as (left, top, width, height).
unsafe fn visible_area(format: &IMFMediaType) -> Option<(u32, u32, u32, u32)> {
    let mut area = MFVideoArea::default();
    let size = std::mem::size_of::<MFVideoArea>() as u32;
    for key in [&MF_MT_MINIMUM_DISPLAY_APERTURE, &MF_MT_GEOMETRIC_APERTURE] {
        let bytes = unsafe { slice::from_raw_parts_mut(&mut area as *mut MFVideoArea as *mut u8, size as usize) };
        if unsafe { format.GetBlob(key, bytes, None) }.is_ok() {
            return Some((
                area.OffsetX.value.max(0) as u32,
                area.OffsetY.value.max(0) as u32,
                area.Area.cx.max(0) as u32,
                area.Area.cy.max(0) as u32,
            ));
        }
    }
    None
}

fn read_buffer<T>(buffer: &IMFMediaBuffer, read: impl FnOnce(&[u8]) -> Result<T>) -> Result<T> {
    // SAFETY: The slice stays within the lock and cannot escape the callback.
    unsafe {
        let (mut start, mut len) = (ptr::null_mut(), 0);
        buffer.Lock(&mut start, None, Some(&mut len))?;
        let result = if start.is_null() {
            Err(anyhow::anyhow!("Decoder returned an empty buffer"))
        } else {
            read(slice::from_raw_parts(start, len as usize))
        };
        let unlock = buffer.Unlock();
        let value = result?;
        unlock?;
        Ok(value)
    }
}

fn duration_from_ticks(ticks: u64) -> Duration {
    Duration::new(ticks / TICKS_PER_SEC, (ticks % TICKS_PER_SEC * 100) as u32)
}

#[cfg(test)]
mod tests {
    use super::FrameLayout;

    #[test]
    fn copies_bottom_up_rows_with_padding() {
        let layout = FrameLayout {
            width: 1,
            height: 2,
            left: 0,
            top: 0,
            coded_height: 2,
            stride: -8,
        };
        let input = [1, 2, 3, 0, 0, 0, 0, 0, 4, 5, 6, 0];
        assert_eq!(
            layout.copy_rows(&input, 8, -8).unwrap(),
            [4, 5, 6, 255, 1, 2, 3, 255]
        );
    }

    #[test]
    fn skips_padding_outside_the_visible_area() {
        // 2x3 coded frame, the visible area is the middle row's right pixel.
        let layout = FrameLayout {
            width: 1,
            height: 1,
            left: 1,
            top: 1,
            coded_height: 3,
            stride: 8,
        };
        let input = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 7, 8, 9, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        assert_eq!(layout.copy_rows(&input, 0, 8).unwrap(), [7, 8, 9, 255]);
    }

    #[test]
    fn rejects_a_truncated_frame() {
        let layout = FrameLayout {
            width: 1,
            height: 2,
            left: 0,
            top: 0,
            coded_height: 2,
            stride: 8,
        };
        assert!(layout.copy_rows(&[0; 11], 0, 8).is_err());
    }
}

#[cfg(test)]
mod nvdec_tests {
    use super::*;

    /// Plays, seeks and scrubs the files in CAPCOVE_NVDEC_DIR through Media Foundation and NVDEC.
    #[test]
    #[ignore = "needs an NVIDIA GPU and CAPCOVE_NVDEC_DIR"]
    fn nvdec_plays_like_media_foundation() {
        let dir = std::path::PathBuf::from(std::env::var("CAPCOVE_NVDEC_DIR").unwrap());
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let mut media = VideoReader::open_with(&path, Decode::Software).unwrap();
            let mut nvdec = VideoReader::open_nvdec(&path).unwrap();
            assert_eq!((media.info.width, media.info.height), (nvdec.info.width, nvdec.info.height));
            assert_eq!(media.info.duration, nvdec.info.duration);
            assert_eq!(media.info.audio_tracks.len(), nvdec.info.audio_tracks.len());
            let diff = |a: &VideoFrame, b: &VideoFrame| {
                assert_eq!((a.width, a.height), (b.width, b.height));
                a.pixels.iter().zip(&b.pixels).map(|(x, y)| x.abs_diff(*y) as f64).sum::<f64>() / a.pixels.len() as f64
            };
            let started = std::time::Instant::now();
            let mut count = 0;
            while nvdec.next_frame().unwrap().is_some() {
                count += 1;
            }
            let fps = count as f64 / started.elapsed().as_secs_f64();
            let mut notes = Vec::new();
            for at in [0, 5_000, 7_533, 19_990] {
                let at = Duration::from_millis(at);
                let (a, b) = (media.seek(at).unwrap().unwrap(), nvdec.seek(at).unwrap().unwrap());
                notes.push(format!("seek {at:?}: {:?}/{:?} diff {:.2}", a.timestamp, b.timestamp, diff(&a, &b)));
                let (a, b) = (media.seek_keyframe(at).unwrap().unwrap(), nvdec.seek_keyframe(at).unwrap().unwrap());
                notes.push(format!("key {:?}/{:?}", a.timestamp, b.timestamp));
                let (a, b) = (media.next_frame().unwrap().unwrap(), nvdec.next_frame().unwrap().unwrap());
                notes.push(format!("next {:?}/{:?} diff {:.2}", a.timestamp, b.timestamp, diff(&a, &b)));
            }
            eprintln!("{name}: {count} frames at {fps:.0} fps\n  {}", notes.join("\n  "));
        }
    }
}
