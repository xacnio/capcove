//! The small part of the old desktop shell's API the engine relies on:
//! a typed state registry, an event bus, async runtime helpers, sidecar
//! processes and app paths. The UI subscribes to events with `subscribe`.

use serde::Serialize;
use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
pub struct Error(pub String);

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error(e.to_string())
    }
}

/// An emitted event: name plus JSON payload.
#[derive(Clone, Debug)]
pub struct Event {
    pub name: String,
    payload: String,
}

impl Event {
    pub fn payload(&self) -> &str {
        &self.payload
    }
}

pub type EventId = u64;
type Handler = Arc<dyn Fn(Event) + Send + Sync>;

struct Inner {
    states: RwLock<HashMap<TypeId, Arc<dyn Any + Send + Sync>>>,
    handlers: Mutex<Vec<(EventId, String, Handler)>>,
    subscribers: Mutex<Vec<std::sync::mpsc::Sender<Event>>>,
    next_id: std::sync::atomic::AtomicU64,
    paths: Paths,
}

#[derive(Clone)]
pub struct Paths {
    pub config: PathBuf,
    pub cache: PathBuf,
    pub log: PathBuf,
    pub resources: PathBuf,
    /// Debug runs with `CAPCOVE_ISOLATED` set never touch the stored Google sign-in.
    pub isolated: bool,
}

impl Paths {
    /// The same folders the previous release used, so data carries over.
    pub fn standard() -> Self {
        let roaming = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let exe_dir = std::env::current_exe().ok().and_then(|p| p.parent().map(PathBuf::from)).unwrap_or_default();
        Paths {
            config: roaming.join(crate::IDENTIFIER),
            cache: local.join(crate::IDENTIFIER),
            log: local.join(crate::IDENTIFIER).join("logs"),
            resources: exe_dir,
            isolated: cfg!(debug_assertions) && std::env::var_os("CAPCOVE_ISOLATED").is_some(),
        }
    }
}

#[derive(Clone)]
pub struct AppHandle(Arc<Inner>);

impl AppHandle {
    pub fn new(paths: Paths) -> Self {
        AppHandle(Arc::new(Inner {
            states: RwLock::new(HashMap::new()),
            handlers: Mutex::new(Vec::new()),
            subscribers: Mutex::new(Vec::new()),
            next_id: std::sync::atomic::AtomicU64::new(1),
            paths,
        }))
    }

    /// Every event from now on, for the UI thread to drain.
    pub fn subscribe(&self) -> std::sync::mpsc::Receiver<Event> {
        let (tx, rx) = std::sync::mpsc::channel();
        self.0.subscribers.lock().unwrap().push(tx);
        rx
    }

    pub fn handle(&self) -> &AppHandle {
        self
    }

    pub fn app_handle(&self) -> &AppHandle {
        self
    }

    pub fn paths(&self) -> &Paths {
        &self.0.paths
    }

    /// Runs `f` on the thread that owns the engine's own windows (toasts,
    /// HUD); that thread pumps their messages.
    pub fn run_on_main_thread<F: FnOnce() + Send + 'static>(&self, f: F) -> Result<()> {
        window_thread::post(Box::new(f));
        Ok(())
    }
}

mod window_thread {
    use std::sync::mpsc::{channel, Sender};
    use std::sync::{Mutex, OnceLock};

    type Job = Box<dyn FnOnce() + Send>;

    struct Thread {
        jobs: Mutex<Sender<Job>>,
        id: u32,
    }

    const WM_APP_RUN: u32 = 0x8000 + 0x51;

    fn thread() -> &'static Thread {
        static THREAD: OnceLock<Thread> = OnceLock::new();
        THREAD.get_or_init(|| {
            let (tx, rx) = channel::<Job>();
            let (id_tx, id_rx) = channel();
            std::thread::Builder::new()
                .name("engine-windows".into())
                .spawn(move || {
                    #[cfg(windows)]
                    unsafe {
                        use windows::Win32::System::Threading::GetCurrentThreadId;
                        use windows::Win32::UI::WindowsAndMessaging::{
                            DispatchMessageW, GetMessageW, PeekMessageW, TranslateMessage, MSG, PM_NOREMOVE,
                        };
                        let mut msg = MSG::default();
                        // Creates the queue before the id is published.
                        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
                        let _ = id_tx.send(GetCurrentThreadId());
                        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                            if msg.hwnd.0.is_null() && msg.message == WM_APP_RUN {
                                while let Ok(job) = rx.try_recv() {
                                    job();
                                }
                                continue;
                            }
                            let _ = TranslateMessage(&msg);
                            DispatchMessageW(&msg);
                        }
                    }
                    #[cfg(not(windows))]
                    {
                        let _ = id_tx.send(0);
                        while let Ok(job) = rx.recv() {
                            job();
                        }
                    }
                })
                .expect("window thread");
            Thread { jobs: Mutex::new(tx), id: id_rx.recv().unwrap_or(0) }
        })
    }

    pub fn post(job: Job) {
        let thread = thread();
        let _ = thread.jobs.lock().unwrap().send(job);
        #[cfg(windows)]
        unsafe {
            use windows::Win32::Foundation::{LPARAM, WPARAM};
            use windows::Win32::UI::WindowsAndMessaging::PostThreadMessageW;
            let _ = PostThreadMessageW(thread.id, WM_APP_RUN, WPARAM(0), LPARAM(0));
        }
    }
}

pub struct State<T: 'static>(Arc<T>);

impl<T> Clone for State<T> {
    fn clone(&self) -> Self {
        State(self.0.clone())
    }
}

impl<T> State<T> {
    pub fn inner(&self) -> &T {
        &self.0
    }
}

impl<T> std::ops::Deref for State<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.0
    }
}

pub trait Manager {
    fn app(&self) -> &AppHandle;

    fn manage<T: Send + Sync + 'static>(&self, value: T) -> bool {
        let mut states = self.app().0.states.write().unwrap();
        if states.contains_key(&TypeId::of::<T>()) {
            return false;
        }
        states.insert(TypeId::of::<T>(), Arc::new(value));
        true
    }

    fn try_state<T: Send + Sync + 'static>(&self) -> Option<State<T>> {
        let any = self.app().0.states.read().unwrap().get(&TypeId::of::<T>())?.clone();
        any.downcast::<T>().ok().map(State)
    }

    /// Panics like the old shell did when the state was never managed.
    fn state<T: Send + Sync + 'static>(&self) -> State<T> {
        self.try_state().unwrap_or_else(|| panic!("state not managed: {}", std::any::type_name::<T>()))
    }

    fn path(&self) -> PathResolver<'_> {
        PathResolver(&self.app().0.paths)
    }
}

impl Manager for AppHandle {
    fn app(&self) -> &AppHandle {
        self
    }
}

pub trait Emitter {
    fn emit<S: Serialize>(&self, event: &str, payload: S) -> Result<()>;
}

impl Emitter for AppHandle {
    fn emit<S: Serialize>(&self, event: &str, payload: S) -> Result<()> {
        let payload = serde_json::to_string(&payload).map_err(|e| Error(e.to_string()))?;
        let event = Event { name: event.to_owned(), payload };
        let handlers: Vec<Handler> = self
            .0
            .handlers
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, name, _)| *name == event.name)
            .map(|(_, _, h)| h.clone())
            .collect();
        for handler in handlers {
            handler(event.clone());
        }
        self.0.subscribers.lock().unwrap().retain(|tx| tx.send(event.clone()).is_ok());
        Ok(())
    }
}

pub trait Listener {
    fn listen<F: Fn(Event) + Send + Sync + 'static>(&self, event: &str, handler: F) -> EventId;
    fn unlisten(&self, id: EventId);
}

impl Listener for AppHandle {
    fn listen<F: Fn(Event) + Send + Sync + 'static>(&self, event: &str, handler: F) -> EventId {
        let id = self.0.next_id.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.0.handlers.lock().unwrap().push((id, event.to_owned(), Arc::new(handler)));
        id
    }

    fn unlisten(&self, id: EventId) {
        self.0.handlers.lock().unwrap().retain(|(i, _, _)| *i != id);
    }
}

pub struct PathResolver<'a>(&'a Paths);

pub mod path {
    pub enum BaseDirectory {
        Resource,
    }
}

impl PathResolver<'_> {
    pub fn app_config_dir(&self) -> Result<PathBuf> {
        Ok(self.0.config.clone())
    }

    pub fn app_cache_dir(&self) -> Result<PathBuf> {
        Ok(self.0.cache.clone())
    }

    pub fn app_log_dir(&self) -> Result<PathBuf> {
        Ok(self.0.log.clone())
    }

    pub fn temp_dir(&self) -> Result<PathBuf> {
        Ok(std::env::temp_dir())
    }

    pub fn resource_dir(&self) -> Result<PathBuf> {
        Ok(self.0.resources.clone())
    }

    pub fn resolve(&self, rel: impl AsRef<std::path::Path>, _base: path::BaseDirectory) -> Result<PathBuf> {
        Ok(self.0.resources.join(rel))
    }
}

pub mod async_runtime {
    use std::future::Future;
    use std::sync::OnceLock;

    pub use tokio::sync::mpsc::Receiver;
    pub use tokio::task::JoinHandle;

    pub fn handle() -> &'static tokio::runtime::Runtime {
        static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
        RT.get_or_init(|| tokio::runtime::Builder::new_multi_thread().enable_all().build().expect("tokio runtime"))
    }

    pub fn spawn<F>(future: F) -> JoinHandle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        handle().spawn(future)
    }

    pub fn spawn_blocking<F, R>(f: F) -> JoinHandle<R>
    where
        F: FnOnce() -> R + Send + 'static,
        R: Send + 'static,
    {
        handle().spawn_blocking(f)
    }

    pub fn block_on<F: Future>(future: F) -> F::Output {
        handle().block_on(future)
    }
}

/// ffmpeg/ffprobe next to the executable, run without a console window.
pub mod process {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::path::PathBuf;
    use std::process::Stdio;
    use std::sync::{Arc, Mutex};
    use tokio::sync::mpsc;

    #[derive(Debug, Clone)]
    pub struct TerminatedPayload {
        pub code: Option<i32>,
        pub signal: Option<i32>,
    }

    #[derive(Debug, Clone)]
    pub enum CommandEvent {
        Stdout(Vec<u8>),
        Stderr(Vec<u8>),
        Error(String),
        Terminated(TerminatedPayload),
    }

    pub struct Output {
        pub status: std::process::ExitStatus,
        pub stdout: Vec<u8>,
        pub stderr: Vec<u8>,
    }

    pub struct Command {
        program: PathBuf,
        args: Vec<std::ffi::OsString>,
        cwd: Option<PathBuf>,
        raw_out: bool,
    }

    impl Command {
        pub fn new(program: impl Into<PathBuf>) -> Self {
            Command { program: program.into(), args: Vec::new(), cwd: None, raw_out: false }
        }

        pub fn arg(mut self, arg: impl AsRef<std::ffi::OsStr>) -> Self {
            self.args.push(arg.as_ref().to_owned());
            self
        }

        pub fn args<I, S>(mut self, args: I) -> Self
        where
            I: IntoIterator<Item = S>,
            S: AsRef<std::ffi::OsStr>,
        {
            self.args.extend(args.into_iter().map(|a| a.as_ref().to_owned()));
            self
        }

        pub fn current_dir(mut self, dir: impl Into<PathBuf>) -> Self {
            self.cwd = Some(dir.into());
            self
        }

        pub fn set_raw_out(mut self, raw: bool) -> Self {
            self.raw_out = raw;
            self
        }

        fn std(&self) -> std::process::Command {
            let mut cmd = std::process::Command::new(&self.program);
            cmd.args(&self.args);
            if let Some(dir) = &self.cwd {
                cmd.current_dir(dir);
            }
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                cmd.creation_flags(CREATE_NO_WINDOW);
            }
            cmd
        }

        pub async fn output(self) -> std::io::Result<Output> {
            let mut cmd = self.std();
            cmd.stdin(Stdio::null());
            let out = super::async_runtime::spawn_blocking(move || cmd.output())
                .await
                .map_err(std::io::Error::other)??;
            Ok(Output { status: out.status, stdout: out.stdout, stderr: out.stderr })
        }

        pub fn status(self) -> std::io::Result<std::process::ExitStatus> {
            self.std().stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status()
        }

        /// Output arrives line by line unless `set_raw_out(true)`.
        pub fn spawn(self) -> std::io::Result<(mpsc::Receiver<CommandEvent>, CommandChild)> {
            let mut cmd = self.std();
            cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
            let mut child = cmd.spawn()?;
            #[cfg(windows)]
            kill_with_parent(&child);
            let stdin = child.stdin.take();
            let stdout = child.stdout.take();
            let stderr = child.stderr.take();
            let pid = child.id();
            let child = Arc::new(Mutex::new(child));
            let (tx, rx) = mpsc::channel(1024);

            let readers: Vec<std::thread::JoinHandle<()>> = [
                stdout.map(|s| pump(Box::new(s), tx.clone(), self.raw_out, CommandEvent::Stdout)),
                stderr.map(|s| pump(Box::new(s), tx.clone(), false, CommandEvent::Stderr)),
            ]
            .into_iter()
            .flatten()
            .collect();

            let waiter = child.clone();
            std::thread::spawn(move || {
                for reader in readers {
                    let _ = reader.join();
                }
                let status = loop {
                    match waiter.lock().unwrap().try_wait() {
                        Ok(Some(status)) => break Some(status),
                        Ok(None) => {}
                        Err(_) => break None,
                    }
                    std::thread::sleep(std::time::Duration::from_millis(20));
                };
                let code = status.and_then(|s| s.code());
                let _ = tx.blocking_send(CommandEvent::Terminated(TerminatedPayload { code, signal: None }));
            });

            Ok((rx, CommandChild { child, stdin: Mutex::new(stdin), pid }))
        }
    }

    /// Children join a job that closes with this process, so an abrupt exit
    /// never leaves an encoder running.
    #[cfg(windows)]
    fn kill_with_parent(child: &std::process::Child) {
        use std::os::windows::io::AsRawHandle;
        use std::sync::OnceLock;
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };
        static JOB: OnceLock<Option<isize>> = OnceLock::new();
        let job = JOB.get_or_init(|| unsafe {
            let job = CreateJobObjectW(None, None).ok()?;
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const core::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
            .ok()?;
            Some(job.0 as isize)
        });
        if let Some(job) = job {
            unsafe {
                let _ = AssignProcessToJobObject(HANDLE(*job as *mut _), HANDLE(child.as_raw_handle()));
            }
        }
    }

    fn pump(
        source: Box<dyn Read + Send>,
        tx: mpsc::Sender<CommandEvent>,
        raw: bool,
        wrap: fn(Vec<u8>) -> CommandEvent,
    ) -> std::thread::JoinHandle<()> {
        std::thread::spawn(move || {
            let mut reader = BufReader::new(source);
            loop {
                let chunk = if raw {
                    let mut buf = vec![0u8; 64 * 1024];
                    match reader.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            buf.truncate(n);
                            buf
                        }
                    }
                } else {
                    let mut line = Vec::new();
                    match reader.read_until(b'\n', &mut line) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => line,
                    }
                };
                if tx.blocking_send(wrap(chunk)).is_err() {
                    break;
                }
            }
        })
    }

    pub struct CommandChild {
        child: Arc<Mutex<std::process::Child>>,
        stdin: Mutex<Option<std::process::ChildStdin>>,
        pid: u32,
    }

    impl CommandChild {
        pub fn write(&self, bytes: &[u8]) -> std::io::Result<()> {
            match self.stdin.lock().unwrap().as_mut() {
                Some(stdin) => stdin.write_all(bytes),
                None => Err(std::io::Error::other("stdin closed")),
            }
        }

        pub fn kill(self) -> std::io::Result<()> {
            self.child.lock().unwrap().kill()
        }

        pub fn pid(&self) -> u32 {
            self.pid
        }
    }
}

/// Opens files, folders and links with the system handler.
pub fn open(target: &str) -> std::result::Result<(), String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("explorer")
            .arg(target)
            .creation_flags(0x0800_0000)
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
    #[cfg(not(windows))]
    {
        std::process::Command::new("xdg-open").arg(target).spawn().map(|_| ()).map_err(|e| e.to_string())
    }
}

#[derive(Clone, Copy, Debug)]
pub struct PhysicalPosition<T> {
    pub x: T,
    pub y: T,
}

#[derive(Clone, Copy, Debug)]
pub struct PhysicalSize<T> {
    pub width: T,
    pub height: T,
}

/// A display's bounds in physical pixels and its scale factor.
#[derive(Clone, Debug)]
pub struct Monitor {
    position: PhysicalPosition<i32>,
    size: PhysicalSize<u32>,
    scale: f64,
}

impl Monitor {
    pub fn position(&self) -> &PhysicalPosition<i32> {
        &self.position
    }

    pub fn size(&self) -> &PhysicalSize<u32> {
        &self.size
    }

    pub fn scale_factor(&self) -> f64 {
        self.scale
    }
}

#[cfg(windows)]
fn monitor_at(x: i32, y: i32, nearest: bool) -> Option<Monitor> {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTONULL,
        MONITOR_DEFAULTTOPRIMARY,
    };
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    unsafe {
        let flag = if nearest { MONITOR_DEFAULTTONEAREST } else { MONITOR_DEFAULTTONULL };
        let flag = if x == i32::MIN { MONITOR_DEFAULTTOPRIMARY } else { flag };
        let point = if x == i32::MIN { POINT { x: 0, y: 0 } } else { POINT { x, y } };
        let handle = MonitorFromPoint(point, flag);
        if handle.is_invalid() {
            return None;
        }
        let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(handle, &mut info).as_bool() {
            return None;
        }
        let (mut dx, mut dy) = (96u32, 96u32);
        let _ = GetDpiForMonitor(handle, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        let r = info.rcMonitor;
        Some(Monitor {
            position: PhysicalPosition { x: r.left, y: r.top },
            size: PhysicalSize { width: (r.right - r.left) as u32, height: (r.bottom - r.top) as u32 },
            scale: dx as f64 / 96.0,
        })
    }
}

impl AppHandle {
    pub fn primary_monitor(&self) -> Result<Option<Monitor>> {
        #[cfg(windows)]
        return Ok(monitor_at(i32::MIN, 0, false));
        #[cfg(not(windows))]
        Ok(None)
    }

    pub fn monitor_from_point(&self, x: f64, y: f64) -> Result<Option<Monitor>> {
        #[cfg(windows)]
        return Ok(monitor_at(x as i32, y as i32, false));
        #[cfg(not(windows))]
        Ok(None)
    }
}
