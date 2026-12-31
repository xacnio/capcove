//! Encoder comparison without recording the screen: the built-in engine and
//! the ffmpeg engine encode the same clip with a recording's settings, for each
//! codec, rate control and container. Each result is scored against the clip
//! (VMAF, PSNR, SSIM) and measured (file size, bitrate, GPU, RAM, CPU).
//!
//! Frames go in at 30 per second, as in a recording, so the load is comparable.
//! The built-in numbers include decoding the clip on the GPU; the ffmpeg ones
//! count only the ffmpeg encoder process, as a recording does.
//!
//! ```text
//! CAPCOVE_QUALITY_SRC=clip.mp4 cargo test -p capcove-engine --release quality_bench -- --ignored --nocapture
//! ```
//! Optional: `CAPCOVE_QUALITY_OUT` (results folder), `CAPCOVE_QUALITY_SECS` (6),
//! `CAPCOVE_QUALITY_ONLY` (cases whose name contains it), `CAPCOVE_QUALITY_KEEP`
//! (keep the encoded files), `CAPCOVE_FFMPEG`.

use std::fmt::Write as _;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::config::{AudioCodec, EncoderChoice, RateControl, RecordingResolution, VideoContainer, VideoSettings};

const FPS: u32 = 30;
const WIDTH: u32 = 1920;
const HEIGHT: u32 = 1080;
const KBPS: u32 = 12_000;
const QUALITY: u32 = 23;
const FRAME: usize = (WIDTH * HEIGHT * 3 / 2) as usize;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Engine {
    Builtin,
    Ffmpeg,
}

struct Case {
    engine: Engine,
    encoder: EncoderChoice,
    rate: RateControl,
    container: VideoContainer,
}

impl Case {
    fn name(&self) -> String {
        format!("{:?} {:?} {:?} {:?}", self.engine, self.encoder, self.rate, self.container)
    }

    fn settings(&self) -> VideoSettings {
        VideoSettings {
            fps: FPS,
            bitrate_kbps: KBPS,
            encoder: self.encoder.clone(),
            rate_control: self.rate,
            quality: QUALITY,
            container: self.container.clone(),
            ..Default::default()
        }
    }
}

#[derive(Default)]
struct Load {
    gpu_encode: f64,
    gpu_3d: f64,
    vram_mb: f64,
    shared_mb: f64,
    ram_mb: f64,
    cpu_percent: f64,
}

struct Score {
    frames: usize,
    bytes: u64,
    vmaf: f64,
    vmaf_low: f64,
    psnr: f64,
    psnr_low: f64,
    ssim: f64,
}

fn ffmpeg() -> PathBuf {
    std::env::var_os("CAPCOVE_FFMPEG").map(PathBuf::from).unwrap_or_else(|| {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packaging/binaries/ffmpeg-x86_64-pc-windows-msvc.exe")
    })
}

fn run(command: &mut Command) -> Result<String, String> {
    let output = command.stdin(Stdio::null()).output().map_err(|e| e.to_string())?;
    let err = String::from_utf8_lossy(&output.stderr).into_owned();
    if output.status.success() { Ok(err) } else { Err(err.lines().last().unwrap_or("failed").to_string()) }
}

/// A 1080p, 30 fps, nearly lossless copy of the clip, and its raw frames.
fn reference(src: &Path, secs: u32, dir: &Path) -> (PathBuf, PathBuf, usize) {
    let (mp4, yuv) = (dir.join("reference.mp4"), dir.join("reference.yuv"));
    let filter = format!("fps={FPS},scale={WIDTH}:{HEIGHT}:flags=bicubic,setsar=1");
    run(Command::new(ffmpeg())
        .args(["-v", "error", "-y", "-t", &secs.to_string(), "-i"])
        .arg(src)
        .args(["-an", "-vf", &filter, "-frames:v", &(secs * FPS).to_string()])
        .args(["-c:v", "libx264", "-preset", "fast", "-crf", "6", "-bf", "0", "-g", "30", "-pix_fmt", "yuv420p"])
        .args(["-color_range", "tv", "-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709"])
        .arg(&mp4))
    .expect("making the reference");
    run(Command::new(ffmpeg())
        .args(["-v", "error", "-y", "-i"])
        .arg(&mp4)
        .args(["-fps_mode", "passthrough", "-f", "rawvideo", "-pix_fmt", "yuv420p"])
        .arg(&yuv))
    .expect("decoding the reference");
    let frames = std::fs::metadata(&yuv).unwrap().len() as usize / FRAME;
    (mp4, yuv, frames)
}

fn extension(container: &VideoContainer) -> &'static str {
    container.extension()
}

/// Encodes the reference as `case` would record it; returns the load.
fn encode(case: &Case, reference: &Path, out: &Path, frames: usize) -> Result<Load, String> {
    match case.engine {
        Engine::Builtin => {
            let video = case.settings();
            let (_, codec, engine) = super::builtin::pick_encoder(&video.encoder)?;
            let rate = super::builtin::rate_of(&video)?;
            let export = telecine::Export::new(reference, out)
                .codec(codec)
                .encoder(engine)
                .rate(rate)
                .container(super::builtin::container_of(&case.container));
            let sampler = Sampler::start(vec![std::process::id()], true);
            let began = Instant::now();
            let length = Duration::from_secs_f64(frames as f64 / FPS as f64);
            // Paced to real time, as frames arrive in a recording.
            let result = export.run(|done| {
                if let Some(wait) = length.mul_f64(done).checked_sub(began.elapsed()) {
                    std::thread::sleep(wait);
                }
                true
            });
            let load = sampler.stop();
            result.map(|_| load).map_err(|e| e.to_string())
        }
        Engine::Ffmpeg => {
            let args = super::encoder::local_args(
                WIDTH,
                HEIGHT,
                FPS,
                &case.encoder,
                KBPS,
                case.rate,
                QUALITY,
                &[],
                &AudioCodec::Aac,
                &RecordingResolution::Native,
                &case.container,
                out,
            );
            // `-re` feeds frames at their real rate.
            let mut decoder = Command::new(ffmpeg())
                .args(["-v", "error", "-re", "-i"])
                .arg(reference)
                .args(["-fps_mode", "passthrough", "-f", "rawvideo", "-pix_fmt", "nv12", "-"])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| e.to_string())?;
            let mut encoder = Command::new(ffmpeg())
                .args(["-v", "error"])
                .args(args)
                .stdin(decoder.stdout.take().unwrap())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .map_err(|e| e.to_string())?;
            let sampler = Sampler::start(vec![encoder.id()], false);
            let mut errors = String::new();
            encoder.stderr.take().unwrap().read_to_string(&mut errors).ok();
            let status = encoder.wait().map_err(|e| e.to_string())?;
            let load = sampler.stop();
            let _ = decoder.wait();
            if status.success() { Ok(load) } else { Err(errors.lines().last().unwrap_or("ffmpeg failed").to_string()) }
        }
    }
}

/// Scores `out` against the raw reference frames, frame by frame in order.
fn score(out: &Path, reference_yuv: &Path, dir: &Path) -> Result<Score, String> {
    let mut decoder = Command::new(ffmpeg())
        .args(["-v", "error", "-i"])
        .arg(out)
        .args(["-fps_mode", "passthrough", "-f", "rawvideo", "-pix_fmt", "yuv420p", "-"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let size = format!("{WIDTH}x{HEIGHT}");
    let threads = std::thread::available_parallelism().map_or(8, |n| n.get());
    let graph = format!(
        "[0:v]split=3[a][b][c];[1:v]split=3[x][y][z];[a][x]psnr=stats_file=psnr.txt;[b][y]ssim;\
         [c][z]libvmaf=n_threads={threads}:log_fmt=csv:log_path=vmaf.csv"
    );
    let raw = ["-f", "rawvideo", "-pix_fmt", "yuv420p", "-s", &size, "-r", "30"];
    let mut metrics = Command::new(ffmpeg())
        .current_dir(dir)
        .arg("-hide_banner")
        .args(raw)
        .args(["-i", "-"])
        .args(raw)
        .arg("-i")
        .arg(reference_yuv)
        .args(["-lavfi", &graph, "-f", "null", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    // Forwarded by hand to count the decoded frames.
    let mut from = decoder.stdout.take().unwrap();
    let mut to = metrics.stdin.take().unwrap();
    let mut buffer = vec![0u8; 1 << 20];
    let mut bytes = 0usize;
    loop {
        let n = from.read(&mut buffer).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        bytes += n;
        if to.write_all(&buffer[..n]).is_err() {
            break;
        }
    }
    drop(to);
    let mut decode_errors = String::new();
    decoder.stderr.take().unwrap().read_to_string(&mut decode_errors).ok();
    let _ = decoder.wait();
    let mut log = String::new();
    metrics.stderr.take().unwrap().read_to_string(&mut log).ok();
    let _ = metrics.wait();
    if !decode_errors.trim().is_empty() {
        return Err(format!("decode errors: {}", decode_errors.lines().next().unwrap_or("")));
    }

    let mut vmaf: Vec<f64> = std::fs::read_to_string(dir.join("vmaf.csv"))
        .map_err(|e| e.to_string())?
        .lines()
        .skip(1)
        .filter_map(|line| line.split(',').nth(vmaf_column(dir)?).and_then(|v| v.parse().ok()))
        .collect();
    let mut psnr: Vec<f64> = std::fs::read_to_string(dir.join("psnr.txt"))
        .map_err(|e| e.to_string())?
        .lines()
        .filter_map(|line| line.split("psnr_avg:").nth(1)?.split_whitespace().next()?.replace("inf", "99").parse().ok())
        .collect();
    let ssim = log.split("All:").nth(1).and_then(|s| s.split_whitespace().next()?.parse().ok()).unwrap_or(f64::NAN);
    let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len().max(1) as f64;
    let low = |v: &mut Vec<f64>| {
        v.sort_by(|a, b| a.total_cmp(b));
        v.get(v.len() / 100).copied().unwrap_or(f64::NAN)
    };
    Ok(Score {
        frames: bytes / FRAME,
        bytes: std::fs::metadata(out).map_or(0, |m| m.len()),
        vmaf: mean(&vmaf),
        vmaf_low: low(&mut vmaf),
        psnr: mean(&psnr),
        psnr_low: low(&mut psnr),
        ssim,
    })
}

fn vmaf_column(dir: &Path) -> Option<usize> {
    let text = std::fs::read_to_string(dir.join("vmaf.csv")).ok()?;
    text.lines().next()?.split(',').position(|c| c == "vmaf")
}

/// Samples GPU and memory use of some processes from performance counters.
struct Sampler {
    stop: Arc<AtomicBool>,
    thread: std::thread::JoinHandle<Load>,
}

impl Sampler {
    /// `relative`: report memory above what the processes used at the start.
    fn start(pids: Vec<u32>, relative: bool) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        let thread = std::thread::spawn(move || sample(&pids, relative, &flag));
        Self { stop, thread }
    }

    fn stop(self) -> Load {
        self.stop.store(true, Ordering::SeqCst);
        self.thread.join().unwrap_or_default()
    }
}

fn sample(pids: &[u32], relative: bool, stop: &AtomicBool) -> Load {
    use windows::core::w;
    use windows::Win32::System::Performance::*;
    let tags: Vec<String> = pids.iter().map(|pid| format!("pid_{pid}_")).collect();
    let mine = |name: &str| tags.iter().any(|tag| name.starts_with(tag.as_str()));
    let mut query = 0isize;
    let (mut engine, mut dedicated, mut shared) = (0isize, 0isize, 0isize);
    unsafe {
        PdhOpenQueryW(windows::core::PCWSTR::null(), 0, &mut query);
        PdhAddEnglishCounterW(query, w!("\\GPU Engine(*)\\Utilization Percentage"), 0, &mut engine);
        PdhAddEnglishCounterW(query, w!("\\GPU Process Memory(*)\\Dedicated Usage"), 0, &mut dedicated);
        PdhAddEnglishCounterW(query, w!("\\GPU Process Memory(*)\\Shared Usage"), 0, &mut shared);
        PdhCollectQueryData(query);
    }
    let read = |counter: isize| -> Vec<(String, f64)> {
        let (mut size, mut count) = (0u32, 0u32);
        unsafe {
            PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut size, &mut count, None);
            let mut buffer = vec![0u8; size as usize];
            let items = buffer.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
            if PdhGetFormattedCounterArrayW(counter, PDH_FMT_DOUBLE, &mut size, &mut count, Some(items)) != 0 {
                return Vec::new();
            }
            (0..count as usize)
                .map(|i| {
                    let item = &*items.add(i);
                    (item.szName.to_string().unwrap_or_default(), item.FmtValue.Anonymous.doubleValue)
                })
                .collect()
        }
    };
    let memory = |pid: u32| -> (f64, f64) {
        use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX};
        use windows::Win32::System::Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
        unsafe {
            let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return (0., 0.) };
            let mut counters = PROCESS_MEMORY_COUNTERS_EX { cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32, ..Default::default() };
            let _ = GetProcessMemoryInfo(handle, &mut counters as *mut _ as *mut PROCESS_MEMORY_COUNTERS, counters.cb);
            let (mut a, mut b, mut kernel, mut user) = Default::default();
            let _ = GetProcessTimes(handle, &mut a, &mut b, &mut kernel, &mut user);
            let _ = windows::Win32::Foundation::CloseHandle(handle);
            let ticks = |t: windows::Win32::Foundation::FILETIME| ((t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64) as f64;
            (counters.PrivateUsage as f64, (ticks(kernel) + ticks(user)) / 1e7)
        }
    };
    let totals = || pids.iter().map(|&pid| memory(pid)).fold((0., 0.), |a, b| (a.0 + b.0, a.1 + b.1));
    let gpu_memory = |counter| read(counter).into_iter().filter(|(n, _)| mine(n)).map(|(_, v)| v).sum::<f64>();

    let (ram_start, cpu_start) = totals();
    let (vram_start, shared_start) = (gpu_memory(dedicated), gpu_memory(shared));
    let started = Instant::now();
    let (mut samples, mut encode, mut three_d) = (0usize, 0., 0.);
    let (mut ram, mut vram, mut shared_peak) = (0f64, 0f64, 0f64);
    let mut cpu_end = cpu_start;
    while !stop.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(500));
        unsafe { PdhCollectQueryData(query) };
        let engines = read(engine);
        let sum = |kind: &str| engines.iter().filter(|(n, _)| mine(n) && n.ends_with(kind)).map(|(_, v)| v).sum::<f64>();
        encode += sum("engtype_VideoEncode");
        three_d += sum("engtype_3D");
        let (now_ram, now_cpu) = totals();
        if now_ram > 0. {
            ram = ram.max(now_ram);
            cpu_end = now_cpu;
        }
        vram = vram.max(gpu_memory(dedicated));
        shared_peak = shared_peak.max(gpu_memory(shared));
        samples += 1;
    }
    unsafe { PdhCloseQuery(query) };
    let base = |start: f64| if relative { start } else { 0. };
    const MB: f64 = 1024. * 1024.;
    Load {
        gpu_encode: encode / samples.max(1) as f64,
        gpu_3d: three_d / samples.max(1) as f64,
        vram_mb: (vram - base(vram_start)).max(0.) / MB,
        shared_mb: (shared_peak - base(shared_start)).max(0.) / MB,
        ram_mb: (ram - base(ram_start)).max(0.) / MB,
        cpu_percent: (cpu_end - cpu_start) / started.elapsed().as_secs_f64() / std::thread::available_parallelism().map_or(1, |n| n.get()) as f64
            * 100.,
    }
}

fn cases() -> Vec<Case> {
    use EncoderChoice::*;
    let mut cases = Vec::new();
    for encoder in [NvencH264, NvencHevc, NvencAv1] {
        for rate in [RateControl::Cbr, RateControl::Vbr, RateControl::VbrCq, RateControl::Cqp, RateControl::Lossless] {
            for engine in [Engine::Builtin, Engine::Ffmpeg] {
                cases.push(Case { engine, encoder: encoder.clone(), rate, container: VideoContainer::Mp4Fragmented });
            }
        }
    }
    for container in [VideoContainer::Mp4, VideoContainer::Mkv, VideoContainer::Mov] {
        for engine in [Engine::Builtin, Engine::Ffmpeg] {
            cases.push(Case { engine, encoder: NvencH264, rate: RateControl::Cbr, container: container.clone() });
        }
    }
    cases
}

#[test]
#[ignore = "needs CAPCOVE_QUALITY_SRC, a GPU encoder and ffmpeg; takes minutes"]
fn quality_bench() {
    let src = PathBuf::from(std::env::var("CAPCOVE_QUALITY_SRC").expect("CAPCOVE_QUALITY_SRC"));
    let secs: u32 = std::env::var("CAPCOVE_QUALITY_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(6);
    let only = std::env::var("CAPCOVE_QUALITY_ONLY").unwrap_or_default();
    let keep = std::env::var_os("CAPCOVE_QUALITY_KEEP").is_some();
    let dir = std::env::var_os("CAPCOVE_QUALITY_OUT")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("capcove-quality"));
    std::fs::create_dir_all(&dir).unwrap();
    let (reference_mp4, reference_yuv, frames) = reference(&src, secs, &dir);
    eprintln!("reference: {frames} frames of {WIDTH}x{HEIGHT} at {FPS} fps");

    let mut csv = String::from(
        "engine,encoder,rate,container,frames,size_mb,kbps,vmaf,vmaf_1pct_low,psnr,psnr_1pct_low,ssim,gpu_encode_pct,gpu_3d_pct,vram_mb,shared_gpu_mb,ram_mb,cpu_pct,error\n",
    );
    let results = Mutex::new(Vec::new());
    for case in cases().into_iter().filter(|c| c.name().contains(&only)) {
        let out = dir.join(format!("{:?}_{:?}_{:?}_{:?}.{}", case.engine, case.encoder, case.rate, case.container, extension(&case.container)));
        let _ = std::fs::remove_file(&out);
        let result = encode(&case, &reference_mp4, &out, frames).and_then(|load| Ok((load, score(&out, &reference_yuv, &dir)?)));
        let row = match &result {
            Ok((load, s)) => {
                let kbps = s.bytes as f64 * 8. / (s.frames.max(1) as f64 / FPS as f64) / 1000.;
                format!(
                    "{:?},{:?},{:?},{:?},{},{:.2},{:.0},{:.2},{:.2},{:.2},{:.2},{:.4},{:.1},{:.1},{:.0},{:.0},{:.0},{:.1},{}",
                    case.engine,
                    case.encoder,
                    case.rate,
                    case.container,
                    s.frames,
                    s.bytes as f64 / 1e6,
                    kbps,
                    s.vmaf,
                    s.vmaf_low,
                    s.psnr,
                    s.psnr_low,
                    s.ssim,
                    load.gpu_encode,
                    load.gpu_3d,
                    load.vram_mb,
                    load.shared_mb,
                    load.ram_mb,
                    load.cpu_percent,
                    if s.frames == frames { "" } else { "frame count differs" }
                )
            }
            Err(err) => format!("{:?},{:?},{:?},{:?},,,,,,,,,,,,,,,{}", case.engine, case.encoder, case.rate, case.container, err.replace(',', ";")),
        };
        eprintln!("{row}");
        let _ = writeln!(csv, "{row}");
        results.lock().unwrap().push(row);
        if !keep {
            let _ = std::fs::remove_file(&out);
        }
    }
    std::fs::write(dir.join("results.csv"), csv).unwrap();
    for name in ["reference.yuv", "psnr.txt", "vmaf.csv"].into_iter().chain((!keep).then_some("reference.mp4")) {
        let _ = std::fs::remove_file(dir.join(name));
    }
    eprintln!("results: {}", dir.join("results.csv").display());
}
