//! libmpv lives on one worker. UI calls never wait for network or decoding.
use anyhow::{Context, Result, anyhow, bail};
use libloading::Library;
use std::{
    ffi::{CStr, CString, c_char, c_int, c_void},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PlaybackState {
    #[default]
    Idle,
    Loading,
    Playing,
    Paused,
    Ended,
    Error,
}
#[derive(Clone, Debug, Default)]
pub struct PlaybackSnapshot {
    pub generation: u64,
    pub state: PlaybackState,
    pub position: f64,
    pub duration: f64,
    pub volume: u8,
    pub video_id: String,
    pub title: String,
    pub error: Option<String>,
    pub has_video: bool,
    pub seekable: bool,
    pub is_live: bool,
    /// The error belongs to this one video (private, deleted, region-blocked),
    /// so a queue may safely move on to its next track.
    pub skippable: bool,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum AccessProblem {
    Verification,
    RateLimit,
    Unavailable,
}
impl AccessProblem {
    fn from_log(text: &str, id: &str) -> Option<Self> {
        let detail = text.lines().find_map(|line| {
            line.trim().strip_prefix("ERROR: [youtube] ")?.strip_prefix(id)?.strip_prefix(": ")
        })?.to_ascii_lowercase();
        if detail.contains("sign in to confirm") && detail.contains("not a bot") {
            Some(Self::Verification)
        } else if detail.contains("http error 429") || detail.contains("too many requests") {
            Some(Self::RateLimit)
        } else if [
            "video unavailable",
            "private video",
            "this video is private",
            "this video has been removed",
            "this video is not available",
            "this video is no longer available",
            "account associated with this video has been terminated",
            // Region blocks: "not made this video available in your country"
            // and "blocked it in your country".
            "in your country",
        ]
        .iter()
        .any(|reason| detail.contains(reason))
        {
            // Only messages that name this video itself. Anything else can
            // affect every track and must not start a chain of skips.
            Some(Self::Unavailable)
        } else {
            None
        }
    }
    fn message(self) -> &'static str {
        match self {
            Self::Verification => "YouTube requires verification. Check your session in Settings or open this track on YouTube.",
            Self::RateLimit => "YouTube is limiting playback requests. Wait a few minutes, then press Play to retry.",
            Self::Unavailable => "This video is no longer available on YouTube.",
        }
    }
}
enum Seek {
    Absolute(f64),
    Relative(f64),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaybackRequest {
    Toggle,
    Play,
    Pause,
}

enum Command {
    Load(u64, String, f64),
    Playback(u64, PlaybackRequest),
    Stop,
    Seek(u64, Seek),
    Volume(u8),
    Shutdown,
}
struct Inner {
    tx: mpsc::Sender<Command>,
    snapshot: Arc<Mutex<PlaybackSnapshot>>,
    worker: Option<thread::JoinHandle<()>>,
    generation: AtomicU64,
}
impl Drop for Inner {
    fn drop(&mut self) {
        let _ = self.tx.send(Command::Shutdown);
        // The native video parent must outlive mpv's decoder and child HWND.
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
#[derive(Clone)]
pub struct NativePlayer(Arc<Inner>);
impl NativePlayer {
    pub fn new(video_hwnd: isize, directory: std::path::PathBuf) -> Result<Self> {
        let (tx, rx) = mpsc::channel();
        let (ready_tx, ready) = mpsc::sync_channel(1);
        let snapshot = Arc::new(Mutex::new(PlaybackSnapshot {
            volume: 55,
            ..Default::default()
        }));
        let state = snapshot.clone();
        let worker = thread::Builder::new()
            .name("still-playback".into())
            .spawn(move || match Mpv::new(video_hwnd) {
                Ok(mpv) => {
                    if ready_tx.send(Ok(())).is_ok() {
                        playback_loop(mpv, rx, state, &directory);
                    }
                }
                Err(error) => {
                    let _ = ready_tx.send(Err(error.to_string()));
                }
            })?;
        ready
            .recv_timeout(Duration::from_secs(15))
            .context("The audio engine is not responding.")?
            .map_err(|e| anyhow!(e))?;
        Ok(Self(Arc::new(Inner {
            tx,
            snapshot,
            worker: Some(worker),
            generation: AtomicU64::new(0),
        })))
    }
    fn send(&self, command: Command) -> Result<()> {
        self.0
            .tx
            .send(command)
            .map_err(|_| anyhow!("The audio engine has stopped."))
    }
    pub fn load(&self, id: &str, position: f64) -> Result<u64> {
        crate::input::video_id(id)?;
        if !position.is_finite() {
            bail!("Invalid playback position.");
        }
        let generation = self.0.generation.fetch_add(1, Ordering::AcqRel) + 1;
        self.send(Command::Load(generation, id.into(), position.max(0.)))?;
        Ok(generation)
    }
    pub fn request_playback(&self, generation: u64, request: PlaybackRequest) -> Result<()> {
        self.send(Command::Playback(generation, request))
    }
    pub fn stop(&self) -> Result<()> {
        self.send(Command::Stop)
    }
    pub fn seek(&self, seconds: f64) -> Result<()> {
        if !seconds.is_finite() || seconds < 0. {
            bail!("Invalid playback position.");
        }
        let generation = self.0.generation.load(Ordering::Acquire);
        self.send(Command::Seek(generation, Seek::Absolute(seconds)))
    }
    pub fn seek_by(&self, generation: u64, seconds: f64) -> Result<()> {
        if !seconds.is_finite() {
            bail!("Invalid seek interval.");
        }
        self.send(Command::Seek(generation, Seek::Relative(seconds)))
    }
    pub fn set_volume(&self, volume: u8) -> Result<()> {
        self.send(Command::Volume(volume.min(100)))
    }
    pub fn snapshot(&self) -> PlaybackSnapshot {
        self.0
            .snapshot
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

type Handle = *mut c_void;
#[repr(C)]
struct Event {
    id: c_int,
    error: c_int,
    userdata: u64,
    data: *mut c_void,
}
#[repr(C)]
struct EndFile {
    reason: c_int,
    error: c_int,
    entry: i64,
    insert_id: i64,
    inserts: c_int,
}
#[repr(C)]
struct LogMessage {
    prefix: *const c_char,
    level: *const c_char,
    text: *const c_char,
    log_level: c_int,
}
// Function pointers remain valid because the library outlives the handle.
struct Mpv {
    _library: Library,
    resolver_options: String,
    ctx: Handle,
    option: unsafe extern "C" fn(Handle, *const c_char, *const c_char) -> c_int,
    property: unsafe extern "C" fn(Handle, *const c_char, *const c_char) -> c_int,
    get: unsafe extern "C" fn(Handle, *const c_char) -> *mut c_char,
    command: unsafe extern "C" fn(Handle, *const *const c_char) -> c_int,
    event: unsafe extern "C" fn(Handle, f64) -> *const Event,
    free: unsafe extern "C" fn(*mut c_void),
    destroy: unsafe extern "C" fn(Handle),
    error: unsafe extern "C" fn(c_int) -> *const c_char,
}
impl Mpv {
    fn new(hwnd: isize) -> Result<Self> {
        let dll = crate::runtime::file("STILL_MPV", "libmpv-2.dll")?;
        let ytdlp = crate::runtime::file("STILL_YT_DLP", "yt-dlp.exe")?;
        let deno = crate::runtime::file("STILL_DENO", "deno.exe")?;
        // Resolve mpv's dependencies in its own lib directory and System32;
        // neither PATH nor the working directory participates in DLL lookup.
        #[cfg(windows)]
        let library = unsafe {
            libloading::os::windows::Library::load_with_flags(
                &dll,
                libloading::os::windows::LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR
                    | libloading::os::windows::LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        }
        .map(Library::from)
        .context("Could not load libmpv.")?;
        #[cfg(not(windows))]
        let library =
            unsafe { Library::new(dll) }.context("Could not load libmpv.")?;
        unsafe {
            let create = *library.get::<unsafe extern "C" fn() -> Handle>(b"mpv_create\0")?;
            let initialize =
                *library.get::<unsafe extern "C" fn(Handle) -> c_int>(b"mpv_initialize\0")?;
            let request_logs = *library.get::<unsafe extern "C" fn(Handle, *const c_char) -> c_int>(
                b"mpv_request_log_messages\0",
            )?;
            let mut mpv = Self {
                resolver_options: format!(
                    "ignore-config=,no-playlist=,no-cookies-from-browser=,user-agent={},js-runtimes={}",
                    option_quote(crate::youtube::FIREFOX_USER_AGENT),
                    option_quote(&format!("deno:{}", deno.display()))
                ),
                option: *library.get(b"mpv_set_option_string\0")?,
                property: *library.get(b"mpv_set_property_string\0")?,
                get: *library.get(b"mpv_get_property_string\0")?,
                command: *library.get(b"mpv_command\0")?,
                event: *library.get(b"mpv_wait_event\0")?,
                free: *library.get(b"mpv_free\0")?,
                destroy: *library.get(b"mpv_terminate_destroy\0")?,
                error: *library.get(b"mpv_error_string\0")?,
                ctx: std::ptr::null_mut(),
                _library: library,
            };
            mpv.ctx = create();
            if mpv.ctx.is_null() {
                bail!("Could not initialize libmpv.");
            }
            for (name, value) in [
                ("config", "no"),
                ("load-scripts", "no"),
                ("terminal", "no"),
                ("idle", "yes"),
                ("keep-open", "no"),
                ("osc", "no"),
                ("osd-level", "0"),
                ("input-default-bindings", "no"),
                ("input-vo-keyboard", "no"),
                ("input-cursor", "no"),
                ("audio-display", "no"),
                ("sub-visibility", "no"),
                ("ytdl", "yes"),
                ("user-agent", crate::youtube::FIREFOX_USER_AGENT),
                ("vid", "auto"),
                (
                    "ytdl-format",
                    "bestvideo[height<=480]+bestaudio/best[height<=480]/best",
                ),
                ("volume", "55"),
                ("hwdec", "auto-safe"),
                ("cache-secs", "15"),
                ("demuxer-max-bytes", "16MiB"),
                ("demuxer-max-back-bytes", "4MiB"),
                ("network-timeout", "20"),
                ("force-window", "no"),
                ("vo", "gpu"),
                ("gpu-api", "d3d11"),
            ] {
                mpv.set_option(name, value)?;
            }
            if hwnd != 0 {
                mpv.set_option("wid", &hwnd.to_string())?;
            }
            // Network tests decode the selected video without opening a window.
            // The application always supplies its own native video parent.
            #[cfg(test)]
            if hwnd == 0 {
                mpv.set_option("vo", "null")?;
            }
            // mpv's key/value option format uses %-length quoting for commas in paths.
            mpv.set_option(
                "script-opts",
                &format!(
                    "ytdl_hook-ytdl_path={}",
                    option_quote(&ytdlp.to_string_lossy())
                ),
            )?;
            mpv.set_option("ytdl-raw-options", &mpv.resolver_options)?;
            mpv.check(initialize(mpv.ctx))?;
            mpv.check(request_logs(mpv.ctx, c"error".as_ptr()))?;
            Ok(mpv)
        }
    }
    fn check(&self, code: c_int) -> Result<()> {
        if code < 0 {
            bail!(
                "Audio engine: {}",
                unsafe { CStr::from_ptr((self.error)(code)) }.to_string_lossy()
            );
        }
        Ok(())
    }
    fn set_option(&self, name: &str, value: &str) -> Result<()> {
        let (n, v) = (CString::new(name)?, CString::new(value)?);
        self.check(unsafe { (self.option)(self.ctx, n.as_ptr(), v.as_ptr()) })
            .with_context(|| format!("Audio option {name}"))
    }
    fn set(&self, name: &str, value: &str) -> Result<()> {
        let (n, v) = (CString::new(name)?, CString::new(value)?);
        self.check(unsafe { (self.property)(self.ctx, n.as_ptr(), v.as_ptr()) })
    }
    fn get(&self, name: &str) -> Option<String> {
        let n = CString::new(name).ok()?;
        let ptr = unsafe { (self.get)(self.ctx, n.as_ptr()) };
        if ptr.is_null() {
            return None;
        }
        let text = unsafe { CStr::from_ptr(ptr) }
            .to_string_lossy()
            .into_owned();
        unsafe { (self.free)(ptr.cast()) };
        Some(text)
    }
    fn number(&self, name: &str) -> f64 {
        self.get(name)
            .and_then(|s| s.parse::<f64>().ok())
            .filter(|n| n.is_finite())
            .unwrap_or(0.)
    }
    fn command(&self, args: &[&str]) -> Result<()> {
        let strings: Vec<CString> = args
            .iter()
            .map(|s| CString::new(*s))
            .collect::<std::result::Result<_, _>>()?;
        let mut pointers: Vec<_> = strings.iter().map(|s| s.as_ptr()).collect();
        pointers.push(std::ptr::null());
        self.check(unsafe { (self.command)(self.ctx, pointers.as_ptr()) })
    }

    fn request_playback(&self, request: PlaybackRequest) -> Result<()> {
        match request {
            PlaybackRequest::Toggle => self.command(&["cycle", "pause"]),
            PlaybackRequest::Play => self.set("pause", "no"),
            PlaybackRequest::Pause => self.set("pause", "yes"),
        }
    }

    // mpv cubes its volume setting. Ramp the actual gain on the playback
    // thread, leaving the user's volume and mute state untouched.
    fn fade(&self, volume: u8, down: bool) -> Result<()> {
        const STEPS: u32 = 12;
        if volume == 0 {
            return self.set("volume", "0");
        }
        for i in 1..=STEPS {
            let step = if down { STEPS - i } else { i };
            let level = f64::from(volume) * (f64::from(step) / f64::from(STEPS)).cbrt();
            self.set("volume", &level.to_string())?;
            if down || i < STEPS {
                thread::sleep(Duration::from_millis(4));
            }
        }
        Ok(())
    }

    fn configure_session(&self, cookies: Option<&std::path::Path>) -> Result<()> {
        let mut options = self.resolver_options.clone();
        if let Some(path) = cookies {
            let path = path.to_str().context("Unsupported temporary folder name.")?;
            options.push_str(",cookies=");
            options.push_str(&option_quote(path));
        }
        self.set("ytdl-raw-options", &options)
    }

    fn load(&self, id: &str, position: f64) -> Result<i64> {
        // Audio and video share one load. Visibility belongs to the HWND/UI,
        // so changing the surface never reloads media or resets a live stream.
        self.set("pause", "no")?;
        self.command(&[
            "loadfile",
            &format!("https://www.youtube.com/watch?v={id}"),
            "replace",
            "-1",
            &format!("start={:.3}", position.max(0.)),
        ])?;
        let playlist: serde_json::Value =
            serde_json::from_str(&self.get("playlist").unwrap_or_default())?;
        playlist
            .as_array()
            .and_then(|a| a.first())
            .and_then(|v| v["id"].as_i64())
            .ok_or_else(|| anyhow!("Could not load this track."))
    }
}
impl Drop for Mpv {
    fn drop(&mut self) {
        if !self.ctx.is_null() {
            unsafe { (self.destroy)(self.ctx) };
        }
    }
}
fn option_quote(value: &str) -> String {
    format!("%{}%{value}", value.len())
}

const MPV_EVENT_PLAYBACK_RESTART: i32 = 21;

#[derive(Default)]
struct SeekFade {
    pending: Option<Instant>,
    saw_seek: bool,
}

impl SeekFade {
    fn seek(&mut self, mpv: &Mpv, seconds: f64, mode: &str, volume: u8) {
        if volume != 0 && mpv.get("pause").as_deref() != Some("yes") {
            let first = self.pending.is_none();
            self.pending = Some(Instant::now());
            self.saw_seek = false;
            if first && mpv.fade(volume, true).is_err() {
                self.cancel(mpv, volume);
            }
        }
        if mpv.command(&["seek", &seconds.to_string(), mode]).is_err() {
            // mpv can reach EOF before the command. Restore the volume and
            // leave the end event for the playback loop.
            self.cancel(mpv, volume);
        }
    }

    fn event(&mut self, mpv: &Mpv, event: i32, volume: u8) -> Result<()> {
        let Some(since) = self.pending else { return Ok(()) };
        // A restart from the previous load can still be queued. Require the
        // matching seek first. A rejected/no-op seek may send neither event.
        const MPV_EVENT_SEEK: i32 = 20;
        if event == MPV_EVENT_SEEK {
            self.saw_seek = true;
        }
        if ((event == MPV_EVENT_PLAYBACK_RESTART && self.saw_seek)
            || since.elapsed() >= Duration::from_secs(1))
            && mpv.get("seeking").as_deref() != Some("yes")
        {
            *self = Self::default();
            mpv.fade(volume, false)?;
        }
        Ok(())
    }

    fn cancel(&mut self, mpv: &Mpv, volume: u8) {
        if self.pending.take().is_some() {
            let _ = mpv.set("volume", &volume.to_string());
        }
    }
}

fn playback_loop(
    mpv: Mpv,
    rx: mpsc::Receiver<Command>,
    shared: Arc<Mutex<PlaybackSnapshot>>,
    directory: &std::path::Path,
) {
    let mut state = PlaybackSnapshot {
        volume: 55,
        ..Default::default()
    };
    let (mut expected, mut started) = (None, None);
    let mut access_problem = None;
    let mut loaded = false;
    let mut poll = Instant::now();
    let mut fade = SeekFade::default();
    let mut cookies = None;
    loop {
        for command in rx.try_iter() {
            let result = match command {
                Command::Shutdown => return,
                Command::Load(generation, id, position) => {
                    fade.cancel(&mpv, state.volume);
                    expected = None;
                    started = None;
                    state.generation = generation;
                    state.video_id = id;
                    state.position = position;
                    state.duration = 0.;
                    state.title.clear();
                    state.has_video = false;
                    state.seekable = false;
                    state.is_live = false;
                    state.error = None;
                    state.skippable = false;
                    access_problem = None;
                    state.state = PlaybackState::Loading;
                    loaded = false;
                    crate::session::playback_copy(directory).and_then(|file| {
                        mpv.configure_session(file.as_ref().map(|f| f.path()).as_deref())?;
                        cookies = file;
                        expected = Some(mpv.load(&state.video_id, position)?);
                        Ok(())
                    })
                }
                Command::Stop => {
                    cookies.take();
                    fade.cancel(&mpv, state.volume);
                    expected = None;
                    access_problem = None;
                    state.error = None;
                    state.skippable = false;
                    loaded = false;
                    state.state = PlaybackState::Idle;
                    state.video_id.clear();
                    state.has_video = false;
                    state.seekable = false;
                    state.is_live = false;
                    mpv.command(&["stop"])
                }
                Command::Playback(generation, request)
                    if generation == state.generation
                        && matches!(state.state, PlaybackState::Playing | PlaybackState::Paused) =>
                {
                    mpv.request_playback(request)
                }
                Command::Playback(..) => Ok(()),
                Command::Seek(generation, target) => {
                    if generation == state.generation
                        && state.seekable
                        && !state.is_live
                        && state.duration > 0.
                    {
                        // libmpv accumulates relative seeks even between position polls.
                        let (seconds, mode) = match target {
                            Seek::Absolute(seconds) => {
                                (seconds.min(state.duration), "absolute+exact")
                            }
                            Seek::Relative(seconds) => (seconds, "relative+exact"),
                        };
                        fade.seek(&mpv, seconds, mode, state.volume);
                    }
                    Ok(())
                }
                Command::Volume(volume) => {
                    state.volume = volume;
                    if fade.pending.is_none() {
                        mpv.set("volume", &volume.to_string())
                    } else {
                        Ok(())
                    }
                }
            };
            if let Err(error) = result {
                expected = None;
                started = None;
                let _ = mpv.command(&["stop"]);
                cookies.take();
                fade.cancel(&mpv, state.volume);
                state.state = PlaybackState::Error;
                state.has_video = false;
                state.seekable = false;
                state.error = Some(error.to_string());
                loaded = false;
            }
        }
        // Read event data before the next wait_event: mpv owns these pointers.
        let event = unsafe { &*(mpv.event)(mpv.ctx, 0.05) };
        match event.id {
            1 => return,
            2 if expected.is_some() && started == expected && !event.data.is_null() => {
                let log = unsafe { &*event.data.cast::<LogMessage>() };
                if !log.prefix.is_null() && !log.text.is_null()
                    && unsafe { CStr::from_ptr(log.prefix) } == c"ytdl_hook"
                {
                    let text = unsafe { CStr::from_ptr(log.text) }.to_string_lossy();
                    if let Some(problem) = AccessProblem::from_log(&text, &state.video_id) {
                        access_problem = Some(problem);
                    }
                }
            }
            6 if !event.data.is_null() => {
                started = Some(unsafe { *event.data.cast::<i64>() });
            }
            8 if started.is_some() && started == expected => {
                cookies.take();
                loaded = true;
                state.title = mpv.get("media-title").unwrap_or_default();
                // ytdl_hook exposes its existing extraction result. Read this
                // once per load, rather than launching another network helper.
                state.is_live = resolved_live_status(
                    &state.video_id,
                    mpv.get("metadata/by-key/ytdl_is_live").as_deref(),
                    mpv.get("user-data/mpv/ytdl/json-subprocess-result")
                        .as_deref(),
                );
            }
            7 if !event.data.is_null() => {
                let end = unsafe { &*event.data.cast::<EndFile>() };
                if Some(end.entry) == expected {
                    cookies.take();
                    fade.cancel(&mpv, state.volume);
                    loaded = false;
                    state.has_video = false;
                    state.seekable = false;
                    if end.reason == 0 {
                        state.state = PlaybackState::Ended;
                    } else if end.reason == 4 {
                        state.state = PlaybackState::Error;
                        state.skippable = access_problem == Some(AccessProblem::Unavailable);
                        state.error = Some(access_problem.map(AccessProblem::message).unwrap_or(
                            "YouTube could not play this track. Try again or choose another track."
                        ).into());
                    }
                }
            }
            _ => {}
        }
        if let Err(error) = fade.event(&mpv, event.id, state.volume) {
            let _ = mpv.set("volume", &state.volume.to_string());
            state.error = Some(error.to_string());
        }
        // FILE_LOADED is enough to read metadata, but frames may still be
        // buffering. Only PLAYBACK_RESTART makes the transport ready.
        if loaded
            && (event.id == MPV_EVENT_PLAYBACK_RESTART
                || state.state != PlaybackState::Loading
                    && poll.elapsed() >= Duration::from_millis(200))
        {
            state.position = mpv.number("time-pos");
            state.duration = mpv.number("duration");
            state.has_video = mpv.number("vid") > 0.;
            state.seekable = !state.is_live && mpv.get("seekable").as_deref() == Some("yes");
            state.state = if mpv.get("pause").as_deref() == Some("yes") {
                PlaybackState::Paused
            } else {
                PlaybackState::Playing
            };
            poll = Instant::now();
        }
        *shared.lock().unwrap_or_else(|e| e.into_inner()) = state.clone();
    }
}

fn resolved_live_status(id: &str, metadata: Option<&str>, extracted: Option<&str>) -> bool {
    let value = extracted
        .and_then(|text| serde_json::from_str::<serde_json::Value>(text).ok())
        .filter(|result| result["status"].as_i64() == Some(0))
        .and_then(|result| {
            result["stdout"]
                .as_str()
                .and_then(|text| serde_json::from_str::<serde_json::Value>(text).ok())
        });
    if let Some(value) = value {
        // Never use a cached resolver result from the previously played title.
        if value["id"].as_str() == Some(id) {
            return value["is_live"].as_bool() == Some(true)
                || value["live_status"].as_str() == Some("is_live");
        }
    }
    metadata == Some("true")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_wav(path: &std::path::Path, levels: &[(i16, usize)]) {
        let bytes = levels.iter().map(|(_, samples)| samples * 2).sum::<usize>() as u32;
        let mut data = b"RIFF".to_vec();
        data.extend((bytes + 36).to_le_bytes());
        data.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
        data.extend(48_000u32.to_le_bytes());
        data.extend(96_000u32.to_le_bytes());
        data.extend(b"\x02\0\x10\0data");
        data.extend(bytes.to_le_bytes());
        for &(value, samples) in levels {
            data.extend(value.to_le_bytes().repeat(samples));
        }
        std::fs::write(path, data).unwrap();
    }

    #[cfg(feature = "youtube-live-tests")]
    fn wait(
        player: &NativePlayer,
        predicate: impl Fn(&PlaybackSnapshot) -> bool,
    ) -> PlaybackSnapshot {
        let deadline = Instant::now() + Duration::from_secs(50);
        loop {
            let state = player.snapshot();
            assert_ne!(state.state, PlaybackState::Error, "{:?}", state.error);
            if predicate(&state) {
                return state;
            }
            assert!(Instant::now() < deadline, "Playback timeout: {state:?}");
            thread::sleep(Duration::from_millis(100));
        }
    }
    #[test]
    fn option_paths_are_length_quoted_in_bytes() {
        assert_eq!(option_quote("C:/Müsik,a"), "%11%C:/Müsik,a");
    }
    #[test]
    fn service_errors_must_match_the_active_track() {
        let id = "zXGb3k-A1Vo";
        let verification = "WARNING: No title found\nERROR: [youtube] zXGb3k-A1Vo: Sign in to confirm you’re not a bot.";
        assert_eq!(AccessProblem::from_log(verification, id), Some(AccessProblem::Verification));
        assert_eq!(AccessProblem::from_log(verification, "tRsQsTMvPNg"), None);
        assert_eq!(AccessProblem::from_log("ERROR: [youtube] zXGb3k-A1Vo: HTTP Error 429: Too Many Requests", id), Some(AccessProblem::RateLimit));
        assert_eq!(AccessProblem::from_log("ERROR: [youtube] zXGb3k-A1Vo: Sign in to confirm your age", id), None);
    }
    #[test]
    fn only_errors_naming_the_video_itself_allow_skipping() {
        let id = "zXGb3k-A1Vo";
        for detail in [
            "Video unavailable. This video is not available",
            "Private video. Sign in if you've been granted access to this video",
            "This video has been removed by the uploader",
            "The uploader has not made this video available in your country",
            "This video is no longer available because the YouTube account associated with this video has been terminated.",
        ] {
            let log = format!("ERROR: [youtube] {id}: {detail}");
            assert_eq!(AccessProblem::from_log(&log, id), Some(AccessProblem::Unavailable), "{detail}");
            assert_eq!(AccessProblem::from_log(&log, "tRsQsTMvPNg"), None);
        }
        // Problems that can affect every track keep the queue where it is.
        for detail in [
            "Requested format is not available",
            "Unable to download webpage: timed out",
            "Sign in to confirm you’re not a bot.",
            "HTTP Error 429: Too Many Requests",
        ] {
            let log = format!("ERROR: [youtube] {id}: {detail}");
            assert_ne!(AccessProblem::from_log(&log, id), Some(AccessProblem::Unavailable), "{detail}");
        }
    }
    #[test]
    fn live_status_uses_current_resolver_result_and_distinguishes_recordings() {
        fn result(value: serde_json::Value) -> String {
            serde_json::json!({"status": 0, "stdout": value.to_string()}).to_string()
        }
        assert!(resolved_live_status("live1234567", Some("true"), None));
        assert!(resolved_live_status(
            "live1234567",
            None,
            Some(&result(
                serde_json::json!({"id":"live1234567","is_live":true})
            ))
        ));
        assert!(resolved_live_status(
            "live1234567",
            None,
            Some(&result(
                serde_json::json!({"id":"live1234567","live_status":"is_live"})
            ))
        ));
        assert!(!resolved_live_status(
            "archive1234",
            Some("true"),
            Some(&result(
                serde_json::json!({"id":"archive1234","is_live":false,"live_status":"was_live"})
            ))
        ));
        assert!(!resolved_live_status(
            "archive1234",
            None,
            Some(&result(
                serde_json::json!({"id":"live1234567","is_live":true})
            ))
        ));
        assert!(!resolved_live_status(
            "archive1234",
            None,
            Some("invalid JSON")
        ));
        assert!(!resolved_live_status(
            "archive1234",
            None,
            Some(r#"{"status":1,"stdout":"{\"id\":\"archive1234\",\"is_live\":true}"}"#)
        ));
    }
    #[test]
    #[ignore = "Requires bundled libmpv, yt-dlp and Deno"]
    fn bundled_engine_initializes_without_webview() {
        let mpv = Mpv::new(0).unwrap();
        assert!(mpv.get("mpv-version").is_some());
        let path = std::path::Path::new("C:/test folder,2/cookies.txt");
        mpv.configure_session(Some(path)).unwrap();
        let opts = mpv.get("ytdl-raw-options").unwrap();
        assert!(opts.contains("cookies.txt") && opts.contains("ignore-config"));
        mpv.configure_session(None).unwrap();
        let opts = mpv.get("ytdl-raw-options").unwrap();
        assert!(!opts.contains("cookies.txt") && opts.contains("js-runtimes"));
    }
    #[test]
    #[ignore = "Requires libmpv. No network or audio output."]
    fn seek_fade_ignores_stale_restarts_and_respects_new_volume() {
        let mpv = Mpv::new(0).unwrap();
        mpv.set("volume", "0").unwrap();
        let mut fade = SeekFade {
            pending: Some(Instant::now()),
            saw_seek: false,
        };
        fade.event(&mpv, 21, 60).unwrap();
        assert_eq!(mpv.number("volume"), 0.);
        fade.event(&mpv, 20, 60).unwrap();
        fade.event(&mpv, 21, 0).unwrap();
        assert_eq!(mpv.number("volume"), 0.);
        assert!(fade.pending.is_none());
        fade.pending = Some(Instant::now());
        fade.cancel(&mpv, 23);
        assert_eq!(mpv.number("volume"), 23.);
        assert!(fade.pending.is_none());
        fade.pending = Some(Instant::now() - Duration::from_secs(2));
        fade.event(&mpv, 0, 42).unwrap();
        assert_eq!(mpv.number("volume"), 42.);
        assert!(fade.pending.is_none());
    }

    #[test]
    #[ignore = "Requires libmpv. Plays a short local WAV into the silent audio output."]
    fn rejected_seek_preserves_eof_and_restores_volume() {
        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("short.wav");
        write_wav(&wav, &[(0, 9_600)]);
        let mpv = Mpv::new(0).unwrap();
        mpv.set("ao", "null").unwrap();
        mpv.command(&["loadfile", wav.to_str().unwrap()]).unwrap();

        let deadline = Instant::now() + Duration::from_secs(3);
        let mut file_loaded = false;
        loop {
            assert!(Instant::now() < deadline, "Local playback did not start");
            let event = unsafe { (*(mpv.event)(mpv.ctx, 0.05)).id };
            if event == 8 {
                file_loaded = true;
            } else if event == MPV_EVENT_PLAYBACK_RESTART {
                assert!(file_loaded);
                break;
            }
        }
        while mpv.get("idle-active").as_deref() != Some("yes") {
            assert!(Instant::now() < deadline, "Local playback did not end");
            thread::sleep(Duration::from_millis(5));
        }
        assert!(mpv.command(&["seek", "15", "relative+exact"]).is_err());
        let mut fade = SeekFade::default();
        fade.seek(&mpv, 15., "relative+exact", 55);
        assert!(fade.pending.is_none());
        assert_eq!(mpv.number("volume"), 55.);

        loop {
            assert!(Instant::now() < deadline, "EOF event was lost");
            let event = unsafe { &*(mpv.event)(mpv.ctx, 0.05) };
            if event.id == 7 {
                assert!(!event.data.is_null());
                let end = unsafe { &*event.data.cast::<EndFile>() };
                assert_eq!(end.reason, 0);
                break;
            }
        }
    }

    #[test]
    #[ignore = "Requires libmpv. Writes only synthetic audio to a temporary PCM file."]
    fn seek_does_not_splice_opposite_levels() {
        let dir = tempfile::tempdir().unwrap();
        let pcm = dir.path().join("seek.pcm");
        let wav = dir.path().join("levels.wav");
        // Two constant levels with opposite signs: the only edge in the
        // recording must be the seek across the middle of the file.
        write_wav(&wav, &[(16_000, 552_000), (-16_000, 552_000)]);
        let mpv = Mpv::new(0).unwrap();
        for (key, value) in [
            ("ao", "pcm"),
            ("ao-pcm-file", pcm.to_str().unwrap()),
            ("ao-pcm-waveheader", "no"),
            ("audio-format", "s16"),
            ("audio-channels", "mono"),
            ("af", "lavfi=[asetnsamples=n=96,arealtime]"),
            ("volume", "100"),
        ] {
            mpv.set(key, value).unwrap();
        }
        mpv.command(&["loadfile", wav.to_str().unwrap()]).unwrap();
        let start = Instant::now();
        while mpv.number("time-pos") < 0.35 {
            assert!(start.elapsed() < Duration::from_secs(4), "Playback timeout");
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(mpv.get("current-ao").as_deref(), Some("pcm"));
        let mut fade = SeekFade::default();
        fade.seek(&mpv, 15., "relative+exact", 100);
        assert!(fade.pending.is_some());
        let start = Instant::now();
        while mpv.get("idle-active").as_deref() != Some("yes") {
            assert!(start.elapsed() < Duration::from_secs(12));
            let event = unsafe { (*(mpv.event)(mpv.ctx, 0.02)).id };
            fade.event(&mpv, event, 100).unwrap();
        }
        assert!(fade.pending.is_none());
        drop(mpv);
        let samples: Vec<_> = std::fs::read(pcm).unwrap().chunks_exact(2)
            .map(|pair| i16::from_le_bytes([pair[0], pair[1]]) as i32).collect();
        // Ignore zero padding added by the PCM driver after EOF.
        let end = samples.iter().rposition(|&v| v < -15000).unwrap();
        assert!(samples[..end].iter().any(|&v| v > 15000));
        let edge = samples[..=end].windows(2).map(|p| (p[1] - p[0]).abs()).max().unwrap();
        println!("Maximum PCM step: {edge}");
        assert!(edge < 5000, "Abrupt audio transition: {edge}");
    }
    #[test]
    #[cfg(feature = "youtube-live-tests")]
    #[ignore = "Real, muted public YouTube playback; requires bundled runtime"]
    fn another_play_request_does_not_pause_a_connecting_track() {
        let dir = tempfile::tempdir().unwrap();
        let player = NativePlayer::new(0, dir.path().to_owned()).unwrap();
        player.set_volume(0).unwrap();
        let generation = player.load("zXGb3k-A1Vo", 0.).unwrap();
        wait(&player, |s| s.generation == generation && s.state == PlaybackState::Loading);
        for request in [PlaybackRequest::Toggle, PlaybackRequest::Play] {
            player.request_playback(generation, request).unwrap();
        }
        wait(&player, |s| {
            assert_ne!(s.state, PlaybackState::Paused, "A second Play paused the load");
            s.generation == generation && s.state == PlaybackState::Playing && s.position >= 1.
        });
    }

    #[test]
    #[cfg(feature = "youtube-live-tests")]
    #[ignore = "Real, muted public YouTube playback; requires bundled runtime"]
    fn native_playback_pause_seek_reload_and_shutdown() {
        let dir = tempfile::tempdir().unwrap();
        let player = NativePlayer::new(0, dir.path().to_owned()).unwrap();
        player.set_volume(0).unwrap();
        let first = player.load("zXGb3k-A1Vo", 0.).unwrap();
        let playing = wait(&player, |s| {
            s.generation == first
                && s.state == PlaybackState::Playing
                && s.position >= 1.
                && s.has_video
                && s.seekable
        });
        assert!(!playing.is_live);
        player.request_playback(first, PlaybackRequest::Pause).unwrap();
        player.request_playback(first, PlaybackRequest::Pause).unwrap();
        wait(&player, |s| s.state == PlaybackState::Paused);
        player.seek(60.).unwrap();
        wait(&player, |s| {
            s.state == PlaybackState::Paused && (s.position - 60.).abs() < 1.
        });
        player.seek_by(first, -15.).unwrap();
        wait(&player, |s| {
            s.state == PlaybackState::Paused && (s.position - 45.).abs() < 1.
        });
        player.seek_by(first, 15.).unwrap();
        player.seek_by(first, 15.).unwrap();
        wait(&player, |s| {
            s.state == PlaybackState::Paused && (s.position - 75.).abs() < 1.
        });
        player.request_playback(first, PlaybackRequest::Play).unwrap();
        player.request_playback(first, PlaybackRequest::Play).unwrap();
        wait(&player, |s| {
            s.state == PlaybackState::Playing && s.position > 76.
        });
        let second = player.load("zXGb3k-A1Vo", 30.).unwrap();
        assert!(second > first);
        wait(&player, |s| {
            s.generation == second && s.state == PlaybackState::Playing && s.position >= 30.
        });
        player.request_playback(first, PlaybackRequest::Pause).unwrap();
        player.seek_by(first, 15.).unwrap();
        player.seek_by(second, 15.).unwrap();
        let reloaded = wait(&player, |s| {
            s.state == PlaybackState::Playing && (45. ..50.).contains(&s.position)
        });
        player.seek(reloaded.duration - 1.).unwrap();
        wait(&player, |s| s.generation == second && s.state == PlaybackState::Ended);
        player.stop().unwrap();
        wait(&player, |s| {
            s.state == PlaybackState::Idle && s.video_id.is_empty()
        });
        drop(player); // Must join the mpv worker before its video parent disappears.
    }

    #[test]
    #[cfg(feature = "youtube-live-tests")]
    #[ignore = "Real, muted public YouTube livestream; requires bundled runtime"]
    fn native_live_stream_loads_video_and_rejects_seeking() {
        let dir = tempfile::tempdir().unwrap();
        let player = NativePlayer::new(0, dir.path().to_owned()).unwrap();
        player.set_volume(0).unwrap();
        let generation = player.load("tRsQsTMvPNg", 0.).unwrap();
        let live = wait(&player, |s| {
            s.generation == generation && s.state == PlaybackState::Playing && s.has_video
        });
        assert!(
            live.is_live,
            "Expected the public Claude FM stream: {live:?}"
        );
        assert!(!live.seekable);
        player.request_playback(generation, PlaybackRequest::Pause).unwrap();
        let paused = wait(&player, |s| s.state == PlaybackState::Paused);
        player.seek(0.).unwrap();
        player.seek_by(generation, 15.).unwrap();
        thread::sleep(Duration::from_millis(400));
        let after = player.snapshot();
        assert_eq!(after.state, PlaybackState::Paused);
        assert_eq!(after.generation, generation);
        assert!((after.position - paused.position).abs() < 1.);
        assert!(after.has_video && after.is_live && !after.seekable);
        player.stop().unwrap();
        wait(&player, |s| s.state == PlaybackState::Idle);
    }
}
