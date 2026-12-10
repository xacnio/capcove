#[cfg(windows)]
fn main() -> anyhow::Result<()> {
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    use anyhow::{ensure, Context};
    use capcove::media::{AudioReader, VideoReader};

    let mut args = std::env::args_os().skip(1);
    let path = PathBuf::from(args.next().context(
        "Usage: media_preview FILE [SECONDS...] [--audio] [--remux-with FFMPEG] [--window]",
    )?);
    let mut seeks = Vec::new();
    let mut show_window = false;
    let mut inspect_audio = false;
    let mut ffmpeg = None;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--window") => show_window = true,
            Some("--audio") => inspect_audio = true,
            Some("--remux-with") => {
                ffmpeg = Some(PathBuf::from(args.next().context("Missing FFmpeg path")?))
            }
            other => {
                let seconds = other.context("Invalid seek time")?.parse()?;
                seeks.push(Duration::try_from_secs_f64(seconds).context("Invalid seek time")?);
            }
        }
    }
    ensure!(
        cfg!(feature = "gpui-preview") || !show_window,
        "--window requires --features gpui-preview"
    );

    let proxy = ffmpeg
        .as_deref()
        .map(|program| remux(program, &path))
        .transpose()?;
    let input = proxy.as_deref().unwrap_or(&path);
    let opened_at = Instant::now();
    let mut reader = VideoReader::open(input)?;
    println!(
        "{:?} (opened in {:.1?})",
        reader.info(),
        opened_at.elapsed()
    );
    let mut frame = reader.next_frame()?.context("No decoded video frames")?;
    println!(
        "First frame at {:.3}s in {:.1?}",
        frame.timestamp.as_secs_f64(),
        opened_at.elapsed()
    );
    for position in seeks {
        let started_at = Instant::now();
        frame = reader
            .seek(position)?
            .context("No decoded frame after seek")?;
        println!(
            "Seek {:.3}s → {:.3}s in {:.1?}",
            position.as_secs_f64(),
            frame.timestamp.as_secs_f64(),
            started_at.elapsed()
        );
    }
    if inspect_audio {
        for track in &reader.info().audio_tracks {
            let mut audio = AudioReader::open(input, track.stream_index)?;
            let decoded = audio.next_frame()?.context("No decoded audio samples")?;
            println!(
                "Track {} decoded {} PCM samples at {} Hz, {} channel(s)",
                track.stream_index,
                decoded.samples.len(),
                decoded.sample_rate,
                decoded.channels,
            );
        }
    }
    drop(reader);

    #[cfg(feature = "gpui-preview")]
    if show_window {
        preview(frame)?;
    }
    Ok(())
}

#[cfg(windows)]
fn remux(ffmpeg: &std::path::Path, source: &std::path::Path) -> anyhow::Result<tempfile::TempPath> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    use std::time::Instant;

    use anyhow::{ensure, Context};

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let ffmpeg = std::path::absolute(ffmpeg)?;
    ensure!(ffmpeg.is_file(), "FFmpeg executable not found");
    let source = std::path::absolute(source)?;
    ensure!(source.is_file(), "Video source not found");
    let preview = tempfile::Builder::new()
        .prefix("capcove-preview-")
        .suffix(".mp4")
        .tempfile()?
        .into_temp_path();
    let started_at = Instant::now();
    let output = Command::new(ffmpeg)
        .creation_flags(CREATE_NO_WINDOW)
        .args(["-nostdin", "-v", "error", "-y", "-i"])
        .arg(source)
        .args([
            "-map",
            "0:v:0",
            "-map",
            "0:a?",
            "-c",
            "copy",
            "-movflags",
            "+faststart",
        ])
        .arg(&preview as &std::path::Path)
        .output()
        .context("Running the preview remux")?;
    ensure!(
        output.status.success(),
        "Could not remux the preview: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    println!("Prepared seekable preview in {:.1?}", started_at.elapsed());
    Ok(preview)
}

#[cfg(all(windows, feature = "gpui-preview"))]
fn preview(frame: capcove::media::VideoFrame) -> anyhow::Result<()> {
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::sync::Arc;

    use anyhow::Context as _;
    use gpui::{
        div, img, prelude::*, px, rgb, size, App, Application, Bounds, Context, ObjectFit,
        RenderImage, Window, WindowBounds, WindowOptions,
    };

    struct DecodedFrame(Arc<RenderImage>);

    impl Render for DecodedFrame {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div().size_full().bg(rgb(0x151515)).child(
                img(self.0.clone())
                    .size_full()
                    .object_fit(ObjectFit::Contain),
            )
        }
    }

    let pixels = image::RgbaImage::from_raw(frame.width, frame.height, frame.pixels)
        .context("Decoded frame size does not match its pixel data")?;
    let image = Arc::new(RenderImage::new(vec![image::Frame::new(pixels)]));
    let result = Rc::new(RefCell::new(Ok(())));
    let window_result = result.clone();
    Application::new().run(move |cx: &mut App| {
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let bounds = Bounds::centered(None, size(px(800.), px(480.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            ..Default::default()
        };
        match cx.open_window(options, move |_window, cx| cx.new(|_| DecodedFrame(image))) {
            Ok(_) => cx.activate(true),
            Err(error) => {
                *window_result.borrow_mut() = Err(error).context("Opening the GPUI preview window");
                cx.quit();
            }
        }
    });
    result.replace(Ok(()))
}

#[cfg(not(windows))]
fn main() {
    eprintln!("The Capcove media preview requires Windows.");
    std::process::exit(1);
}
