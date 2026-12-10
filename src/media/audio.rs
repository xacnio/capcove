use std::{path::Path, time::Duration};

use anyhow::{ensure, Context, Result};
use windows::core::{GUID, PROPVARIANT};
use windows::Win32::Media::MediaFoundation::{
    IMFSourceReader, MFAudioFormat_Float, MFMediaType_Audio, MF_MT_AUDIO_NUM_CHANNELS,
    MF_MT_AUDIO_SAMPLES_PER_SECOND, MF_MT_SUBTYPE, MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED,
    MF_SOURCE_READERF_ENDOFSTREAM,
};

use super::{duration_from_ticks, read_buffer, Decode, MediaSource};

pub struct AudioFrame {
    pub timestamp: Duration,
    pub channels: u32,
    pub sample_rate: u32,
    /// Interleaved, normalized floating-point PCM.
    pub samples: Vec<f32>,
}

/// Opens an independent track by the stream index reported by `VideoReader`.
pub struct AudioReader {
    source: MediaSource,
    stream_index: u32,
    channels: u32,
    sample_rate: u32,
}

impl AudioReader {
    pub fn open(path: &Path, stream_index: u32) -> Result<Self> {
        let source = MediaSource::open(path, Decode::Plain)?;
        source
            .select_format(stream_index, &MFMediaType_Audio, &MFAudioFormat_Float)
            .with_context(|| format!("Decoding audio stream {stream_index} to PCM"))?;
        let (channels, sample_rate) = audio_format(&source.reader, stream_index)?;
        Ok(Self {
            source,
            stream_index,
            channels,
            sample_rate,
        })
    }

    /// Moves the read position. The next frames may start slightly before
    /// `position`; callers drop the samples they don't need.
    pub fn seek(&mut self, position: Duration) -> Result<()> {
        let ticks = i64::try_from(position.as_nanos() / 100).context("Audio seek out of range")?;
        // SAFETY: GUID_NULL selects 100 ns ticks represented by VT_I8.
        unsafe {
            self.source
                .reader
                .SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from(ticks))
        }
        .context("Seeking audio")
    }

    pub fn next_frame(&mut self) -> Result<Option<AudioFrame>> {
        loop {
            let (sample, ticks, flags) = self.source.read(self.stream_index)?;
            if flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32 != 0 {
                (self.channels, self.sample_rate) =
                    audio_format(&self.source.reader, self.stream_index)?;
            }
            if let Some(sample) = sample {
                // SAFETY: The audio sample remains alive while its data is locked and copied.
                let buffer = unsafe { sample.ConvertToContiguousBuffer()? };
                let samples = read_buffer(&buffer, |data| {
                    let (samples, remainder) = data.as_chunks::<4>();
                    ensure!(
                        remainder.is_empty()
                            && samples.len().is_multiple_of(self.channels as usize),
                        "Incomplete PCM sample"
                    );
                    Ok(samples.iter().copied().map(f32::from_le_bytes).collect())
                })?;
                return Ok(Some(AudioFrame {
                    timestamp: duration_from_ticks(ticks.max(0) as u64),
                    channels: self.channels,
                    sample_rate: self.sample_rate,
                    samples,
                }));
            }
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                return Ok(None);
            }
        }
    }
}

fn audio_format(reader: &IMFSourceReader, stream_index: u32) -> Result<(u32, u32)> {
    // SAFETY: The caller holds the MediaSource used to negotiate the PCM format.
    unsafe {
        let format = reader.GetCurrentMediaType(stream_index)?;
        ensure!(
            format.GetGUID(&MF_MT_SUBTYPE)? == MFAudioFormat_Float,
            "Expected float PCM output"
        );
        let channels = format.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS)?;
        let rate = format.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)?;
        ensure!(channels > 0 && rate > 0, "Invalid PCM format");
        Ok((channels, rate))
    }
}
