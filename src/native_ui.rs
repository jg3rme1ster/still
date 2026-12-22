//! Native desktop presentation. Playback and indexing outlive every view.
use crate::desktop::{Desktop, DesktopEvent, Playback, SEEK_BUTTON_SIZE, SEEK_SIDE_FRACTION};
use crate::domain::{self, Selection};
use crate::input::Link;
use crate::native_input::{Input, InputChanged, InputColors, InputSubmitted};
use crate::native_worker::{Work, WorkResult, worker};
use crate::player::{NativePlayer, PlaybackRequest, PlaybackSnapshot, PlaybackState};
use crate::updates::{Status as UpdateStatus, Updates};
use crate::{
    app::AppState,
    model::{
        Channel, ChannelVideoSort, Library, LibraryMark, LibraryNavigation, LibraryView, Mutation,
        RepeatMode, Settings, Video, count_label,
    },
};
use anyhow::Result;
use gpui::{prelude::*, *};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{
    cell::{Cell, OnceCell, RefCell},
    collections::{HashMap, HashSet},
    rc::Rc,
    sync::mpsc,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Page {
    Player,
    Library,
    Playlists,
    Settings,
}
#[derive(PartialEq, Eq)]
struct LibraryFilter {
    view: LibraryView,
    search: String,
    sort: ChannelVideoSort,
    show_hidden: bool,
}

enum LibraryItem {
    Channel(Channel),
    Video(Video),
}

impl LibraryItem {
    fn id(&self) -> &str {
        match self {
            Self::Channel(channel) => &channel.id,
            Self::Video(video) => &video.id,
        }
    }
}

struct LibraryResults {
    filter: LibraryFilter,
    rows: Rc<[LibraryItem]>,
    stale: bool,
}

#[derive(Clone)]
enum Dialog {
    Playlist(Option<String>, Option<String>),
    /// One form for everything that enters the library by link: a video or a
    /// channel, told apart by `input::link`.
    Add,
    Video(String),
    Channels,
    ChannelActions(String),
    Confirm {
        title: String,
        message: String,
        action: Mutation,
    },
}
#[derive(Clone, Debug)]
enum Action {
    Page(Page),
    Tab(LibraryView),
    CycleChannelSort,
    Mode,
    Hide,
    Toggle,
    Next,
    Previous,
    VideoToggle,
    SeekBy(i8),
    Shuffle,
    Repeat,
    Mute,
    Favorite,
    FavoriteVideo(String),
    FavoriteChannel(String),
    Play(String),
    Radio(String),
    Queue(String),
    Favorites,
    PlayFavorites,
    Channel(String),
    Playlist(String),
    PlayPlaylist(String),
    NewPlaylist,
    EditPlaylist(String),
    DeletePlaylist(String),
    FillPlaylist,
    AddTrack(String),
    Item(String, String, String),
    EditVideo(String),
    RemoveVideo(String),
    RestoreVideo(String),
    Add,
    ManageChannels,
    ManageChannel(String),
    ToggleChannel(String),
    RemoveChannel(String),
    Index(Option<String>),
    IndexFull(Option<String>),
    CancelIndex,
    Hidden,
    PrevPage,
    NextPage,
    DialogPrevPage,
    DialogNextPage,
    CloseDialog,
    DismissNotice,
    SaveDialog,
    Confirm,
    AddToPlaylist(String),
    SaveVideo(String),
    PlayLink,
    Import,
    Export(Option<String>),
    ExportLicenses,
    Setting(&'static str),
    SaveKey,
    ClearKey,
    ImportSession,
    ForgetSession,
    OpenYoutube(String),
    OpenYoutubeChannel(String),
    Update,
    Quit,
}

/// Derived playlist data. Rebuilding it scans every video, and the page is
/// redrawn for each animation frame, so it is kept until the library changes.
#[derive(Default)]
struct PlaylistCache {
    favorites: OnceCell<Rc<[Video]>>,
    counts: OnceCell<HashMap<String, usize>>,
    // Tracks of the opened playlist, including removed ones, keyed by its id.
    detail: RefCell<Option<(String, Rc<[Video]>)>>,
}

struct RadioApp {
    state: AppState,
    library: Library,
    settings: Settings,
    effective_compact: bool,
    player: NativePlayer,
    playback: PlaybackSnapshot,
    desktop: Rc<RefCell<Desktop>>,
    desktop_events: mpsc::Receiver<DesktopEvent>,
    work: mpsc::Sender<Work>,
    results: mpsc::Receiver<WorkResult>,
    revision: u64,
    refresh_pending: bool,
    quitting: bool,
    quit_error: Option<String>,
    updates: Updates,
    install_on_quit: bool,
    page: Page,
    navigation: LibraryNavigation,
    navigation_dirty: bool,
    last_navigation_save: Instant,
    playlist: Option<String>,
    favorites: bool,
    show_hidden: bool,
    library_scroll: ListState,
    library_results: Option<LibraryResults>,
    page_index: usize,
    dialog_page_index: usize,
    add_to_playlist: Option<String>,
    current: Option<Video>,
    // Play order. With shuffle this is a shuffled copy of queue_source.
    queue: Vec<String>,
    // The selection in its original order, restored when shuffle is turned off.
    queue_source: Vec<String>,
    queue_radio: bool,
    upcoming: OnceCell<Rc<[Video]>>,
    playlist_cache: PlaylistCache,
    history: Vec<String>,
    failures: HashSet<String>,
    load_generation: u64,
    dialog: Option<Dialog>,
    // Menus below the open dialog; closing a follow-up returns to them.
    dialog_stack: Vec<Dialog>,
    // Set whenever the dialog changes, so focus and scroll follow once.
    dialog_changed: bool,
    dialog_focus: FocusHandle,
    root_focus: FocusHandle,
    focus_before_dialog: Option<FocusHandle>,
    /// Set while Enter in a form field is being handled.
    submitting: bool,
    /// The control that gets focus back once that Enter is released.
    focus_after_key_up: Option<FocusHandle>,
    // False while a dialog covers the page: controls below it are then left
    // out of the Tab order. Lazily built list rows read the same flag.
    tab_stops: Cell<bool>,
    playlists_scroll: ScrollHandle,
    dialog_scroll: ScrollHandle,
    name_input: Entity<Input>,
    search_input: Entity<Input>,
    key_input: Entity<Input>,
    session_saved: bool,
    session_busy: bool,
    _subscriptions: Vec<Subscription>,
    notice: Option<(String, Instant, bool)>,
    marquee_overflow: Rc<Cell<bool>>,
    vinyl_motion: Rc<RefCell<VinylMotion>>,
    last_position_save: Instant,
    last_ui_second: u64,
    title_started: Instant,
    seek_bounds: Bounds<Pixels>,
    volume_bounds: Bounds<Pixels>,
    dragging_seek: bool,
    // Position under the pointer while the seek slider is dragged. The player
    // only seeks on release, so a drag does not restart the stream per pixel.
    seek_preview: Option<f64>,
    // Target of the last seek until mpv reports a position near it; without
    // it the thumb would jump back to the old position for a moment.
    seek_pending: Option<(f64, Instant)>,
    stage_hovered: bool,
    dragging_volume: bool,
    last_progress: (bool, usize, usize),
    palette: Palette,
    // Palette the text fields were last given; they are separate views.
    input_palette: Option<Palette>,
}

/// Bottom edge of a two-line notice, which sits in the app header. The native
/// video surface would cover the notice, so its clip never starts above this
/// line while a notice is shown.
const NOTICE_BOTTOM: f32 = 60.;
/// The notice ends before the header's window buttons, so they stay usable.
const NOTICE_RIGHT: f32 = 112.;

/// A retained angle prevents a paused or temporarily hidden record from
/// jumping back to its initial position. Only visible canvas frames advance it.
#[derive(Default)]
struct VinylMotion {
    angle: f32,
    started: Option<Instant>,
    frame_pending: bool,
}
impl VinylMotion {
    fn angle(&self) -> f32 {
        (self.angle
            + self.started.map_or(0., |start| {
                start.elapsed().as_secs_f32() * std::f32::consts::TAU / 25.
            }))
            % std::f32::consts::TAU
    }

    fn set_running(&mut self, running: bool) {
        match (running, self.started.is_some()) {
            (true, false) => self.started = Some(Instant::now()),
            (false, true) => {
                self.angle = self.angle();
                self.started = None;
            }
            _ => {}
        }
    }
}

/// Only the cached record image rotates. The circular backing is symmetric.
fn paint_vinyl(bounds: Bounds<Pixels>, angle: f32, window: &mut Window, cx: &App) {
    let center = bounds.center();
    let width = f32::from(bounds.size.width);
    let lane = (width * SEEK_SIDE_FRACTION).max(SEEK_BUTTON_SIZE);
    let diameter = px((width - lane - SEEK_BUTTON_SIZE - 16.).clamp(0., 160.));
    if diameter > px(0.) {
        let radius = diameter / 2.;
        let record = Bounds::new(center - point(radius, radius), size(diameter, diameter));
        window.paint_quad(fill(record, rgb(0x272432)).corner_radii(radius));
        let rotation = TransformationMatrix::unit()
            .translate(center.scale(window.scale_factor()))
            .rotate(radians(angle))
            .translate(
                point(px(-f32::from(center.x)), px(-f32::from(center.y)))
                    .scale(window.scale_factor()),
            );
        let _ = window.paint_svg(
            record,
            "vinyl.svg".into(),
            rotation,
            rgb(0xd0baef).into(),
            cx,
        );
    }
    // The corner equalizer shares the retained vinyl clock, including pause,
    // reduced-motion and hidden-view behavior; there is no second timer.
    for bar in 0..5 {
        let height = 5. + (angle * 25. + bar as f32 * 1.15).sin().abs() * 12.;
        window.paint_quad(
            fill(
                Bounds::new(
                    point(
                        bounds.right() - px(40. - bar as f32 * 5.),
                        bounds.bottom() - px(25. + height / 2.),
                    ),
                    size(px(2.), px(height)),
                ),
                rgb(0xb7a3ff),
            )
            .corner_radii(px(1.)),
        );
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Palette {
    bg: u32,
    panel: u32,
    raised: u32,
    line: u32,
    text: u32,
    muted: u32,
    accent: u32,
    // Hover and keyboard-focus shades of a surface filled with the accent.
    accent_hover: u32,
    soft: u32,
    // Destructive actions and error text.
    danger: u32,
    // Error notice surface and its text.
    error_bg: u32,
    error_text: u32,
}
impl Palette {
    fn dark() -> Self {
        Self {
            bg: 0x101019,
            panel: 0x171620,
            raised: 0x22202f,
            line: 0x302c40,
            text: 0xf0edfa,
            muted: 0x9a93ac,
            accent: 0xb7a3ff,
            accent_hover: 0xc7b7ff,
            soft: 0x302544,
            danger: 0xef8497,
            error_bg: 0x593042,
            error_text: 0xffdddd,
        }
    }
    fn light() -> Self {
        Self {
            bg: 0xf5f3f9,
            panel: 0xffffff,
            raised: 0xece8f2,
            line: 0xded7e8,
            text: 0x282334,
            muted: 0x787081,
            accent: 0x7650bd,
            accent_hover: 0x8763cc,
            soft: 0xe9ddfa,
            danger: 0xb42346,
            error_bg: 0xfbdde3,
            error_text: 0x8a1f38,
        }
    }
    fn input(&self) -> InputColors {
        InputColors {
            background: self.raised,
            border: self.line,
            text: self.text,
            placeholder: self.muted,
            accent: self.accent,
        }
    }
}

fn time(seconds: f64) -> String {
    let n = seconds.max(0.).floor() as u64;
    if n >= 3600 {
        format!("{}:{:02}:{:02}", n / 3600, n / 60 % 60, n % 60)
    } else {
        format!("{}:{:02}", n / 60, n % 60)
    }
}
/// Length of a track for list rows. A broadcast that ran for days is no
/// track length anyone reads as hours, minutes and seconds: a stream that
/// ended after years would show up as "33778:11:52".
fn length_label(seconds: u64) -> String {
    const DAY: u64 = 24 * 3600;
    if seconds >= DAY {
        format!("{} d {} h", seconds / DAY, seconds % DAY / 3600)
    } else {
        time(seconds as f64)
    }
}
fn channel_name(library: &Library, video: &Video) -> String {
    video
        .channel_id
        .as_ref()
        .and_then(|id| library.channels.iter().find(|c| &c.id == id))
        .map(|c| c.name.clone())
        .unwrap_or_default()
}

/// When a channel was last indexed, for the channel management views.
fn channel_status(channel: &Channel) -> String {
    if !channel.enabled {
        return "Not in full refresh".into();
    }
    if channel.last_error.is_some() {
        return "Last update failed".into();
    }
    let Some(indexed) = channel.last_indexed else {
        return "Never updated".into();
    };
    let seconds = (crate::input::now() - indexed).max(0);
    match seconds {
        0..60 => "Updated just now".into(),
        60..3600 => format!("Updated {} min ago", seconds / 60),
        3600..86_400 => format!("Updated {} h ago", seconds / 3600),
        _ => format!("Updated {} d ago", seconds / 86_400),
    }
}

/// A new play order for every shuffle; the clock is random enough for that.
fn shuffle_seed() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(1, |elapsed| elapsed.as_nanos() as u64)
}

impl RadioApp {
    fn notice(&mut self, text: impl Into<String>, error: bool) {
        self.notice = Some((text.into(), Instant::now(), error));
    }
    fn indexing(&self) -> bool {
        self.last_progress.0
    }
    /// The player gets silence while muted; the stored volume is kept.
    fn apply_volume(&self) {
        let _ = self.player.set_volume(if self.settings.muted {
            0
        } else {
            self.settings.volume
        });
    }
    /// Changing the volume by hand always ends muting.
    fn set_volume_level(&mut self, volume: u8) {
        self.settings.volume = volume.min(100);
        self.settings.muted = false;
        self.apply_volume();
    }
    /// Open a dialog on top of the current one. Menus that lead to a
    /// follow-up (channel list, channel, confirmation) stay underneath, so
    /// closing the follow-up returns to them instead of to the page.
    fn push_dialog(&mut self, dialog: Dialog) {
        if let Some(parent) = self.dialog.take() {
            if matches!(
                parent,
                Dialog::Channels | Dialog::ChannelActions(_) | Dialog::Video(_)
            ) {
                self.dialog_stack.push(parent);
            }
        }
        self.dialog = Some(dialog);
        self.dialog_changed = true;
    }
    /// Close the open dialog and return to the menu it was opened from.
    fn close_dialog(&mut self) {
        self.dialog = self.dialog_stack.pop();
        self.dialog_changed = true;
    }
    fn dismiss_dialogs(&mut self) {
        self.dialog_stack.clear();
        self.dialog = None;
        self.dialog_changed = true;
    }
    /// Move keyboard focus with the dialog: into a new dialog, and back to
    /// the control that opened it once the last dialog closes.
    fn sync_dialog_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.dialog_changed) {
            return;
        }
        self.dialog_scroll.set_offset(point(px(0.), px(0.)));
        match &self.dialog {
            Some(Dialog::Playlist(..) | Dialog::Add) => {
                window.focus(&self.name_input.focus_handle(cx));
            }
            Some(_) => window.focus(&self.dialog_focus),
            None => {
                let target = self
                    .focus_before_dialog
                    .take()
                    .unwrap_or_else(|| self.root_focus.clone());
                if self.submitting {
                    // Enter is still held down. GPUI clicks the focused
                    // control when the key is released, which would press
                    // the opener again: it gets focus after that release.
                    self.focus_after_key_up = Some(target);
                    window.focus(&self.root_focus);
                } else {
                    window.focus(&target);
                }
            }
        }
    }
    fn send(&mut self, work: Work) {
        if self.quitting {
            return;
        }
        if self.work.send(work).is_err() {
            self.notice("The library is unavailable.", true);
        }
    }
    fn save_settings(&mut self) {
        self.send(Work::Settings(self.settings.clone()));
    }
    fn mutate(&mut self, action: Mutation) {
        self.send(Work::Mutate(action));
    }
    fn selection(&self, cx: &App) -> Selection {
        let browsing = self.page == Page::Library;
        let singles = browsing && self.navigation.current == LibraryView::Singles;
        Selection {
            channel_id: self
                .navigation
                .current
                .channel()
                .filter(|_| browsing)
                .map(str::to_owned),
            channel_sort: self.settings.channel_video_sort,
            search: if browsing {
                self.search_input.read(cx).value().to_owned()
            } else {
                String::new()
            },
            show_hidden: browsing && self.show_hidden,
            exclude_live: !browsing || self.navigation.current.channel().is_none() && !singles,
            saved_links_only: singles,
            ..Default::default()
        }
    }
    fn selected(&self, cx: &App) -> Vec<Video> {
        domain::select_videos(&self.library, &self.selection(cx))
            .into_iter()
            .filter(|video| {
                domain::can_play(video) || self.show_hidden && (video.removed || video.blocked)
            })
            .collect()
    }
    fn radios(&self, cx: &App) -> Vec<Video> {
        domain::select_videos(
            &self.library,
            &Selection {
                live_only: true,
                search: self.search_input.read(cx).value().to_owned(),
                show_hidden: self.show_hidden,
                ..Default::default()
            },
        )
    }
    fn playlist_videos(&self, id: &str) -> Vec<Video> {
        domain::select_videos(
            &self.library,
            &Selection {
                playlist_id: Some(id.into()),
                ..Default::default()
            },
        )
    }
    fn queue_videos(&self) -> Vec<Video> {
        domain::resolve_queue(
            &self.library,
            &self.queue,
            &self.failures,
            self.current.as_ref(),
        )
        .into_iter()
        .filter(|v| !self.queue_radio || v.live_status == "live")
        .collect()
    }
    fn save_position(&mut self) {
        if self.quitting {
            return;
        }
        let Some(video) = &self.current else {
            return;
        };
        if self.playback.video_id != video.id || self.playback.generation != self.load_generation {
            return;
        }
        let position = if video.live_status != "none"
            || self.playback.is_live
            || self.playback.duration > 0. && self.playback.position >= self.playback.duration - 8.
        {
            0.
        } else {
            self.playback.position
        };
        let id = video.id.clone();
        self.send(Work::Position(id.clone(), position));
        // Saving a position no longer reloads the library, so the copies held
        // here are updated directly. Playing the track again resumes there.
        if let Some(entry) = self.library.videos.iter_mut().find(|v| v.id == id) {
            entry.position = position;
        }
        if let Some(current) = &mut self.current {
            current.position = position;
        }
    }
    fn begin_quit(&mut self, cx: &App) {
        if self.quitting {
            return;
        }
        self.flush_navigation(cx);
        let latest = self.player.snapshot();
        let snapshot = if latest.video_id == self.playback.video_id
            && latest.generation == self.load_generation
        {
            &latest
        } else {
            &self.playback
        };
        let position = self.current.as_ref().and_then(|video| {
            (snapshot.video_id == video.id && snapshot.generation == self.load_generation).then(
                || {
                    let seconds = if video.live_status != "none"
                        || snapshot.is_live
                        || snapshot.duration > 0. && snapshot.position >= snapshot.duration - 8.
                    {
                        0.
                    } else {
                        snapshot.position
                    };
                    (video.id.clone(), seconds)
                },
            )
        });
        self.quitting = true;
        self.quit_error = None;
        self.dismiss_dialogs();
        self.dragging_seek = false;
        self.seek_preview = None;
        self.seek_pending = None;
        self.dragging_volume = false;
        self.state.cancel_index();
        let _ = self.player.stop();
        if self.work.send(Work::FlushQuit(position)).is_err() {
            self.quitting = false;
            self.install_on_quit = false;
            self.notice(
                "Some changes could not be saved.",
                true,
            );
        }
    }
    fn play(&mut self, video: Video, remember: bool) {
        self.upcoming.take();
        if !domain::can_play(&video) || self.failures.contains(&video.id) {
            return;
        }
        if self.loading_current() && self.current.as_ref().is_some_and(|v| v.id == video.id) {
            return;
        }
        self.save_position();
        if remember {
            if let Some(old) = &self.current {
                if old.id != video.id {
                    self.history.push(old.id.clone());
                }
            }
        }
        let position = if video.live_status == "none" {
            video.position
        } else {
            0.
        };
        match self.player.load(&video.id, position) {
            Ok(generation) => {
                if self.notice.as_ref().is_some_and(|(text, _, error)| {
                    *error && self.playback.error.as_ref() == Some(text)
                }) {
                    self.notice = None;
                }
                self.current = Some(video);
                self.load_generation = generation;
                self.title_started = Instant::now();
                self.dragging_seek = false;
                self.seek_preview = None;
                self.seek_pending = None;
            }
            Err(error) => self.notice(error.to_string(), true),
        }
    }
    fn start_queue(&mut self, list: Vec<Video>, id: Option<&str>, radio: bool) {
        self.upcoming.take();
        // Explicit selections are retries. Automatic advancing keeps failures
        // excluded, so an unavailable station cannot cause an endless loop.
        for video in &list {
            self.failures.remove(&video.id);
        }
        let list: Vec<_> = list
            .into_iter()
            .filter(|v| {
                domain::can_play(v)
                    && !self.failures.contains(&v.id)
                    && (!radio || v.live_status == "live")
            })
            .collect();
        let chosen = id
            .and_then(|id| list.iter().find(|v| v.id == id))
            .or_else(|| if id.is_none() { list.first() } else { None })
            .cloned();
        if let Some(video) = chosen {
            self.queue_source = list.iter().map(|v| v.id.clone()).collect();
            self.queue = if self.settings.shuffle {
                domain::shuffled_queue(&self.queue_source, Some(&video.id), shuffle_seed())
            } else {
                self.queue_source.clone()
            };
            self.queue_radio = radio;
            self.history.clear();
            self.play(video, false);
        } else {
            self.notice("No playable tracks", false);
        }
    }
    /// Radio stations have no end to repeat, so a station list always wraps.
    fn repeat(&self) -> RepeatMode {
        if self.queue_radio {
            RepeatMode::All
        } else {
            self.settings.repeat
        }
    }
    /// Advance in the queue. `automatic` is true when the track ended or
    /// failed by itself and false when the user asked for the next track.
    fn next(&mut self, automatic: bool) {
        let list = self.queue_videos();
        if list.is_empty() {
            if self.queue_radio {
                self.current = None;
                self.queue.clear();
                self.queue_source.clear();
                self.upcoming.take();
            }
            let _ = self.player.stop();
            return;
        }
        let current = self.current.as_ref().map(|v| v.id.clone());
        let at = list
            .iter()
            .position(|v| Some(&v.id) == current.as_ref());
        let repeat = self.repeat();
        let index = if at.is_none()
            && let Some(slot) = current
                .as_ref()
                .and_then(|id| self.queue.iter().position(|entry| entry == id))
        {
            // The current track left the playable queue (it failed or was
            // removed). Continue with the first playable track behind its
            // old slot instead of starting the whole queue again.
            self.queue[slot + 1..]
                .iter()
                .find_map(|id| list.iter().position(|v| &v.id == id))
                .or((!automatic || repeat != RepeatMode::Off).then_some(0))
        } else {
            domain::next_index(list.len(), at, repeat, automatic)
        };
        let Some(index) = index else {
            // Repeat is off and the last track ended: keep it selected, so
            // Play starts it again, and store that it was played to the end.
            self.save_position();
            return;
        };
        let mut video = list[index].clone();
        let same = Some(index) == at;
        if same {
            // Repeating a track starts it over instead of resuming its end.
            video.position = 0.;
        }
        self.play(video, !same);
    }
    fn previous(&mut self) {
        let list = self.queue_videos();
        while let Some(id) = self.history.pop() {
            if let Some(video) = list.iter().find(|v| v.id == id) {
                self.play(video.clone(), false);
                return;
            }
        }
        if !list.is_empty() {
            let at = list
                .iter()
                .position(|v| self.current.as_ref().is_some_and(|c| c.id == v.id))
                .unwrap_or(0);
            self.play(list[(at + list.len() - 1) % list.len()].clone(), false);
        }
    }
    fn request_playback(&mut self, request: PlaybackRequest, cx: &App) -> Result<()> {
        if self.loading_current() {
            return Ok(());
        }
        if self.playback_matches_current()
            && matches!(self.playback.state, PlaybackState::Playing | PlaybackState::Paused)
        {
            return self.player.request_playback(self.load_generation, request);
        }
        if request == PlaybackRequest::Pause {
            return Ok(());
        }
        if let Some(video) = self.current.clone() {
            self.failures.remove(&video.id);
            self.play(video, false);
        } else if self.page == Page::Playlists && self.favorites {
            self.start_queue(domain::favorite_videos(&self.library), None, false);
        } else if self.page == Page::Library && self.navigation.current == LibraryView::Radio {
            self.start_queue(self.radios(cx), None, true);
        } else if let Some(id) = self
            .playlist
            .clone()
            .filter(|_| self.page == Page::Playlists)
        {
            self.start_queue(self.playlist_videos(&id), None, false);
        } else {
            self.start_queue(self.selected(cx), None, false);
        }
        Ok(())
    }
    fn reconcile(&mut self, cx: &mut Context<Self>) {
        self.upcoming.take();
        self.playlist_cache = PlaylistCache::default();
        if self
            .navigation
            .current
            .channel()
            .is_some_and(|id| !self.library.channels.iter().any(|c| c.id == id))
        {
            self.change_view(LibraryView::Channels, cx);
        }
        self.navigation_dirty |= self.navigation.prune(&self.library.channels);
        if let Some(results) = &mut self.library_results {
            results.stale = true;
        }
        self.dialog_page_index = self
            .dialog_page_index
            .min(self.library.channels.len().saturating_sub(1) / 30);
        if self.favorites && self.favorite_list().is_empty() {
            self.favorites = false;
            self.playlist = None;
            self.page_index = 0;
        }
        // A dialog can outlive what it was opened for, for example when a
        // channel is removed while its menu waits below a confirmation.
        let channels = &self.library.channels;
        self.dialog_stack.retain(|dialog| match dialog {
            Dialog::ChannelActions(id) => channels.iter().any(|channel| &channel.id == id),
            _ => true,
        });
        let Some(current) = self.current.as_ref() else {
            return;
        };
        if let Some(video) = self.library.videos.iter().find(|v| v.id == current.id) {
            if domain::can_play(video) && (!self.queue_radio || video.live_status == "live") {
                self.current = Some(video.clone());
                return;
            }
        } else if current.channel_id.is_none() {
            return;
        }
        self.current = None;
        let _ = self.player.stop();
    }
    fn open_dialog(&mut self, dialog: Dialog, value: String, cx: &mut Context<Self>) {
        let placeholder = match &dialog {
            Dialog::Add => "YouTube link or @handle",
            _ => "Name",
        };
        self.name_input.update(cx, |input, cx| {
            input.set_placeholder(placeholder);
            input.set(value, cx);
        });
        self.push_dialog(dialog);
    }
    /// Favorites in display order, shared by every frame until the library
    /// changes.
    fn favorite_list(&self) -> Rc<[Video]> {
        Rc::clone(
            self.playlist_cache
                .favorites
                .get_or_init(|| domain::favorite_videos(&self.library).into()),
        )
    }
    /// Number of playable tracks per playlist for the overview.
    fn playlist_count(&self, id: &str) -> usize {
        self.playlist_cache
            .counts
            .get_or_init(|| {
                self.library
                    .playlists
                    .iter()
                    .map(|playlist| {
                        (
                            playlist.id.clone(),
                            self.playlist_videos(&playlist.id).len(),
                        )
                    })
                    .collect()
            })
            .get(id)
            .copied()
            .unwrap_or_default()
    }
    /// Every track of an opened playlist, removed ones included.
    fn playlist_rows(&self, id: &str) -> Rc<[Video]> {
        let mut detail = self.playlist_cache.detail.borrow_mut();
        if let Some((cached, rows)) = detail.as_ref()
            && cached == id
        {
            return Rc::clone(rows);
        }
        let rows: Rc<[Video]> = domain::select_videos(
            &self.library,
            &Selection {
                playlist_id: Some(id.into()),
                show_hidden: true,
                ..Default::default()
            },
        )
        .into();
        *detail = Some((id.to_owned(), Rc::clone(&rows)));
        rows
    }
    fn remember_list(&mut self, cx: &App) {
        if self.page != Page::Library {
            return;
        }
        let Some(results) = &self.library_results else {
            return;
        };
        let search = self.search_input.read(cx).value();
        let same_filter = results.filter.search == search.trim().to_lowercase()
            && results.filter.show_hidden == self.show_hidden
            && results.filter.sort == self.settings.channel_video_sort;
        let offset = self.library_scroll.logical_scroll_top();
        let index = offset.item_ix.min(results.rows.len().saturating_sub(1));
        let scrolled = same_filter
            && !results.rows.is_empty()
            && (index > 0 || offset.offset_in_item > px(0.));
        self.navigation_dirty |= self.navigation.remember(LibraryMark {
            search: search.to_owned(),
            hidden: self.show_hidden,
            top_id: scrolled.then(|| results.rows[index].id().to_owned()),
            index: if scrolled { index } else { 0 },
            inset: if scrolled {
                f32::from(offset.offset_in_item)
            } else {
                0.
            },
        });
    }

    fn flush_navigation(&mut self, cx: &App) {
        self.remember_list(cx);
        if self.navigation_dirty {
            self.send(Work::Navigation(self.navigation.clone()));
            self.navigation_dirty = false;
        }
    }

    fn change_view(&mut self, view: LibraryView, cx: &mut Context<Self>) {
        if self.navigation.current == view {
            return;
        }
        self.remember_list(cx);
        self.navigation.current = view;
        self.navigation_dirty = true;
        self.library_results = None;
        let mark = self.navigation.mark().cloned().unwrap_or_default();
        self.show_hidden = mark.hidden;
        self.search_input.update(cx, |input, cx| {
            input.set_placeholder(self.navigation.current.placeholder());
            input.set(mark.search, cx);
        });
    }
    fn act(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        if self.quitting {
            return;
        }
        let had_dialog = self.dialog.is_some();
        let focused = window.focused(cx);
        let result: Result<()> = (|| {
            match action {
                Action::Page(page) => {
                    self.remember_list(cx);
                    self.page = page;
                    self.page_index = 0;
                    self.playlists_scroll.set_offset(point(px(0.), px(0.)));
                    self.favorites = false;
                    if page == Page::Playlists { self.playlist = None; }
                    if page != Page::Library {
                        self.add_to_playlist = None;
                    }
                }
                Action::Tab(tab) => {
                    self.change_view(tab, cx);
                    self.page = Page::Library;
                }
                Action::CycleChannelSort => {
                    self.settings.channel_video_sort = self.settings.channel_video_sort.next();
                    self.save_settings();
                }
                Action::Mode => {
                    let compact = !self.desktop.borrow().compact();
                    self.desktop.borrow_mut().set_compact(compact)?;
                    self.settings.compact = compact;
                    self.save_settings();
                }
                Action::Hide => self.desktop.borrow_mut().hide()?,
                Action::Toggle => self.request_playback(PlaybackRequest::Toggle, cx)?,
                Action::Next => self.next(false),
                Action::Previous => self.previous(),
                Action::VideoToggle => {
                    self.settings.video_visible = !self.settings.video_visible;
                    self.save_settings();
                }
                Action::SeekBy(seconds) => {
                    if self.can_seek() {
                        self.player.seek_by(self.load_generation, f64::from(seconds))?;
                    }
                }
                Action::Shuffle => {
                    self.settings.shuffle = !self.settings.shuffle;
                    // The queue itself is reordered, so the queue view shows
                    // what will really play and no track repeats early.
                    self.queue = if self.settings.shuffle {
                        domain::shuffled_queue(
                            &self.queue_source,
                            self.current.as_ref().map(|video| video.id.as_str()),
                            shuffle_seed(),
                        )
                    } else {
                        self.queue_source.clone()
                    };
                    self.upcoming.take();
                    self.save_settings();
                }
                Action::Repeat => {
                    self.settings.repeat = self.settings.repeat.next();
                    self.upcoming.take();
                    self.save_settings();
                }
                Action::Mute => {
                    self.settings.muted = !self.settings.muted;
                    self.apply_volume();
                    self.save_settings();
                }
                Action::Favorite => {
                    if let Some(video) = &self.current {
                        self.mutate(Mutation::ToggleFavorite { video_id: video.id.clone() });
                    }
                }
                Action::FavoriteVideo(video_id) => self.mutate(Mutation::ToggleFavorite { video_id }),
                Action::FavoriteChannel(id) => self.mutate(Mutation::ToggleChannelFavorite { id }),
                Action::Play(id) => {
                    let videos = if self.page == Page::Playlists && self.favorites {
                        domain::favorite_videos(&self.library)
                    } else if self.page == Page::Playlists {
                        self.playlist.as_ref().map(|id| self.playlist_videos(id)).unwrap_or_default()
                    } else {
                        self.selected(cx)
                    };
                    self.start_queue(videos, Some(&id), false);
                }
                Action::Radio(id) => self.start_queue(self.radios(cx), Some(&id), true),
                Action::Queue(id) => {
                    self.failures.remove(&id);
                    if let Some(video) = self.queue_videos().into_iter().find(|v| v.id == id) {
                        self.play(video, true);
                    }
                }
                Action::Favorites => {
                    self.remember_list(cx);
                    self.favorites = true;
                    self.playlist = None;
                    self.page = Page::Playlists;
                    self.add_to_playlist = None;
                    self.page_index = 0;
                    self.playlists_scroll.set_offset(point(px(0.), px(0.)));
                }
                Action::PlayFavorites => self.start_queue(domain::favorite_videos(&self.library), None, false),
                Action::Channel(id) => {
                    self.change_view(LibraryView::Channel(id), cx);
                    self.page = Page::Library;
                    self.dismiss_dialogs();
                }
                Action::Playlist(id) => {
                    self.favorites = false;
                    self.remember_list(cx);
                    self.playlist = Some(id);
                    self.page = Page::Playlists;
                    self.add_to_playlist = None;
                    self.page_index = 0;
                    self.playlists_scroll.set_offset(point(px(0.), px(0.)));
                }
                Action::PlayPlaylist(id) => self.start_queue(self.playlist_videos(&id), None, false),
                Action::NewPlaylist => {
                    let video = if let Some(Dialog::Video(id)) = &self.dialog { Some(id.clone()) } else { None };
                    self.open_dialog(Dialog::Playlist(None, video), String::new(), cx);
                }
                Action::EditPlaylist(id) => {
                    if let Some(playlist) = self.library.playlists.iter().find(|p| p.id == id).cloned() {
                        self.open_dialog(Dialog::Playlist(Some(id), None), playlist.name, cx);
                    }
                }
                Action::DeletePlaylist(id) => self.push_dialog(Dialog::Confirm {
                    title: "Remove playlist?".into(),
                    message: "The tracks will stay in your library.".into(),
                    action: Mutation::DeletePlaylist { id },
                }),
                Action::FillPlaylist => {
                    self.add_to_playlist = self.playlist.clone();
                    self.change_view(LibraryView::Channels, cx);
                    self.page = Page::Library;
                }
                Action::AddTrack(id) => {
                    if let Some(target) = &self.add_to_playlist {
                        self.mutate(Mutation::PlaylistItem { playlist_id: target.clone(), video_id: id, action: "add".into() });
                    }
                }
                Action::Item(playlist_id, video_id, action) => {
                    let smart = self
                        .library
                        .playlists
                        .iter()
                        .any(|playlist| playlist.id == playlist_id && playlist.kind == "smart");
                    let change = Mutation::PlaylistItem { playlist_id, video_id, action: action.clone() };
                    if smart && action == "remove" {
                        // A smart playlist cannot simply get the track back
                        // through "Add tracks", so hiding one asks first.
                        self.push_dialog(Dialog::Confirm {
                            title: "Hide track in this playlist?".into(),
                            message: "This playlist fills itself. The track stays hidden here until you restore it under “Hidden tracks”.".into(),
                            action: change,
                        });
                    } else {
                        self.mutate(change);
                    }
                }
                Action::EditVideo(id) => self.push_dialog(Dialog::Video(id)),
                Action::RemoveVideo(video_id) => self.push_dialog(Dialog::Confirm {
                    title: "Remove track?".into(),
                    message: "You can restore this track under “Show removed”.".into(),
                    action: Mutation::RemoveVideo { video_id },
                }),
                Action::RestoreVideo(id) => { self.send(Work::Restore(id)); self.dismiss_dialogs(); }
                Action::Add => self.open_dialog(Dialog::Add, String::new(), cx),
                Action::ManageChannels => { self.dialog_page_index = 0; self.push_dialog(Dialog::Channels); }
                Action::ManageChannel(id) => self.push_dialog(Dialog::ChannelActions(id)),
                Action::ToggleChannel(id) => self.send(Work::ChannelEnabled(id)),
                Action::RemoveChannel(id) => self.push_dialog(Dialog::Confirm {
                    title: "Remove channel?".into(),
                    message: "This removes the channel’s tracks. Videos you saved individually or imported will stay in your library.".into(),
                    action: Mutation::RemoveChannel { id },
                }),
                Action::Index(id) => { self.state.start_index(id, false)?; self.dismiss_dialogs(); }
                Action::IndexFull(id) => { self.state.start_index(id, true)?; self.dismiss_dialogs(); }
                Action::CancelIndex => self.state.cancel_index(),
                Action::Hidden => self.show_hidden = !self.show_hidden,
                Action::PrevPage => {
                    self.page_index = self.page_index.saturating_sub(1);
                    self.playlists_scroll.set_offset(point(px(0.), px(0.)));
                }
                Action::NextPage => {
                    self.page_index += 1;
                    self.playlists_scroll.set_offset(point(px(0.), px(0.)));
                }
                Action::DialogPrevPage => {
                    self.dialog_page_index = self.dialog_page_index.saturating_sub(1);
                    self.dialog_scroll.set_offset(point(px(0.), px(0.)));
                }
                Action::DialogNextPage => {
                    self.dialog_page_index = (self.dialog_page_index + 1).min(self.library.channels.len().saturating_sub(1) / 30);
                    self.dialog_scroll.set_offset(point(px(0.), px(0.)));
                }
                Action::CloseDialog => self.close_dialog(),
                Action::DismissNotice => self.notice = None,
                Action::Confirm => {
                    if let Some(Dialog::Confirm { action, .. }) = self.dialog.clone() {
                        self.mutate(action);
                        // Only the channel list still describes something
                        // real after a removal; track and channel menus of
                        // the removed entry are dropped with it.
                        self.dialog_stack.retain(|parent| matches!(parent, Dialog::Channels));
                        self.close_dialog();
                    }
                }
                Action::AddToPlaylist(id) => {
                    if let Some(Dialog::Video(video_id)) = &self.dialog {
                        let listed = self
                            .library
                            .playlists
                            .iter()
                            .any(|playlist| playlist.id == id && playlist.items.contains(video_id));
                        self.mutate(Mutation::PlaylistItem {
                            playlist_id: id,
                            video_id: video_id.clone(),
                            action: if listed { "remove" } else { "add" }.into(),
                        });
                        self.dismiss_dialogs();
                    }
                }
                Action::SaveVideo(id) => {
                    self.send(Work::SaveLink(id));
                    self.notice("Saved to your library", false);
                    self.dismiss_dialogs();
                }
                Action::SaveDialog | Action::PlayLink => {
                    let value = self.name_input.read(cx).value().trim().to_owned();
                    if value.is_empty() { anyhow::bail!("Enter a value."); }
                    // The add form decides by the link itself what is added.
                    let link = match self.dialog {
                        Some(Dialog::Add) => Some(crate::input::link(&value)?),
                        _ => None,
                    };
                    let adding_channel = matches!(link, Some(Link::Channel(_)));
                    match (self.dialog.clone(), link) {
                        (Some(Dialog::Playlist(Some(id), _)), _) => self.send(Work::RenamePlaylist(id, value)),
                        (Some(Dialog::Playlist(None, video)), _) => self.send(Work::NewPlaylist(value, "manual".into(), None, video)),
                        (_, Some(Link::Channel(url))) => {
                            if matches!(action, Action::PlayLink) {
                                anyhow::bail!("Only a video link can be played directly.");
                            }
                            // An index run works on its own channel snapshot.
                            // The form stays open so the link is not lost.
                            if self.indexing() {
                                anyhow::bail!("Channels can be added again when indexing has finished.");
                            }
                            if self.library.channels.iter().any(|channel| channel.url == url) {
                                anyhow::bail!("This channel is already in your list.");
                            }
                            self.mutate(Mutation::AddChannel { url, category_id: None });
                            // A new channel has no tracks yet and only shows
                            // up in the library after its first refresh. The
                            // channel list shows it as "Never updated" itself.
                            if self.dialog_stack.is_empty() {
                                self.notice("Channel added. Refresh it to load its tracks.", false);
                            }
                        }
                        (_, Some(Link::Video(id))) if matches!(action, Action::SaveDialog) => {
                            self.send(Work::SaveLink(id));
                            if self.page == Page::Library {
                                // The list itself shows the new entry.
                                self.change_view(LibraryView::Singles, cx);
                                self.search_input.update(cx, |input, cx| input.set("", cx));
                            } else {
                                self.notice("Saved to your library", false);
                            }
                        }
                        (_, Some(Link::Video(id))) => {
                            let video = self.library.videos.iter().find(|v| v.id == id).cloned().unwrap_or(Video {
                                id: id.clone(), channel_id: None, title: format!("YouTube · {id}"), duration: 0,
                                published_at: None, channel_position: None,
                                live_status: "none".into(), embeddable: true, category_id: None, own_category_id: None,
                                favorite: false, blocked: false, removed: false, position: 0., last_played: 0,
                            });
                            self.start_queue(vec![video], Some(&id), false);
                            self.remember_list(cx);
                            self.page = Page::Player;
                        }
                        _ => {}
                    }
                    if adding_channel {
                        // Back to the channel list when the form was opened
                        // from there, otherwise to the page.
                        self.close_dialog();
                    } else {
                        self.dismiss_dialogs();
                    }
                }
                Action::Import => self.send(Work::Import),
                Action::Export(id) => self.send(Work::Export(id)),
                Action::ExportLicenses => self.send(Work::ExportLicenses),
                Action::SaveKey => {
                    let key = self.key_input.read(cx).value().trim().to_owned();
                    if key.is_empty() { anyhow::bail!("Enter an API key."); }
                    // The field keeps the key until the worker confirms it,
                    // so a rejected key can be corrected instead of retyped.
                    self.send(Work::SaveKey(key));
                }
                Action::ClearKey => self.send(Work::ClearKey),
                Action::ImportSession | Action::ForgetSession => {
                    if !self.session_busy {
                        let work = if matches!(action, Action::ImportSession) {
                            Work::ImportSession
                        } else {
                            Work::ForgetSession
                        };
                        self.work.send(work).map_err(|_| anyhow::anyhow!("The library is unavailable."))?;
                        self.session_busy = true;
                    }
                }
                Action::Quit => self.begin_quit(cx),
                Action::Update => match &self.updates.status {
                    UpdateStatus::Available(_) => self.updates.download(),
                    UpdateStatus::Ready(_) => {
                        self.install_on_quit = true;
                        self.begin_quit(cx);
                    }
                    UpdateStatus::Checking | UpdateStatus::Downloading => {}
                    _ => self.updates.check(),
                },
                Action::OpenYoutube(id) => {
                    crate::app::open_youtube(&id)?;
                    self.dismiss_dialogs();
                }
                Action::OpenYoutubeChannel(url) => {
                    crate::app::open_youtube_channel(&url)?;
                    self.dismiss_dialogs();
                }
                Action::Setting(key) => {
                    match key {
                        "theme" => self.settings.theme = match self.settings.theme.as_str() { "dark" => "light", "light" => "auto", _ => "dark" }.into(),
                        "index" => self.settings.index_backend = if self.settings.index_backend == "yt_dlp" { "api" } else { "yt_dlp" }.into(),
                        "limit" => self.settings.max_videos = match self.settings.max_videos { 50 => 200, 200 => 1000, 1000 => 0, _ => 50 },
                        "live" => self.settings.include_live = !self.settings.include_live,
                        "top" => {
                            self.settings.always_on_top = !self.settings.always_on_top;
                            self.desktop.borrow_mut().set_always_on_top(self.settings.always_on_top)?;
                        }
                        _ => {}
                    }
                    self.save_settings();
                }
            }
            Ok(())
        })();
        if let Err(error) = result {
            self.notice(error.to_string(), true);
        }
        if !had_dialog && self.dialog.is_some() {
            // Remember the control that opened the first dialog.
            self.focus_before_dialog = focused;
        }
        self.sync_dialog_focus(window, cx);
        cx.notify();
    }
    /// Follow the pointer while a slider is dragged, anywhere in the window.
    fn drag_slider(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if !self.dragging_seek && !self.dragging_volume {
            return;
        }
        // A release outside the window never reaches it. The next movement
        // without the button pressed ends the drag instead.
        if event.pressed_button != Some(MouseButton::Left) {
            self.end_drag(cx);
            return;
        }
        self.adjust_slider(self.dragging_volume, event.position.x);
        cx.notify();
    }
    /// Finish a slider drag: store the volume once, seek once.
    fn end_drag(&mut self, cx: &mut Context<Self>) {
        if self.dragging_volume {
            self.dragging_volume = false;
            self.save_settings();
            cx.notify();
        }
        if self.dragging_seek {
            self.dragging_seek = false;
            if let Some(target) = self.seek_preview.take()
                && self.can_seek()
                && self.player.seek(target).is_ok()
            {
                self.seek_pending = Some((target, Instant::now()));
            }
            cx.notify();
        }
    }
    /// Position shown by the seek slider and the elapsed time.
    fn shown_position(&self) -> f64 {
        self.seek_preview
            .or(self.seek_pending.map(|(target, _)| target))
            .unwrap_or(self.playback.position)
    }
    fn tick(&mut self, cx: &mut Context<Self>) {
        let mut dirty = false;
        let result = self.desktop.borrow_mut().tick();
        if let Err(error) = result {
            self.notice(error.to_string(), true);
            dirty = true;
        }
        while let Ok(event) = self.desktop_events.try_recv() {
            dirty = true;
            if self.quitting
                && !matches!(
                    event,
                    DesktopEvent::Quit | DesktopEvent::Activate | DesktopEvent::Error(_)
                )
            {
                continue;
            }
            match event {
                DesktopEvent::Playback(request) => {
                    if let Err(error) = self.request_playback(request, cx) {
                        self.notice(error.to_string(), true);
                    }
                }
                DesktopEvent::Previous => self.previous(),
                DesktopEvent::Next => self.next(false),
                DesktopEvent::WindowMode(compact) => {
                    if self.desktop.borrow().pinned() {
                        self.settings.compact = compact;
                        self.save_settings();
                    }
                }
                DesktopEvent::Activate => {
                    let _ = self.desktop.borrow_mut().show(self.settings.compact);
                }
                DesktopEvent::Quit => {
                    self.begin_quit(cx);
                }
                DesktopEvent::Error(message) => self.notice(message, true),
            }
        }
        while let Ok(result) = self.results.try_recv() {
            dirty = true;
            match result {
                WorkResult::Library(library) => {
                    self.library = library;
                    self.reconcile(cx);
                }
                WorkResult::Refreshed(library) => {
                    self.library = library;
                    self.refresh_pending = false;
                    self.reconcile(cx);
                }
                WorkResult::Notice(message) => self.notice(message, false),
                WorkResult::Session(result) => {
                    self.session_busy = false;
                    match result {
                        Ok(Some(saved)) => {
                            self.session_saved = saved;
                            self.notice(if saved {
                                "Session saved. Press Play to retry."
                            } else {
                                "Session removed. New tracks will play signed out."
                            }, false);
                        }
                        Ok(None) => {}
                        Err(error) => self.notice(error.to_string(), true),
                    }
                }
                WorkResult::KeySaved(library) => {
                    self.library = library;
                    self.reconcile(cx);
                    // Only now is the key stored; clear the field and say so.
                    self.key_input.update(cx, |input, cx| input.set("", cx));
                    self.notice("API key saved", false);
                }
                WorkResult::Error(message) => {
                    self.refresh_pending = false;
                    if self.quitting {
                        self.quit_error = Some(message.clone());
                    }
                    self.notice(message, true);
                }
                WorkResult::Flushed(result) => {
                    let error = result.err().or_else(|| self.quit_error.take());
                    if let Some(error) = error {
                        self.quitting = false;
                        self.install_on_quit = false;
                        self.notice(
                            format!("Could not save changes before quitting: {error}"),
                            true,
                        );
                    } else if self.quitting {
                        if self.install_on_quit {
                            if let Err(error) = self.updates.launch() {
                                self.quitting = false;
                                self.install_on_quit = false;
                                self.notice(format!("Could not start the update: {error}"), true);
                                cx.notify();
                                return;
                            }
                        }
                        cx.quit();
                        return;
                    }
                }
                WorkResult::Done => {}
            }
        }
        if self.quitting {
            if dirty && self.desktop.borrow().visible() {
                cx.notify();
            }
            return;
        }
        if self.last_navigation_save.elapsed() >= Duration::from_secs(2) {
            self.flush_navigation(cx);
            self.last_navigation_save = Instant::now();
        }
        if self.updates.tick() {
            dirty = true;
            match &self.updates.status {
                UpdateStatus::Available(package) => {
                    self.notice(
                        format!("still. {} is available in Settings.", package.version),
                        false,
                    );
                }
                UpdateStatus::Ready(_) => {
                    self.install_on_quit = true;
                    self.begin_quit(cx);
                }
                _ => {}
            }
        }
        // Record the revision before the read. An index commit occurring while
        // that read is in flight must trigger a subsequent refresh.
        let revision = self.state.revision();
        if revision != self.revision && !self.refresh_pending {
            self.revision = revision;
            self.refresh_pending = true;
            self.send(Work::Refresh);
        }
        let snapshot = self.player.snapshot();
        if snapshot.state != self.playback.state
            || snapshot.video_id != self.playback.video_id
            || snapshot.error != self.playback.error
            || snapshot.generation != self.playback.generation
            || snapshot.seekable != self.playback.seekable
            || snapshot.has_video != self.playback.has_video
            || snapshot.is_live != self.playback.is_live
        {
            dirty = true;
            let matching = self
                .current
                .as_ref()
                .is_some_and(|v| v.id == snapshot.video_id)
                && snapshot.generation == self.load_generation;
            let ended = matching
                && snapshot.state == PlaybackState::Ended
                && (self.playback.state != PlaybackState::Ended
                    || snapshot.generation != self.playback.generation);
            let failed = matching
                && snapshot.state == PlaybackState::Error
                && (self.playback.state != PlaybackState::Error
                    || snapshot.generation != self.playback.generation);
            self.playback = snapshot.clone();
            if ended || failed {
                self.upcoming.take();
            }
            if ended {
                if self.queue_radio {
                    if let Some(video) = &self.current {
                        self.failures.insert(video.id.clone());
                    }
                }
                self.next(true);
            }
            // A normal end advances the queue, and so does an error that
            // names this one video (removed, private, region-blocked): the
            // player marks those as skippable. Any other error can affect
            // every track, as a verification prompt or HTTP 429 does, so
            // playback then stops and waits for the user.
            if failed {
                let message = snapshot
                    .error
                    .clone()
                    .unwrap_or_else(|| "Playback failed.".into());
                let skipped = self
                    .current
                    .as_ref()
                    .filter(|_| snapshot.skippable && self.queue_videos().len() > 1)
                    .map(|video| (video.id.clone(), video.title.clone()));
                if let Some((id, title)) = skipped {
                    self.failures.insert(id);
                    // The reason comes first: next to the video the notice
                    // keeps to two lines and only a long title is cut short.
                    self.notice(format!("{message} Skipped “{title}”."), true);
                    self.next(true);
                } else {
                    self.notice(message, true);
                }
            }
        }
        self.playback = snapshot;
        if !self.can_seek() {
            self.dragging_seek = false;
            self.seek_preview = None;
            self.seek_pending = None;
        }
        // Drop the remembered seek target once mpv has caught up with it, or
        // after two seconds when the stream could not reach it.
        if self.seek_pending.is_some_and(|(target, since)| {
            (self.playback.position - target).abs() < 1.5 || since.elapsed() >= Duration::from_secs(2)
        }) {
            self.seek_pending = None;
            dirty = true;
        }
        let stage_hovered = self.can_seek()
            && self.dialog.is_none()
            && (!self.effective_compact || self.page == Page::Player)
            && self.desktop.borrow().pointer_over_stage();
        if self.stage_hovered != stage_hovered {
            self.stage_hovered = stage_hovered;
            dirty = true;
        }
        // Hidden views do not keep animation timers alive. Pausing preserves
        // the current angle, so returning to the player never resets the disc.
        if !self.vinyl_can_animate() {
            self.vinyl_motion.borrow_mut().set_running(false);
        }
        if let Some(current) = self.current.as_mut() {
            if current.id == self.playback.video_id
                && !self.playback.title.is_empty()
                && current.title.starts_with("YouTube · ")
            {
                current.title = self.playback.title.clone();
                dirty = true;
            }
        }
        if self.last_position_save.elapsed() > Duration::from_secs(15)
            && self.playback.state == PlaybackState::Playing
        {
            self.save_position();
            self.last_position_save = Instant::now();
        }
        let progress = self.state.progress();
        let fingerprint = (
            progress.running,
            progress.finished_channels,
            progress.saved_videos,
        );
        if self.last_progress.0 && !progress.running {
            let message = if let Some(error) = progress.errors.first() {
                error.clone()
            } else if progress.cancelled {
                "Indexing canceled".into()
            } else {
                match progress.saved_videos {
                    0 => "No new tracks".into(),
                    1 => "1 new track".into(),
                    count => format!("{count} new tracks"),
                }
            };
            self.notice(message, !progress.errors.is_empty());
        }
        if fingerprint != self.last_progress {
            self.last_progress = fingerprint;
            dirty = true;
        }
        let visible = self.desktop.borrow().visible();
        if let Some((_, when, error)) = &mut self.notice {
            if *error && !visible {
                // An error raised while the window sits in the tray would
                // expire unseen. Its time starts when the window is shown.
                *when = Instant::now();
            } else if when.elapsed() >= Duration::from_secs(if *error { 6 } else { 4 }) {
                self.notice = None;
                dirty = true;
            }
        }
        // Tray tooltip and the Windows media flyout follow the player.
        let now_playing = self.current.as_ref().map(|video| {
            (video.title.clone(), channel_name(&self.library, video))
        });
        let (title, artist) = now_playing.unwrap_or_default();
        let playback = if title.is_empty() {
            Playback::Stopped
        } else if self.loading_current() {
            Playback::Loading
        } else if self.playback_matches_current() && self.playback.state == PlaybackState::Playing {
            Playback::Playing
        } else {
            Playback::Paused
        };
        self.desktop
            .borrow_mut()
            .set_now_playing(&title, &artist, playback);
        if visible {
            let second = self.playback.position as u64;
            if second != self.last_ui_second {
                self.last_ui_second = second;
                dirty = true;
            }
            if self.desktop.borrow().animations_enabled()
                && self.effective_compact
                && self.page != Page::Player
                && self.current.is_some()
                && self.marquee_overflow.get()
            {
                dirty = true;
            }
            if dirty {
                cx.notify();
            }
        }
    }
}

impl Render for RadioApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.palette = if self.settings.theme == "light"
            || self.settings.theme == "auto"
                && matches!(
                    window.appearance(),
                    WindowAppearance::Light | WindowAppearance::VibrantLight
                ) {
            Palette::light()
        } else {
            Palette::dark()
        };
        let p = self.palette;
        if self.input_palette != Some(p) {
            // The text fields are views of their own and follow the theme.
            self.input_palette = Some(p);
            for input in [&self.name_input, &self.search_input, &self.key_input] {
                input.update(cx, |input, _| input.set_colors(p.input()));
            }
        }
        // Controls below an open dialog or the quit overlay are not Tab stops.
        self.tab_stops.set(self.dialog.is_none() && !self.quitting);
        // Native windows are clamped to the monitor work area. Keep all views
        // reachable at high DPI without overwriting the chosen window mode.
        self.effective_compact =
            self.desktop.borrow().compact() || window.viewport_size().width < px(900.);
        let compact = self.effective_compact;
        if !self.video_visible() {
            self.desktop.borrow_mut().hide_video();
        }
        let body = if compact {
            if self.page == Page::Player {
                self.player_view(cx)
            } else {
                self.content_view(cx)
            }
        } else {
            div()
                .flex()
                .size_full()
                .min_h_0()
                .child(
                    div()
                        .w(px(160.))
                        .flex_shrink_0()
                        .p_3()
                        .bg(rgb(p.panel))
                        .border_r_1()
                        .border_color(rgb(p.line))
                        .child(self.navigation(false, cx)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .min_h_0()
                        .child(self.content_view(cx)),
                )
                .child(
                    div()
                        .w(px(390.))
                        .flex_shrink_0()
                        .border_l_1()
                        .border_color(rgb(p.line))
                        .child(self.player_view(cx)),
                )
                .into_any_element()
        };
        let mut root = div()
            .id("still-root")
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .overflow_hidden()
            .font_family("Segoe UI")
            .text_size(px(13.))
            .bg(rgb(p.bg))
            .text_color(rgb(p.text))
            // The root keeps keyboard focus when no control has it, so Escape
            // and Tab below always arrive here.
            .track_focus(&self.root_focus)
            // Let the control under the pointer scroll first, then acknowledge
            // the wheel to Windows, including when that control is at an end.
            .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" && !this.quitting {
                    // Escape leaves one dialog level, then clears the notice.
                    if this.dialog.is_some() {
                        this.close_dialog();
                        this.sync_dialog_focus(window, cx);
                    } else {
                        this.notice = None;
                    }
                    cx.notify();
                }
                if event.keystroke.key == "tab" {
                    if event.keystroke.modifiers.shift {
                        window.focus_prev();
                    } else {
                        window.focus_next();
                    }
                    cx.stop_propagation();
                }
            }))
            .on_key_up(cx.listener(|this, _: &KeyUpEvent, window, _| {
                // Hand focus back to the control that opened a form which
                // Enter confirmed, unless focus has moved on meanwhile.
                if let Some(target) = this.focus_after_key_up.take()
                    && this.root_focus.is_focused(window)
                {
                    window.focus(&target);
                }
            }))
            .child(
                div()
                    .h(px(56.))
                    .flex_shrink_0()
                    .px_5()
                    .flex()
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(rgb(p.line))
                    .bg(rgb(p.panel))
                    .child(
                        div()
                            .id("header-drag")
                            .flex_1()
                            .h_full()
                            .flex()
                            .items_center()
                            // Windows asks for the drag area before any click
                            // arrives, so nothing shown on top of it could be
                            // clicked: a dialog, or the notice and its button.
                            .when(
                                self.dialog.is_none() && !self.quitting && self.notice.is_none(),
                                |header| header.window_control_area(WindowControlArea::Drag),
                            )
                            .text_size(px(24.))
                            .font_weight(FontWeight::BOLD)
                            .child("still")
                            .child(div().text_color(rgb(p.accent)).child(".")),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_1()
                            .child(self.icon_button(
                                "expand",
                                if self.desktop.borrow().compact() {
                                    "Full view"
                                } else {
                                    "Compact"
                                },
                                Action::Mode,
                                false,
                                cx,
                            ))
                            .child(self.icon_button("hide", "Hide to tray", Action::Hide, false, cx)),
                    ),
            )
            .child(div().flex_1().min_h_0().child(body));
        if compact && self.page != Page::Player && self.current.is_some() {
            root = root.child(self.mini_player(cx));
        }
        let progress = self.state.progress();
        if progress.running {
            // The indexer's own status line names the step it is on; the
            // channel name alone stands in before the first status arrives.
            let headline = if progress.message.is_empty() {
                progress.channel
            } else {
                progress.message
            };
            root = root.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px_4()
                    .py_2()
                    .bg(rgb(p.soft))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().text_size(px(11.)).child(headline))
                            .child(div().text_size(px(10.)).text_color(rgb(p.muted)).child(
                                format!(
                                    "{}/{} · {} checked · {} new",
                                    progress.finished_channels,
                                    count_label(progress.total_channels as u64, "channel"),
                                    progress.checked_videos,
                                    progress.saved_videos
                                ),
                            )),
                    )
                    .child(self.button("Cancel", Action::CancelIndex, false, cx)),
            );
        }
        if compact {
            root = root.child(self.navigation(true, cx));
        }
        if let Some((message, _, error)) = &self.notice {
            // The notice lies over the app title, where it hides no control
            // of any page. Next to a visible video it keeps to two lines and
            // so stays inside the header: the native video surface would
            // cover anything that reaches below NOTICE_BOTTOM.
            let beside_video = self.video_visible();
            root = root.child(
                div()
                    .absolute()
                    .top(px(4.))
                    .left_4()
                    .right(px(NOTICE_RIGHT))
                    .max_w(px(560.))
                    .px_3()
                    .py_1()
                    .rounded_lg()
                    .shadow_lg()
                    .bg(rgb(if *error { p.error_bg } else { p.soft }))
                    .text_color(rgb(if *error { p.error_text } else { p.text }))
                    .text_size(px(12.))
                    .flex()
                    .items_center()
                    .gap_2()
                    .occlude()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .when(beside_video, |text| text.line_clamp(2))
                            .child(message.clone()),
                    )
                    .child(self.icon_button("close", "Dismiss message", Action::DismissNotice, false, cx)),
            );
        }
        if self.dialog.is_some() {
            // Only the dialog's own controls take part in the Tab order.
            self.tab_stops.set(true);
            root = root.child(self.dialog_view(window, cx));
            self.tab_stops.set(false);
        }
        // Slider drags continue anywhere in the window and end on any
        // release; a slider's own area would lose the pointer too easily.
        let drag = cx.entity().downgrade();
        root = root.child(
            canvas(
                |_, _, _| (),
                move |_, _, window, _| {
                    let moved = drag.clone();
                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                        if phase == DispatchPhase::Capture {
                            let _ = moved.update(cx, |this, cx| this.drag_slider(event, cx));
                        }
                    });
                    window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                        if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                            let _ = drag.update(cx, |this, cx| this.end_drag(cx));
                        }
                    });
                },
            )
            // A canvas has no hitbox, so covering the window blocks nothing.
            .absolute()
            .size_full(),
        );
        if self.quitting {
            root = root.child(
                div()
                    .absolute()
                    .inset_0()
                    .bg(rgba(0x101019ee))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(rgb(0xf0edfa))
                    .occlude()
                    .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child("Saving changes…"),
            );
        }
        root
    }
}

struct Hint(String);
impl Render for Hint {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_3()
            .py_2()
            .rounded_md()
            .bg(rgb(0x343044))
            .text_color(rgb(0xffffff))
            .text_size(px(11.))
            .child(self.0.clone())
    }
}
struct Icons;
impl AssetSource for Icons {
    fn load(&self, path: &str) -> Result<Option<std::borrow::Cow<'static, [u8]>>> {
        if path == "vinyl.svg" {
            return Ok(Some(include_bytes!("../icons/vinyl.svg").as_slice().into()));
        }
        let fill = if matches!(path, "star-filled" | "heart-filled") {
            "white"
        } else {
            "none"
        };
        let path = match path {
            "play" => "<path d='M8 5l11 7-11 7z'/>",
            "pause" => "<path d='M8 5v14M16 5v14'/>",
            "next" => "<path d='M5 5l10 7-10 7zM19 5v14'/>",
            "previous" => "<path d='M19 5L9 12l10 7zM5 5v14'/>",
            "seek-back" | "seek-forward" => {
                // Mirror the arc alone so both 15s stay upright.
                let flip = if path == "seek-forward" {
                    "translate(24 0) scale(-1 1)"
                } else {
                    ""
                };
                return Ok(Some(format!(
                    "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24' fill='none' stroke='white' stroke-linecap='round' stroke-linejoin='round'><path transform='{flip}' stroke-width='1.65' d='M3.65 13.9A8.4 8.4 0 1 0 12 4.15H9m2.8-2.7-3 2.7 3 2.75'/><path stroke-width='1.35' d='m7.8 11.1 1.6-1.15v5.55m6.1-5.5h-3.25l-.2 2.35c.45-.25.95-.35 1.55-.35 2.65 0 2.65 3.65.05 3.65-.75 0-1.4-.2-1.9-.65'/></svg>"
                ).into_bytes().into()));
            }
            "library" => "<path d='M5 4v16M10 4v16M15 4l4 16'/>",
            "playlist" => "<path d='M4 6h12M4 11h12M4 16h7M18 15v6m-3-3h6'/>",
            "settings" => {
                "<path d='M4 6h16M4 12h16M4 18h16'/><circle cx='9' cy='6' r='2'/><circle cx='15' cy='12' r='2'/><circle cx='8' cy='18' r='2'/>"
            }
            "radio" => {
                "<circle cx='12' cy='12' r='2'/><path d='M7 7a7 7 0 000 10m10-10a7 7 0 010 10M4 4a12 12 0 000 16m16-16a12 12 0 010 16'/>"
            }
            "video" => {
                "<rect x='3' y='5' width='13' height='14' rx='3'/><path d='M16 9l5-3v12l-5-3'/>"
            }
            "heart" | "heart-filled" => {
                "<path d='M12 20S3 14 3 8a5 5 0 019-3 5 5 0 019 3c0 6-9 12-9 12z'/>"
            }
            "external" => {
                "<path d='M14 4h6v6m0-6-10 10M10 5H6a2 2 0 0 0-2 2v11a2 2 0 0 0 2 2h11a2 2 0 0 0 2-2v-4'/>"
            }
            "share" => {
                "<path d='M12 14V3m-4 4 4-4 4 4M8 10H6a2 2 0 0 0-2 2v7a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-7a2 2 0 0 0-2-2h-2'/>"
            }
            "star" | "star-filled" => {
                "<path d='m12 3 2.8 5.7 6.3.9-4.6 4.5 1.1 6.3-5.6-3-5.6 3 1.1-6.3L3 9.6l6.2-.9z'/>"
            }
            "shuffle" => {
                "<path d='M3 6h3c5 0 7 12 12 12h3m-4-4l4 4-4 4M3 18h3c5 0 7-12 12-12h3m-4-4l4 4-4 4'/>"
            }
            "expand" => "<path d='M4 9V4h5m6 0h5v5M4 15v5h5m6 0h5v-5'/>",
            "hide" => "<path d='M4 18h16M8 8l4 4 4-4'/>",
            "more" => {
                "<circle cx='5' cy='12' r='1'/><circle cx='12' cy='12' r='1'/><circle cx='19' cy='12' r='1'/>"
            }
            "plus" => "<path d='M12 5v14M5 12h14'/>",
            "sort-up" => "<path d='M7 20V5M4 8l3-3 3 3M13 6h4m-4 5h6m-6 5h8'/>",
            "sort-down" => "<path d='M7 4v15m-3-3 3 3 3-3M13 6h8m-8 5h6m-6 5h4'/>",
            "trash" => "<path d='M4 7h16M9 7V4h6v3M6 7l1 13h10l1-13M10 10v7m4-7v7'/>",
            "refresh" => {
                "<path d='M20 7v5h-5M4 17v-5h5M5.5 7a7.5 7.5 0 0112.4-2L20 8M4 16l2.1 3a7.5 7.5 0 0012.4-2'/>"
            }
            "restore" => "<path d='M4 4v6h6M5 9a8 8 0 111 10M12 8v5l3 2'/>",
            "chevron" => "<path d='M9 5l7 7-7 7'/>",
            "back" => "<path d='M15 5l-7 7 7 7'/>",
            "edit" => "<path d='M15 4l5 5M4 20l5-1L20 8a3.5 3.5 0 00-5-5L4 14z'/>",
            "close" => "<path d='M6 6l12 12M18 6L6 18'/>",
            "check" => "<path d='M5 12.5l4.5 4.5L19 7.5'/>",
            "repeat" => {
                "<path d='M17 2l4 4-4 4M3 11V9a3 3 0 013-3h15M7 22l-4-4 4-4M21 13v2a3 3 0 01-3 3H3'/>"
            }
            "repeat-one" => {
                "<path d='M17 2l4 4-4 4M3 11V9a3 3 0 013-3h15M7 22l-4-4 4-4M21 13v2a3 3 0 01-3 3H3M11 10.5l1.5-1v5'/>"
            }
            "volume" => "<path d='M4 9h4l5-4v14l-5-4H4zM17 8a6 6 0 010 8'/>",
            "volume-off" => "<path d='M4 9h4l5-4v14l-5-4H4zM17 9.5l5 5m0-5l-5 5'/>",
            _ => "<circle cx='12' cy='12' r='8'/><circle cx='12' cy='12' r='2'/>",
        };
        Ok(Some(format!("<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24' fill='{fill}' stroke='white' stroke-width='1.7' stroke-linecap='round' stroke-linejoin='round'>{path}</svg>").into_bytes().into()))
    }
    fn list(&self, _: &str) -> Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}
fn icon(name: &'static str, color: u32) -> Svg {
    // GPUI 0.2.2's SVG painter requires an explicit color on this element;
    // inherited text color alone does not produce a drawable sprite.
    svg().path(name).size(px(20.)).text_color(rgb(color))
}

fn toggle_icon(name: &'static str, color: u32, active: bool) -> Svg {
    let glyph = match (name, active) {
        ("heart", true) => "heart-filled",
        ("star", true) => "star-filled",
        _ => name,
    };
    icon(glyph, color)
}

impl RadioApp {
    /// Pointer, keyboard and Tab-order wiring shared by every clickable
    /// control. A disabled control keeps its place, is drawn faded and takes
    /// no input, so the layout does not jump when it becomes available.
    fn clickable(
        &self,
        element: Stateful<Div>,
        action: Action,
        enabled: bool,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        if !enabled {
            // Swallow the click: a disabled button inside a clickable row
            // must not trigger the row's own action instead.
            return element
                .opacity(0.4)
                .on_click(|_, _, cx| cx.stop_propagation());
        }
        // No key handler of its own: GPUI turns Enter and Space on a focused
        // control into a click when the key is released. A second handler on
        // key down would run every action twice and undo each toggle.
        element
            .cursor_pointer()
            .focusable()
            .when(self.tab_stops.get(), |element| element.tab_index(0))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.act(action.clone(), window, cx);
                cx.stop_propagation();
            }))
    }

    fn button(
        &self,
        label: impl Into<String>,
        action: Action,
        active: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        self.button_state(label, action, active, true, cx)
    }

    fn button_state(
        &self,
        label: impl Into<String>,
        action: Action,
        active: bool,
        enabled: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let label = label.into();
        let symbol = match &action {
            Action::NewPlaylist
            | Action::Add
            | Action::FillPlaylist
            | Action::AddTrack(_) => Some("plus"),
            // A full refresh keeps its label: next to the quick refresh, two
            // identical icons could not be told apart.
            Action::Index(_) => Some("refresh"),
            Action::RemoveChannel(_)
            | Action::RemoveVideo(_)
            | Action::DeletePlaylist(_)
            | Action::ClearKey => Some("trash"),
            Action::Item(_, _, operation) if operation == "remove" => Some("trash"),
            Action::Item(_, _, operation) if operation == "restore" => Some("restore"),
            _ => None,
        };
        if let Some(symbol) = symbol {
            return self.icon_button_state(symbol, &label, action, active, enabled, cx);
        }
        let p = self.palette;
        let surface = div()
            .id(SharedString::from(format!("button-{action:?}")))
            .min_h(px(38.))
            .px_3()
            .py_2()
            .rounded_lg()
            .flex()
            .items_center()
            .justify_center()
            .gap_2()
            .bg(rgb(if active { p.soft } else { p.raised }))
            .text_color(rgb(if active { p.accent } else { p.text }))
            .text_size(px(12.))
            .font_weight(FontWeight::MEDIUM)
            .when(matches!(action, Action::CycleChannelSort), |button| {
                let arrow = if matches!(
                    self.settings.channel_video_sort,
                    ChannelVideoSort::Name | ChannelVideoSort::Oldest
                ) {
                    "sort-up"
                } else {
                    "sort-down"
                };
                button
                    .min_w(px(140.))
                    .child(icon(arrow, p.accent).size(px(17.)))
            })
            // Its label changes with the update state; the shared minimum
            // keeps the button the same size for every one of them.
            .when(matches!(action, Action::Update), |button| {
                button.min_w(px(150.))
            })
            .when(enabled, |button| {
                button.hover(move |style| style.bg(rgb(p.soft)))
            })
            .child(label);
        self.clickable(surface, action, enabled, cx)
            .into_any_element()
    }

    fn action_row(
        &self,
        label: &str,
        symbol: &'static str,
        action: Action,
        active: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        self.action_row_state(label, symbol, action, active, true, cx)
    }

    fn action_row_state(
        &self,
        label: &str,
        symbol: &'static str,
        action: Action,
        active: bool,
        enabled: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let p = self.palette;
        let color = if symbol == "trash" {
            p.danger
        } else if active {
            p.accent
        } else {
            p.text
        };
        let surface = div()
            .id(SharedString::from(format!("action-row-{action:?}")))
            .w_full()
            .min_h(px(46.))
            .px_3()
            .py_2()
            .rounded_lg()
            .bg(rgb(if active { p.soft } else { p.raised }))
            .flex()
            .items_center()
            .gap_3()
            .when(enabled, |row| row.hover(move |style| style.bg(rgb(p.soft))))
            .child(toggle_icon(symbol, color, active).flex_shrink_0())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_color(rgb(color))
                    .text_size(px(12.))
                    .child(label.to_owned()),
            );
        self.clickable(surface, action, enabled, cx)
            .into_any_element()
    }

    fn icon_button(
        &self,
        name: &'static str,
        label: &str,
        action: Action,
        active: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        self.icon_button_state(name, label, action, active, true, cx)
    }

    fn icon_button_state(
        &self,
        name: &'static str,
        label: &str,
        action: Action,
        active: bool,
        enabled: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let p = self.palette;
        let color = if name == "trash" {
            p.danger
        } else if active {
            p.accent
        } else {
            p.muted
        };
        let hint = label.to_owned();
        let surface = div()
            .id(SharedString::from(format!("icon-{action:?}")))
            .size(px(40.))
            .flex_shrink_0()
            .rounded_lg()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgb(if active { p.soft } else { p.panel }))
            .group_hover("browse-row", move |style| style.bg(rgb(p.raised)))
            .when(enabled, |button| {
                button.hover(move |style| style.bg(rgb(p.soft)))
            })
            // The tooltip stays on a disabled button: it names the control.
            .tooltip(move |_, cx| cx.new(|_| Hint(hint.clone())).into())
            .child(toggle_icon(name, color, active));
        self.clickable(surface, action, enabled, cx)
            .into_any_element()
    }
    fn navigation(&self, bottom: bool, cx: &Context<Self>) -> AnyElement {
        let p = self.palette;
        let mut nav = div().flex().gap_1();
        nav = if bottom {
            nav.h(px(70.))
                .flex_shrink_0()
                .px_3()
                .py_2()
                .border_t_1()
                .border_color(rgb(p.line))
                .bg(rgb(p.panel))
        } else {
            nav.flex_col().py_3()
        };
        for (page, name, label) in [
            (Page::Player, "radio", "Player"),
            (Page::Library, "library", "Library"),
            (Page::Playlists, "playlist", "Playlists"),
            (Page::Settings, "settings", "Settings"),
        ] {
            let active = self.page == page;
            let label_size = px(if bottom { 10. } else { 12. });
            let surface = div()
                .id(SharedString::from(format!("nav-{page:?}")))
                .flex()
                .items_center()
                .gap_2()
                .p_3()
                .rounded_lg()
                .bg(rgb(if active { p.soft } else { p.panel }))
                .text_color(rgb(if active { p.accent } else { p.muted }))
                .text_size(label_size)
                .hover(move |style| style.bg(rgb(if active { p.soft } else { p.raised })));
            let mut button = self.clickable(surface, Action::Page(page), true, cx);
            if bottom {
                button = button
                    .flex_1()
                    .min_w_0()
                    .flex_col()
                    .justify_center()
                    .py_1();
            }
            nav = nav.child(
                button
                    .child(icon(name, if active { p.accent } else { p.muted }))
                    .child(label),
            );
        }
        nav.into_any_element()
    }
    fn section_title(&self, title: &str, subtitle: Option<String>) -> AnyElement {
        let p = self.palette;
        let mut head = div().flex().flex_col().gap_1().mb_4().child(
            div()
                .text_size(px(25.))
                .font_weight(FontWeight::BOLD)
                .child(title.to_owned()),
        );
        if let Some(subtitle) = subtitle {
            head = head.child(
                div()
                    .text_color(rgb(p.muted))
                    .text_size(px(12.))
                    .child(subtitle),
            );
        }
        head.into_any_element()
    }
    fn empty(&self, title: &str) -> AnyElement {
        let p = self.palette;
        div()
            .py_10()
            .px_4()
            .rounded_xl()
            .bg(rgb(p.panel))
            .flex()
            .flex_col()
            .gap_3()
            .items_center()
            .text_color(rgb(p.muted))
            .child(icon("radio", p.muted).size(px(36.)))
            .child(title.to_owned())
            .into_any_element()
    }
    fn content_view(&mut self, cx: &mut Context<Self>) -> AnyElement {
        match self.page {
            Page::Player => self.queue_view(cx),
            Page::Library => self.library_view(cx),
            Page::Playlists => self.playlists_view(cx),
            Page::Settings => self.settings_view(cx),
        }
    }
    fn channel_favorite_button(&self, channel: &Channel, cx: &Context<Self>) -> AnyElement {
        self.icon_button(
            "star",
            if channel.favorite {
                "Remove channel from favorites"
            } else {
                "Favorite channel"
            },
            Action::FavoriteChannel(channel.id.clone()),
            channel.favorite,
            cx,
        )
    }

    fn clickable_row(&self, action: Action, active: bool, cx: &Context<Self>) -> Stateful<Div> {
        let p = self.palette;
        let surface = div()
            .id(SharedString::from(format!("row-{action:?}")))
            .group("browse-row")
            .w_full()
            .mb_2()
            .rounded_xl()
            .bg(rgb(if active { p.soft } else { p.panel }))
            .hover(move |style| style.bg(rgb(p.raised)));
        self.clickable(surface, action, true, cx)
    }

    fn channel_row(&self, channel: &Channel, management: bool, cx: &Context<Self>) -> AnyElement {
        let p = self.palette;
        let action = if management {
            Action::ManageChannel(channel.id.clone())
        } else {
            Action::Channel(channel.id.clone())
        };
        self.clickable_row(action, false, cx)
            .px_3()
            .py_2()
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .min_h(px(54.))
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .size(px(42.))
                            .flex_shrink_0()
                            .rounded_lg()
                            .bg(rgb(p.soft))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon("library", p.accent)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .truncate()
                                    .child(channel.name.clone()),
                            )
                            .child(
                                div()
                                    .mt_1()
                                    .text_size(px(11.))
                                    .text_color(rgb(p.muted))
                                    .truncate()
                                    .child(if management {
                                        // The management list also tells
                                        // how current each channel is.
                                        format!(
                                            "{} · {}",
                                            count_label(channel.video_count, "track"),
                                            channel_status(channel)
                                        )
                                    } else {
                                        count_label(channel.video_count, "track")
                                    }),
                            ),
                    ),
            )
            .child(self.channel_favorite_button(channel, cx))
            .when(management, |row| {
                row.child(self.icon_button_state(
                    "refresh",
                    if self.indexing() {
                        "Indexing is already running"
                    } else {
                        "Refresh channel"
                    },
                    Action::Index(Some(channel.id.clone())),
                    false,
                    !self.indexing(),
                    cx,
                ))
                // The library rejects channel removal during an index run.
                .child(self.icon_button_state(
                    "trash",
                    if self.indexing() {
                        "Wait for indexing to finish"
                    } else {
                        "Remove channel"
                    },
                    Action::RemoveChannel(channel.id.clone()),
                    false,
                    !self.indexing(),
                    cx,
                ))
            })
            .when(!management, |row| {
                row.child(self.icon_button(
                    "more",
                    "Manage channel",
                    Action::ManageChannel(channel.id.clone()),
                    false,
                    cx,
                ))
            })
            .into_any_element()
    }

    fn queue_view(&self, cx: &Context<Self>) -> AnyElement {
        let p = self.palette;
        // The spinning record repaints independently of queue changes. Keep one
        // resolved snapshot and build row elements only for the visible range.
        let tracks = self.upcoming.get_or_init(|| {
            domain::upcoming_tracks(
                self.queue_videos(),
                self.current.as_ref().map(|v| v.id.as_str()),
                self.repeat() != RepeatMode::Off,
            )
            .into()
        });
        let panel = div()
            .flex()
            .flex_col()
            .min_w_0()
            .overflow_hidden()
            .px_5()
            .pb_2()
            .when(self.effective_compact, |panel| {
                panel.flex_1().min_h(px(80.))
            })
            .when(!self.effective_compact, |panel| panel.size_full().pt_5())
            .child(
                div()
                    .flex_shrink_0()
                    .pb_2()
                    .text_size(px(if self.effective_compact { 15. } else { 25. }))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Queue"),
            );
        if tracks.is_empty() {
            return panel
                .child(
                    div()
                        .text_size(px(12.))
                        .text_color(rgb(p.muted))
                        .child("No more tracks"),
                )
                .into_any_element();
        }
        let tracks = Rc::clone(tracks);
        panel
            .child(
                uniform_list(
                    ("player-queue", self.load_generation),
                    tracks.len(),
                    cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                        range
                            .map(|index| this.queue_row(&tracks[index], cx))
                            .collect()
                    }),
                )
                .flex_1()
                .min_h_0()
                .w_full(),
            )
            .into_any_element()
    }

    fn queue_row(&self, video: &Video, cx: &Context<Self>) -> AnyElement {
        let p = self.palette;
        let duration = if video.live_status == "live" {
            Some("LIVE".into())
        } else {
            (video.duration > 0).then(|| length_label(video.duration))
        };
        let row = self
            .clickable_row(Action::Queue(video.id.clone()), false, cx)
            .mb_0()
            .h_full()
            .px_3()
            .flex()
            .items_center()
            .gap_3()
            .bg(rgb(p.raised))
            .hover(move |style| style.bg(rgb(p.soft)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(13.))
                    .line_clamp(2)
                    .child(video.title.clone()),
            )
            .when_some(duration, |row, label| {
                row.child(
                    div()
                        .flex_shrink_0()
                        .text_size(px(11.))
                        .text_color(rgb(p.muted))
                        .child(label),
                )
            });
        div().h(px(52.)).pb_1().child(row).into_any_element()
    }

    fn playback_matches_current(&self) -> bool {
        self.current.as_ref().is_some_and(|video| {
            video.id == self.playback.video_id && self.playback.generation == self.load_generation
        })
    }

    fn loading_current(&self) -> bool {
        // A load is pending before the worker has published its first snapshot.
        self.current.is_some()
            && (self.load_generation > self.playback.generation
                || self.playback_matches_current() && self.playback.state == PlaybackState::Loading)
    }

    fn is_live(&self) -> bool {
        self.current
            .as_ref()
            .is_some_and(|video| video.live_status == "live")
            || self.playback_matches_current() && self.playback.is_live
    }

    fn can_seek(&self) -> bool {
        !self.quitting
            && self.playback_matches_current()
            && !self.is_live()
            && self
                .current
                .as_ref()
                .is_none_or(|video| video.live_status != "upcoming")
            && self.playback.seekable
            && self.playback.duration.is_finite()
            && self.playback.duration > 0.
            && matches!(
                self.playback.state,
                PlaybackState::Playing | PlaybackState::Paused
            )
    }

    fn vinyl_can_animate(&self) -> bool {
        !self.quitting
            && self.desktop.borrow().visible()
            && self.desktop.borrow().animations_enabled()
            && self.dialog.is_none()
            && (!self.effective_compact || self.page == Page::Player)
            && !self.video_visible()
            && self.playback_matches_current()
            && self.playback.state == PlaybackState::Playing
    }

    // A notice does not hide the video: it sits above the stage, and the
    // stage canvas keeps the native surface clipped below it.
    fn video_visible(&self) -> bool {
        self.settings.video_visible
            && !self.quitting
            && self.dialog.is_none()
            && (!self.effective_compact || self.page == Page::Player)
            && self.playback_matches_current()
            && self.playback.has_video
            && matches!(
                self.playback.state,
                PlaybackState::Playing | PlaybackState::Paused
            )
    }

    fn player_view(&self, cx: &Context<Self>) -> AnyElement {
        let p = self.palette;
        let title = self
            .current
            .as_ref()
            .map(|v| v.title.clone())
            .unwrap_or_else(|| "No track selected".into());
        let channel = self
            .current
            .as_ref()
            .map(|v| channel_name(&self.library, v))
            .unwrap_or_default();
        let desktop = self.desktop.clone();
        let show = self.video_visible();
        let show_seek = self.stage_hovered && self.can_seek() && self.dialog.is_none();
        // The reason for a failure stays readable under the title after the
        // notice has expired.
        let failed = self.playback_matches_current() && self.playback.state == PlaybackState::Error;
        let status = if self.loading_current() {
            Some("Connecting…".to_owned())
        } else if failed {
            Some(
                self.playback
                    .error
                    .clone()
                    .unwrap_or_else(|| "Unavailable".into()),
            )
        } else {
            None
        };
        // While a notice is shown the native video starts below it.
        let clip_top = self.notice.is_some().then_some(NOTICE_BOTTOM);
        let mut stage = div()
            .relative()
            .h(px(200.))
            .w_full()
            .flex_shrink_0()
            .rounded_xl()
            .overflow_hidden()
            .bg(linear_gradient(
                145.,
                linear_color_stop(rgb(0x51466a), 0.),
                linear_color_stop(rgb(0x2c2f47), 1.),
            ))
            .flex()
            .items_center()
            .justify_center();
        if !show {
            let motion = self.vinyl_motion.clone();
            let animation_allowed = self.vinyl_can_animate();
            stage = stage.child(
                canvas(
                    |bounds, window, _| bounds.intersects(&window.content_mask().bounds),
                    move |bounds, visible, window, cx| {
                        let mut clock = motion.borrow_mut();
                        clock.set_running(animation_allowed && visible);
                        if visible {
                            paint_vinyl(bounds, clock.angle(), window, cx);
                            if clock.started.is_some() && !clock.frame_pending {
                                // The disc takes 25 seconds per turn. Schedule at most
                                // 24 animation frames/s, independently of monitor refresh.
                                clock.frame_pending = true;
                                let view = window.current_view();
                                let motion = motion.clone();
                                let timer =
                                    cx.background_executor().timer(Duration::from_millis(42));
                                cx.spawn(async move |cx| {
                                    timer.await;
                                    let mut clock = motion.borrow_mut();
                                    clock.frame_pending = false;
                                    let running = clock.started.is_some();
                                    drop(clock);
                                    if running {
                                        let _ = cx.update(|cx| cx.notify(view));
                                    }
                                })
                                .detach();
                            }
                        }
                    },
                )
                .size_full(),
            );
        }
        stage = stage.child(
            canvas(
                move |bounds, window, _| {
                    let clip = window.content_mask().bounds;
                    let top = f32::from(clip.origin.y);
                    let bottom = top + f32::from(clip.size.height);
                    let top = clip_top.map_or(top, |limit| top.max(limit));
                    let _ = desktop.borrow_mut().set_stage_bounds(
                        [
                            f32::from(bounds.origin.x),
                            f32::from(bounds.origin.y),
                            f32::from(bounds.size.width),
                            f32::from(bounds.size.height),
                        ],
                        [
                            f32::from(clip.origin.x),
                            top,
                            f32::from(clip.size.width),
                            (bottom - top).max(0.),
                        ],
                        show,
                        show_seek,
                    );
                },
                |_, _, _, _| {},
            )
            .absolute()
            .size_full(),
        );
        if show_seek {
            let mut controls = div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_between();
            for (symbol, seconds) in [("seek-back", -15), ("seek-forward", 15)] {
                // The stage keeps its dark gradient in both themes, so these
                // buttons use fixed colors that read on it.
                let surface = div()
                    .id(symbol)
                    .size(px(SEEK_BUTTON_SIZE))
                    .flex_shrink_0()
                    .rounded_full()
                    .bg(rgb(0x282333))
                    .flex()
                    .items_center()
                    .justify_center()
                    .hover(|style| style.bg(rgb(0x544767)))
                    .active(|style| style.bg(rgb(0x66547e)))
                    .child(icon(symbol, 0xf4efff).size(px(35.)));
                let button = self.clickable(surface, Action::SeekBy(seconds), true, cx);
                controls = controls.child(
                    div()
                        .w(relative(SEEK_SIDE_FRACTION))
                        .min_w(px(SEEK_BUTTON_SIZE))
                        .flex()
                        .justify_center()
                        .child(button),
                );
            }
            stage = stage.child(controls);
        }
        let details = div()
            .id("player-scroll")
            .when(self.effective_compact, |details| {
                details.max_h(relative(0.6))
            })
            .when(!self.effective_compact, |details| details.flex_1())
            .min_h_0()
            .overflow_y_scroll()
            .px_5()
            .py_4()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(p.muted))
                            .child("NOW PLAYING"),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .when_some(self.current.as_ref(), |links, video| {
                                links.child(self.icon_button(
                                    "share",
                                    "Open on YouTube",
                                    Action::OpenYoutube(video.id.clone()),
                                    false,
                                    cx,
                                ))
                            })
                            .child(self.icon_button(
                                "video",
                                "Show or hide video",
                                Action::VideoToggle,
                                self.settings.video_visible,
                                cx,
                            )),
                    ),
            )
            .child(stage)
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(px(21.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .line_clamp(3)
                                    .child(title),
                            )
                            .when(!channel.is_empty(), |info| {
                                info.child(
                                    div()
                                        .mt_2()
                                        .text_size(px(12.))
                                        .text_color(rgb(p.muted))
                                        .truncate()
                                        .child(channel),
                                )
                            }),
                    )
                    .child(self.icon_button_state(
                        "heart",
                        if self.current.as_ref().is_some_and(|v| v.favorite) {
                            "Remove from favorites"
                        } else {
                            "Favorite"
                        },
                        Action::Favorite,
                        self.current.as_ref().is_some_and(|v| v.favorite),
                        self.current.is_some(),
                        cx,
                    ))
                    // Track actions sit next to the title they belong to; the
                    // transport row below holds playback controls only.
                    .child(self.icon_button_state(
                        "more",
                        "Manage track",
                        Action::EditVideo(
                            self.current
                                .as_ref()
                                .map(|video| video.id.clone())
                                .unwrap_or_default(),
                        ),
                        false,
                        self.current.is_some(),
                        cx,
                    )),
            )
            .when_some(status, |scroll, status| {
                scroll.child(
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(if failed { p.danger } else { p.accent }))
                        .line_clamp(4)
                        .child(status),
                )
            });
        div()
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(rgb(p.panel))
            .child(details)
            .when(self.effective_compact, |player| {
                player.child(self.queue_view(cx))
            })
            .child(self.controls(cx))
            .into_any_element()
    }
    fn slider(&self, volume: bool, cx: &Context<Self>) -> AnyElement {
        let p = self.palette;
        // Live streams expose no seek target, even when a DVR buffer reports a
        // duration. This branch has no focus, keyboard or pointer handlers.
        if !volume && !self.can_seek() {
            return div()
                .id("seek-disabled")
                .w_full()
                .h(px(24.))
                .flex()
                .items_center()
                .child(div().w_full().h(px(4.)).rounded_full().bg(rgb(p.line)))
                .into_any_element();
        }
        let value = if volume {
            self.settings.volume as f32 / 100.
        } else if self.playback.duration > 0. {
            (self.shown_position() / self.playback.duration).clamp(0., 1.) as f32
        } else {
            0.
        };
        // A muted volume slider keeps its level but loses the accent color.
        let fill = if volume && self.settings.muted {
            p.muted
        } else {
            p.accent
        };
        let entity = cx.entity().downgrade();
        div()
            .id(if volume {
                "volume-slider"
            } else {
                "seek-slider"
            })
            // The volume slider participates directly in its horizontal row.
            // A percentage-sized child inside an auto-width flex wrapper can
            // otherwise resolve to zero width during Taffy's intrinsic pass.
            .when(volume, |slider| slider.flex_1().min_w_0())
            .when(!volume, |slider| slider.w_full())
            .h(px(24.))
            .relative()
            .cursor_pointer()
            .flex()
            .items_center()
            .focusable()
            .when(self.tab_stops.get(), |slider| slider.tab_index(0))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                if this.quitting || !volume && !this.can_seek() {
                    return;
                }
                let delta = match event.keystroke.key.as_str() {
                    "left" | "down" => -5.,
                    "right" | "up" => 5.,
                    _ => return,
                };
                if volume {
                    this.set_volume_level(
                        (this.settings.volume as f64 + delta).clamp(0., 100.) as u8,
                    );
                    this.save_settings();
                } else {
                    let _ = this.player.seek_by(this.load_generation, delta);
                }
                cx.stop_propagation();
                cx.notify();
            }))
            // Only the press starts here. Movement and release are handled
            // for the whole window in render, see drag_slider and end_drag.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    if this.quitting || !volume && !this.can_seek() {
                        return;
                    }
                    if volume {
                        this.dragging_volume = true;
                    } else {
                        this.dragging_seek = true;
                    }
                    this.adjust_slider(volume, event.position.x);
                    cx.notify();
                }),
            )
            .when(volume, |slider| {
                // The wheel changes the volume in the same steps as the keys.
                slider.on_scroll_wheel(cx.listener(|this, event: &ScrollWheelEvent, _, cx| {
                    let delta = event.delta.pixel_delta(px(20.)).y;
                    if this.quitting || delta == px(0.) {
                        return;
                    }
                    let step: i16 = if delta > px(0.) { 5 } else { -5 };
                    this.set_volume_level((this.settings.volume as i16 + step).clamp(0, 100) as u8);
                    this.save_settings();
                    cx.stop_propagation();
                    cx.notify();
                }))
            })
            .child(
                div()
                    .w_full()
                    .h(px(4.))
                    .rounded_full()
                    .bg(rgb(p.line))
                    .child(
                        div()
                            .w(relative(value))
                            .h_full()
                            .rounded_full()
                            .bg(rgb(fill)),
                    ),
            )
            .child(
                div()
                    .absolute()
                    .left(relative(value))
                    .ml(px(-4.))
                    .size(px(9.))
                    .rounded_full()
                    .bg(rgb(fill)),
            )
            .child(
                canvas(
                    move |bounds, _, cx| {
                        let _ = entity.update(cx, |this, _| {
                            if volume {
                                this.volume_bounds = bounds
                            } else {
                                this.seek_bounds = bounds
                            }
                        });
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .into_any_element()
    }
    fn adjust_slider(&mut self, volume: bool, x: Pixels) {
        if self.quitting || !volume && !self.can_seek() {
            return;
        }
        let bounds = if volume {
            self.volume_bounds
        } else {
            self.seek_bounds
        };
        let ratio =
            (f32::from(x - bounds.left()) / f32::from(bounds.size.width).max(1.)).clamp(0., 1.);
        if volume {
            self.set_volume_level((ratio * 100.).round() as u8);
        } else {
            // Shown at once, applied on release by end_drag.
            self.seek_preview = Some(self.playback.duration * ratio as f64);
        }
    }
    fn controls(&self, cx: &Context<Self>) -> AnyElement {
        let p = self.palette;
        let live = self.is_live();
        let loading = self.loading_current();
        let playing =
            self.playback_matches_current() && self.playback.state == PlaybackState::Playing;
        let muted = self.settings.muted;
        let has_queue = self.current.is_some() && !self.queue.is_empty();
        div()
            .flex_shrink_0()
            .px_5()
            .pt_2()
            .pb_3()
            .bg(rgb(p.panel))
            .border_t_1()
            .border_color(rgb(p.line))
            .flex()
            .flex_col()
            .child(self.slider(false, cx))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .text_size(px(10.))
                    .text_color(rgb(p.muted))
                    .child(if live {
                        String::new()
                    } else {
                        time(self.shown_position())
                    })
                    .child(if live {
                        "LIVE".into()
                    } else {
                        time(self.playback.duration)
                    }),
            )
            .child(
                div()
                    .h(px(68.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(self.icon_button(
                        "shuffle",
                        "Shuffle",
                        Action::Shuffle,
                        self.settings.shuffle,
                        cx,
                    ))
                    // Previous and Next need a queue to move in.
                    .child(self.icon_button_state(
                        "previous",
                        "Previous",
                        Action::Previous,
                        false,
                        has_queue,
                        cx,
                    ))
                    .child(
                        self.clickable(
                            div()
                                .id("main-play")
                                .size(px(60.))
                                .flex_shrink_0()
                                .rounded_full()
                                .bg(rgb(p.accent))
                                .flex()
                                .items_center()
                                .justify_center()
                                .when(!loading, |button| {
                                    button.hover(move |style| style.bg(rgb(p.accent_hover)))
                                })
                                .tooltip(move |_, cx| {
                                    let label = if loading { "Connecting…" } else { "Play / pause" };
                                    cx.new(|_| Hint(label.into())).into()
                                })
                                .child(
                                    // The page background contrasts with the
                                    // accent in the dark and the light theme.
                                    icon(if playing { "pause" } else { "play" }, p.bg)
                                        .size(px(26.)),
                                ),
                            Action::Toggle,
                            !loading,
                            cx,
                        ),
                    )
                    .child(self.icon_button_state(
                        "next",
                        "Next",
                        Action::Next,
                        false,
                        has_queue,
                        cx,
                    ))
                    .child(self.icon_button(
                        if self.settings.repeat == RepeatMode::One {
                            "repeat-one"
                        } else {
                            "repeat"
                        },
                        self.settings.repeat.label(),
                        Action::Repeat,
                        self.settings.repeat != RepeatMode::Off,
                        cx,
                    )),
            )
            .child(
                div()
                    .flex()
                    .w_full()
                    .min_w_0()
                    .items_center()
                    .gap_2()
                    .text_color(rgb(p.muted))
                    .child(
                        self.clickable(
                            div()
                                .id("mute")
                                .size(px(28.))
                                .flex_shrink_0()
                                .rounded_lg()
                                .flex()
                                .items_center()
                                .justify_center()
                                .hover(move |style| style.bg(rgb(p.soft)))
                                .tooltip(move |_, cx| {
                                    cx.new(|_| Hint(if muted { "Unmute" } else { "Mute" }.into()))
                                        .into()
                                })
                                .child(
                                    icon(
                                        if muted { "volume-off" } else { "volume" },
                                        if muted { p.accent } else { p.muted },
                                    )
                                    .size(px(16.)),
                                ),
                            Action::Mute,
                            true,
                            cx,
                        ),
                    )
                    .child(self.slider(true, cx))
                    .child(
                        div()
                            .w(px(38.))
                            .flex_shrink_0()
                            .text_size(px(10.))
                            .child(if muted {
                                "Muted".to_owned()
                            } else {
                                format!("{}%", self.settings.volume)
                            }),
                    ),
            )
            .into_any_element()
    }
    fn mini_player(&self, cx: &Context<Self>) -> AnyElement {
        let p = self.palette;
        let loading = self.loading_current();
        let video = self.current.as_ref().unwrap();
        let channel = channel_name(&self.library, video);
        // A single shaped line travels only when it actually exceeds its clip.
        let elapsed = self.title_started.elapsed().as_secs_f32();
        let title_for_canvas = video.title.clone();
        let color = rgb(p.text);
        let overflow_state = self.marquee_overflow.clone();
        let reduced = !self.desktop.borrow().animations_enabled();
        div()
            .h(px(64.))
            .flex_shrink_0()
            .mx_3()
            .mb_2()
            .px_3()
            .py_2()
            .rounded_xl()
            .bg(rgb(p.raised))
            .flex()
            .items_center()
            .gap_2()
            .child(
                div()
                    .size(px(34.))
                    .rounded_lg()
                    .bg(rgb(p.soft))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(rgb(p.accent))
                    .child(icon("radio", p.accent)),
            )
            .child(
                div()
                    .id("mini-title-open")
                    .flex_1()
                    .min_w_0()
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.act(Action::Page(Page::Player), window, cx)
                    }))
                    .child(
                        div().h(px(20.)).w_full().overflow_hidden().child(
                            canvas(
                                |bounds, _, _| bounds,
                                move |bounds, _, window, cx| {
                                    let text: SharedString = title_for_canvas.into();
                                    let run = TextRun {
                                        len: text.len(),
                                        font: font("Segoe UI"),
                                        color: color.into(),
                                        background_color: None,
                                        underline: None,
                                        strikethrough: None,
                                    };
                                    let line = window.text_system().shape_line(
                                        text,
                                        px(12.),
                                        &[run],
                                        None,
                                    );
                                    let overflow = (f32::from(line.width)
                                        - f32::from(bounds.size.width))
                                    .max(0.);
                                    overflow_state.set(overflow > 0.);
                                    let travel = (overflow / 28.).max(2.2);
                                    let cycle = 2. * (1.5 + travel);
                                    let phase = elapsed % cycle;
                                    let offset = if overflow <= 0. || reduced {
                                        0.
                                    } else if phase < 1.5 {
                                        0.
                                    } else if phase < 1.5 + travel {
                                        overflow * (phase - 1.5) / travel
                                    } else if phase < 3. + travel {
                                        overflow
                                    } else {
                                        overflow * (1. - (phase - 3. - travel) / travel)
                                    };
                                    let _ = line.paint(
                                        point(bounds.left() - px(offset), bounds.top()),
                                        px(20.),
                                        window,
                                        cx,
                                    );
                                },
                            )
                            .size_full(),
                        ),
                    )
                    .when(!channel.is_empty(), |info| {
                        info.child(
                            div()
                                .truncate()
                                .text_size(px(10.))
                                .text_color(rgb(p.muted))
                                .child(channel),
                        )
                    }),
            )
            .child(self.icon_button_state(
                if self.playback_matches_current() && self.playback.state == PlaybackState::Playing {
                    "pause"
                } else {
                    "play"
                },
                if loading { "Connecting…" } else { "Play / pause" },
                Action::Toggle,
                false,
                !loading,
                cx,
            ))
            .child(self.icon_button("next", "Next", Action::Next, false, cx))
            .into_any_element()
    }
}

impl RadioApp {
    fn browse_rows(&mut self, cx: &App) -> Rc<[LibraryItem]> {
        let filter = LibraryFilter {
            view: self.navigation.current.clone(),
            search: self.search_input.read(cx).value().trim().to_lowercase(),
            sort: self.settings.channel_video_sort,
            show_hidden: self.show_hidden,
        };
        if let Some(previous) = &self.library_results
            && !previous.stale
            && previous.filter == filter
        {
            return previous.rows.clone();
        }

        let rows: Rc<[LibraryItem]> = match &self.navigation.current {
            LibraryView::Channels => domain::library_channels(&self.library, &filter.search)
                .into_iter()
                .map(LibraryItem::Channel)
                .collect(),
            LibraryView::Radio => self
                .radios(cx)
                .into_iter()
                .map(LibraryItem::Video)
                .collect(),
            LibraryView::Singles => domain::select_videos(&self.library, &self.selection(cx))
                .into_iter()
                .map(LibraryItem::Video)
                .collect(),
            LibraryView::Channel(_) => self
                .selected(cx)
                .into_iter()
                .map(LibraryItem::Video)
                .collect(),
        };
        // Keep the same visible item during background indexing. A new search,
        // tab or sort starts at the top and invalidates cached row heights.
        let offset = self.library_scroll.logical_scroll_top();
        let saved = self
            .library_results
            .is_none()
            .then(|| self.navigation.mark())
            .flatten();
        let anchor = self
            .library_results
            .as_ref()
            .filter(|old| {
                old.filter == filter && (offset.item_ix > 0 || offset.offset_in_item > px(0.))
            })
            .and_then(|old| old.rows.get(offset.item_ix))
            .map(|row| (row.id(), offset.item_ix, offset.offset_in_item))
            .or_else(|| {
                let mark = saved?;
                Some((mark.top_id.as_deref()?, mark.index, px(mark.inset.max(0.))))
            });
        self.library_scroll.reset(rows.len());
        if let Some((id, previous_index, inset)) = anchor
            && !rows.is_empty()
        {
            let index = rows
                .iter()
                .position(|row| row.id() == id)
                .unwrap_or_else(|| previous_index.min(rows.len() - 1));
            self.library_scroll.scroll_to(ListOffset {
                item_ix: index,
                offset_in_item: inset,
            });
        }
        self.library_results = Some(LibraryResults {
            filter,
            rows: rows.clone(),
            stale: false,
        });
        rows
    }

    fn library_view(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette;
        let rows = self.browse_rows(cx);
        let mut tabs = div().flex().gap_2().mb_4();
        for (tab, label) in [
            (LibraryView::Channels, "Channels"),
            (LibraryView::Singles, "Individual videos"),
            (LibraryView::Radio, "Radio"),
        ] {
            let active = self.navigation.current == tab
                || tab == LibraryView::Channels && self.navigation.current.channel().is_some();
            tabs = tabs.child(self.button(label, Action::Tab(tab), active, cx));
        }
        let mut header = div()
            .flex_shrink_0()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(self.section_title("Library", None))
                    // One form on every tab: the link itself says whether
                    // a video or a channel is added.
                    .child(self.icon_button("plus", "Add video or channel", Action::Add, false, cx)),
            )
            .child(tabs);
        if let Some(id) = &self.add_to_playlist {
            let name = self
                .library
                .playlists
                .iter()
                .find(|playlist| &playlist.id == id)
                .map(|playlist| playlist.name.clone())
                .unwrap_or_default();
            header = header.child(
                div()
                    .mb_4()
                    .px_3()
                    .py_2()
                    .rounded_lg()
                    .bg(rgb(p.soft))
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.))
                            .truncate()
                            .child(format!("Add to {name}")),
                    )
                    .child(self.button("Done", Action::Playlist(id.clone()), true, cx)),
            );
        }
        let channel = self.navigation.current.channel().and_then(|id| {
            self.library
                .channels
                .iter()
                .find(|channel| channel.id == id)
        });
        if let Some(channel) = channel {
            header = header.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .mb_3()
                    .child(self.icon_button(
                        "back",
                        "All channels",
                        Action::Tab(LibraryView::Channels),
                        false,
                        cx,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font_weight(FontWeight::SEMIBOLD)
                            .line_clamp(2)
                            .child(channel.name.clone()),
                    )
                    .child(self.channel_favorite_button(channel, cx))
                    .child(self.icon_button_state(
                        "refresh",
                        if self.indexing() {
                            "Indexing is already running"
                        } else {
                            "Refresh channel"
                        },
                        Action::Index(Some(channel.id.clone())),
                        false,
                        !self.indexing(),
                        cx,
                    ))
                    .child(self.icon_button(
                        "more",
                        "Manage channel",
                        Action::ManageChannel(channel.id.clone()),
                        false,
                        cx,
                    )),
            );
        }
        header = header.child(div().mb_2().child(self.search_input.clone()));
        if self.navigation.current != LibraryView::Channels {
            let radio = self.navigation.current == LibraryView::Radio;
            let count = count_label(rows.len() as u64, if radio { "station" } else { "track" });
            let mut toolbar = div()
                .flex()
                .flex_wrap()
                .gap_2()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(p.muted))
                        .child(count),
                );
            if channel.is_some() {
                let label = match self.settings.channel_video_sort {
                    ChannelVideoSort::Name => "A–Z",
                    ChannelVideoSort::NameDescending => "Z–A",
                    ChannelVideoSort::Newest => "Newest first",
                    ChannelVideoSort::Oldest => "Oldest first",
                };
                toolbar = toolbar.child(self.button(label, Action::CycleChannelSort, true, cx));
            }
            header = header.child(toolbar.mb_2().child(self.button(
                "Show removed",
                Action::Hidden,
                self.show_hidden,
                cx,
            )));
        }
        let mut content = div()
            .id("library")
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .p_5()
            .when(!rows.is_empty(), |view| {
                view.on_scroll_wheel(cx.listener(|this, event: &ScrollWheelEvent, _, cx| {
                    let list = &this.library_scroll;
                    // The list handles its own viewport. Its fixed header and
                    // padding belong to the same pane but lie outside it.
                    if list.viewport_bounds().contains(&event.position) {
                        return;
                    }
                    let current = -list.scroll_px_offset_for_scrollbar().y;
                    let delta = event.delta.pixel_delta(px(20.)).y;
                    let target =
                        (current - delta).clamp(px(0.), list.max_offset_for_scrollbar().height);
                    if target != current {
                        list.scroll_by(target - current);
                        cx.notify();
                    }
                }))
            })
            .child(header);
        if rows.is_empty() {
            let message = if !self.search_input.read(cx).value().trim().is_empty() {
                "No matches"
            } else {
                match &self.navigation.current {
                    LibraryView::Channels => "No tracks indexed yet",
                    LibraryView::Singles => "Use + to add a video link",
                    LibraryView::Radio => "No live stations indexed",
                    LibraryView::Channel(_) => "No tracks",
                }
            };
            content = content.child(self.empty(message));
        } else {
            let items = list(
                self.library_scroll.clone(),
                cx.processor(move |this, index: usize, _, cx| {
                    let item = match &rows[index] {
                        LibraryItem::Channel(channel) => this.channel_row(channel, false, cx),
                        LibraryItem::Video(video) => this.track(video, None, cx),
                    };
                    div().w_full().child(item).into_any_element()
                }),
            )
            .flex_1()
            .min_h_0()
            .w_full();
            content = content.child(items);
        }
        content.into_any_element()
    }
    fn track(&self, video: &Video, playlist: Option<&str>, cx: &Context<Self>) -> AnyElement {
        let p = self.palette;
        let current = self.current.as_ref().is_some_and(|v| v.id == video.id);
        let id = video.id.clone();
        let library_row = self.page == Page::Library;
        let radio = library_row && self.navigation.current == LibraryView::Radio;
        let (glyph, label, play) = if library_row && (video.removed || video.blocked) {
            (
                "restore",
                "Restore",
                Action::RestoreVideo(id.clone()),
            )
        } else if radio
            && current
            && self.playback_matches_current()
            && matches!(
                self.playback.state,
                PlaybackState::Playing | PlaybackState::Paused
            )
        {
            if self.playback.state == PlaybackState::Playing {
                ("pause", "Pause station", Action::Toggle)
            } else {
                ("play", "Resume station", Action::Toggle)
            }
        } else if radio {
            ("play", "Play station", Action::Radio(id.clone()))
        } else {
            ("play", "Play", Action::Play(id.clone()))
        };
        let mut details = Vec::new();
        let channel = channel_name(&self.library, video);
        if !channel.is_empty() {
            details.push(channel);
        }
        if video.live_status == "live" {
            details.push("LIVE".into());
        } else if video.live_status == "upcoming" {
            details.push("Upcoming".into());
        } else if video.duration > 0 {
            details.push(length_label(video.duration));
        }
        if video.removed || video.blocked {
            details.push("removed".into());
        }
        let info = details.join(" · ");
        // While a playlist is being filled, each row shows whether the track
        // is already in it and toggles that membership.
        let fill_target = self.add_to_playlist.as_ref().map(|target| {
            let listed = self
                .library
                .playlists
                .iter()
                .any(|playlist| &playlist.id == target && playlist.items.contains(&video.id));
            (target.clone(), listed)
        });
        let (side_glyph, side_label, side_action, side_active) = match fill_target {
            Some((target, true)) => (
                "check",
                "In this playlist – remove",
                Action::Item(target, video.id.clone(), "remove".into()),
                true,
            ),
            Some((_, false)) => (
                "plus",
                "Add to playlist",
                Action::AddTrack(video.id.clone()),
                false,
            ),
            None => (
                "more",
                "Manage track",
                Action::EditVideo(video.id.clone()),
                false,
            ),
        };
        let surface = if library_row {
            self.clickable_row(play.clone(), current, cx)
        } else {
            div()
                .id(SharedString::from(format!("track-{id}")))
                .mb_2()
                .rounded_lg()
                .bg(rgb(if current { p.soft } else { p.panel }))
        };
        let mut row = surface.p_3().flex().flex_col().gap_2().child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .when(!library_row, |row| {
                    row.child(self.icon_button(glyph, label, play.clone(), current, cx))
                })
                .child(
                    div()
                        .id(SharedString::from(format!("title-{id}")))
                        .flex_1()
                        .min_w_0()
                        .when(!library_row, |title| {
                            title.cursor_pointer().on_click(cx.listener(
                                move |this, _, window, cx| this.act(play.clone(), window, cx),
                            ))
                        })
                        .child(
                            div()
                                .text_size(px(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .line_clamp(2)
                                .child(video.title.clone()),
                        )
                        .when(!info.is_empty(), |title| {
                            title.child(
                                div()
                                    .mt_1()
                                    .text_size(px(10.))
                                    .text_color(rgb(p.muted))
                                    .truncate()
                                    .child(info),
                            )
                        }),
                )
                .when(self.page == Page::Playlists && self.favorites, |row| {
                    row.child(self.icon_button(
                        "heart",
                        "Remove from favorites",
                        Action::FavoriteVideo(video.id.clone()),
                        true,
                        cx,
                    ))
                })
                .child(self.icon_button(
                    side_glyph,
                    side_label,
                    side_action,
                    side_active,
                    cx,
                )),
        );
        if let Some(playlist) = playlist {
            // Position in the stored order; the first entry cannot move up
            // and the last cannot move down.
            let order = self
                .library
                .playlists
                .iter()
                .find(|p| p.id == playlist && p.kind == "manual")
                .map(|p| {
                    (
                        p.items.iter().position(|id| id == &video.id),
                        p.items.len(),
                    )
                });
            let mut actions = div().flex().gap_2();
            if let Some((at, len)) = order {
                actions = actions
                    .child(self.button_state(
                        "Move up",
                        Action::Item(playlist.into(), video.id.clone(), "up".into()),
                        false,
                        at.is_some_and(|at| at > 0),
                        cx,
                    ))
                    .child(self.button_state(
                        "Move down",
                        Action::Item(playlist.into(), video.id.clone(), "down".into()),
                        false,
                        at.is_some_and(|at| at + 1 < len),
                        cx,
                    ));
            }
            row = row.child(actions.child(self.button(
                "Remove from playlist",
                Action::Item(playlist.into(), video.id.clone(), "remove".into()),
                false,
                cx,
            )));
        }
        row.into_any_element()
    }
    fn pagination(&self, total: usize, cx: &Context<Self>) -> AnyElement {
        self.pagination_at(
            total,
            30,
            self.page_index,
            (Action::PrevPage, Action::NextPage),
            cx,
        )
    }
    fn pagination_at(
        &self,
        total: usize,
        size: usize,
        page: usize,
        actions: (Action, Action),
        cx: &Context<Self>,
    ) -> AnyElement {
        let page = page.min(total.saturating_sub(1) / size);
        let mut row = div().flex().items_center().justify_between().gap_2().py_4();
        if page > 0 {
            row = row.child(self.button("Previous", actions.0, false, cx));
        }
        if total > size {
            row = row.child(format!("{} / {}", page + 1, total.div_ceil(size)));
        }
        if (page + 1) * size < total {
            row = row.child(self.button("Next", actions.1, false, cx));
        }
        row.into_any_element()
    }
    fn playlist_row(
        &self,
        title: &str,
        count: usize,
        favorites: bool,
        action: Action,
        cx: &Context<Self>,
    ) -> AnyElement {
        let p = self.palette;
        self.clickable_row(action, false, cx)
            .p_3()
            .min_h(px(74.))
            .flex()
            .items_center()
            .gap_3()
            .child(
                div()
                    .size(px(44.))
                    .flex_shrink_0()
                    .rounded_lg()
                    .bg(rgb(p.soft))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon(
                        if favorites {
                            "heart-filled"
                        } else {
                            "playlist"
                        },
                        p.accent,
                    )),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .truncate()
                            .child(title.to_owned()),
                    )
                    .child(
                        div()
                            .mt_1()
                            .text_size(px(11.))
                            .text_color(rgb(p.muted))
                            .child(count_label(count as u64, "track")),
                    ),
            )
            .child(icon("chevron", p.muted).flex_shrink_0())
            .into_any_element()
    }

    fn playlists_view(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let selected = self
            .playlist
            .as_ref()
            .and_then(|id| {
                self.library
                    .playlists
                    .iter()
                    .find(|playlist| &playlist.id == id)
            })
            .cloned();
        let favorites = self.favorite_list();
        if self.favorites && favorites.is_empty() {
            self.favorites = false;
        }
        let title = if self.favorites {
            "Favorites"
        } else {
            selected
                .as_ref()
                .map(|playlist| playlist.name.as_str())
                .unwrap_or("Playlists")
        };
        // The handle lets page, playlist and pagination changes start at the
        // top; the overview, a playlist and Favorites share this container.
        let mut content = div()
            .id("playlists-scroll")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.playlists_scroll)
            .p_5()
            .child(self.section_title(title, None));
        if self.favorites {
            content = content.child(div().mb_4().child(self.icon_button(
                "play",
                "Play favorites",
                Action::PlayFavorites,
                true,
                cx,
            )));
            self.page_index = self.page_index.min(favorites.len().saturating_sub(1) / 30);
            for video in favorites.iter().skip(self.page_index * 30).take(30) {
                content = content.child(self.track(video, None, cx));
            }
            content = content.child(self.pagination(favorites.len(), cx));
        } else if let Some(playlist) = selected {
            let mut actions = div()
                .flex()
                .items_center()
                .gap_2()
                .mb_4()
                .child(self.icon_button(
                    "play",
                    "Play playlist",
                    Action::PlayPlaylist(playlist.id.clone()),
                    true,
                    cx,
                ));
            if playlist.kind == "manual" {
                actions = actions.child(self.icon_button(
                    "plus",
                    "Add tracks",
                    Action::FillPlaylist,
                    false,
                    cx,
                ));
            }
            actions = actions
                .child(self.icon_button(
                    "edit",
                    "Rename playlist",
                    Action::EditPlaylist(playlist.id.clone()),
                    false,
                    cx,
                ))
                .child(self.button(
                    "Export",
                    Action::Export(Some(playlist.id.clone())),
                    false,
                    cx,
                ))
                .child(div().flex_1())
                .child(self.icon_button(
                    "trash",
                    "Remove playlist",
                    Action::DeletePlaylist(playlist.id.clone()),
                    false,
                    cx,
                ));
            content = content.child(actions);
            let videos = self.playlist_rows(&playlist.id);
            self.page_index = self.page_index.min(videos.len().saturating_sub(1) / 30);
            if videos.is_empty() {
                content = content.child(self.empty("No tracks yet"));
            }
            for video in videos.iter().skip(self.page_index * 30).take(30) {
                content = content.child(self.track(video, Some(&playlist.id), cx));
            }
            content = content.child(self.pagination(videos.len(), cx));
            if playlist.kind == "smart" && !playlist.excluded.is_empty() {
                // Tracks hidden from a smart playlist would otherwise be
                // gone for good: nothing else in the interface lists them.
                let p = self.palette;
                content = content.child(
                    div()
                        .mt_2()
                        .mb_3()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Hidden tracks"),
                );
                for id in &playlist.excluded {
                    let title = self
                        .library
                        .videos
                        .iter()
                        .find(|video| &video.id == id)
                        .map(|video| video.title.clone())
                        .unwrap_or_else(|| format!("YouTube · {id}"));
                    content = content.child(
                        div()
                            .mb_2()
                            .p_3()
                            .rounded_lg()
                            .bg(rgb(p.panel))
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(12.))
                                    .text_color(rgb(p.muted))
                                    .line_clamp(2)
                                    .child(title),
                            )
                            .child(self.button(
                                "Show in playlist again",
                                Action::Item(playlist.id.clone(), id.clone(), "restore".into()),
                                false,
                                cx,
                            )),
                    );
                }
            }
        } else {
            content = content.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .mb_4()
                    .child(self.icon_button(
                        "plus",
                        "Create playlist",
                        Action::NewPlaylist,
                        true,
                        cx,
                    ))
                    .child(self.button("Import", Action::Import, false, cx))
                    .child(self.button("Export", Action::Export(None), false, cx)),
            );
            if !favorites.is_empty() {
                content = content.child(self.playlist_row(
                    "Favorites",
                    favorites.len(),
                    true,
                    Action::Favorites,
                    cx,
                ));
            }
            if self.library.playlists.is_empty() && favorites.is_empty() {
                content = content.child(self.empty("No playlists yet"));
            }
            for playlist in &self.library.playlists {
                content = content.child(self.playlist_row(
                    &playlist.name,
                    self.playlist_count(&playlist.id),
                    false,
                    Action::Playlist(playlist.id.clone()),
                    cx,
                ));
            }
        }
        content.into_any_element()
    }
    fn setting_row(
        &self,
        label: &str,
        value: &str,
        action: Action,
        active: bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        div()
            .py_3()
            .border_b_1()
            .border_color(rgb(self.palette.line))
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .child(div().flex_1().min_w_0().child(label.to_owned()))
            .child(self.button(value, action, active, cx))
            .into_any_element()
    }
    fn settings_view(&self, cx: &Context<Self>) -> AnyElement {
        let p = self.palette;
        let yn = |v| if v { "On" } else { "Off" };
        let version = format!("still. {}", env!("CARGO_PKG_VERSION"));
        // The button stays in place in every state and is only disabled while
        // a check or download runs. Removing it changed the row's height and
        // moved everything below it.
        let (update_label, update_button, update_enabled) = match &self.updates.status {
            UpdateStatus::Idle => (version, "Check for updates", true),
            UpdateStatus::Checking => (
                format!("{version} · Checking…"),
                "Check for updates",
                false,
            ),
            UpdateStatus::Current => (
                format!("{version} · Up to date"),
                "Check for updates",
                true,
            ),
            UpdateStatus::Available(pkg) => (
                format!("Update to {}", pkg.version),
                "Install & restart",
                true,
            ),
            UpdateStatus::Downloading => ("Preparing update…".into(), "Install & restart", false),
            UpdateStatus::Ready(_) => ("Update ready".into(), "Restart", true),
            UpdateStatus::Failed(_) => (version, "Check again", true),
        };
        div()
            .id("settings-scroll")
            .size_full()
            .overflow_y_scroll()
            .p_5()
            .child(self.section_title("Settings", None))
            .child(div().mb_4().child(self.action_row(
                "Manage channels",
                "library",
                Action::ManageChannels,
                false,
                cx,
            )))
            .child(self.setting_row(
                "Appearance",
                match self.settings.theme.as_str() {
                    "light" => "Light",
                    "dark" => "Dark",
                    _ => "System",
                },
                Action::Setting("theme"),
                false,
                cx,
            ))
            .child(self.setting_row(
                "Always on top",
                yn(self.settings.always_on_top),
                Action::Setting("top"),
                self.settings.always_on_top,
                cx,
            ))
            .child(
                div()
                    .mt_6()
                    .mb_2()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("YouTube playback"),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(p.muted))
                    .child(if self.session_saved {
                        "Session saved for this Windows user"
                    } else {
                        "No saved session"
                    }),
            )
            .child(
                div()
                    .mt_2()
                    .text_size(px(12.))
                    .text_color(rgb(p.muted))
                    .child("Cookies grant account access. YouTube may restrict accounts used with yt-dlp."),
            )
            .child(
                div()
                    .mt_3()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(self.button_state(
                        "Import cookies.txt",
                        Action::ImportSession,
                        true,
                        !self.session_busy,
                        cx,
                    ))
                    .child(self.button_state(
                        "Forget session",
                        Action::ForgetSession,
                        false,
                        self.session_saved && !self.session_busy,
                        cx,
                    )),
            )
            .child(
                div()
                    .mt_6()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Channel indexing"),
            )
            .child(self.setting_row(
                "Method",
                if self.settings.index_backend == "api" {
                    "YouTube API"
                } else {
                    "yt-dlp"
                },
                Action::Setting("index"),
                false,
                cx,
            ))
            .child(self.setting_row(
                "Items per section",
                &if self.settings.max_videos == 0 {
                    "All".into()
                } else {
                    self.settings.max_videos.to_string()
                },
                Action::Setting("limit"),
                false,
                cx,
            ))
            .child(self.setting_row(
                "Include streams",
                yn(self.settings.include_live),
                Action::Setting("live"),
                self.settings.include_live,
                cx,
            ))
            .child(
                div()
                    .mt_6()
                    .mb_2()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Optional YouTube API"),
            )
            .child(
                div()
                    .mb_3()
                    .text_size(px(11.))
                    .text_color(rgb(p.muted))
                    .child(if self.library.key_configured {
                        "API key saved"
                    } else {
                        "yt-dlp works without an API key."
                    }),
            )
            .child(self.key_input.clone())
            .child(
                div()
                    .mt_3()
                    .flex()
                    .gap_2()
                    .child(self.button_state(
                        "Save",
                        Action::SaveKey,
                        true,
                        !self.key_input.read(cx).value().trim().is_empty(),
                        cx,
                    ))
                    .child(self.button_state(
                        "Delete key",
                        Action::ClearKey,
                        false,
                        self.library.key_configured,
                        cx,
                    )),
            )
            .child(
                div()
                    .mt_6()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Data folder"),
            )
            .child(
                div()
                    .mt_2()
                    .text_size(px(11.))
                    .text_color(rgb(p.muted))
                    .child(self.library.data_directory.clone()),
            )
            .child(
                div()
                    .mt_5()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .text_size(px(13.))
                            .child(update_label),
                    )
                    .child(self.button_state(
                        update_button,
                        Action::Update,
                        false,
                        update_enabled,
                        cx,
                    )),
            )
            .child(self.setting_row(
                "GPL-3.0-only · No warranty",
                "Export licenses",
                Action::ExportLicenses,
                false,
                cx,
            ))
            .when_some(
                match &self.updates.status {
                    UpdateStatus::Failed(msg) => Some(msg),
                    _ => None,
                },
                |view, msg| {
                    view.child(
                        div()
                            .mt_2()
                            .text_size(px(11.))
                            .text_color(rgb(p.muted))
                            .child(msg.clone()),
                    )
                },
            )
            // Closing the window only hides it in the tray; until now the
            // tray menu was the only way to end the application.
            .child(
                div()
                    .mt_6()
                    .pt_4()
                    .border_t_1()
                    .border_color(rgb(p.line))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(11.))
                            .text_color(rgb(p.muted))
                            .child("Closing the window keeps still. playing in the tray."),
                    )
                    .child(self.button("Quit still.", Action::Quit, false, cx)),
            )
            .into_any_element()
    }
    fn dialog_view(&self, window: &Window, cx: &Context<Self>) -> AnyElement {
        let p = self.palette;
        let dialog = self.dialog.clone().unwrap();
        let title: String;
        let mut elements: Vec<AnyElement> = vec![];
        // Forms can only be confirmed once something was entered. Enter in
        // the field confirms as well, see the InputSubmitted subscription.
        let filled = !self.name_input.read(cx).value().trim().is_empty();
        let idle = !self.indexing();
        match dialog {
            Dialog::Playlist(id, _) => {
                title = if id.is_some() {
                    "Rename playlist"
                } else {
                    "New playlist"
                }
                .into();
                elements.push(self.name_input.clone().into_any_element());
                elements.push(self.button_state("Save", Action::SaveDialog, true, filled, cx));
            }
            Dialog::Add => {
                title = "Add to library".into();
                // The form names what it recognized, so it is clear what the
                // button will add before it is pressed.
                let link = crate::input::link(self.name_input.read(cx).value());
                let hint = match &link {
                    // Say what is wrong with the text as soon as there is some.
                    Err(error) if filled => error.to_string(),
                    Err(_) => "Paste a YouTube video link, a channel link or an @handle.".to_string(),
                    Ok(Link::Video(_)) => "Video link recognized.".to_string(),
                    Ok(Link::Channel(_)) if !idle => {
                        "Channels can be added again when indexing has finished.".to_string()
                    }
                    Ok(Link::Channel(url)) => format!(
                        "Channel recognized: {}",
                        url.rsplit('/').next().unwrap_or_default()
                    ),
                };
                let link = link.ok();
                elements.push(self.name_input.clone().into_any_element());
                elements.push(
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(p.muted))
                        .child(hint)
                        .into_any_element(),
                );
                elements.push(match link {
                    // A video can be kept or just listened to once.
                    Some(Link::Video(_)) => div()
                        .flex()
                        .gap_2()
                        .child(self.button_state("Save video", Action::SaveDialog, true, true, cx))
                        .child(self.button_state("Play", Action::PlayLink, false, true, cx))
                        .into_any_element(),
                    Some(Link::Channel(_)) => {
                        self.button_state("Add channel", Action::SaveDialog, true, idle, cx)
                    }
                    None => self.button_state("Add", Action::SaveDialog, true, false, cx),
                });
            }
            Dialog::Channels => {
                title = "Manage channels".into();
                elements.push(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        // The shared add form explains itself while an index
                        // is running. Refreshing waits for that run: only one
                        // exists at a time.
                        .child(self.icon_button("plus", "Add channel or video", Action::Add, true, cx))
                        .child(self.icon_button_state(
                            "refresh",
                            if idle {
                                "Refresh active channels"
                            } else {
                                "Indexing is already running"
                            },
                            Action::Index(None),
                            false,
                            idle,
                            cx,
                        ))
                        .child(self.button_state(
                            "Full refresh",
                            Action::IndexFull(None),
                            false,
                            idle,
                            cx,
                        ))
                        .into_any_element(),
                );
                let mut channels = self.library.channels.clone();
                domain::sort_channels(&mut channels);
                let page = self
                    .dialog_page_index
                    .min(channels.len().saturating_sub(1) / 30);
                if channels.is_empty() {
                    elements.push(self.empty("No channels yet"));
                }
                for mut channel in channels.iter().skip(page * 30).take(30).cloned() {
                    channel.video_count = self
                        .library
                        .videos
                        .iter()
                        .filter(|video| {
                            video.channel_id.as_deref() == Some(channel.id.as_str())
                                && domain::can_play(video)
                        })
                        .count() as u64;
                    elements.push(self.channel_row(&channel, true, cx));
                }
                elements.push(self.pagination_at(
                    channels.len(),
                    30,
                    page,
                    (Action::DialogPrevPage, Action::DialogNextPage),
                    cx,
                ));
            }
            Dialog::ChannelActions(id) => {
                if let Some(channel) = self
                    .library
                    .channels
                    .iter()
                    .find(|channel| channel.id == id)
                {
                    title = channel.name.clone();
                    elements.push(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(p.muted))
                            .child(channel_status(channel))
                            .into_any_element(),
                    );
                    elements.push(self.action_row(
                        "Open on YouTube",
                        "external",
                        Action::OpenYoutubeChannel(channel.url.clone()),
                        false,
                        cx,
                    ));
                    elements.push(self.action_row(
                        "View tracks",
                        "library",
                        Action::Channel(id.clone()),
                        false,
                        cx,
                    ));
                    elements.push(self.action_row_state(
                        "Refresh",
                        "refresh",
                        Action::Index(Some(id.clone())),
                        false,
                        idle,
                        cx,
                    ));
                    elements.push(self.action_row_state(
                        "Rescan all tracks",
                        "refresh",
                        Action::IndexFull(Some(id.clone())),
                        false,
                        idle,
                        cx,
                    ));
                    if !idle {
                        elements.push(
                            div()
                                .text_size(px(11.))
                                .text_color(rgb(p.muted))
                                .child("Indexing is running. Refreshing and removing are available again when it has finished.")
                                .into_any_element(),
                        );
                    }
                    elements.push(self.setting_row(
                        "Include in full refresh",
                        if channel.enabled { "On" } else { "Off" },
                        Action::ToggleChannel(id.clone()),
                        channel.enabled,
                        cx,
                    ));
                    if let Some(error) = &channel.last_error {
                        elements.push(
                            div()
                                .text_size(px(11.))
                                .text_color(rgb(p.danger))
                                .child(error.clone())
                                .into_any_element(),
                        );
                    }
                    elements.push(self.action_row_state(
                        "Remove channel",
                        "trash",
                        Action::RemoveChannel(id),
                        false,
                        idle,
                        cx,
                    ));
                } else {
                    title = "Channel no longer available".into();
                }
            }
            Dialog::Confirm {
                title: heading,
                message,
                ..
            } => {
                title = heading;
                elements.push(
                    div()
                        .text_size(px(12.))
                        .text_color(rgb(p.muted))
                        .child(message)
                        .into_any_element(),
                );
                elements.push(self.action_row("Remove", "trash", Action::Confirm, true, cx));
            }
            Dialog::Video(id) => {
                elements.push(self.action_row(
                    "Open on YouTube",
                    "external",
                    Action::OpenYoutube(id.clone()),
                    false,
                    cx,
                ));
                if let Some(video) = self.library.videos.iter().find(|video| video.id == id) {
                    title = video.title.clone();
                    elements.push(self.action_row(
                        if video.favorite {
                            "Remove from favorites"
                        } else {
                            "Add to favorites"
                        },
                        "heart",
                        Action::FavoriteVideo(id.clone()),
                        video.favorite,
                        cx,
                    ));
                    if video.removed || video.blocked {
                        elements.push(self.action_row(
                            "Restore",
                            "restore",
                            Action::RestoreVideo(id.clone()),
                            false,
                            cx,
                        ));
                    } else {
                        elements.push(self.action_row(
                            "Remove from library",
                            "trash",
                            Action::RemoveVideo(id.clone()),
                            false,
                            cx,
                        ));
                    }
                } else {
                    // A link that is only being played. It can be kept from
                    // here instead of pasting the same link a second time.
                    title = self
                        .current
                        .as_ref()
                        .filter(|video| video.id == id)
                        .map(|video| video.title.clone())
                        .unwrap_or_else(|| "Direct link".into());
                    elements.push(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(p.muted))
                            .child("This track is not in your library yet.")
                            .into_any_element(),
                    );
                    elements.push(self.action_row(
                        "Save to library",
                        "plus",
                        Action::SaveVideo(id.clone()),
                        false,
                        cx,
                    ));
                    // A favorite needs no library entry; the store keeps the
                    // preference for the bare video.
                    elements.push(self.action_row(
                        "Add to favorites",
                        "heart",
                        Action::FavoriteVideo(id.clone()),
                        false,
                        cx,
                    ));
                }
                // Playlists accept library tracks and direct links alike.
                elements.push(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Playlists")
                        .into_any_element(),
                );
                for playlist in self
                    .library
                    .playlists
                    .iter()
                    .filter(|playlist| playlist.kind == "manual")
                {
                    // A check marks lists that already hold the track;
                    // choosing such a list takes the track out again.
                    let listed = playlist.items.contains(&id);
                    elements.push(self.action_row(
                        &playlist.name,
                        if listed { "check" } else { "plus" },
                        Action::AddToPlaylist(playlist.id.clone()),
                        listed,
                        cx,
                    ));
                }
                elements.push(self.action_row(
                    "New playlist",
                    "plus",
                    Action::NewPlaylist,
                    false,
                    cx,
                ));
            }
        }
        let contents = div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap_2()
                    .justify_between()
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(20.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .line_clamp(3)
                            .child(title),
                    )
                    // With a menu underneath, closing leads back to it.
                    .child(if self.dialog_stack.is_empty() {
                        self.icon_button("close", "Close", Action::CloseDialog, false, cx)
                    } else {
                        self.icon_button("back", "Back", Action::CloseDialog, false, cx)
                    }),
            )
            .children(elements);
        let sheet = div()
            .id("dialog-sheet")
            // The sheet takes focus when a dialog without a text field
            // opens, so Tab starts at its first control and Escape works.
            .track_focus(&self.dialog_focus)
            .track_scroll(&self.dialog_scroll)
            .w(if self.effective_compact {
                window.viewport_size().width
            } else {
                px(460.)
            })
            .max_h(window.viewport_size().height - px(64.))
            .p_5()
            .rounded_t_xl()
            .bg(rgb(p.panel))
            .border_1()
            .border_color(rgb(p.line))
            .shadow_lg()
            .overflow_y_scroll()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(contents);
        div()
            .id("dialog-backdrop")
            .occlude()
            .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
            .absolute()
            .inset_0()
            .bg(rgba(0x070612bb))
            .flex()
            .items_end()
            .justify_center()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    this.act(Action::CloseDialog, window, cx);
                }),
            )
            .child(sheet)
            .into_any_element()
    }
}

enum RootView {
    Ready(Entity<RadioApp>),
    Error(String),
}
impl Render for RootView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        match self {
            Self::Ready(app) => app.clone().into_any_element(),
            Self::Error(message) => div()
                .size_full()
                .p_6()
                .bg(rgb(0x171620))
                .text_color(rgb(0xf0edfa))
                .flex()
                .flex_col()
                .gap_5()
                .child(
                    div()
                        .text_size(px(24.))
                        .child("still. could not start"),
                )
                .child(message.clone())
                .child(
                    div()
                        .id("quit-error")
                        .p_3()
                        .rounded_lg()
                        .bg(rgb(0x574273))
                        .cursor_pointer()
                        .on_click(|_, _, cx| cx.quit())
                        .child("Quit"),
                )
                .into_any_element(),
        }
    }
}

pub fn run(state: AppState) -> Result<()> {
    let Some(instance) = crate::desktop::instance::Instance::acquire(&state.directory)? else {
        return Ok(());
    };
    let (events, desktop_events) = mpsc::channel();
    instance.listen(events.clone());
    let library = state.library()?;
    let settings = library.settings.clone();
    let mut navigation = state.db()?.navigation()?;
    let mut navigation_dirty = navigation.prune(&library.channels);
    if navigation
        .current
        .channel()
        .is_some_and(|id| !library.channels.iter().any(|c| c.id == id))
    {
        navigation.current = LibraryView::Channels;
        navigation_dirty = true;
    }
    Application::new()
        .with_assets(Icons)
        .run(move |cx: &mut App| {
            Input::bind_keys(cx);
            cx.on_window_closed(|cx| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            let bounds = Bounds::centered(
                None,
                size(px(if settings.compact { 430. } else { 1180. }), px(820.)),
                cx,
            );
            let result = cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: Some(TitlebarOptions {
                        title: Some("still.".into()),
                        appears_transparent: false,
                        ..Default::default()
                    }),
                    is_resizable: false,
                    ..Default::default()
                },
                move |window, cx| {
                    let initialize = (|| -> Result<(Rc<RefCell<Desktop>>, NativePlayer)> {
                        let handle = window.window_handle().map_err(|error| {
                            anyhow::anyhow!("Windows window handle unavailable: {error:?}")
                        })?;
                        let hwnd = match handle.as_raw() {
                            RawWindowHandle::Win32(handle) => handle.hwnd.get(),
                            _ => anyhow::bail!("This version requires Windows."),
                        };
                        let desktop = Rc::new(RefCell::new(Desktop::attach(
                            hwnd,
                            settings.compact,
                            events,
                        )?));
                        desktop
                            .borrow_mut()
                            .set_always_on_top(settings.always_on_top)?;
                        let player = NativePlayer::new(desktop.borrow().video_hwnd(), state.directory.clone())?;
                        // Muting survives a restart; the level itself is kept.
                        player.set_volume(if settings.muted { 0 } else { settings.volume })?;
                        Ok((desktop, player))
                    })();
                    let (desktop, player) = match initialize {
                        Ok(value) => value,
                        Err(error) => return cx.new(|_| RootView::Error(error.to_string())),
                    };
                    let (work, results) = worker(state.clone());
                    let revision = state.revision();
                    let close_desktop = desktop.clone();
                    let app = cx.new(|cx: &mut Context<RadioApp>| {
                        let name_input = cx.new(|cx| Input::new("Name", cx));
                        let mark = navigation.mark().cloned().unwrap_or_default();
                        let search_input = cx.new(|cx| {
                            let mut input =
                                Input::new(navigation.current.placeholder(), cx).searchable();
                            input.set(mark.search, cx);
                            input
                        });
                        let key_input =
                            cx.new(|cx| Input::new("YouTube API key", cx).secret());
                        let mut subscriptions = Vec::new();
                        // Typing changes what a view shows: search results,
                        // and whether a form's Save button is available.
                        for input in [&search_input, &name_input, &key_input] {
                            subscriptions.push(cx.subscribe(
                                input,
                                |_, _, _: &InputChanged, cx| {
                                    cx.notify();
                                },
                            ));
                        }
                        // Enter confirms the form its field belongs to.
                        subscriptions.push(cx.subscribe_in(
                            &name_input,
                            window,
                            |this: &mut RadioApp, _, _: &InputSubmitted, window, cx| {
                                if matches!(this.dialog, Some(Dialog::Playlist(..) | Dialog::Add)) {
                                    // See sync_dialog_focus: the release of
                                    // this Enter must not reach the opener.
                                    this.submitting = true;
                                    this.act(Action::SaveDialog, window, cx);
                                    this.submitting = false;
                                }
                            },
                        ));
                        subscriptions.push(cx.subscribe_in(
                            &key_input,
                            window,
                            |this: &mut RadioApp, _, _: &InputSubmitted, window, cx| {
                                this.act(Action::SaveKey, window, cx);
                            },
                        ));
                        let dialog_focus = cx.focus_handle();
                        let root_focus = cx.focus_handle();
                        window.focus(&root_focus);
                        let executor = cx.background_executor().clone();
                        cx.spawn(async move |this, cx| {
                            loop {
                                executor.timer(Duration::from_millis(80)).await;
                                if this.update(cx, |this, cx| this.tick(cx)).is_err() {
                                    break;
                                }
                            }
                        })
                        .detach();
                        let current = library
                            .videos
                            .iter()
                            .filter(|v| domain::can_play(v) && v.last_played > 0)
                            .max_by_key(|v| v.last_played)
                            .cloned();
                        let queue = current
                            .as_ref()
                            .map(|v| vec![v.id.clone()])
                            .unwrap_or_default();
                        let queue_radio = current.as_ref().is_some_and(|v| v.live_status == "live");
                        RadioApp {
                            session_saved: crate::session::saved(&state.directory),
                            session_busy: false,
                            state,
                            library,
                            settings,
                            effective_compact: true,
                            desktop,
                            desktop_events,
                            player,
                            playback: PlaybackSnapshot::default(),
                            work,
                            results,
                            revision,
                            refresh_pending: false,
                            quitting: false,
                            quit_error: None,
                            updates: Updates::default(),
                            install_on_quit: false,
                            page: Page::Player,
                            navigation,
                            navigation_dirty,
                            last_navigation_save: Instant::now(),
                            playlist: None,
                            favorites: false,
                            show_hidden: mark.hidden,
                            library_scroll: ListState::new(0, ListAlignment::Top, px(180.)),
                            library_results: None,
                            page_index: 0,
                            dialog_page_index: 0,
                            add_to_playlist: None,
                            current,
                            queue_source: queue.clone(),
                            queue,
                            queue_radio,
                            upcoming: OnceCell::new(),
                            playlist_cache: PlaylistCache::default(),
                            history: vec![],
                            failures: HashSet::new(),
                            load_generation: 0,
                            dialog: None,
                            dialog_stack: Vec::new(),
                            dialog_changed: false,
                            dialog_focus,
                            root_focus,
                            focus_before_dialog: None,
                            submitting: false,
                            focus_after_key_up: None,
                            tab_stops: Cell::new(true),
                            playlists_scroll: ScrollHandle::new(),
                            dialog_scroll: ScrollHandle::new(),
                            name_input,
                            search_input,
                            key_input,
                            _subscriptions: subscriptions,
                            notice: None,
                            marquee_overflow: Rc::new(Cell::new(false)),
                            vinyl_motion: Rc::new(RefCell::new(VinylMotion::default())),
                            last_position_save: Instant::now(),
                            last_ui_second: 0,
                            title_started: Instant::now(),
                            seek_bounds: Bounds::default(),
                            volume_bounds: Bounds::default(),
                            dragging_seek: false,
                            seek_preview: None,
                            seek_pending: None,
                            stage_hovered: false,
                            dragging_volume: false,
                            last_progress: (false, 0, 0),
                            palette: Palette::dark(),
                            input_palette: None,
                        }
                    });
                    let close_app = app.downgrade();
                    window.on_window_should_close(cx, move |_, cx| {
                        let _ = close_app.update(cx, |app, _| app.save_position());
                        let _ = close_desktop.borrow_mut().hide();
                        false
                    });
                    cx.new(|_| RootView::Ready(app))
                },
            );
            if let Err(error) = result {
                rfd::MessageDialog::new()
                    .set_title("still. — Startup error")
                    .set_description(format!(
                        "Could not open the window: {error}"
                    ))
                    .set_level(rfd::MessageLevel::Error)
                    .show();
                cx.quit();
            }
            cx.activate(true);
        });
    drop(instance);
    Ok(())
}
