use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use dv_cache::{Cache, path_key};
use dv_dragout::DragOutcome;
use dv_drives::{Drive, DriveEvent};
use dv_dupes::{HashJob, HashMsg, Hasher};
use dv_scan::{
    Bucket, Date, FileEntry, FileKind, PICKS, Progress, Project, ScanMsg, Stats, Tree,
    contact_sheet_picks, hash_candidates, scan_in_background,
};
use rune::{AppHandle, Image, ImageCache, TextEdit, Tx, Waker};

use crate::cache_ops::{CacheCmd, CacheMsg, CacheOps, ColorsMsg, Replies, SettingsMsg, StarsMsg};
use crate::collage::{Collage, live_path};
use crate::colors::{self, ColorIndex, ColorQuery, ColorResult};
use crate::info::{self, InfoMsg};
use crate::logging;
use crate::previews::{Pipeline, PreviewJob, PreviewMsg, Tier};
use crate::project::{ProjectModel, View, carry_shown, group_files, shot_range, show_more};
use crate::settings::Settings;
use crate::storage::{HashRun, HkKind, Recorded, StorageModel, settle};

/// Hashing threads for duplicate candidates; separate from the preview workers. Two, so the
/// hashing reads leave the drive mostly to the previews.
pub const HASH_WORKERS: usize = 2;

/// Demand-requested tiles kept in `thumbs` beyond the picks; older ones are evicted first.
pub const DEMAND_CAP: usize = 600;

/// Most color search results kept.
pub const COLOR_LIMIT: usize = 240;
/// Color results the grid shows before "Show all".
pub const COLOR_PAGE: usize = 60;
/// Most color results the grid builds tiles for (each "Show more" adds `COLOR_PAGE`), and the
/// results whose tiles are requested. The grid is not virtualized, so this bounds the per-frame
/// tile work; further results are counted in the header but not shown.
pub const COLOR_THUMBS: usize = 120;
/// Pointer travel from the press, in points, before a drag-out starts.
pub const DRAG_THRESHOLD: f32 = 6.0;
/// How long the tray shows the last drag's outcome ("Copied", skipped files, a failure), in
/// seconds.
pub const DRAG_NOTE_SECS: f64 = 3.0;
/// Seconds (of `poll` clock) after which a drag that never reported back frees the drag slot.
pub const DRAG_WATCHDOG_SECS: f64 = 60.0;
/// The outcome the watchdog records.
pub const DRAG_STUCK: &str = "the drag did not finish";

/// Preview worker threads: one per logical core, clamped to 4..=16. JPGs stream through a
/// 256 KiB buffer and a ~1.5 MB scaled output, so 16 workers cost about 2 MB each, far under
/// the memory target; decode throughput flattens beyond the physical cores.
pub fn preview_workers() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(8)
        .clamp(4, 16)
}

pub enum ThumbState {
    Pending,
    Ready(Image),
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScanStatus {
    Scanning,
    Done,
    Failed(String),
    /// The drive was unplugged. Its last good tree stays on screen.
    Disconnected,
}

#[derive(Clone, Debug)]
pub struct DriveView {
    pub drive: Drive,
    pub tree: Option<Tree>,
    pub progress: Progress,
    pub status: ScanStatus,
    /// Bumped by every `start_scan`; results tagged with an older value are stale.
    pub scan_gen: u32,
}

/// One starred file found in a drive tree, with the project that holds it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StarredEntry {
    pub serial: u32,
    /// The file's path relative to the drive root, in the tree's own case.
    pub rel_path: PathBuf,
    pub file: FileEntry,
    pub bucket: String,
    /// The project's display name (date prefix dropped).
    pub project_name: String,
    /// The project's path relative to the drive root.
    pub project_rel: PathBuf,
}

#[derive(Default)]
pub struct State {
    pub drives: Vec<DriveView>,
    /// Picked files per `(serial, project path)`, in display order.
    pub picks: HashMap<(u32, PathBuf), Vec<PathBuf>>,
    /// Tile state per `(serial, rel_path)`.
    pub thumbs: HashMap<(u32, PathBuf), ThumbState>,
    /// Starred files per drive serial, as `dv_cache::path_key` strings (case-insensitive).
    pub stars: HashMap<u32, HashSet<String>>,
    /// `stars` resolved against the drive trees, in tree order (bucket, project, file), for
    /// every drive with a tree. Rebuilt by `resolve_starred` on a toggle, a stars reply and a
    /// scan's `Done`, so no frame walks a whole tree. Views show the connected drives' entries.
    pub starred_files: Vec<StarredEntry>,
    /// The latest `LoadStars` sequence number sent per serial; a reply with another is stale.
    stars_seq: HashMap<u32, u64>,
    /// Serials whose latest `LoadStars` has no reply yet, with that request's sequence number.
    /// A toggle meanwhile asks again, so the reply that wins was read after the write.
    stars_inflight: HashMap<u32, u64>,
    /// Which screen is showing.
    pub view: View,
    /// The open project, while `view` is `Project`.
    pub project: Option<ProjectModel>,
    /// The Storage model per drive serial, rebuilt on every scan `Done` for that drive.
    pub storage: HashMap<u32, StorageModel>,
    /// The Reclaim card lists every duplicate group, not only the first 12.
    pub storage_expand_dupes: bool,
    /// The Housekeeping list expanded on the Storage screen, if any.
    pub storage_hk_open: Option<HkKind>,
    /// The tier-2 hashing pool and its replies; `None` in tests that never ran `setup`.
    hasher: Option<Hasher>,
    hrx: Option<Receiver<HashMsg>>,
    /// The hashing run per drive serial, from its latest `start_hashing`.
    hashing: HashMap<u32, HashRun>,
    /// Drives whose scan finished and whose hashing waits for the preview Picks and Demand
    /// queues to empty, with the scan generation it is for. `poll` starts each once.
    hash_waiting: HashMap<u32, u32>,
    /// Test-only: every hash job `start_hashing` submitted, hasher or not.
    #[cfg(test)]
    pub(crate) hash_submitted: Vec<HashJob>,
    /// Test-only: stands in for the pipeline's `(demand, picks)` queue lengths.
    #[cfg(test)]
    pub(crate) test_previews_pending: Option<(usize, usize)>,
    /// Project info replies; `itx` is `None` in tests, so no info worker is spawned there.
    irx: Option<Receiver<InfoMsg>>,
    itx: Option<Sender<InfoMsg>>,
    /// Keys `request_tiles` added to `thumbs`, oldest first, for the `DEMAND_CAP` eviction.
    demand_order: VecDeque<(u32, PathBuf)>,
    rx: Option<Receiver<(u32, u32, ScanMsg)>>,
    prx: Option<Receiver<PreviewMsg>>,
    srx: Option<Receiver<StarsMsg>>,
    /// Persisted settings: defaults until the cache thread's `SettingsMsg::Loaded` arrives.
    pub settings: Settings,
    /// A `set_setting` ran: a late `Loaded` must not overwrite the user's change.
    settings_touched: bool,
    settings_rx: Option<Receiver<SettingsMsg>>,
    /// The first `SettingsMsg::Loaded` arrived (the tray toggle waits for it).
    settings_loaded: bool,
    /// Writes or removes the Start with Windows registry value. Set by `setup` only when
    /// `main` installed one (a normal windowed launch); `None` in tests and headless runs.
    pub(crate) autostart_writer: Option<AutostartWriter>,
    /// The `dv-autostart` thread's queue, started by the first registry request.
    autostart_tx: Option<Sender<AutostartCmd>>,
    /// The cache-writer thread: every star read and write goes through it.
    cache_ops: Option<CacheOps>,
    /// Usage replies from the cache thread.
    usage_rx: Option<Receiver<CacheMsg>>,
    /// Bytes of cached thumbnails, from the cache thread's latest `CacheMsg::Usage`.
    pub cache_bytes: Option<u64>,
    /// Bytes of cached thumbnails per drive serial, from the same reply.
    pub cache_by_drive: Vec<(u32, u64)>,
    /// The cache directory, set by `setup` (the Settings screen shows it).
    pub cache_location: Option<PathBuf>,
    /// When "Clear cache" was pressed once; a second press within `CLEAR_CONFIRM` clears.
    clear_armed: Option<Instant>,
    /// Thumbnails shown since the last `Touch`, sent in batches by `poll`.
    touched: Vec<(u32, PathBuf)>,
    /// `poll` clock when `touched` started filling.
    touched_since: Option<f64>,
    /// The startup eviction (`STARTUP_EVICT_SECS` after start) was sent.
    startup_evicted: bool,
    /// Drives whose scan finished and whose eviction waits for their Rest tier to drain, with
    /// the scan generation it is for. `poll` sends each once.
    evict_waiting: HashMap<u32, u32>,
    /// Test-only: stands in for the pipeline's queued Rest jobs of every drive.
    #[cfg(test)]
    pub(crate) test_rest_pending: Option<usize>,
    drx: Option<Receiver<DriveEvent>>,
    watcher: Option<dv_drives::WatchHandle>,
    /// Shared scan channel and waker, set by `setup`; `None` in tests that never ran it.
    scan_tx: Option<Sender<(u32, u32, ScanMsg)>>,
    wake: Option<Waker>,
    pipeline: Option<Pipeline>,
    images: Option<ImageCache>,
    /// When `plan_previews` last ran, for the `DV_TIMING` video pick line.
    picks_planned_at: Option<Instant>,
    /// `DV_TIMING` only: when `open_project` last ran, until its first Demand tile lands.
    project_opened_at: Option<Instant>,
    /// Test-only: every preview result in arrival order, planned or not.
    #[cfg(test)]
    pub(crate) preview_order: Vec<PathBuf>,
    /// Test-only: every cache command `State` meant to send, in order, cache thread or not.
    #[cfg(test)]
    pub(crate) cache_cmds: Vec<CacheCmd>,
    /// Every previewed file's dominant colors, on every drive seen this session. A removed
    /// drive's entries stay (greyed but searchable); its next scan `Done` replaces them.
    pub color_index: ColorIndex,
    /// The index's palette, darkest first, recomputed on a worker thread (`maybe_palette`).
    pub palette: Vec<[f32; 3]>,
    /// The index changed since the Colors view last looked; that view clears it.
    pub colors_dirty: bool,
    /// Cached color rows per drive, sent by the cache thread after a scan's `Done`.
    crx: Option<Receiver<ColorsMsg>>,
    /// Palette worker replies; `palette_tx` is `None` in tests that never ran `setup`.
    palette_rx: Option<Receiver<Vec<[f32; 3]>>>,
    palette_tx: Option<Sender<Vec<[f32; 3]>>>,
    /// A palette worker is running; no second one starts meanwhile.
    palette_running: bool,
    /// The index changed since the last palette run started.
    palette_stale: bool,
    /// Index size and `poll` clock (seconds) when the last palette run started.
    palette_len: usize,
    palette_at: Option<f64>,
    /// Colors inserted this session, for the `DV_TIMING` line every 5,000.
    color_inserts: usize,
    /// The Colors screen's search: color, tolerance and mode.
    pub color_query: ColorQuery,
    /// The Colors screen's hex field. `poll` parses it whenever its text changes.
    pub color_hex: TextEdit,
    /// The hex text `poll` last looked at.
    color_hex_seen: String,
    /// The latest search's results, best first, at most `COLOR_LIMIT`.
    pub color_hits: Vec<ColorResult>,
    /// Results the Colors grid shows: `COLOR_PAGE`, plus `COLOR_PAGE` per "Show more", at most
    /// `COLOR_THUMBS`.
    pub color_shown: usize,
    /// `poll` clock (seconds) of the last search, for the once-a-second refresh.
    color_query_at: Option<f64>,
    /// Whether the index was empty when the Colors screen last looked (its empty text).
    colors_empty_seen: bool,
    /// Files gathered for a drag or Copy paths.
    pub collage: Collage,
    /// The outcome of the last finished drag-out.
    pub last_drag: Option<DragOutcome>,
    /// A drag-out runs; no second one starts until its outcome arrives.
    pub drag_active: bool,
    /// The current press already started its drag (one drag per press).
    drag_pressed: bool,
    /// Drag outcomes from the drag thread; made by `setup`, or by the first drag without it.
    drag_rx: Option<Receiver<DragOutcome>>,
    drag_tx: Option<Sender<DragOutcome>>,
    /// Files handed to the running (or last) drag, for "N of M files were not available".
    drag_requested: usize,
    /// `poll` clock when `poll` first saw the running drag, for the watchdog.
    drag_started_at: Option<f64>,
    /// An outcome worth a tray note arrived and `poll` has not stamped its note yet.
    drag_fresh: bool,
    /// `poll` clock until which the tray shows the last outcome's note.
    drag_note_until: Option<f64>,
    /// The text the last Copy paths put on the clipboard.
    pub copied_paths: Option<String>,
    /// Test-only: what `start_drag` would have handed to the drag thread.
    #[cfg(test)]
    pub(crate) drags_started: Vec<Vec<PathBuf>>,
}

impl State {
    pub fn thumb(&self, serial: u32, rel: &Path) -> Option<&Image> {
        match self.thumbs.get(&(serial, rel.to_path_buf())) {
            Some(ThumbState::Ready(img)) => Some(img),
            _ => None,
        }
    }

    pub fn is_starred(&self, serial: u32, rel_path: &Path) -> bool {
        self.stars
            .get(&serial)
            .is_some_and(|set| set.contains(&path_key(rel_path)))
    }

    /// True when the drive with `serial` is known and not disconnected.
    pub fn is_connected(&self, serial: u32) -> bool {
        self.drives
            .iter()
            .any(|d| d.drive.serial == serial && d.status != ScanStatus::Disconnected)
    }

    /// The starred files on connected drives: what the Starred screen lists and the rail counts.
    pub fn visible_starred(&self) -> impl Iterator<Item = &StarredEntry> {
        self.starred_files
            .iter()
            .filter(|e| self.is_connected(e.serial))
    }

    pub fn total_files(&self) -> u64 {
        self.drives
            .iter()
            .map(|d| {
                d.tree
                    .as_ref()
                    .map(|t| t.stats().files)
                    .unwrap_or(d.progress.files)
            })
            .sum()
    }
}

/// The running app's handle, set by `main` for a windowed run only: tests and headless runs
/// (`--snap`, `--tree`, `--script`) never set it, so nothing there raises a window.
static APP: OnceLock<AppHandle<State>> = OnceLock::new();
/// Started with `--background` (at login): no window until the user or a plugged drive asks.
static BACKGROUND: AtomicBool = AtomicBool::new(false);
/// A window was shown at least once this session.
static EVER_SHOWN: AtomicBool = AtomicBool::new(false);

/// Stores the app's handle for `apply_drive` and the tray. A windowed launch that is not in the
/// background counts as shown. Only the first call takes effect.
pub fn set_app_handle(handle: AppHandle<State>, background: bool) {
    if APP.set(handle).is_ok() {
        BACKGROUND.store(background, Ordering::SeqCst);
        if !background {
            note_shown();
        }
    }
}

/// The running app's handle; `None` in tests and headless runs.
pub fn app_handle() -> Option<&'static AppHandle<State>> {
    APP.get()
}

/// Records that a window was (or is being) shown this session.
pub fn note_shown() {
    EVER_SHOWN.store(true, Ordering::SeqCst);
}

/// Whether a drive arrival should show and focus the hidden window. A drive not connected
/// before in this session raises a hidden window. A re-arrival of a serial already seen raises
/// only an app started in the background that has never shown a window (the user logged in
/// with the drive attached, then re-plugged it); otherwise it does not steal focus. A visible
/// window is never raised.
pub fn should_raise(
    seen_before: bool,
    window_visible: bool,
    background: bool,
    ever_shown: bool,
) -> bool {
    if window_visible {
        return false;
    }
    !seen_before || (background && !ever_shown)
}

/// Raises the window for an arrival when `should_raise` says so. No-op without an app handle.
fn maybe_raise(seen_before: bool, letter: char) {
    let Some(h) = app_handle() else {
        return;
    };
    let raise = should_raise(
        seen_before,
        h.is_visible(),
        BACKGROUND.load(Ordering::SeqCst),
        EVER_SHOWN.load(Ordering::SeqCst),
    );
    if raise {
        logging::log(format!("dv: drive {letter}: arrived; showing the window"));
        note_shown();
        h.open();
    }
}

/// Stops the workers when the app quits (`App::on_quit`), in an order that protects the stars:
/// 1. The cache thread flushes first (at most `FLUSH_WAIT`): a running eviction or clear stops
///    between files, the star writes and settings saves queued so far run, and a pending
///    `stars.json` is written at once.
/// 2. The decoder children (ffmpeg) are killed, then the preview pipeline, the hasher, the
///    drive watcher and the cache thread are stopped together, each joined on its own helper
///    thread, waited for at most `SHUTDOWN_WAIT` in all; a worker stuck on a slow drive is
///    left to the process exit. Children a worker started meanwhile are killed last.
pub fn shutdown(s: &mut State) {
    let pipeline = s.pipeline.take();
    let hasher = s.hasher.take();
    let watcher = s.watcher.take();
    let cache_ops = s.cache_ops.take();
    let started = Instant::now();
    if let Some(c) = cache_ops.as_ref()
        && !c.flush(FLUSH_WAIT)
    {
        logging::log(format!(
            "dv: the cache thread did not confirm its flush within {} ms",
            FLUSH_WAIT.as_millis()
        ));
    }
    dv_preview::video::kill_children();
    let mut parts: Vec<StopPart> = Vec::new();
    if let Some(p) = pipeline {
        parts.push(("previews", Box::new(move || p.shutdown())));
    }
    if let Some(h) = hasher {
        parts.push(("hasher", Box::new(move || h.shutdown())));
    }
    if let Some(w) = watcher {
        parts.push(("watcher", Box::new(move || w.stop())));
    }
    if let Some(c) = cache_ops {
        parts.push(("cache", Box::new(move || c.shutdown())));
    }
    let busy = stop_within(parts, SHUTDOWN_WAIT);
    let killed = dv_preview::video::kill_children();
    if busy.is_empty() {
        logging::log(format!(
            "dv: workers stopped in {} ms",
            started.elapsed().as_millis()
        ));
    } else {
        logging::log(format!(
            "dv: still busy after {} ms: {}; exiting anyway",
            started.elapsed().as_millis(),
            busy.join(", ")
        ));
    }
    if killed > 0 {
        logging::log(format!("dv: stopped {killed} decoder processes at exit"));
    }
}

/// A worker's name and how to stop it.
type StopPart = (&'static str, Box<dyn FnOnce() + Send>);

/// Runs each stop on its own thread and waits for all of them, at most `within` in all.
/// Returns the names of those still running.
fn stop_within(parts: Vec<StopPart>, within: Duration) -> Vec<&'static str> {
    let deadline = Instant::now() + within;
    let (done_tx, done_rx) = mpsc::channel::<&'static str>();
    let mut busy: Vec<&'static str> = Vec::new();
    for (name, stop) in parts {
        let tx = done_tx.clone();
        let spawned = std::thread::Builder::new()
            .name(format!("dv-stop-{name}"))
            .spawn(move || {
                stop();
                let _ = tx.send(name);
            });
        match spawned {
            Ok(_) => busy.push(name),
            Err(e) => logging::log(format!("dv: could not stop {name}: {e}")),
        }
    }
    drop(done_tx);
    while !busy.is_empty() {
        match done_rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(name) => busy.retain(|n| *n != name),
            Err(_) => break,
        }
    }
    busy
}

/// The longest `shutdown` waits for the cache thread's flush.
pub const FLUSH_WAIT: Duration = Duration::from_millis(1500);
/// The longest `shutdown` then waits for the workers.
pub const SHUTDOWN_WAIT: Duration = Duration::from_secs(3);

/// The cache directory every cache user shares: `DV_CACHE_DIR` when set (acceptance runs point
/// it at a temp folder so they never touch the user's stars or previews), else
/// `Cache::default_dir()`, else a temp folder.
/// A `DV_CACHE_DIR` that is relative, or on a drive the app views (it would then write there),
/// is ignored with a log line.
pub fn cache_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("DV_CACHE_DIR").filter(|d| !d.is_empty()) {
        let dir = PathBuf::from(dir);
        let letters: Vec<char> = dv_drives::candidates().iter().map(|d| d.letter).collect();
        match override_problem(&dir, &letters) {
            None => return dir,
            Some(why) => logging::log(format!(
                "dv: ignoring DV_CACHE_DIR {}: {why}; using the default cache folder",
                dir.display()
            )),
        }
    }
    Cache::default_dir().unwrap_or_else(|| {
        logging::log("dv: no local data directory; previews will not be cached");
        std::env::temp_dir().join("DriveViewer")
    })
}

/// Why `dir` cannot be the cache directory, if it cannot: relative, or on one of the viewed
/// drives' `letters`.
fn override_problem(dir: &Path, letters: &[char]) -> Option<&'static str> {
    if !dir.is_absolute() {
        return Some("not an absolute path");
    }
    let mut chars = dir.as_os_str().to_str().unwrap_or("").chars();
    let letter = chars.next().filter(|_| chars.next() == Some(':'));
    letter
        .filter(|l| letters.iter().any(|v| v.eq_ignore_ascii_case(l)))
        .map(|_| "it is on a drive DriveViewer views")
}

/// Runs once, before the first frame. Lists drives and starts one scan per drive. Messages
/// carry the drive's serial so one channel serves every scan.
pub fn setup(s: &mut State, wake: Waker) {
    s.images = Some(ImageCache::new(wake.clone()));
    let (ptx, prx) = mpsc::channel::<PreviewMsg>();
    s.prx = Some(prx);
    let cache_dir = cache_dir();
    // Unit tests keep the process-wide log and panic hook out of their temp folders.
    #[cfg(not(test))]
    logging::init(&cache_dir);
    // Only a normal windowed launch installed a writer (`main`); tests and headless runs
    // change the setting in the state and the database only.
    s.autostart_writer = AUTOSTART_WRITER.get().copied();
    s.pipeline = Some(Pipeline::start(
        cache_dir.clone(),
        preview_workers(),
        ptx,
        wake.clone(),
    ));
    let (stx, srx) = mpsc::channel::<StarsMsg>();
    s.srx = Some(srx);
    // Like the pipeline, the hasher's starter thread opens the cache and spawns the workers.
    let (htx, hrx) = mpsc::channel::<HashMsg>();
    s.hrx = Some(hrx);
    s.hasher = Some(Hasher::start(
        cache_dir.clone(),
        HASH_WORKERS,
        htx,
        wake.clone(),
    ));
    let (ctx, crx) = mpsc::channel::<ColorsMsg>();
    s.crx = Some(crx);
    let (pal_tx, pal_rx) = mpsc::channel::<Vec<[f32; 3]>>();
    s.palette_tx = Some(pal_tx);
    s.palette_rx = Some(pal_rx);
    let (drag_tx, drag_rx) = mpsc::channel::<DragOutcome>();
    s.drag_tx = Some(drag_tx);
    s.drag_rx = Some(drag_rx);
    let (setx, setrx) = mpsc::channel::<SettingsMsg>();
    s.settings_rx = Some(setrx);
    let (utx, urx) = mpsc::channel::<CacheMsg>();
    s.usage_rx = Some(urx);
    // A scene may have set its own (the Settings snapshot shows a stable path).
    s.cache_location.get_or_insert_with(|| cache_dir.clone());
    s.cache_ops = Some(CacheOps::start(
        cache_dir,
        Replies {
            stars: stx,
            colors: ctx,
            settings: setx,
            cache: utx,
        },
        wake.clone(),
    ));
    send_cache(s, CacheCmd::LoadSettings);
    let (itx, irx) = mpsc::channel::<InfoMsg>();
    s.itx = Some(itx);
    s.irx = Some(irx);
    s.wake = Some(wake.clone());
    // A scene (e.g. fixture) already populated the state; skip real drive enumeration.
    if !s.drives.is_empty() {
        return;
    }
    let (tx, rx) = mpsc::channel::<(u32, u32, ScanMsg)>();
    s.rx = Some(rx);
    s.scan_tx = Some(tx);
    let initial = dv_drives::candidates();
    for drive in initial.iter().cloned() {
        let serial = drive.serial;
        let root = drive.root();
        s.drives.push(DriveView {
            drive,
            tree: None,
            progress: Progress::default(),
            status: ScanStatus::Scanning,
            scan_gen: 0,
        });
        load_stars(s, serial);
        start_scan(s, serial, root);
    }
    let (dtx, drx) = mpsc::channel::<DriveEvent>();
    s.drx = Some(drx);
    s.watcher = Some(dv_drives::watch_events(initial, dtx, wake));
}

/// Starts a scan of `root` for the drive with `serial`, whose view is already `Scanning`. A
/// relay thread tags each message with the serial for the shared channel; the scanner stays
/// generic. Without `setup`'s channel and waker (tests) it only leaves the drive `Scanning`.
fn start_scan(s: &mut State, serial: u32, root: PathBuf) {
    let Some((generation, letter)) =
        s.drives
            .iter_mut()
            .find(|d| d.drive.serial == serial)
            .map(|v| {
                v.scan_gen = v.scan_gen.wrapping_add(1);
                (v.scan_gen, v.drive.letter)
            })
    else {
        return;
    };
    let (Some(tx), Some(wake)) = (s.scan_tx.clone(), s.wake.clone()) else {
        return;
    };
    let (dtx, drx) = mpsc::channel::<ScanMsg>();
    match scan_in_background(root, dtx, wake.clone()) {
        Ok(_) => {
            // Wake again after forwarding: the scanner's own wake can fire before the relay has
            // put the message on the shared channel, and a poll that finds it empty sleeps on.
            let relay = std::thread::Builder::new()
                .name(format!("dv-scan-relay-{letter}"))
                .spawn(move || {
                    for msg in drx {
                        if tx.send((serial, generation, msg)).is_err() {
                            break;
                        }
                        (*wake)();
                    }
                });
            if let Err(e) = relay
                && let Some(v) = s.drives.iter_mut().find(|d| d.drive.serial == serial)
            {
                logging::log(format!("dv: could not start scan relay for {letter}: {e}"));
                v.status = ScanStatus::Failed(format!("could not start scan relay: {e}"));
            }
        }
        Err(e) => {
            logging::log(format!("dv: could not start scan of {letter}: {e}"));
            if let Some(v) = s.drives.iter_mut().find(|d| d.drive.serial == serial) {
                v.status = ScanStatus::Failed(format!("could not start scan: {e}"));
            }
        }
    }
}

/// `DV_TIMING` only: wall-clock Unix ms, so an outside script can time arrival and removal.
fn log_drive_event(what: &str, letter: char, serial: u32) {
    if std::env::var_os("DV_TIMING").is_some() {
        let ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        eprintln!("dv: drive {what} {letter}: serial {serial:08X} at unix ms {ms}");
    }
}

/// A drive arrived or was removed. Removal keeps the last good tree, picks and tiles on screen
/// and drops the drive's queued preview jobs; arrival of a known serial rescans it in place.
/// True when state changed.
pub fn apply_drive(s: &mut State, e: DriveEvent) -> bool {
    match e {
        DriveEvent::Arrived(d) => {
            let serial = d.serial;
            let letter = d.letter;
            let root = d.root();
            let seen_before = s.drives.iter().any(|v| v.drive.serial == serial);
            if let Some(v) = s.drives.iter_mut().find(|v| v.drive.serial == serial) {
                if v.status != ScanStatus::Disconnected {
                    return false;
                }
                v.drive = d;
                v.status = ScanStatus::Scanning;
                v.progress = Progress::default();
            } else {
                s.drives.push(DriveView {
                    drive: d,
                    tree: None,
                    progress: Progress::default(),
                    status: ScanStatus::Scanning,
                    scan_gen: 0,
                });
            }
            log_drive_event("arrived", letter, serial);
            s.picks.retain(|(ser, _), _| *ser != serial);
            s.thumbs.retain(|(ser, _), _| *ser != serial);
            s.demand_order.retain(|(ser, _)| *ser != serial);
            load_stars(s, serial);
            start_scan(s, serial, root);
            // After the scan started, so the window opens on a drive already scanning.
            maybe_raise(seen_before, letter);
            true
        }
        DriveEvent::Removed(serial) => {
            let Some(v) = s.drives.iter_mut().find(|v| v.drive.serial == serial) else {
                return false;
            };
            if v.status == ScanStatus::Disconnected {
                return false;
            }
            log_drive_event("removed", v.drive.letter, serial);
            // An open project on this drive stays open: its header says Disconnected and the
            // tiles already in `thumbs` keep drawing.
            v.status = ScanStatus::Disconnected;
            // A decoder still reading the drive is killed, so it holds no handle on it.
            dv_preview::video::kill_children_under(&v.drive.root());
            if let Some(p) = s.pipeline.as_ref() {
                p.cancel(serial);
            }
            stop_hashing(s, serial);
            true
        }
    }
}

/// One message into state. Unknown serials (a drive removed meanwhile) are dropped and
/// return false; true means a drive matched and its state changed.
pub fn apply(s: &mut State, serial: u32, msg: ScanMsg) -> bool {
    let Some(generation) = s
        .drives
        .iter()
        .find(|d| d.drive.serial == serial)
        .map(|d| d.scan_gen)
    else {
        return false;
    };
    apply_gen(s, serial, generation, msg)
}

/// Like `apply`, but also drops messages from a scan generation other than the view's current
/// one (a scan superseded by a re-plug). True means the message was applied.
pub fn apply_gen(s: &mut State, serial: u32, generation: u32, msg: ScanMsg) -> bool {
    let Some(view) = s.drives.iter_mut().find(|d| d.drive.serial == serial) else {
        return false;
    };
    if view.scan_gen != generation || view.status == ScanStatus::Disconnected {
        return false;
    }
    let mut plan = false;
    match msg {
        ScanMsg::Progress(p) => view.progress = p,
        ScanMsg::Done(tree) => {
            let st = tree.stats();
            view.progress = Progress {
                files: st.files,
                bytes: st.bytes,
                bucket_done: None,
            };
            view.tree = Some(tree);
            view.status = ScanStatus::Done;
            plan = true;
        }
        ScanMsg::Failed(e) => view.status = ScanStatus::Failed(e),
    }
    if plan {
        load_colors(s, serial);
        resolve_starred(s);
        plan_previews(s, serial);
        rebuild_storage(s, serial);
        queue_hashing(s, serial);
        queue_evict(s, serial);
        rebuild_project(s, serial);
        drop_failed_visible(s, serial);
        refresh_visible_tiles(s, serial);
    }
    true
}

/// After a scan's `Done`: when the open project is on `serial`, finds it again in the new tree
/// by its drive-relative path (the letter may have changed) and regroups it, keeping each
/// group's paging. A project that is gone closes the screen.
fn rebuild_project(s: &mut State, serial: u32) {
    let Some(rel) = s
        .project
        .as_ref()
        .filter(|p| p.serial == serial)
        .map(|p| p.rel.clone())
    else {
        return;
    };
    let Some(tree) = s
        .drives
        .iter()
        .find(|d| d.drive.serial == serial)
        .and_then(|d| d.tree.as_ref())
    else {
        return;
    };
    let root = tree.root.clone();
    let found = tree.buckets.iter().find_map(|b| {
        b.projects
            .iter()
            .find(|p| p.path.strip_prefix(&root).is_ok_and(|r| r == rel))
            .map(|p| (b.name.clone(), p))
    });
    let Some((bucket, project)) = found else {
        go_library(s);
        return;
    };
    let mut groups = group_files(&root, project);
    let samples = info::pick_samples(&project.files);
    let path = project.path.clone();
    let name = project.name.clone();
    let range = shot_range(&project.files);
    let Some(m) = s.project.as_mut() else {
        return;
    };
    carry_shown(&m.groups, &mut groups);
    m.groups = groups;
    m.path = path.clone();
    m.name = name;
    m.bucket = bucket;
    m.range = range;
    let respawn = m.info.is_none();
    s.view = View::Project { serial, path };
    if respawn {
        spawn_info(s, serial, root, rel, samples);
    }
}

/// Asks again for the tiles on screen for `serial`: the open project's shown slices and its
/// starred files, and on the Starred screen the drive's starred files. Files with a tile state
/// already are skipped by `request_tiles`, so this only fills gaps (after a re-arrival cleared
/// the drive's tiles, or a stars reply added files).
fn refresh_visible_tiles(s: &mut State, serial: u32) {
    let Some(root) = drive_root(s, serial) else {
        return;
    };
    let mut files: Vec<FileEntry> = Vec::new();
    if let Some(p) = s.project.as_ref().filter(|p| p.serial == serial) {
        files.extend(shown_files(p).cloned());
        files.extend(
            s.starred_files
                .iter()
                .filter(|e| e.serial == serial && e.project_rel == p.rel)
                .map(|e| e.file.clone()),
        );
    }
    if s.view == View::Starred {
        files.extend(
            s.starred_files
                .iter()
                .filter(|e| e.serial == serial)
                .map(|e| e.file.clone()),
        );
    }
    if !files.is_empty() {
        request_tiles(s, serial, &root, &files);
    }
}

/// Forgets `Failed` tiles of the drive's shown and starred files, so the next request retries
/// them (they failed against a stale root while a rescan ran).
fn drop_failed_visible(s: &mut State, serial: u32) {
    let mut rels: Vec<PathBuf> = Vec::new();
    if let Some(p) = s.project.as_ref().filter(|p| p.serial == serial) {
        rels.extend(shown_files(p).map(|f| f.rel_path.clone()));
    }
    rels.extend(
        s.starred_files
            .iter()
            .filter(|e| e.serial == serial)
            .map(|e| e.rel_path.clone()),
    );
    for r in rels {
        let key = (serial, r);
        if matches!(s.thumbs.get(&key), Some(ThumbState::Failed)) {
            s.demand_order.retain(|k| *k != key);
            s.thumbs.remove(&key);
        }
    }
}

/// Rebuilds `starred_files` from `stars` and the drive trees: one pass over each tree with
/// stars, in tree order.
pub fn resolve_starred(s: &mut State) {
    let mut out = Vec::new();
    for d in &s.drives {
        let serial = d.drive.serial;
        let (Some(tree), Some(set)) = (d.tree.as_ref(), s.stars.get(&serial)) else {
            continue;
        };
        if set.is_empty() {
            continue;
        }
        for b in &tree.buckets {
            for pr in &b.projects {
                let mut name = None;
                for f in &pr.files {
                    if !set.contains(&path_key(&f.rel_path)) {
                        continue;
                    }
                    let project_name = name
                        .get_or_insert_with(|| crate::view::card::display_name(pr))
                        .clone();
                    out.push(StarredEntry {
                        serial,
                        rel_path: f.rel_path.clone(),
                        file: f.clone(),
                        bucket: b.name.clone(),
                        project_name,
                        project_rel: project_rel(&tree.root, &pr.path),
                    });
                }
            }
        }
    }
    s.starred_files = out;
}

/// A project's path relative to the drive root (the path itself when it is not under it).
fn project_rel(root: &Path, path: &Path) -> PathBuf {
    path.strip_prefix(root)
        .map(Path::to_path_buf)
        .unwrap_or_else(|_| path.to_path_buf())
}

/// Decide what to preview for a drive whose tree just arrived: six picks per project, queued
/// first across the whole drive, then every remaining photo, newest project first.
pub fn plan_previews(s: &mut State, serial: u32) {
    let Some(view) = s.drives.iter().find(|d| d.drive.serial == serial) else {
        return;
    };
    let Some(tree) = view.tree.as_ref() else {
        return;
    };
    let root = tree.root.clone();
    let scan_gen = view.scan_gen;
    let mut pick_jobs = Vec::new();
    let mut rest_jobs = Vec::new();
    let mut picks_by_project = Vec::new();
    let mut pending = Vec::new();

    for bucket in &tree.buckets {
        for project in &bucket.projects {
            let starred = starred_paths_for_project(s, serial, project);
            let picked = contact_sheet_picks(&project.files, &starred, PICKS);
            let picked_paths: HashSet<PathBuf> =
                picked.iter().map(|f| f.rel_path.clone()).collect();
            for f in &picked {
                pick_jobs.push(PreviewJob {
                    serial,
                    scan_gen,
                    root: root.clone(),
                    entry: (*f).clone(),
                });
                pending.push(f.rel_path.clone());
            }
            log_picks(
                &bucket.name,
                &project.name,
                picked.iter().map(|f| &f.rel_path),
            );
            picks_by_project.push((
                (serial, project.path.clone()),
                picked
                    .iter()
                    .map(|f| f.rel_path.clone())
                    .collect::<Vec<_>>(),
            ));
            for f in &project.files {
                if matches!(f.kind, FileKind::Photo | FileKind::Raw)
                    && !picked_paths.contains(&f.rel_path)
                {
                    rest_jobs.push(PreviewJob {
                        serial,
                        scan_gen,
                        root: root.clone(),
                        entry: f.clone(),
                    });
                }
            }
        }
    }
    for (key, picks) in picks_by_project {
        s.picks.insert(key, picks);
    }
    for rel in pending {
        s.thumbs.entry((serial, rel)).or_insert(ThumbState::Pending);
    }
    // Photos first: a video pick can take seconds through ffmpeg, a photo milliseconds.
    // The sort is stable, so each group keeps its project order.
    pick_jobs.sort_by_key(|j| j.entry.kind == FileKind::Video);
    if std::env::var_os("DV_TIMING").is_some() {
        let count = |k: FileKind| pick_jobs.iter().filter(|j| j.entry.kind == k).count();
        eprintln!(
            "dv: picks planned: {} files ({} raw, {} photo, {} video), {} workers",
            pick_jobs.len(),
            count(FileKind::Raw),
            count(FileKind::Photo),
            count(FileKind::Video),
            preview_workers()
        );
    }
    s.picks_planned_at = Some(Instant::now());
    if let Some(p) = s.pipeline.as_ref() {
        p.submit(Tier::Picks, pick_jobs);
        p.submit(Tier::Rest, rest_jobs);
    }
}

/// `DV_TIMING` only: one project's ordered picks, so an outside script can check that starred
/// files lead the contact sheet.
fn log_picks<'a>(bucket: &str, name: &str, picks: impl Iterator<Item = &'a PathBuf>) {
    if std::env::var_os("DV_TIMING").is_some() {
        let list: Vec<String> = picks.map(|p| p.display().to_string()).collect();
        eprintln!("dv: picks {bucket}/{name}: {}", list.join(", "));
    }
}

/// Sends `cmd` to the cache thread (dropped when there is none, as in tests).
fn send_cache(s: &mut State, cmd: CacheCmd) {
    #[cfg(test)]
    s.cache_cmds.push(cmd.clone());
    if let Some(ops) = s.cache_ops.as_ref() {
        ops.send(cmd);
    }
}

/// Asks the cache thread for a drive's stars under a new sequence number; `apply_stars`
/// installs only the reply to the latest one.
fn load_stars(s: &mut State, serial: u32) {
    let seq = s.stars_seq.entry(serial).or_insert(0);
    *seq += 1;
    let seq = *seq;
    s.stars_inflight.insert(serial, seq);
    send_cache(s, CacheCmd::LoadStars { serial, seq });
}

/// One setting the user changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingChange {
    Autostart(bool),
    KeepInTray(bool),
    CacheCapGb(u32),
}

/// Applies a settings change to the state and sends `SaveSettings` to the cache thread.
/// Turning Start with Windows on or off also writes or deletes the Run value, on a short-lived
/// thread so the registry never runs on the UI thread. True when something changed.
pub fn set_setting(s: &mut State, change: SettingChange) -> bool {
    let before = s.settings.clone();
    match change {
        SettingChange::Autostart(on) => s.settings.autostart = on,
        SettingChange::KeepInTray(on) => s.settings.keep_in_tray = on,
        SettingChange::CacheCapGb(gb) => s.settings.cache_cap_gb = gb,
    }
    s.settings_touched = true;
    if s.settings == before {
        return false;
    }
    send_cache(s, CacheCmd::SaveSettings(s.settings.clone()));
    // A lower cap applies at once; a higher one waits for the next eviction.
    if let SettingChange::CacheCapGb(gb) = change
        && gb < before.cache_cap_gb
    {
        request_evict(s);
    }
    // Only with an installed writer (a normal launch); tests and headless runs never reach
    // the registry.
    if let SettingChange::Autostart(on) = change {
        send_autostart(s, AutostartCmd::Set(on));
    }
    true
}

/// Writes (`true`) or removes (`false`) the Start with Windows registry value.
pub type AutostartWriter = fn(bool) -> std::io::Result<()>;

static AUTOSTART_WRITER: OnceLock<AutostartWriter> = OnceLock::new();

/// Installs the registry writer `setup` hands to the state. Called only by `main` for a normal
/// (windowed, not headless) launch. Only the first call takes effect.
pub fn install_autostart_writer(writer: AutostartWriter) {
    let _ = AUTOSTART_WRITER.set(writer);
}

/// A request for the `dv-autostart` thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AutostartCmd {
    /// The user turned the setting on or off.
    Set(bool),
    /// At startup, with the stored setting: rewrite a stale value when it is on, and only log
    /// a value that exists while it is off.
    Reconcile(bool),
}

/// Queues `cmd` for the `dv-autostart` thread, starting it on first use. One thread runs every
/// registry request in order, so quick toggles cannot finish out of order. No-op without a
/// writer.
fn send_autostart(s: &mut State, cmd: AutostartCmd) {
    let Some(writer) = s.autostart_writer else {
        return;
    };
    if s.autostart_tx.is_none() {
        let (tx, rx) = mpsc::channel::<AutostartCmd>();
        let spawned = std::thread::Builder::new()
            .name("dv-autostart".into())
            .spawn(move || run_autostart(rx, writer));
        match spawned {
            Ok(_) => s.autostart_tx = Some(tx),
            Err(e) => {
                logging::log(format!("dv: could not start the autostart thread: {e}"));
                return;
            }
        }
    }
    if let Some(tx) = s.autostart_tx.as_ref() {
        let _ = tx.send(cmd);
    }
}

/// The `dv-autostart` thread: of the requests waiting, the latest `Set` wins.
fn run_autostart(rx: Receiver<AutostartCmd>, writer: AutostartWriter) {
    while let Ok(first) = rx.recv() {
        let mut cmds = vec![first];
        cmds.extend(rx.try_iter());
        let last_set = cmds.iter().rev().find_map(|c| match c {
            AutostartCmd::Set(on) => Some(*on),
            AutostartCmd::Reconcile(_) => None,
        });
        match last_set {
            Some(on) => {
                if let Err(e) = writer(on) {
                    logging::log(format!("dv: could not update Start with Windows: {e}"));
                }
            }
            None => {
                for c in cmds {
                    if let AutostartCmd::Reconcile(on) = c {
                        reconcile_autostart(on, writer);
                    }
                }
            }
        }
    }
}

/// Startup check of the Run value against the stored setting and this executable.
fn reconcile_autostart(on: bool, writer: AutostartWriter) {
    let registered = crate::settings::autostart_value();
    if on {
        let Ok(exe) = std::env::current_exe() else {
            return;
        };
        let want = crate::settings::run_value(&exe);
        if registered.as_deref() != Some(want.as_str()) {
            match writer(true) {
                Ok(()) => logging::log(format!(
                    "dv: Start with Windows was {registered:?}; now {want:?}"
                )),
                Err(e) => logging::log(format!("dv: could not update Start with Windows: {e}")),
            }
        }
    } else if let Some(v) = registered {
        logging::log(format!(
            "dv: Start with Windows is off, but a Run value exists ({v:?}); left alone"
        ));
    }
}

/// The thumbnail cap choices on the Settings screen, in GB.
pub const CAP_CHOICES: [u32; 5] = [1, 2, 4, 8, 16];
/// How long the first "Clear cache" press waits for the second.
pub const CLEAR_CONFIRM: Duration = Duration::from_secs(4);
/// Seconds after start before the first eviction, so startup's disk work goes first.
pub const STARTUP_EVICT_SECS: f64 = 30.0;
/// Shown thumbnails batched per `Touch`.
pub const TOUCH_BATCH: usize = 256;
/// Seconds a smaller `Touch` batch waits before it is sent anyway.
pub const TOUCH_SECS: f64 = 5.0;

/// The cap in bytes (decimal GB, as the screen shows them).
pub fn cap_bytes(gb: u32) -> u64 {
    gb as u64 * 1_000_000_000
}

/// Serials of the connected drives, sorted: the eviction never touches their thumbnails.
fn connected_serials(s: &State) -> Vec<u32> {
    let mut out: Vec<u32> = s
        .drives
        .iter()
        .filter(|d| d.status != ScanStatus::Disconnected)
        .map(|d| d.drive.serial)
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Bytes of cached thumbnails that belong to connected drives, from the latest usage reply.
pub fn connected_cache_bytes(s: &State) -> u64 {
    s.cache_by_drive
        .iter()
        .filter(|(serial, _)| s.is_connected(*serial))
        .map(|(_, b)| b)
        .sum()
}

/// Asks the cache thread to bring the thumbnails of unplugged drives under the cap.
fn request_evict(s: &mut State) {
    let cmd = CacheCmd::Evict {
        cap_bytes: cap_bytes(s.settings.cache_cap_gb),
        connected: connected_serials(s),
    };
    send_cache(s, cmd);
}

/// After a scan's `Done`: the drive's eviction waits until its Rest tier is drained (`poll`
/// checks). A new scan replaces an earlier wait.
fn queue_evict(s: &mut State, serial: u32) {
    if let Some(generation) = s
        .drives
        .iter()
        .find(|d| d.drive.serial == serial)
        .map(|d| d.scan_gen)
    {
        s.evict_waiting.insert(serial, generation);
    }
}

/// Rest jobs of one drive still queued in the preview pipeline.
fn rest_pending(s: &State, serial: u32) -> usize {
    #[cfg(test)]
    if let Some(n) = s.test_rest_pending {
        return n;
    }
    s.pipeline
        .as_ref()
        .map_or(0, |p| p.rest_pending_for(serial))
}

/// Opens the Settings screen and asks the cache thread for the thumbnails' size.
pub fn open_settings(s: &mut State) {
    s.view = View::Settings;
    s.project = None;
    s.clear_armed = None;
    send_cache(s, CacheCmd::Usage);
}

impl State {
    /// "Clear cache" was pressed once and waits for the confirming press.
    pub fn clear_armed(&self) -> bool {
        self.clear_armed.is_some()
    }

    /// The stored settings arrived from the cache thread.
    pub fn settings_loaded(&self) -> bool {
        self.settings_loaded
    }
}

/// The least time between the two "Clear cache" presses: a double-click is not a confirmation.
pub const CLEAR_MIN_GAP: Duration = Duration::from_millis(400);

/// A press of "Clear cache" at `now`. The first press only arms it; a second press at least
/// `CLEAR_MIN_GAP` and less than `CLEAR_CONFIRM` later sends `Clear` (thumbnails and their
/// rows; stars, settings and hashes stay). A press sooner is ignored; one after the window arms
/// it again. True when something changed.
pub fn press_clear(s: &mut State, now: Instant) -> bool {
    match s.clear_armed {
        Some(at) if now.saturating_duration_since(at) < CLEAR_MIN_GAP => return false,
        Some(at) if now.saturating_duration_since(at) < CLEAR_CONFIRM => {
            s.clear_armed = None;
            send_cache(s, CacheCmd::Clear);
        }
        _ => s.clear_armed = Some(now),
    }
    true
}

/// The cache's share of `poll`: the startup eviction, the evictions waiting for a drive's Rest
/// tier, the batched `Touch` and the end of an unconfirmed "Clear cache". True when the screen
/// changed (only the clear button's label can).
fn poll_cache(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    if !s.startup_evicted {
        if now >= STARTUP_EVICT_SECS {
            s.startup_evicted = true;
            request_evict(s);
        } else {
            tx.wake_after(Duration::from_secs_f64(STARTUP_EVICT_SECS - now));
        }
    }
    if !s.evict_waiting.is_empty() {
        let ready: Vec<(u32, u32)> = s
            .evict_waiting
            .iter()
            .map(|(&serial, &generation)| (serial, generation))
            .filter(|&(serial, _)| {
                rest_pending(s, serial) == 0 && previews_pending(s, serial) == (0, 0)
            })
            .collect();
        let mut send = false;
        for (serial, generation) in ready {
            s.evict_waiting.remove(&serial);
            send |= s
                .drives
                .iter()
                .any(|d| d.drive.serial == serial && d.scan_gen == generation);
        }
        if send {
            request_evict(s);
        }
    }
    if !s.touched.is_empty() {
        let since = *s.touched_since.get_or_insert(now);
        if s.touched.len() >= TOUCH_BATCH || now - since >= TOUCH_SECS {
            let keys = std::mem::take(&mut s.touched);
            s.touched_since = None;
            send_cache(s, CacheCmd::Touch(keys));
        } else {
            tx.wake_after(Duration::from_secs_f64(TOUCH_SECS - (now - since)));
        }
    }
    // Leaving the Settings screen disarms "Clear cache" (nothing else shows it).
    if s.view != View::Settings {
        s.clear_armed = None;
    }
    match s.clear_armed {
        Some(at) => {
            let elapsed = at.elapsed();
            if elapsed >= CLEAR_CONFIRM {
                s.clear_armed = None;
                s.view == View::Settings
            } else {
                tx.wake_after(CLEAR_CONFIRM - elapsed);
                false
            }
        }
        None => false,
    }
}

/// After a scan's `Done`: the drive's old color entries go (files may have changed or gone)
/// and the cache thread is asked for its rows, which `apply_colors` seeds for the new tree.
fn load_colors(s: &mut State, serial: u32) {
    let before = s.color_index.len();
    s.color_index.remove_drive(serial);
    if s.color_index.len() != before {
        s.colors_dirty = true;
        s.palette_stale = true;
    }
    send_cache(s, CacheCmd::LoadColors { serial });
}

/// A file's colors from the pipeline, for a known drive. Only a new or changed entry marks the
/// index dirty and the palette stale (re-delivered identical colors change nothing).
fn insert_colors(
    s: &mut State,
    serial: u32,
    rel_path: PathBuf,
    c: [dv_preview::ColorSlot; dv_preview::SLOTS],
) {
    if s.drives.iter().any(|d| d.drive.serial == serial)
        && s.color_index.insert(serial, rel_path, c)
    {
        note_color_insert(s);
    }
}

/// Counts one color insert; under `DV_TIMING` logs the index size every 5,000.
fn note_color_insert(s: &mut State) {
    s.color_inserts += 1;
    s.colors_dirty = true;
    s.palette_stale = true;
    if s.color_inserts.is_multiple_of(5_000) && std::env::var_os("DV_TIMING").is_some() {
        eprintln!("dv: color index {} entries", s.color_index.len());
    }
}

/// Cached colors for a drive: each row whose key matches a file in the drive's current tree,
/// made for that file's current size and modified time, is inserted under the tree's own path,
/// unless the pipeline already delivered that file's colors (those are as new or newer). Rows
/// for files no longer in the tree, or for an older version of a file (a re-exported edit under
/// the same name), are ignored: the pipeline makes fresh colors for those. Never true: the
/// Colors screen re-searches on its own clock.
pub fn apply_colors(s: &mut State, m: ColorsMsg) -> bool {
    let ColorsMsg::Loaded { serial, rows } = m;
    if rows.is_empty() {
        return false;
    }
    let Some(tree) = s
        .drives
        .iter()
        .find(|d| d.drive.serial == serial)
        .and_then(|d| d.tree.as_ref())
    else {
        return false;
    };
    let mut by_key: HashMap<String, dv_cache::ColorRow> = rows
        .into_iter()
        .map(|r| (r.key.to_string_lossy().into_owned(), r))
        .collect();
    let files = tree
        .buckets
        .iter()
        .flat_map(|b| {
            b.projects
                .iter()
                .flat_map(|p| p.files.iter())
                .chain(b.loose_files.iter())
        })
        .chain(tree.loose_files.iter());
    let mut found: Vec<(PathBuf, [dv_preview::ColorSlot; dv_preview::SLOTS])> = Vec::new();
    for f in files {
        if by_key.is_empty() {
            break;
        }
        if let Some(row) = by_key.remove(&path_key(&f.rel_path))
            && row.matches(f.size, f.modified)
        {
            found.push((f.rel_path.clone(), row.slots));
        }
    }
    for (rel, c) in found {
        if s.color_index.contains(serial, &rel) {
            continue;
        }
        s.color_index.insert(serial, rel, c);
        note_color_insert(s);
    }
    false
}

/// True when the palette should be recomputed: the index changed since the last run, and
/// either the preview queues are empty or it grew by more than 500 entries with at least 10 s
/// (of `poll` clock) since the last run.
fn palette_due(
    stale: bool,
    len: usize,
    last_len: usize,
    last_at: Option<f64>,
    now: f64,
    queues_empty: bool,
) -> bool {
    if !stale || len == 0 {
        return false;
    }
    queues_empty || (len > last_len + 500 && last_at.is_none_or(|t| now - t >= 10.0))
}

/// No preview job is queued (running jobs may still finish).
fn preview_queues_empty(s: &State) -> bool {
    s.pipeline.as_ref().is_none_or(|p| p.pending() == (0, 0, 0))
}

/// Starts a palette worker when `palette_due`; one at a time.
fn maybe_palette(s: &mut State, now: f64) {
    if s.palette_running || !s.palette_stale {
        return;
    }
    let (Some(tx), Some(wake)) = (s.palette_tx.clone(), s.wake.clone()) else {
        return;
    };
    let empty = preview_queues_empty(s);
    let len = s.color_index.len();
    if !palette_due(true, len, s.palette_len, s.palette_at, now, empty) {
        return;
    }
    if empty && std::env::var_os("DV_TIMING").is_some() {
        eprintln!("dv: color index {len} entries");
    }
    s.palette_running = true;
    s.palette_stale = false;
    s.palette_len = len;
    s.palette_at = Some(now);
    colors::spawn_palette(s.color_index.slots_snapshot(), tx, wake);
}

/// The project's starred files in the tree's own case, for `contact_sheet_picks`.
fn starred_paths_for_project(s: &State, serial: u32, project: &Project) -> HashSet<PathBuf> {
    let Some(set) = s.stars.get(&serial).filter(|set| !set.is_empty()) else {
        return HashSet::new();
    };
    project
        .files
        .iter()
        .filter(|f| set.contains(&path_key(&f.rel_path)))
        .map(|f| f.rel_path.clone())
        .collect()
}

/// Stars or unstars one file, saves it on the cache thread and re-picks the project that holds
/// it: a newly picked file is marked `Pending` (a `Ready` tile stays) and queued as Demand.
/// The owning project is the one whose drive-relative path is the longest prefix of
/// `rel_path`. False for an unknown serial.
pub fn toggle_star(s: &mut State, serial: u32, rel_path: &Path) -> bool {
    let Some(view) = s.drives.iter().find(|d| d.drive.serial == serial) else {
        return false;
    };
    let owner = view.tree.as_ref().and_then(|t| owner_project(t, rel_path));
    toggle(s, serial, owner.as_deref(), rel_path)
}

/// `toggle_star` when the caller knows the owning project (`project_rel`, relative to the
/// drive root), as the Project and Starred screens do.
pub fn toggle_star_in(s: &mut State, serial: u32, project_rel: &Path, rel_path: &Path) -> bool {
    if !s.drives.iter().any(|d| d.drive.serial == serial) {
        return false;
    }
    toggle(s, serial, Some(project_rel), rel_path)
}

/// The drive-relative path of the project holding `rel_path`: the longest project path that
/// is a prefix of it, compared case-insensitively.
fn owner_project(tree: &Tree, rel_path: &Path) -> Option<PathBuf> {
    let key = path_key(rel_path);
    tree.buckets
        .iter()
        .flat_map(|b| &b.projects)
        .map(|p| project_rel(&tree.root, &p.path))
        .filter(|rel| {
            let pk = path_key(rel);
            key.len() > pk.len() && key.starts_with(&pk) && key[pk.len()..].starts_with('\\')
        })
        .max_by_key(|rel| rel.as_os_str().len())
}

fn toggle(s: &mut State, serial: u32, owner: Option<&Path>, rel_path: &Path) -> bool {
    let key = path_key(rel_path);
    let set = s.stars.entry(serial).or_default();
    let on = !set.contains(&key);
    if on {
        set.insert(key.clone());
    } else {
        set.remove(&key);
    }
    send_cache(
        s,
        CacheCmd::SetStar {
            serial,
            rel_path: rel_path.to_path_buf(),
            on,
        },
    );
    // A load in flight was read before this write and would undo it: ask again under a new
    // sequence number, so the stale reply is dropped. The cache thread runs commands in
    // order, so the new reply includes the write.
    if s.stars_inflight.contains_key(&serial) {
        load_stars(s, serial);
    }
    if let Some(owner) = owner {
        replan_picks(s, serial, Some(owner));
    }
    if !update_starred_entry(s, serial, owner, rel_path, on) {
        resolve_starred(s);
    }
    true
}

/// Applies one star change to `starred_files` without walking the trees: removes the entry, or
/// inserts it at its tree-order position (found through the owning project). False when the
/// owner or file cannot be found, so the caller does a full rebuild.
fn update_starred_entry(
    s: &mut State,
    serial: u32,
    owner: Option<&Path>,
    rel_path: &Path,
    on: bool,
) -> bool {
    let key = path_key(rel_path);
    if !on {
        s.starred_files
            .retain(|e| !(e.serial == serial && path_key(&e.rel_path) == key));
        return true;
    }
    let Some(owner) = owner else {
        return false;
    };
    // (bucket, project) index of a project by its drive-relative path, per drive.
    let locate = |s: &State, serial: u32, rel: &Path| -> Option<(usize, usize)> {
        let tree = s
            .drives
            .iter()
            .find(|d| d.drive.serial == serial)?
            .tree
            .as_ref()?;
        tree.buckets.iter().enumerate().find_map(|(bi, b)| {
            b.projects
                .iter()
                .position(|p| project_rel(&tree.root, &p.path) == rel)
                .map(|pi| (bi, pi))
        })
    };
    let Some(di) = s.drives.iter().position(|d| d.drive.serial == serial) else {
        return false;
    };
    let Some((bi, pi)) = locate(s, serial, owner) else {
        return false;
    };
    let Some(tree) = s.drives[di].tree.as_ref() else {
        return false;
    };
    let bucket = &tree.buckets[bi];
    let project = &bucket.projects[pi];
    let Some(fi) = project
        .files
        .iter()
        .position(|f| path_key(&f.rel_path) == key)
    else {
        return false;
    };
    let entry = StarredEntry {
        serial,
        rel_path: project.files[fi].rel_path.clone(),
        file: project.files[fi].clone(),
        bucket: bucket.name.clone(),
        project_name: crate::view::card::display_name(project),
        project_rel: project_rel(&tree.root, &project.path),
    };
    if s.starred_files
        .iter()
        .any(|e| e.serial == serial && path_key(&e.rel_path) == key)
    {
        return true;
    }
    let mut at = s.starred_files.len();
    for (i, e) in s.starred_files.iter().enumerate() {
        let Some(edi) = s.drives.iter().position(|d| d.drive.serial == e.serial) else {
            continue;
        };
        let after = if edi != di {
            edi > di
        } else if e.project_rel == entry.project_rel {
            let efi = project
                .files
                .iter()
                .position(|f| f.rel_path == e.rel_path)
                .unwrap_or(0);
            efi > fi
        } else {
            match locate(s, e.serial, &e.project_rel) {
                Some(pos) => pos > (bi, pi),
                None => false,
            }
        };
        if after {
            at = i;
            break;
        }
    }
    s.starred_files.insert(at, entry);
    true
}

/// The cache thread's stars for one drive: installs them and, when the drive's scan is `Done`,
/// re-picks its projects. During a rescan the kept tree is stale, so the set only waits for
/// the `plan_previews` that follows `Done`. A reply to any but the latest `LoadStars` for the
/// drive is stale and dropped (false). True when the set, picks or tiles changed.
pub fn apply_stars(s: &mut State, msg: StarsMsg) -> bool {
    match msg {
        StarsMsg::Loaded { serial, seq, stars } => {
            if s.stars_seq.get(&serial) != Some(&seq) {
                return false;
            }
            s.stars_inflight.remove(&serial);
            let set: HashSet<String> = stars.iter().map(|p| path_key(p)).collect();
            let set_changed = s
                .stars
                .get(&serial)
                .map_or(!set.is_empty(), |old| *old != set);
            s.stars.insert(serial, set);
            let done = s
                .drives
                .iter()
                .any(|d| d.drive.serial == serial && d.status == ScanStatus::Done);
            let replan_changed = done && replan_picks(s, serial, None);
            let changed = set_changed || replan_changed;
            if changed {
                resolve_starred(s);
                refresh_visible_tiles(s, serial);
            }
            changed
        }
    }
}

/// Recomputes picks for the drive's projects (only the one at drive-relative path `only`,
/// when given). When the drive's scan is `Done`, files that join the picks become `Pending`
/// unless already `Ready`, and are submitted as Demand jobs; otherwise (disconnected, or a
/// rescan with the old tree) only the picks change. True when any picks or tiles changed.
fn replan_picks(s: &mut State, serial: u32, only: Option<&Path>) -> bool {
    let Some(view) = s.drives.iter().find(|d| d.drive.serial == serial) else {
        return false;
    };
    let done = view.status == ScanStatus::Done;
    let scan_gen = view.scan_gen;
    let Some(tree) = view.tree.as_ref() else {
        return false;
    };
    let root = tree.root.clone();
    let mut updates: Vec<((u32, PathBuf), Vec<FileEntry>)> = Vec::new();
    for (bucket, project) in tree
        .buckets
        .iter()
        .flat_map(|b| b.projects.iter().map(move |p| (b, p)))
    {
        if let Some(rel) = only
            && project.path.strip_prefix(&root).ok() != Some(rel)
        {
            continue;
        }
        let starred = starred_paths_for_project(s, serial, project);
        let picked: Vec<FileEntry> = contact_sheet_picks(&project.files, &starred, PICKS)
            .into_iter()
            .cloned()
            .collect();
        let key = (serial, project.path.clone());
        if s.picks.get(&key).is_none_or(|old| {
            old.len() != picked.len() || old.iter().zip(&picked).any(|(a, b)| *a != b.rel_path)
        }) {
            log_picks(
                &bucket.name,
                &project.name,
                picked.iter().map(|f| &f.rel_path),
            );
        }
        updates.push(((serial, project.path.clone()), picked));
        if only.is_some() {
            break;
        }
    }
    let mut jobs = Vec::new();
    let mut changed = false;
    for (key, picked) in updates {
        let old: HashSet<&PathBuf> = s
            .picks
            .get(&key)
            .map(|v| v.iter().collect())
            .unwrap_or_default();
        for f in &picked {
            if !done || old.contains(&f.rel_path) {
                continue;
            }
            let tk = (serial, f.rel_path.clone());
            match s.thumbs.get(&tk) {
                Some(ThumbState::Ready(_)) => continue,
                Some(ThumbState::Pending) => {}
                _ => changed = true,
            }
            s.thumbs.insert(tk, ThumbState::Pending);
            jobs.push(PreviewJob {
                serial,
                scan_gen,
                root: root.clone(),
                entry: f.clone(),
            });
        }
        let new: Vec<PathBuf> = picked.into_iter().map(|f| f.rel_path).collect();
        if s.picks.get(&key) != Some(&new) {
            changed = true;
            s.picks.insert(key, new);
        }
    }
    if !jobs.is_empty()
        && let Some(p) = s.pipeline.as_ref()
    {
        p.submit(Tier::Demand, jobs);
    }
    changed
}

/// Opens the Project screen for the project at `path` (absolute, as in the tree) on the drive
/// with `serial`: groups its files, asks Demand tiles for each group's shown slice and every
/// starred file, and starts the info worker. A disconnected drive still opens, with no new
/// requests. False for an unknown drive or project.
pub fn open_project(s: &mut State, serial: u32, path: &Path) -> bool {
    let Some(view) = s.drives.iter().find(|d| d.drive.serial == serial) else {
        return false;
    };
    let connected = view.status != ScanStatus::Disconnected;
    let Some(tree) = view.tree.as_ref() else {
        return false;
    };
    let Some((bucket, project)) = tree
        .buckets
        .iter()
        .find_map(|b| b.projects.iter().find(|p| p.path == path).map(|p| (b, p)))
    else {
        return false;
    };
    let root = tree.root.clone();
    let groups = group_files(&root, project);
    let mut wanted: Vec<FileEntry> = groups
        .iter()
        .flat_map(|g| g.files[..g.shown].iter().cloned())
        .collect();
    // Starred files are requested even when they fall beyond the shown slices.
    if let Some(set) = s.stars.get(&serial) {
        wanted.extend(
            project
                .files
                .iter()
                .filter(|f| set.contains(&path_key(&f.rel_path)))
                .cloned(),
        );
    }
    let samples = info::pick_samples(&project.files);
    let rel = project_rel(&root, path);
    let (p_bucket, p_name) = (bucket.name.clone(), project.name.clone());
    let model = ProjectModel {
        serial,
        rel: rel.clone(),
        path: path.to_path_buf(),
        name: project.name.clone(),
        bucket: bucket.name.clone(),
        groups,
        info: None,
        range: shot_range(&project.files),
    };
    s.view = View::Project {
        serial,
        path: path.to_path_buf(),
    };
    s.project = Some(model);
    let requested = request_tiles(s, serial, &root, &wanted);
    if std::env::var_os("DV_TIMING").is_some() {
        // Nothing requested (every tile already known): no first tile to wait for.
        s.project_opened_at = (requested > 0).then(Instant::now);
        eprintln!(
            "dv: project opened {}/{} with {requested} demand tiles requested",
            p_bucket, p_name
        );
    }
    if connected {
        spawn_info(s, serial, root, rel, samples);
    }
    true
}

fn spawn_info(s: &State, serial: u32, root: PathBuf, rel: PathBuf, samples: info::Samples) {
    if let (Some(tx), Some(wake)) = (s.itx.clone(), s.wake.clone())
        && let Err(e) = info::spawn(serial, root, rel, samples, tx, wake)
    {
        logging::log(format!("dv: could not start the project info worker: {e}"));
    }
}

/// Back to the Library from any screen; closes the open project. Tiles stay in `thumbs` for a
/// quick reopen.
pub fn go_library(s: &mut State) {
    s.view = View::Library;
    s.project = None;
}

/// Shows the next page of the open project's group `group_index` and asks for its tiles.
/// False when nothing new is shown.
pub fn show_more_in(s: &mut State, group_index: usize) -> bool {
    let Some(p) = s.project.as_mut() else {
        return false;
    };
    let serial = p.serial;
    let Some(g) = p.groups.get_mut(group_index) else {
        return false;
    };
    let before = g.shown;
    show_more(g);
    if g.shown == before {
        return false;
    }
    let fresh = g.files[before..g.shown].to_vec();
    if let Some(root) = drive_root(s, serial) {
        request_tiles(s, serial, &root, &fresh);
    }
    true
}

/// Opens the Starred screen and asks for every starred file's tile on connected drives.
pub fn open_starred(s: &mut State) {
    s.view = View::Starred;
    s.project = None;
    let serials: Vec<u32> = s.drives.iter().map(|d| d.drive.serial).collect();
    for serial in serials {
        refresh_visible_tiles(s, serial);
    }
}

/// Opens the Colors screen: the hex field shows the query's color when it is empty, and the
/// search runs at once over the index as it stands.
pub fn open_colors(s: &mut State) {
    s.view = View::Colors;
    s.project = None;
    if s.color_hex.text.is_empty() {
        let hex = colors::hex_of(dv_preview::color::oklab_to_srgb(s.color_query.lab));
        s.color_hex = TextEdit::new(hex.clone());
        s.color_hex_seen = hex;
    }
    s.color_shown = COLOR_PAGE;
    s.colors_empty_seen = s.color_index.is_empty();
    run_color_query(s);
}

/// Searches the color index for `color_query` (in memory, at most `COLOR_LIMIT` hits),
/// resolves each hit against its drive tree (hits no tree holds are dropped), stores them in
/// `color_hits`, clears `colors_dirty` and, on the Colors screen, asks for the shown tiles.
pub fn run_color_query(s: &mut State) {
    let t0 = Instant::now();
    let hits = colors::query(&s.color_index, &s.color_query, COLOR_LIMIT);
    // Hit order per (serial, path); one pass over each tree that holds a hit fills them in.
    let want: HashMap<(u32, &Path), usize> = hits
        .iter()
        .enumerate()
        .map(|(i, h)| ((h.serial, h.rel_path.as_path()), i))
        .collect();
    let mut found: Vec<Option<ColorResult>> = vec![None; hits.len()];
    let serials: HashSet<u32> = hits.iter().map(|h| h.serial).collect();
    for d in s
        .drives
        .iter()
        .filter(|d| serials.contains(&d.drive.serial))
    {
        let serial = d.drive.serial;
        let Some(tree) = d.tree.as_ref() else {
            continue;
        };
        let mut place = |f: &FileEntry, bucket: &str, project: String, rel: Option<PathBuf>| {
            if let Some(&i) = want.get(&(serial, f.rel_path.as_path()))
                && let Some(slots) = s.color_index.get(serial, &f.rel_path)
            {
                found[i] = Some(ColorResult {
                    hit: hits[i].clone(),
                    file: f.clone(),
                    bucket: bucket.to_string(),
                    project,
                    project_rel: rel,
                    slots: *slots,
                });
            }
        };
        for b in &tree.buckets {
            for pr in &b.projects {
                if pr
                    .files
                    .iter()
                    .any(|f| want.contains_key(&(serial, f.rel_path.as_path())))
                {
                    let name = crate::view::card::display_name(pr);
                    let rel = project_rel(&tree.root, &pr.path);
                    for f in &pr.files {
                        place(f, &b.name, name.clone(), Some(rel.clone()));
                    }
                }
            }
            for f in &b.loose_files {
                place(f, &b.name, "Loose files".into(), None);
            }
        }
        for f in &tree.loose_files {
            place(f, "Drive root", "Loose files".into(), None);
        }
    }
    s.color_hits = found.into_iter().flatten().collect();
    s.colors_dirty = false;
    if std::env::var_os("DV_TIMING").is_some() {
        eprintln!(
            "dv: color query {} hits in {} ms",
            s.color_hits.len(),
            t0.elapsed().as_millis()
        );
    }
    if s.view == View::Colors {
        request_color_tiles(s);
    }
}

/// Demand tiles for the first shown color results (at most `COLOR_THUMBS`) and the tray's
/// items, per drive.
fn request_color_tiles(s: &mut State) {
    let n = s.color_shown.min(COLOR_THUMBS);
    let mut per: Vec<(u32, Vec<FileEntry>)> = Vec::new();
    for r in s.color_hits.iter().take(n) {
        match per.iter_mut().find(|(serial, _)| *serial == r.hit.serial) {
            Some((_, v)) => v.push(r.file.clone()),
            None => per.push((r.hit.serial, vec![r.file.clone()])),
        }
    }
    for (serial, files) in per {
        if let Some(root) = drive_root(s, serial) {
            request_tiles(s, serial, &root, &files);
        }
    }
}

/// Sets the search color (OKLab) and searches again. The hex field follows unless `from_hex`
/// (the field is the source, so its text and caret stay as typed).
pub fn set_query_color(s: &mut State, lab: [f32; 3], from_hex: bool) {
    s.color_query.lab = lab;
    if !from_hex {
        let hex = colors::hex_of(dv_preview::color::oklab_to_srgb(lab));
        s.color_hex = TextEdit::new(hex.clone());
        s.color_hex_seen = hex;
    }
    s.color_shown = COLOR_PAGE;
    run_color_query(s);
}

/// The hex field's text as a color: searches when it parses to a new color. True when it did.
pub fn apply_hex(s: &mut State) -> bool {
    s.color_hex_seen = s.color_hex.text.clone();
    match colors::lab_of_hex(&s.color_hex.text) {
        Some(lab) if lab != s.color_query.lab => {
            set_query_color(s, lab, true);
            true
        }
        _ => false,
    }
}

/// Tolerance segment `n` (1..=10) pressed: tolerance `n * 0.04`, then search again.
pub fn set_tolerance(s: &mut State, n: u32) {
    s.color_query.tolerance = n.clamp(1, 10) as f32 * 0.04;
    run_color_query(s);
}

/// The tolerance segment the current tolerance lights up to, 1..=10.
pub fn tolerance_level(q: &ColorQuery) -> u32 {
    (q.tolerance / 0.04).round().clamp(1.0, 10.0) as u32
}

/// "Main color" (`true`) or "Any shade" (`false`), then search again.
pub fn set_main_only(s: &mut State, main_only: bool) {
    s.color_query.main_only = main_only;
    run_color_query(s);
}

/// "Show more": `COLOR_PAGE` more results, at most `COLOR_THUMBS`, and their tiles.
pub fn show_more_colors(s: &mut State) {
    s.color_shown = (s.color_shown + COLOR_PAGE).min(COLOR_THUMBS);
    if s.view == View::Colors {
        request_color_tiles(s);
    }
}

/// Adds the file to the collage or takes it out; true when it is in afterwards.
pub fn toggle_collage(s: &mut State, serial: u32, rel_path: &Path, size: u64) -> bool {
    s.collage.toggle(serial, rel_path, size)
}

/// Newline-joined absolute paths of the collage's files on connected drives, for Copy paths.
pub fn collage_paths_text(s: &State) -> String {
    s.collage
        .absolute_paths(s)
        .iter()
        .map(|p| p.display().to_string())
        .collect::<Vec<_>>()
        .join("\r\n")
}

/// Hands `paths` to the drag thread, unless a drag runs already or there is nothing to drag.
/// Must run on the UI thread (a handler). The outcome comes back through the drag channel,
/// which `drain` reads into `last_drag`. True when a drag started.
pub fn start_drag(s: &mut State, paths: Vec<PathBuf>) -> bool {
    if s.drag_active || paths.is_empty() {
        return false;
    }
    if s.drag_tx.is_none() {
        let (tx, rx) = mpsc::channel::<DragOutcome>();
        s.drag_tx = Some(tx);
        s.drag_rx = Some(rx);
    }
    let Some(tx) = s.drag_tx.clone() else {
        return false;
    };
    s.drag_active = true;
    s.drag_requested = paths.len();
    s.drag_started_at = None;
    #[cfg(test)]
    {
        let _ = tx;
        s.drags_started.push(paths);
    }
    #[cfg(not(test))]
    {
        let wake = s.wake.clone();
        dv_dragout::drag_files(paths, move |outcome| {
            if tx.send(outcome).is_ok()
                && let Some(w) = wake
            {
                (*w)();
            }
        });
    }
    true
}

/// One `on_drag` phase of a drag handle: a press arms it, and the first move past
/// `DRAG_THRESHOLD` starts one drag of `paths(s)` for that press. Returns true when it started.
pub fn drag_phase(
    s: &mut State,
    phase: rune::Phase,
    dx: f32,
    dy: f32,
    paths: impl FnOnce(&State) -> Vec<PathBuf>,
) -> bool {
    match phase {
        rune::Phase::Down => {
            s.drag_pressed = false;
            false
        }
        rune::Phase::Move => {
            if s.drag_pressed || (dx * dx + dy * dy).sqrt() <= DRAG_THRESHOLD {
                return false;
            }
            s.drag_pressed = true;
            let p = paths(s);
            start_drag(s, p)
        }
        rune::Phase::Up => {
            s.drag_pressed = false;
            false
        }
    }
}

/// The single file a tile drags: its absolute path when its drive is connected.
pub fn file_drag_paths(s: &State, serial: u32, rel_path: &Path) -> Vec<PathBuf> {
    live_path(s, serial, rel_path).into_iter().collect()
}

/// A drag's outcome: stored in `last_drag`, the drag slot freed; any outcome but `Cancelled`
/// makes `poll` show its note on the tray for `DRAG_NOTE_SECS`. True (the tray may change).
pub fn apply_drag(s: &mut State, outcome: DragOutcome) -> bool {
    if let DragOutcome::Failed(why) = &outcome {
        logging::log(format!("dv: drag-out failed: {why}"));
    }
    s.drag_fresh = outcome != DragOutcome::Cancelled;
    s.last_drag = Some(outcome);
    s.drag_active = false;
    s.drag_started_at = None;
    true
}

/// The tray's line for an outcome: "Copied", "N of M files were not available", or the
/// failure text; `None` for a cancelled drag. `requested` is how many files the drag was given.
pub fn drag_note_text(outcome: &DragOutcome, requested: usize) -> Option<String> {
    match outcome {
        DragOutcome::Copied { skipped: 0 } => Some("Copied".into()),
        DragOutcome::Copied { skipped } => Some(format!(
            "{skipped} of {} files were not available",
            requested.max(*skipped)
        )),
        DragOutcome::Cancelled => None,
        DragOutcome::Failed(why) => {
            let mut c = why.chars();
            c.next()
                .map(|f| f.to_uppercase().chain(c).collect::<String>())
        }
    }
}

impl State {
    /// The note the tray shows for the last drag, while it shows (`DRAG_NOTE_SECS` after the
    /// outcome arrived).
    pub fn drag_note(&self) -> Option<String> {
        self.drag_note_until?;
        drag_note_text(self.last_drag.as_ref()?, self.drag_requested)
    }
}

/// The drive the Storage nav opens: the first connected drive, else the first drive at all.
pub fn storage_serial(s: &State) -> Option<u32> {
    s.drives
        .iter()
        .find(|d| d.status != ScanStatus::Disconnected)
        .or_else(|| s.drives.first())
        .map(|d| d.drive.serial)
}

/// Opens the Storage screen for the drive with `serial`, building its model from the tree when
/// none is cached yet. False (and the view unchanged) for an unknown serial.
pub fn open_storage(s: &mut State, serial: u32) -> bool {
    let Some(d) = s.drives.iter().find(|d| d.drive.serial == serial) else {
        return false;
    };
    if !s.storage.contains_key(&serial)
        && let Some(m) = StorageModel::build(d)
    {
        s.storage.insert(serial, m);
    }
    s.view = View::Storage { serial };
    s.project = None;
    true
}

/// After a scan's `Done`: the drive's Storage model from its new tree (hashing state and the
/// Compare panel start over).
fn rebuild_storage(s: &mut State, serial: u32) {
    let Some(m) = s
        .drives
        .iter()
        .find(|d| d.drive.serial == serial)
        .and_then(StorageModel::build)
    else {
        return;
    };
    s.storage.insert(serial, m);
}

/// Compares the dump day of `date` (the first, biggest, overlap of that date) by name and size
/// with the union of the files of every project dated that day, and stores the result on the
/// drive's model. Pure, over the tree in memory. False when there is no such model, overlap or
/// project.
pub fn run_compare(s: &mut State, serial: u32, date: Date) -> bool {
    let Some(tree) = s
        .drives
        .iter()
        .find(|d| d.drive.serial == serial)
        .and_then(|d| d.tree.as_ref())
    else {
        return false;
    };
    let Some(m) = s.storage.get(&serial) else {
        return false;
    };
    let Some(ov) = m.overlaps.iter().find(|o| o.day.date == date) else {
        return false;
    };
    let paths: Vec<&PathBuf> = m
        .overlaps
        .iter()
        .filter(|o| o.day.date == date)
        .map(|o| &o.project_path)
        .collect();
    let projects: Vec<&Project> = tree
        .buckets
        .iter()
        .flat_map(|b| &b.projects)
        .filter(|p| paths.contains(&&p.path))
        .collect();
    if projects.is_empty() {
        return false;
    }
    let files: Vec<FileEntry> = projects
        .iter()
        .flat_map(|p| p.files.iter().cloned())
        .collect();
    let result = dv_scan::compare(&ov.day.files, &files);
    if let Some(m) = s.storage.get_mut(&serial) {
        m.compare = Some((date, result));
    }
    true
}

/// After a scan's `Done`: hashing for this drive waits until the previews' Picks and Demand
/// queues are empty (`poll` checks). A new scan replaces an earlier wait.
fn queue_hashing(s: &mut State, serial: u32) {
    if let Some(generation) = s
        .drives
        .iter()
        .find(|d| d.drive.serial == serial)
        .map(|d| d.scan_gen)
    {
        s.hash_waiting.insert(serial, generation);
    }
}

/// `(demand, picks)` preview work outstanding for one drive: its Demand jobs not yet taken by a
/// worker, and its Picks jobs not yet finished (queued or running), so hashing never overlaps
/// that drive's picks tier.
fn previews_pending(s: &State, serial: u32) -> (usize, usize) {
    #[cfg(test)]
    if let Some(p) = s.test_previews_pending {
        return p;
    }
    s.pipeline
        .as_ref()
        .map_or((0, 0), |p| p.pending_for(serial))
}

/// Called by `poll` after draining: for each waiting drive whose preview Picks and Demand work
/// is done, starts its hashing, at most once per scan generation. True when a Storage screen
/// showing one of those drives changed.
fn start_waiting_hashing(s: &mut State) -> bool {
    if s.hash_waiting.is_empty() {
        return false;
    }
    let ready: Vec<(u32, u32)> = s
        .hash_waiting
        .iter()
        .map(|(&serial, &generation)| (serial, generation))
        .filter(|&(serial, _)| previews_pending(s, serial) == (0, 0))
        .collect();
    let mut changed = false;
    for (serial, generation) in ready {
        s.hash_waiting.remove(&serial);
        let current = s
            .drives
            .iter()
            .any(|d| d.drive.serial == serial && d.scan_gen == generation);
        if !current {
            continue;
        }
        start_hashing(s, serial);
        changed |= s.view == View::Storage { serial };
    }
    changed
}

/// Queues the drive's candidate files (every same-name same-size group, and same-size files
/// under different names) for head-and-tail hashing against the drive's live root, and records
/// how many files are pending on its Storage model. Skipped unless the scan is `Done`.
pub fn start_hashing(s: &mut State, serial: u32) {
    let Some(d) = s.drives.iter().find(|d| d.drive.serial == serial) else {
        return;
    };
    if d.status != ScanStatus::Done {
        return;
    }
    let Some(tree) = d.tree.as_ref() else {
        return;
    };
    let root = d.drive.root();
    let letter = d.drive.letter;
    let scan_gen = d.scan_gen;
    let sets = hash_candidates(tree);
    let jobs: Vec<HashJob> = sets
        .iter()
        .flatten()
        .map(|f| HashJob {
            serial,
            scan_gen,
            root: root.clone(),
            entry: f.clone(),
        })
        .collect();
    let n = jobs.len();
    if std::env::var_os("DV_TIMING").is_some() {
        eprintln!("dv: hashing {n} candidates for {letter}:");
    }
    begin_hashing(s, serial, sets);
    #[cfg(test)]
    s.hash_submitted.extend(jobs.iter().cloned());
    if let Some(h) = s.hasher.as_ref() {
        // Jobs still queued from an earlier scan of this drive are superseded.
        h.cancel(serial);
        h.submit(jobs);
    }
    if n == 0 {
        log_hashing_complete(s, serial);
    }
}

/// Installs a fresh hashing run for `sets` and sets the model's pending count.
fn begin_hashing(s: &mut State, serial: u32, sets: Vec<Vec<FileEntry>>) {
    let run = HashRun::new(sets);
    let n = run.set_of.len();
    s.hashing.insert(serial, run);
    if let Some(m) = s.storage.get_mut(&serial) {
        m.candidates_pending = n;
    }
}

/// A removed drive: drops its queued hash jobs and its run; nothing is pending any more.
fn stop_hashing(s: &mut State, serial: u32) {
    if let Some(h) = s.hasher.as_ref() {
        h.cancel(serial);
    }
    s.hashing.remove(&serial);
    s.hash_waiting.remove(&serial);
    if let Some(m) = s.storage.get_mut(&serial) {
        m.candidates_pending = 0;
    }
}

/// `DV_TIMING` only: the run's time to completion, its checked ("verified") groups and their
/// bytes, and the same-name same-size groups left unchecked.
fn log_hashing_complete(s: &State, serial: u32) {
    if std::env::var_os("DV_TIMING").is_none() {
        return;
    }
    let (Some(run), Some(m)) = (s.hashing.get(&serial), s.storage.get(&serial)) else {
        return;
    };
    let letter = s
        .drives
        .iter()
        .find(|d| d.drive.serial == serial)
        .map_or('?', |d| d.drive.letter);
    eprintln!(
        "dv: hashing complete in {} ms: {} verified groups, {} recoverable, {} unchecked on {letter}:",
        run.started.elapsed().as_millis(),
        m.checked.len(),
        m.recoverable(),
        m.unchecked.len(),
    );
}

/// One hash result; see `apply_hashes`.
pub fn apply_hash(s: &mut State, m: HashMsg) -> bool {
    apply_hashes(s, vec![m])
}

/// Hash results, stored per `(serial, rel_path)` in each drive's run. The candidate sets they
/// complete are settled into the drive's model once per call (checked groups added, refuted
/// same-name groups removed, both lists sorted once). A result is ignored unless the drive's
/// scan is `Done` with a model and a run that holds the file unresolved. True only when a
/// recorded result belongs to the drive the Storage screen is showing (its pending count or
/// groups changed); other screens do not redraw for hashing.
pub fn apply_hashes(s: &mut State, msgs: Vec<HashMsg>) -> bool {
    let mut completed: HashMap<u32, Vec<usize>> = HashMap::new();
    let mut changed = false;
    for m in msgs {
        // A result from an earlier scan (the drive was re-plugged since) is dropped.
        let done = s.drives.iter().any(|d| {
            d.drive.serial == m.serial && d.status == ScanStatus::Done && d.scan_gen == m.scan_gen
        });
        if !done {
            continue;
        }
        let (Some(run), Some(model)) = (s.hashing.get_mut(&m.serial), s.storage.get_mut(&m.serial))
        else {
            continue;
        };
        match run.record(m.rel_path, m.result.ok()) {
            Recorded::Ignored => continue,
            Recorded::Stored => {}
            Recorded::Completed(i) => completed.entry(m.serial).or_default().push(i),
        }
        model.candidates_pending = model.candidates_pending.saturating_sub(1);
        changed |= s.view == View::Storage { serial: m.serial };
        if model.candidates_pending == 0 {
            // Settle before logging so the line counts the final groups.
            if let Some(sets) = completed.remove(&m.serial) {
                settle(model, run, &sets);
            }
            log_hashing_complete(s, m.serial);
        }
    }
    for (serial, sets) in completed {
        if let (Some(run), Some(model)) = (s.hashing.get(&serial), s.storage.get_mut(&serial)) {
            settle(model, run, &sets);
        }
    }
    changed
}

/// The files the open project's groups show (`files[..shown]` of each group).
fn shown_files(p: &ProjectModel) -> impl Iterator<Item = &FileEntry> {
    p.groups.iter().flat_map(|g| g.files[..g.shown].iter())
}

/// Installs project info when it is for the open project. False otherwise.
pub fn apply_info(s: &mut State, m: InfoMsg) -> bool {
    match m {
        InfoMsg::Ready { serial, rel, info } => match s.project.as_mut() {
            Some(p) if p.serial == serial && p.rel == rel => {
                p.info = Some(info);
                true
            }
            _ => false,
        },
    }
}

/// The drive's root for reading files: the live letter while a rescan runs (the kept tree
/// still carries the old letter), else the tree's root.
fn drive_root(s: &State, serial: u32) -> Option<PathBuf> {
    let d = s.drives.iter().find(|d| d.drive.serial == serial)?;
    if d.status == ScanStatus::Scanning {
        return Some(d.drive.root());
    }
    d.tree.as_ref().map(|t| t.root.clone())
}

/// Queues Demand jobs for the files with no tile state yet, marks them `Pending` and records
/// them for the `DEMAND_CAP` eviction. Files already Pending, Ready or Failed are left alone
/// (the pipeline would skip a queued duplicate anyway). Nothing happens while the drive is
/// disconnected.
fn request_tiles(s: &mut State, serial: u32, root: &Path, files: &[FileEntry]) -> usize {
    let Some(scan_gen) = s
        .drives
        .iter()
        .find(|d| d.drive.serial == serial && d.status != ScanStatus::Disconnected)
        .map(|d| d.scan_gen)
    else {
        return 0;
    };
    let mut jobs = Vec::new();
    for f in files {
        if f.kind == FileKind::Other {
            continue;
        }
        let key = (serial, f.rel_path.clone());
        if s.thumbs.contains_key(&key) {
            continue;
        }
        s.thumbs.insert(key.clone(), ThumbState::Pending);
        s.demand_order.push_back(key);
        jobs.push(PreviewJob {
            serial,
            scan_gen,
            root: root.to_path_buf(),
            entry: f.clone(),
        });
    }
    evict_demand(s);
    // Photos first, as for picks: a video can hold a worker for seconds.
    jobs.sort_by_key(|j| j.entry.kind == FileKind::Video);
    let n = jobs.len();
    if !jobs.is_empty()
        && let Some(p) = s.pipeline.as_ref()
    {
        p.submit(Tier::Demand, jobs);
    }
    n
}

/// Keys whose tiles are on screen or may be any moment, so `evict_demand` must keep them: every
/// project's current picks, the open project's shown slices and every starred file of it (the
/// starred strip), and, on the Starred screen, the starred files of connected drives.
fn protected_keys(s: &State) -> HashSet<(u32, PathBuf)> {
    let mut keep: HashSet<(u32, PathBuf)> = s
        .picks
        .iter()
        .flat_map(|((serial, _), v)| v.iter().map(move |p| (*serial, p.clone())))
        .collect();
    if let Some(p) = s.project.as_ref() {
        keep.extend(shown_files(p).map(|f| (p.serial, f.rel_path.clone())));
        keep.extend(
            s.starred_files
                .iter()
                .filter(|e| e.serial == p.serial && e.project_rel == p.rel)
                .map(|e| (e.serial, e.rel_path.clone())),
        );
    }
    if s.view == View::Starred {
        keep.extend(s.visible_starred().map(|e| (e.serial, e.rel_path.clone())));
    }
    if s.view == View::Colors {
        keep.extend(
            s.color_hits
                .iter()
                .take(s.color_shown.min(COLOR_THUMBS))
                .map(|r| (r.hit.serial, r.file.rel_path.clone())),
        );
    }
    // The tray's thumbnails.
    keep.extend(s.collage.items().iter().cloned());
    keep
}

/// Drops the oldest demand keys beyond `DEMAND_CAP` from `thumbs`. A protected key (see
/// `protected_keys`) is never dropped: it moves to the back of the queue and stays tracked, so
/// it can be evicted once it is off screen. When everything is protected `thumbs` may exceed
/// the cap; the loop gives up after one full pass over the queue.
fn evict_demand(s: &mut State) {
    if s.demand_order.len() <= DEMAND_CAP {
        return;
    }
    let keep = protected_keys(s);
    let mut evict = Vec::new();
    let mut budget = s.demand_order.len();
    while s.demand_order.len() > DEMAND_CAP && budget > 0 {
        budget -= 1;
        let Some(key) = s.demand_order.pop_front() else {
            break;
        };
        if keep.contains(&key) {
            s.demand_order.push_back(key);
        } else {
            evict.push(key);
        }
    }
    for key in evict {
        s.thumbs.remove(&key);
    }
}

/// Before every frame. Drains every waiting message, then starts any hashing that was waiting
/// for the previews and, when due, a palette run (`now` is seconds since start); true when
/// visible state changed.
pub fn poll(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    let mut changed = drain(s);
    maybe_palette(s, now);
    changed |= poll_colors(s, now, tx);
    changed |= poll_drag_watchdog(s, now, tx);
    changed |= poll_drag_note(s, now, tx);
    changed |= poll_cache(s, now, tx);
    if app_handle().is_some_and(|h| h.is_visible()) {
        note_shown();
    }
    crate::tray::sync_state(s);
    start_waiting_hashing(s) | changed
}

/// The last resort against a drag that never reports back (a hung drop target): `poll` stamps
/// the running drag's start, and `DRAG_WATCHDOG_SECS` later frees the drag slot and records
/// `Failed(DRAG_STUCK)`. A late outcome from the drag thread still lands afterwards. True when
/// it fired.
fn poll_drag_watchdog(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    if !s.drag_active {
        s.drag_started_at = None;
        return false;
    }
    let started = *s.drag_started_at.get_or_insert(now);
    let left = DRAG_WATCHDOG_SECS - (now - started);
    if left > 0.0 {
        tx.wake_after(Duration::from_secs_f64(left));
        return false;
    }
    logging::log(format!(
        "dv: drag-out did not report back in {DRAG_WATCHDOG_SECS} s; freeing the drag slot"
    ));
    apply_drag(s, DragOutcome::Failed(DRAG_STUCK.into()))
}

/// The Colors screen's share of `poll`: a hex field whose text changed searches when it parses
/// to a new color, and while the screen shows, an index that changed is searched again at most
/// once a second (a wake is asked for the rest of the second). True when results changed.
fn poll_colors(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    if s.view != View::Colors {
        return false;
    }
    // The empty-index text depends on the index alone, not on the hits.
    let empty = s.color_index.is_empty();
    let flipped = s.colors_empty_seen != empty;
    s.colors_empty_seen = empty;
    if s.color_hex.text != s.color_hex_seen && apply_hex(s) {
        s.color_query_at = Some(now);
        return true;
    }
    if !s.colors_dirty {
        return flipped;
    }
    if let Some(at) = s.color_query_at
        && now - at < 1.0
    {
        tx.wake_after(Duration::from_secs_f64(1.0 - (now - at)));
        return flipped;
    }
    let before = s.color_hits.clone();
    run_color_query(s);
    s.color_query_at = Some(now);
    s.color_hits != before || flipped
}

/// Stamps the tray note when an outcome arrived and ends it after `DRAG_NOTE_SECS`.
fn poll_drag_note(s: &mut State, now: f64, tx: &mut Tx) -> bool {
    if s.drag_fresh {
        s.drag_fresh = false;
        s.drag_note_until = Some(now + DRAG_NOTE_SECS);
        tx.wake_after(Duration::from_secs_f64(DRAG_NOTE_SECS));
        return true;
    }
    match s.drag_note_until {
        Some(t) if now >= t => {
            s.drag_note_until = None;
            true
        }
        _ => false,
    }
}

fn drain(s: &mut State) -> bool {
    let mut changed = false;
    if let Some(rx) = s.rx.as_ref() {
        let pending: Vec<(u32, u32, ScanMsg)> = rx.try_iter().collect();
        for (serial, generation, msg) in pending {
            changed |= apply_gen(s, serial, generation, msg);
        }
    }
    if let Some(drx) = s.drx.as_ref() {
        let pending: Vec<DriveEvent> = drx.try_iter().collect();
        for e in pending {
            changed |= apply_drive(s, e);
        }
    }
    if let Some(srx) = s.srx.as_ref() {
        let pending: Vec<StarsMsg> = srx.try_iter().collect();
        for m in pending {
            changed |= apply_stars(s, m);
        }
    }
    if let Some(rx) = s.settings_rx.as_ref() {
        let pending: Vec<SettingsMsg> = rx.try_iter().collect();
        for SettingsMsg::Loaded(loaded) in pending {
            if !s.settings_touched && s.settings != loaded {
                s.settings = loaded;
                // Only the Settings screen shows them (the tray syncs on every poll).
                changed |= s.view == View::Settings;
            }
            if !s.settings_loaded {
                s.settings_loaded = true;
                let on = s.settings.autostart;
                send_autostart(s, AutostartCmd::Reconcile(on));
            }
        }
    }
    if let Some(urx) = s.usage_rx.as_ref() {
        let pending: Vec<CacheMsg> = urx.try_iter().collect();
        for CacheMsg::Usage { bytes, by_drive } in pending {
            if s.cache_bytes != Some(bytes) || s.cache_by_drive != by_drive {
                s.cache_bytes = Some(bytes);
                s.cache_by_drive = by_drive;
                changed |= s.view == View::Settings;
            }
        }
    }
    if let Some(hrx) = s.hrx.as_ref() {
        let pending: Vec<HashMsg> = hrx.try_iter().collect();
        if !pending.is_empty() {
            changed |= apply_hashes(s, pending);
        }
    }
    if let Some(irx) = s.irx.as_ref() {
        let pending: Vec<InfoMsg> = irx.try_iter().collect();
        for m in pending {
            changed |= apply_info(s, m);
        }
    }
    if let Some(crx) = s.crx.as_ref() {
        let pending: Vec<ColorsMsg> = crx.try_iter().collect();
        for m in pending {
            changed |= apply_colors(s, m);
        }
    }
    if let Some(prx) = s.prx.as_ref() {
        let pending: Vec<PreviewMsg> = prx.try_iter().collect();
        for m in pending {
            changed |= apply_preview(s, m);
        }
    }
    if let Some(palette) = s.palette_rx.as_ref().and_then(|r| r.try_iter().last()) {
        s.palette_running = false;
        // An empty reply from a non-empty index is a worker that failed: keep the old palette;
        // the next index change makes a new run due.
        if !(palette.is_empty() && !s.color_index.is_empty()) {
            // The palette shows only on the Colors screen.
            changed |= s.view == View::Colors && s.palette != palette;
            s.palette = palette;
        }
    }
    if let Some(drx) = s.drag_rx.as_ref() {
        let pending: Vec<DragOutcome> = drx.try_iter().collect();
        for o in pending {
            changed |= apply_drag(s, o);
        }
    }
    changed
}

fn apply_preview(s: &mut State, m: PreviewMsg) -> bool {
    // A result for a job made before the drive was re-plugged and rescanned is dropped whole:
    // its tile, failure and colors describe the old scan.
    if s.drives
        .iter()
        .any(|d| d.drive.serial == m.serial && d.scan_gen != m.scan_gen)
    {
        return false;
    }
    if m.colors_only {
        if let Some(c) = m.colors {
            insert_colors(s, m.serial, m.rel_path, c);
        }
        // Not a visible change by itself: the Colors screen re-searches on its own clock.
        return false;
    }
    #[cfg(test)]
    s.preview_order.push(m.rel_path.clone());
    if m.tier == Tier::Picks
        && m.result.is_ok()
        && dv_scan::kind_of(&m.rel_path) == FileKind::Video
        && std::env::var_os("DV_TIMING").is_some()
        && let Some(t0) = s.picks_planned_at
    {
        eprintln!(
            "dv: video pick tile {} at {} ms",
            m.rel_path.display(),
            t0.elapsed().as_millis()
        );
    }
    if m.tier == Tier::Demand
        && m.result.is_ok()
        && s.project.as_ref().is_some_and(|p| p.serial == m.serial)
        && let Some(t0) = s.project_opened_at.take()
    {
        eprintln!(
            "dv: first demand tile at {} ms ({})",
            t0.elapsed().as_millis(),
            m.rel_path.display()
        );
    }
    if let Some(c) = m.colors {
        // Not a visible change by itself: the Colors screen re-searches on its own clock.
        insert_colors(s, m.serial, m.rel_path.clone(), c);
    }
    let key = (m.serial, m.rel_path);
    if !s.thumbs.contains_key(&key) {
        // Not planned (a Rest-tier file we do not show yet, or a stale drive). Remember
        // nothing: Milestone 3 will index these for the Project screen.
        return false;
    }
    if matches!(m.result, Ok(Some(_))) {
        // A tile read from (or just made into) the cache: recently used, for the eviction.
        s.touched.push(key.clone());
    }
    let state = match m.result {
        Ok(Some(tile)) => match s.images.as_ref() {
            Some(images) => ThumbState::Ready(images.rgba(tile.width, tile.height, tile.rgba)),
            // No GPU image cache (a headless test): nothing visible changes.
            None => return false,
        },
        // A Rest-tier result: cached on disk, no tile shipped. A planned key stays Pending.
        Ok(None) => return false,
        Err(_) => ThumbState::Failed,
    };
    s.thumbs.insert(key, state);
    true
}

fn st(files: u64, bytes: u64, photos: u64, raws: u64, videos: u64) -> Stats {
    Stats {
        files,
        bytes,
        photos,
        raws,
        videos,
        others: files - photos - raws - videos,
    }
}

fn proj(bucket: &str, name: &str, date: Option<(i32, u32, u32)>, stats: Stats) -> Project {
    let mut p = proj_files(bucket, name, date, stats);
    // Dance Night is a raw shoot: its files sit in a `RAW` folder.
    if name.ends_with("Dance Night") {
        for (i, f) in p.files.iter_mut().enumerate() {
            f.rel_path = PathBuf::from(format!("{bucket}\\{name}\\RAW\\DSC0{}.ARW", i + 1));
            f.kind = FileKind::Raw;
            // Shot a minute apart from 18:00 UTC on Oct 24, 2026, so the Project screen's
            // "Shot" line matches the folder's date.
            f.modified = std::time::UNIX_EPOCH
                + std::time::Duration::from_secs(1_792_864_800 + 60 * i as u64);
        }
        // A real-sized raw that the card dump also holds (same name and size), so the Storage
        // screen has a tier-1 duplicate and a compare match.
        p.files[5].size = FIXTURE_DUP_SIZE;
    }
    p
}

/// The size of `DSC06.ARW` in Dance Night and in the fixture's dump day.
const FIXTURE_DUP_SIZE: u64 = 52_428_800;

/// The fixture's card dump: project `2026` holding the day `2026-10-24` (three raws, one of
/// them Dance Night's `DSC06.ARW`), plus a loose import log in the bucket.
fn fixture_dump() -> Bucket {
    let raw = |name: &str, size: u64, minute: u64| FileEntry {
        rel_path: PathBuf::from(format!("Dump\\2026\\2026-10-24\\{name}")),
        size,
        modified: std::time::UNIX_EPOCH
            + std::time::Duration::from_secs(1_792_864_800 + 60 * minute),
        kind: FileKind::Raw,
    };
    let files = vec![
        raw("DSC06.ARW", FIXTURE_DUP_SIZE, 5),
        raw("DSC07.ARW", 48_234_496, 6),
        raw("DSC08.ARW", 50_331_648, 7),
    ];
    let bytes = files.iter().map(|f| f.size).sum();
    let log = FileEntry {
        rel_path: PathBuf::from("Dump\\import log.txt"),
        size: 2_048,
        modified: std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_792_900_000),
        kind: FileKind::Other,
    };
    Bucket {
        name: "Dump".into(),
        path: PathBuf::from("F:\\Dump"),
        loose: st(1, log.size, 0, 0, 0),
        loose_files: vec![log],
        projects: vec![Project {
            name: "2026".into(),
            path: PathBuf::from("F:\\Dump\\2026"),
            date: None,
            stats: st(3, bytes, 0, 3, 0),
            files,
        }],
    }
}

fn proj_files(bucket: &str, name: &str, date: Option<(i32, u32, u32)>, stats: Stats) -> Project {
    Project {
        name: name.to_string(),
        path: PathBuf::from(format!("F:\\{bucket}\\{name}")),
        date: date.map(|(y, m, d)| Date {
            year: y,
            month: m,
            day: d,
        }),
        stats,
        files: (1..=6u64)
            .map(|i| FileEntry {
                rel_path: PathBuf::from(format!("{bucket}\\{name}\\{name}-{i}.jpg")),
                size: 1,
                modified: std::time::UNIX_EPOCH + std::time::Duration::from_secs(i),
                kind: FileKind::Photo,
            })
            .collect(),
    }
}

/// A scene with real numbers from the design canvas and no disk. `--scene fixture` draws it.
pub fn fixture(s: &mut State) {
    let client = Bucket {
        name: "Client Work".into(),
        path: PathBuf::from("F:\\Client Work"),
        loose: Stats::default(),
        loose_files: Vec::new(),
        projects: vec![
            proj(
                "Client Work",
                "2026.10.29 Club Mixer",
                Some((2026, 10, 29)),
                st(50, 16_448_000_000, 6, 0, 44),
            ),
            proj(
                "Client Work",
                "2026.10.24 Dance Night",
                Some((2026, 10, 24)),
                st(3460, 190_028_000_000, 71, 3364, 25),
            ),
            proj(
                "Client Work",
                "2026.10.18 Julian Party",
                Some((2026, 10, 18)),
                st(89, 1_901_000_000, 89, 0, 0),
            ),
            proj(
                "Client Work",
                "2026.10.16 Julian Photoshoot",
                Some((2026, 10, 16)),
                st(88, 1_491_000_000, 88, 0, 0),
            ),
            proj(
                "Client Work",
                "2026.10.10 Marina Wedding",
                Some((2026, 10, 10)),
                st(382, 9_644_000_000, 382, 0, 0),
            ),
            proj(
                "Client Work",
                "MetroPowerlifting",
                None,
                st(3862, 97_558_000_000, 1002, 2860, 0),
            ),
        ],
    };
    let gym = Bucket {
        name: "Gym".into(),
        path: PathBuf::from("F:\\Gym"),
        loose: Stats::default(),
        loose_files: Vec::new(),
        projects: vec![
            proj(
                "Gym",
                "2026.10.31 H-TOWN SHOWDOWN",
                Some((2026, 10, 31)),
                st(34, 7_168_000_000, 23, 0, 11),
            ),
            proj(
                "Gym",
                "2026.10.21 220kg Deadlift",
                Some((2026, 10, 21)),
                st(6, 7_298_000_000, 0, 0, 6),
            ),
            proj(
                "Gym",
                "Gym Edit Footage",
                None,
                st(43, 34_534_000_000, 0, 0, 43),
            ),
        ],
    };
    let tree = Tree {
        root: PathBuf::from("F:\\"),
        buckets: vec![client, gym, fixture_dump()],
        loose: st(1, 97, 0, 0, 0),
        loose_files: Vec::new(),
        empty_dirs: Vec::new(),
    };
    let stats = tree.stats();
    s.drives = vec![DriveView {
        drive: Drive {
            letter: 'F',
            label: "Studio SSD".into(),
            serial: 0xF00D_CAFE,
            filesystem: "exFAT".into(),
            total_bytes: 3_700_000_000_000,
            free_bytes: 2_430_000_000_000,
            removable: false,
        },
        tree: Some(tree),
        progress: Progress {
            files: stats.files,
            bytes: stats.bytes,
            bucket_done: None,
        },
        status: ScanStatus::Done,
        scan_gen: 0,
    }];
}

/// A synthetic color index over the fixture's files (call `fixture` first): twelve photos
/// across several hues, each with a dark shadow slot, and the palette computed from them.
pub fn fixture_colors(s: &mut State) {
    use dv_preview::color::srgb_to_oklab;
    use dv_preview::{ColorSlot, SLOTS};
    let slot = |rgb: [u8; 3], weight: f32| {
        let [l, a, b] = srgb_to_oklab(rgb[0], rgb[1], rgb[2]);
        ColorSlot { l, a, b, weight }
    };
    // (file, main color, second color, third color)
    type Row = (&'static str, [u8; 3], [u8; 3], [u8; 3]);
    let rows: [Row; 12] = [
        (
            "Client Work\\2026.10.10 Marina Wedding\\2026.10.10 Marina Wedding-1.jpg",
            [214, 128, 48],
            [240, 214, 170],
            [92, 64, 40],
        ),
        (
            "Client Work\\2026.10.10 Marina Wedding\\2026.10.10 Marina Wedding-2.jpg",
            [222, 140, 60],
            [250, 236, 214],
            [120, 80, 50],
        ),
        (
            "Client Work\\2026.10.18 Julian Party\\2026.10.18 Julian Party-1.jpg",
            [200, 110, 40],
            [60, 40, 90],
            [230, 190, 120],
        ),
        (
            "Client Work\\2026.10.18 Julian Party\\2026.10.18 Julian Party-2.jpg",
            [180, 40, 50],
            [214, 128, 48],
            [40, 30, 60],
        ),
        (
            "Client Work\\2026.10.16 Julian Photoshoot\\2026.10.16 Julian Photoshoot-1.jpg",
            [228, 160, 80],
            [200, 196, 190],
            [70, 60, 55],
        ),
        (
            "Client Work\\2026.10.16 Julian Photoshoot\\2026.10.16 Julian Photoshoot-2.jpg",
            [40, 90, 160],
            [210, 220, 235],
            [20, 40, 80],
        ),
        (
            "Client Work\\2026.10.29 Club Mixer\\2026.10.29 Club Mixer-1.jpg",
            [30, 120, 110],
            [200, 230, 220],
            [214, 128, 48],
        ),
        (
            "Client Work\\2026.10.29 Club Mixer\\2026.10.29 Club Mixer-2.jpg",
            [60, 130, 60],
            [170, 200, 120],
            [30, 50, 30],
        ),
        (
            "Client Work\\MetroPowerlifting\\MetroPowerlifting-1.jpg",
            [120, 40, 140],
            [230, 200, 80],
            [40, 20, 50],
        ),
        (
            "Gym\\2026.10.31 H-TOWN SHOWDOWN\\2026.10.31 H-TOWN SHOWDOWN-1.jpg",
            [190, 60, 40],
            [230, 150, 70],
            [50, 40, 40],
        ),
        (
            "Gym\\2026.10.31 H-TOWN SHOWDOWN\\2026.10.31 H-TOWN SHOWDOWN-2.jpg",
            [230, 200, 60],
            [120, 120, 120],
            [60, 60, 60],
        ),
        (
            "Gym\\Gym Edit Footage\\Gym Edit Footage-1.jpg",
            [200, 100, 150],
            [235, 225, 230],
            [70, 50, 60],
        ),
    ];
    let serial = s.drives.first().map_or(0xF00D_CAFE, |d| d.drive.serial);
    for (rel, main, second, third) in rows {
        // Four clusters and an empty fifth slot (a picture with few distinct colors).
        let slots: [ColorSlot; SLOTS] = [
            slot(main, 0.5),
            slot(second, 0.25),
            slot(third, 0.13),
            slot([30, 26, 24], 0.12),
            ColorSlot {
                l: 0.0,
                a: 0.0,
                b: 0.0,
                weight: 0.0,
            },
        ];
        s.color_index.insert(serial, PathBuf::from(rel), slots);
    }
    s.palette = colors::palette(&s.color_index, colors::PALETTE_K);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::previews::Tile;
    use std::sync::Arc;

    #[test]
    fn preview_workers_is_clamped() {
        assert!((4..=16).contains(&preview_workers()));
    }

    #[test]
    fn fixture_has_one_drive_with_three_buckets() {
        let mut s = State::default();
        fixture(&mut s);
        assert_eq!(s.drives.len(), 1);
        let tree = s.drives[0].tree.as_ref().unwrap();
        assert_eq!(tree.buckets.len(), 3);
        assert_eq!(tree.buckets[2].name, "Dump");
        assert_eq!(tree.buckets[2].projects[0].files.len(), 3);
        assert_eq!(tree.buckets[2].loose_files.len(), 1);
        assert_eq!(tree.buckets[0].name, "Client Work");
        assert_eq!(s.drives[0].status, ScanStatus::Done);
        assert_eq!(tree.buckets[0].projects.len(), 6);
        assert_eq!(tree.buckets[1].name, "Gym");
        assert_eq!(tree.buckets[1].projects.len(), 3);
        assert_eq!(s.drives[0].drive.label, "Studio SSD");
        assert_eq!(s.total_files(), tree.stats().files);
    }

    #[test]
    fn setup_skips_enumeration_when_scene_populated_state() {
        // `setup` opens the cache; keep it away from the user's real one. Declared before the
        // state so the temp dir outlives the cache threads the state owns.
        let dir = tempfile::tempdir().unwrap();
        let mut s = State::default();
        fixture(&mut s);
        let prev = std::env::var_os("DV_CACHE_DIR");
        // SAFETY: no other test reads or writes DV_CACHE_DIR, and `setup` reads it only here.
        unsafe { std::env::set_var("DV_CACHE_DIR", dir.path()) };
        assert_eq!(cache_dir(), dir.path());
        let wake: rune::Waker = std::sync::Arc::new(|| {});
        setup(&mut s, wake);
        assert_eq!(s.drives.len(), 1);
        assert_eq!(s.drives[0].drive.label, "Studio SSD");
        // SAFETY: as above.
        unsafe {
            match prev {
                Some(v) => std::env::set_var("DV_CACHE_DIR", v),
                None => std::env::remove_var("DV_CACHE_DIR"),
            }
        }
    }

    #[test]
    fn drain_applies_channel_messages_once() {
        let mut s = State::default();
        assert!(!drain(&mut s));
        s.drives.push(DriveView {
            drive: Drive {
                letter: 'F',
                label: "SSD".into(),
                serial: 9,
                filesystem: "exFAT".into(),
                total_bytes: 10,
                free_bytes: 5,
                removable: false,
            },
            tree: None,
            progress: Progress::default(),
            status: ScanStatus::Scanning,
            scan_gen: 0,
        });
        let (tx, rx) = mpsc::channel();
        s.rx = Some(rx);
        tx.send((
            9,
            0,
            ScanMsg::Progress(Progress {
                files: 7,
                bytes: 70,
                bucket_done: None,
            }),
        ))
        .unwrap();
        assert!(drain(&mut s));
        assert_eq!(s.drives[0].progress.files, 7);
        assert!(!drain(&mut s));
    }

    #[test]
    fn progress_messages_update_counts_and_done_installs_the_tree() {
        let mut s = State::default();
        s.drives.push(DriveView {
            drive: Drive {
                letter: 'F',
                label: "SSD".into(),
                serial: 42,
                filesystem: "exFAT".into(),
                total_bytes: 10,
                free_bytes: 5,
                removable: false,
            },
            tree: None,
            progress: Progress::default(),
            status: ScanStatus::Scanning,
            scan_gen: 0,
        });
        apply(
            &mut s,
            42,
            ScanMsg::Progress(Progress {
                files: 500,
                bytes: 1000,
                bucket_done: None,
            }),
        );
        assert_eq!(s.drives[0].progress.files, 500);
        assert_eq!(s.drives[0].status, ScanStatus::Scanning);

        let tree = Tree {
            root: PathBuf::from("F:\\"),
            buckets: Vec::new(),
            loose: Stats::default(),
            loose_files: Vec::new(),
            empty_dirs: Vec::new(),
        };
        apply(&mut s, 42, ScanMsg::Done(tree));
        assert_eq!(s.drives[0].status, ScanStatus::Done);
        assert!(s.drives[0].tree.is_some());
        assert_eq!(s.drives[0].progress.files, 0);

        apply(&mut s, 42, ScanMsg::Failed("boom".into()));
        assert_eq!(s.drives[0].status, ScanStatus::Failed("boom".into()));
    }

    #[test]
    fn messages_for_unknown_serials_are_ignored() {
        let mut s = State::default();
        assert!(!apply(&mut s, 7, ScanMsg::Progress(Progress::default())));
        assert!(s.drives.is_empty());
    }

    #[test]
    fn drain_is_false_when_the_only_message_is_for_an_unknown_serial() {
        let mut s = State::default();
        let (tx, rx) = mpsc::channel();
        s.rx = Some(rx);
        tx.send((7, 0, ScanMsg::Progress(Progress::default())))
            .unwrap();
        assert!(!drain(&mut s));
    }

    #[test]
    fn done_plans_picks_for_every_project_and_queues_them_first() {
        let mut s = State::default();
        let dir = tempfile::tempdir().unwrap();
        let (ptx, prx) = mpsc::channel();
        s.prx = Some(prx);
        s.pipeline = Some(Pipeline::start(
            dir.path().to_path_buf(),
            1,
            ptx,
            Arc::new(|| {}),
        ));
        s.drives.push(DriveView {
            drive: Drive {
                letter: 'F',
                label: "SSD".into(),
                serial: 42,
                filesystem: "exFAT".into(),
                total_bytes: 10,
                free_bytes: 5,
                removable: false,
            },
            tree: None,
            progress: Progress::default(),
            status: ScanStatus::Scanning,
            scan_gen: 0,
        });
        let files: Vec<FileEntry> = (0..20)
            .map(|i| FileEntry {
                rel_path: PathBuf::from(format!("Gym\\Meet\\f{i:02}.ARW")),
                size: 1,
                modified: std::time::UNIX_EPOCH + std::time::Duration::from_secs(i),
                kind: dv_scan::FileKind::Raw,
            })
            .collect();
        let project = Project {
            name: "Meet".into(),
            path: PathBuf::from("F:\\Gym\\Meet"),
            date: None,
            stats: Stats::default(),
            files,
        };
        let tree = Tree {
            root: PathBuf::from("F:\\"),
            buckets: vec![Bucket {
                name: "Gym".into(),
                path: PathBuf::from("F:\\Gym"),
                projects: vec![project],
                loose: Stats::default(),
                loose_files: Vec::new(),
            }],
            loose: Stats::default(),
            loose_files: Vec::new(),
            empty_dirs: Vec::new(),
        };
        apply(&mut s, 42, ScanMsg::Done(tree));

        let picks = s
            .picks
            .get(&(42, PathBuf::from("F:\\Gym\\Meet")))
            .expect("picks recorded");
        assert_eq!(picks.len(), 6);
        assert_eq!(picks[0], PathBuf::from("Gym\\Meet\\f00.ARW"));
        assert_eq!(picks[5], PathBuf::from("Gym\\Meet\\f19.ARW"));
        let pick_set: HashSet<PathBuf> = picks.iter().cloned().collect();
        for p in picks {
            assert!(matches!(
                s.thumbs.get(&(42, p.clone())),
                Some(ThumbState::Pending)
            ));
        }
        // 6 picks go first, 14 others follow; the test pipeline has no files to read, so every
        // job reports an error. One worker means results arrive in processing order.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let first = (42, PathBuf::from(r"Gym\Meet\f00.ARW"));
        while !matches!(s.thumbs.get(&first), Some(ThumbState::Failed))
            || s.preview_order.len() < 20
        {
            assert!(
                std::time::Instant::now() < deadline,
                "timed out: f00 not Failed or only {} of 20 results arrived",
                s.preview_order.len()
            );
            drain(&mut s);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let head: HashSet<PathBuf> = s.preview_order[..6].iter().cloned().collect();
        assert_eq!(head, pick_set, "the six picks must resolve first");
        assert!(
            s.preview_order[6..].iter().all(|p| !pick_set.contains(p)),
            "no pick may resolve after the rest tier starts"
        );
    }

    #[test]
    fn plan_previews_submits_photo_picks_before_video_picks() {
        let mut s = State::default();
        let dir = tempfile::tempdir().unwrap();
        let (ptx, prx) = mpsc::channel();
        s.prx = Some(prx);
        let pipe = Pipeline::start(dir.path().to_path_buf(), 1, ptx, Arc::new(|| {}));
        pipe.pause_for_test();
        s.pipeline = Some(pipe);
        // Six files alternating photo and video: all six are picked.
        let files: Vec<FileEntry> = (0..6)
            .map(|i| FileEntry {
                rel_path: PathBuf::from(format!(
                    "Trip\\Day\\f{i:02}.{}",
                    if i % 2 == 0 { "JPG" } else { "MP4" }
                )),
                size: 1,
                modified: std::time::UNIX_EPOCH + std::time::Duration::from_secs(i),
                kind: if i % 2 == 0 {
                    FileKind::Photo
                } else {
                    FileKind::Video
                },
            })
            .collect();
        s.drives.push(DriveView {
            drive: Drive {
                letter: 'F',
                label: "SSD".into(),
                serial: 9,
                filesystem: "exFAT".into(),
                total_bytes: 10,
                free_bytes: 5,
                removable: false,
            },
            tree: Some(Tree {
                root: PathBuf::from("F:\\"),
                buckets: vec![Bucket {
                    name: "Trip".into(),
                    path: PathBuf::from("F:\\Trip"),
                    projects: vec![Project {
                        name: "Day".into(),
                        path: PathBuf::from("F:\\Trip\\Day"),
                        date: None,
                        stats: Stats::default(),
                        files,
                    }],
                    loose: Stats::default(),
                    loose_files: Vec::new(),
                }],
                loose: Stats::default(),
                loose_files: Vec::new(),
                empty_dirs: Vec::new(),
            }),
            progress: Progress::default(),
            status: ScanStatus::Done,
            scan_gen: 0,
        });
        plan_previews(&mut s, 9);
        let kinds = s.pipeline.as_ref().unwrap().queued_pick_kinds();
        assert_eq!(
            kinds,
            vec![
                FileKind::Photo,
                FileKind::Photo,
                FileKind::Photo,
                FileKind::Video,
                FileKind::Video,
                FileKind::Video,
            ]
        );
    }

    #[test]
    fn plan_previews_ignores_unknown_serial() {
        let mut s = State::default();
        plan_previews(&mut s, 7);
        assert!(s.picks.is_empty());
        assert!(s.thumbs.is_empty());
    }

    #[test]
    fn preview_messages_for_unknown_files_are_ignored() {
        let mut s = State::default();
        let (ptx, prx) = mpsc::channel();
        s.prx = Some(prx);
        ptx.send(PreviewMsg {
            serial: 1,
            scan_gen: 0,
            rel_path: PathBuf::from("x.jpg"),
            tier: Tier::Rest,
            result: Err("nope".into()),
            colors: None,
            colors_only: false,
        })
        .unwrap();
        assert!(
            !drain(&mut s),
            "a message for a file we never planned changes nothing"
        );
        assert!(s.thumbs.is_empty());
    }

    fn msg(rel: &str, tier: Tier, result: Result<Option<Tile>, String>) -> PreviewMsg {
        PreviewMsg {
            serial: 1,
            scan_gen: 0,
            rel_path: PathBuf::from(rel),
            tier,
            result,
            colors: None,
            colors_only: false,
        }
    }

    fn slots(l: f32) -> [dv_preview::ColorSlot; dv_preview::SLOTS] {
        std::array::from_fn(|i| dv_preview::ColorSlot {
            l,
            a: 0.01 * i as f32,
            b: 0.0,
            weight: 0.2,
        })
    }

    /// A cached color row for `rel`, made for the size and modified time it has in the
    /// fixture's tree (or for `size` 1 and the epoch when the tree lacks it), with the size and
    /// modified time then shifted by `dsize` and `dns`.
    fn color_row(
        s: &State,
        rel: &Path,
        slots: [dv_preview::ColorSlot; dv_preview::SLOTS],
        dsize: u64,
        dns: i64,
    ) -> dv_cache::ColorRow {
        let f = s.drives[0].tree.as_ref().and_then(|t| {
            t.buckets
                .iter()
                .flat_map(|b| b.projects.iter().flat_map(|p| p.files.iter()))
                .find(|f| f.rel_path == rel)
                .cloned()
        });
        let (size, modified) = f
            .map(|f| (f.size, f.modified))
            .unwrap_or((1, std::time::UNIX_EPOCH));
        let ns = modified
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos() as i64;
        dv_cache::ColorRow {
            key: PathBuf::from(path_key(rel)),
            size: size + dsize,
            modified_ns: ns + dns,
            slots,
        }
    }

    #[test]
    fn stale_color_rows_are_not_installed() {
        let mut s = State::default();
        fixture(&mut s);
        let file =
            |i: u32| PathBuf::from(format!("Gym\\Gym Edit Footage\\Gym Edit Footage-{i}.jpg"));
        let rows = vec![
            color_row(&s, &file(1), slots(0.1), 0, 0),
            color_row(&s, &file(2), slots(0.2), 1, 0),
            color_row(&s, &file(3), slots(0.3), 0, 1_000_000_000),
            color_row(
                &s,
                Path::new("Gym\\Gym Edit Footage\\gone.jpg"),
                slots(0.4),
                0,
                0,
            ),
        ];
        apply_colors(
            &mut s,
            ColorsMsg::Loaded {
                serial: 0xF00D_CAFE,
                rows,
            },
        );
        assert_eq!(s.color_index.get(0xF00D_CAFE, &file(1)), Some(&slots(0.1)));
        assert!(
            !s.color_index.contains(0xF00D_CAFE, &file(2)),
            "size changed"
        );
        assert!(
            !s.color_index.contains(0xF00D_CAFE, &file(3)),
            "mtime changed"
        );
        assert!(
            !s.color_index
                .contains(0xF00D_CAFE, Path::new("Gym\\Gym Edit Footage\\gone.jpg")),
            "not in the tree"
        );
        assert_eq!(s.color_index.len(), 1);
    }

    #[test]
    fn identical_colors_again_do_not_dirty_the_index() {
        let mut s = State::default();
        fixture(&mut s);
        let mut m = msg("x", Tier::Demand, Ok(None));
        m.serial = 0xF00D_CAFE;
        m.rel_path = PathBuf::from("Gym\\Gym Edit Footage\\Gym Edit Footage-1.jpg");
        m.colors = Some(slots(0.4));
        m.colors_only = true;
        let again = PreviewMsg {
            serial: m.serial,
            scan_gen: m.scan_gen,
            rel_path: m.rel_path.clone(),
            tier: m.tier,
            result: Ok(None),
            colors: m.colors,
            colors_only: true,
        };
        assert!(!apply_preview(&mut s, m), "colors alone redraw nothing");
        assert!(s.colors_dirty && s.palette_stale);
        assert_eq!(s.color_index.len(), 1);
        s.colors_dirty = false;
        s.palette_stale = false;
        apply_preview(&mut s, again);
        assert!(
            !s.colors_dirty && !s.palette_stale,
            "same colors: nothing to redo"
        );
        assert!(s.thumbs.values().all(|t| !matches!(t, ThumbState::Failed)));
    }

    #[test]
    fn loaded_colors_seed_only_files_in_the_tree_under_their_tree_case() {
        let mut s = State::default();
        fixture(&mut s);
        let a = PathBuf::from("Gym\\Gym Edit Footage\\Gym Edit Footage-1.jpg");
        let b = PathBuf::from("Gym\\Gym Edit Footage\\Gym Edit Footage-2.jpg");
        let rows = vec![
            color_row(&s, &a, slots(0.1), 0, 0),
            color_row(&s, &b, slots(0.2), 0, 0),
            color_row(&s, Path::new("gym\\gone.jpg"), slots(0.3), 0, 0),
        ];
        // The pipeline already delivered b: its fresher colors stay.
        let mut fresh_b = msg("x", Tier::Rest, Ok(None));
        fresh_b.serial = 0xF00D_CAFE;
        fresh_b.rel_path = b.clone();
        fresh_b.colors = Some(slots(0.8));
        assert!(
            !apply_preview(&mut s, fresh_b),
            "colors alone redraw nothing"
        );
        assert!(s.colors_dirty);
        assert!(!apply_colors(
            &mut s,
            ColorsMsg::Loaded {
                serial: 0xF00D_CAFE,
                rows: rows.clone()
            }
        ));
        assert_eq!(s.color_index.get(0xF00D_CAFE, &a), Some(&slots(0.1)));
        assert_eq!(s.color_index.get(0xF00D_CAFE, &b), Some(&slots(0.8)));
        assert!(
            !s.color_index
                .contains(0xF00D_CAFE, Path::new("Gym\\gone.jpg"))
        );
        assert!(
            s.color_index.iter().any(|(_, p, _)| *p == a),
            "inserted under the tree's own case"
        );
        // An unknown drive seeds nothing.
        apply_colors(&mut s, ColorsMsg::Loaded { serial: 5, rows });
        assert!(!s.color_index.iter().any(|e| e.0 == 5));
    }

    #[test]
    fn done_replaces_a_drives_colors_and_asks_the_cache_removal_keeps_them() {
        let mut s = State::default();
        fixture(&mut s);
        let serial = 0xF00D_CAFE;
        let a = PathBuf::from("Gym\\Gym Edit Footage\\Gym Edit Footage-1.jpg");
        let mut m = msg("x", Tier::Rest, Ok(None));
        m.serial = serial;
        m.rel_path = a.clone();
        m.colors = Some(slots(0.4));
        apply_preview(&mut s, m);
        assert_eq!(s.color_index.len(), 1);
        assert!(apply_drive(&mut s, DriveEvent::Removed(serial)));
        assert_eq!(s.color_index.len(), 1, "a removed drive stays searchable");
        let tree = s.drives[0].tree.clone().unwrap();
        s.drives[0].status = ScanStatus::Scanning;
        assert!(apply(&mut s, serial, ScanMsg::Done(tree)));
        assert!(
            s.color_index.is_empty(),
            "Done replaces the drive's entries"
        );
        assert!(
            s.cache_cmds.contains(&CacheCmd::LoadColors { serial }),
            "{:?}",
            s.cache_cmds
        );
    }

    #[test]
    fn palette_is_due_when_idle_or_after_growth_and_ten_seconds() {
        assert!(!palette_due(false, 900, 0, None, 0.0, true), "not stale");
        assert!(!palette_due(true, 0, 0, None, 0.0, true), "empty index");
        assert!(
            palette_due(true, 3, 0, Some(1.0), 1.5, true),
            "queues empty"
        );
        assert!(!palette_due(true, 400, 0, None, 0.0, false), "small growth");
        assert!(
            palette_due(true, 501, 0, None, 0.0, false),
            "first big growth"
        );
        assert!(
            !palette_due(true, 1600, 1000, Some(5.0), 14.0, false),
            "too soon"
        );
        assert!(palette_due(true, 1600, 1000, Some(5.0), 15.0, false));
    }

    #[test]
    fn apply_preview_maps_each_result_shape() {
        let mut s = State::default();
        for rel in ["a.jpg", "b.jpg", "c.jpg"] {
            s.thumbs
                .insert((1, PathBuf::from(rel)), ThumbState::Pending);
        }
        // Rest-tier: no tile, the planned key stays Pending.
        assert!(!apply_preview(&mut s, msg("a.jpg", Tier::Rest, Ok(None))));
        assert!(matches!(
            s.thumbs.get(&(1, PathBuf::from("a.jpg"))),
            Some(ThumbState::Pending)
        ));
        // A tile without an ImageCache changes nothing visible.
        let tile = Tile {
            width: 1,
            height: 1,
            rgba: vec![0, 0, 0, 255],
        };
        assert!(!apply_preview(
            &mut s,
            msg("b.jpg", Tier::Picks, Ok(Some(tile)))
        ));
        assert!(matches!(
            s.thumbs.get(&(1, PathBuf::from("b.jpg"))),
            Some(ThumbState::Pending)
        ));
        // An error fails the tile.
        assert!(apply_preview(
            &mut s,
            msg("c.jpg", Tier::Picks, Err("bad".into()))
        ));
        assert!(matches!(
            s.thumbs.get(&(1, PathBuf::from("c.jpg"))),
            Some(ThumbState::Failed)
        ));
    }

    #[test]
    fn a_preview_result_from_an_older_scan_generation_changes_nothing() {
        let mut s = State::default();
        fixture(&mut s);
        s.drives[0].scan_gen = 2;
        let rel = PathBuf::from("Gym\\Gym Edit Footage\\Gym Edit Footage-1.jpg");
        let key = (FX, rel.clone());
        s.thumbs.insert(key.clone(), ThumbState::Pending);
        let stale = |colors_only: bool| PreviewMsg {
            serial: FX,
            scan_gen: 1,
            rel_path: rel.clone(),
            tier: Tier::Picks,
            result: Err("from the old drive".into()),
            colors: Some(slots(0.5)),
            colors_only,
        };
        assert!(!apply_preview(&mut s, stale(false)));
        assert!(!apply_preview(&mut s, stale(true)));
        assert!(matches!(s.thumbs.get(&key), Some(ThumbState::Pending)));
        assert!(s.color_index.is_empty(), "no colors from an old scan");
        assert!(s.touched.is_empty() && !s.colors_dirty);
        // The current generation still lands.
        let mut current = stale(false);
        current.scan_gen = 2;
        assert!(apply_preview(&mut s, current));
        assert!(matches!(s.thumbs.get(&key), Some(ThumbState::Failed)));
        assert!(s.color_index.contains(FX, &rel));
    }

    #[test]
    fn a_hash_result_from_an_older_scan_generation_changes_nothing() {
        let mut s = State::default();
        fixture(&mut s);
        open_storage(&mut s, FX);
        s.drives[0].scan_gen = 2;
        begin_hashing(
            &mut s,
            FX,
            vec![vec![raw("A\\x.ARW", MIB), raw("B\\y.ARW", MIB)]],
        );
        let mut stale = hash_msg(FX, "A\\x.ARW", 1);
        stale.scan_gen = 1;
        assert!(!apply_hash(&mut s, stale));
        assert_eq!(s.storage[&FX].candidates_pending, 2, "nothing recorded");
        let mut current = hash_msg(FX, "A\\x.ARW", 1);
        current.scan_gen = 2;
        assert!(apply_hash(&mut s, current));
        assert_eq!(s.storage[&FX].candidates_pending, 1);
    }

    #[test]
    fn removal_marks_disconnected_keeps_the_tree_and_ignores_late_scan_results() {
        let mut s = State::default();
        fixture(&mut s);
        let serial = s.drives[0].drive.serial;
        assert!(apply_drive(&mut s, DriveEvent::Removed(serial)));
        assert_eq!(s.drives[0].status, ScanStatus::Disconnected);
        assert!(s.drives[0].tree.is_some());
        let empty = Tree {
            root: PathBuf::from("F:\\"),
            buckets: vec![],
            loose: Stats::default(),
            loose_files: Vec::new(),
            empty_dirs: Vec::new(),
        };
        assert!(!apply(&mut s, serial, ScanMsg::Done(empty)));
        assert_eq!(
            s.drives[0].tree.as_ref().unwrap().buckets.len(),
            3,
            "last good tree kept"
        );
    }

    #[test]
    fn arrival_of_a_new_serial_adds_a_scanning_drive() {
        let mut s = State::default();
        let d = Drive {
            letter: 'X',
            label: "Card".into(),
            serial: 99,
            filesystem: "exFAT".into(),
            total_bytes: 10,
            free_bytes: 5,
            removable: true,
        };
        assert!(apply_drive(&mut s, DriveEvent::Arrived(d.clone())));
        assert_eq!(s.drives.len(), 1);
        assert_eq!(s.drives[0].status, ScanStatus::Scanning);
        assert_eq!(s.drives[0].drive, d);
    }

    #[test]
    fn should_raise_covers_new_and_re_arrivals() {
        // (seen_before, visible, background, ever_shown) -> raise
        let cases = [
            // A visible window is never raised.
            ((false, true, false, true), false),
            ((false, true, true, false), false),
            ((true, true, true, false), false),
            // A drive new to this session raises a hidden window, however the app started.
            ((false, false, false, true), true),
            ((false, false, true, false), true),
            ((false, false, true, true), true),
            // A re-arrival raises only a background launch that never showed a window.
            ((true, false, true, false), true),
            ((true, false, true, true), false),
            ((true, false, false, true), false),
            ((true, false, false, false), false),
        ];
        for ((seen, visible, bg, shown), want) in cases {
            assert_eq!(
                should_raise(seen, visible, bg, shown),
                want,
                "seen {seen} visible {visible} background {bg} shown {shown}"
            );
        }
    }

    #[test]
    fn arrival_without_an_app_handle_changes_state_and_does_not_panic() {
        assert!(app_handle().is_none(), "tests never set the app handle");
        let mut s = State::default();
        let d = Drive {
            letter: 'Y',
            label: "Card".into(),
            serial: 77,
            filesystem: "exFAT".into(),
            total_bytes: 10,
            free_bytes: 5,
            removable: true,
        };
        assert!(apply_drive(&mut s, DriveEvent::Arrived(d.clone())));
        assert!(apply_drive(&mut s, DriveEvent::Removed(77)));
        assert!(apply_drive(&mut s, DriveEvent::Arrived(d)));
        assert!(app_handle().is_none());
    }

    #[test]
    fn shutdown_without_workers_returns_at_once() {
        let mut s = State::default();
        let t = Instant::now();
        shutdown(&mut s);
        assert!(t.elapsed() < SHUTDOWN_WAIT);
    }

    #[test]
    fn shutdown_stops_running_workers_within_the_bound() {
        let dir = tempfile::tempdir().unwrap();
        let wake: Waker = std::sync::Arc::new(|| {});
        let mut s = State::default();
        let (ptx, _prx) = mpsc::channel::<PreviewMsg>();
        s.pipeline = Some(Pipeline::start(
            dir.path().to_path_buf(),
            4,
            ptx,
            wake.clone(),
        ));
        let (htx, _hrx) = mpsc::channel::<HashMsg>();
        s.hasher = Some(Hasher::start(
            dir.path().to_path_buf(),
            2,
            htx,
            wake.clone(),
        ));
        let (dtx, _drx) = mpsc::channel::<DriveEvent>();
        s.watcher = Some(dv_drives::watch_events(Vec::new(), dtx, wake));
        let t = Instant::now();
        shutdown(&mut s);
        assert!(t.elapsed() < SHUTDOWN_WAIT, "took {:?}", t.elapsed());
        assert!(s.pipeline.is_none() && s.hasher.is_none() && s.watcher.is_none());
    }

    #[test]
    fn re_arrival_of_a_disconnected_drive_rescans_in_place() {
        let mut s = State::default();
        fixture(&mut s);
        let d = s.drives[0].drive.clone();
        apply_drive(&mut s, DriveEvent::Removed(d.serial));
        assert!(apply_drive(&mut s, DriveEvent::Arrived(d.clone())));
        assert_eq!(s.drives.len(), 1);
        assert_eq!(s.drives[0].status, ScanStatus::Scanning);
    }

    #[test]
    fn removing_an_unknown_serial_changes_nothing() {
        let mut s = State::default();
        assert!(!apply_drive(&mut s, DriveEvent::Removed(12345)));
    }

    fn empty_tree() -> Tree {
        Tree {
            root: PathBuf::from("F:\\"),
            buckets: vec![],
            loose: Stats::default(),
            loose_files: Vec::new(),
            empty_dirs: Vec::new(),
        }
    }

    #[test]
    fn stale_done_from_a_previous_scan_generation_is_dropped() {
        let mut s = State::default();
        fixture(&mut s);
        let serial = s.drives[0].drive.serial;
        s.drives[0].scan_gen = 1;
        let stale = s.drives[0].scan_gen - 1;
        assert!(!apply_gen(
            &mut s,
            serial,
            stale,
            ScanMsg::Done(empty_tree())
        ));
        assert_eq!(s.drives[0].tree.as_ref().unwrap().buckets.len(), 3);
        let cur = s.drives[0].scan_gen;
        assert!(apply_gen(&mut s, serial, cur, ScanMsg::Done(empty_tree())));
        assert_eq!(s.drives[0].tree.as_ref().unwrap().buckets.len(), 0);
    }

    #[test]
    fn re_arrival_clears_picks_and_thumbs_and_bumps_generation() {
        let mut s = State::default();
        fixture(&mut s);
        let d = s.drives[0].drive.clone();
        plan_previews(&mut s, d.serial);
        assert!(s.picks.keys().any(|(ser, _)| *ser == d.serial));
        let before = s.drives[0].scan_gen;
        apply_drive(&mut s, DriveEvent::Removed(d.serial));
        assert!(apply_drive(&mut s, DriveEvent::Arrived(d.clone())));
        assert!(!s.picks.keys().any(|(ser, _)| *ser == d.serial));
        assert!(!s.thumbs.keys().any(|(ser, _)| *ser == d.serial));
        assert!(s.drives[0].scan_gen > before);
    }

    #[test]
    fn progress_and_failed_are_ignored_while_disconnected() {
        let mut s = State::default();
        fixture(&mut s);
        let serial = s.drives[0].drive.serial;
        apply_drive(&mut s, DriveEvent::Removed(serial));
        assert!(!apply(
            &mut s,
            serial,
            ScanMsg::Progress(Progress::default())
        ));
        assert!(!apply(&mut s, serial, ScanMsg::Failed("x".into())));
        assert_eq!(s.drives[0].status, ScanStatus::Disconnected);
    }

    /// The first fixture project's key and its six files in modification order.
    fn first_project(s: &State) -> ((u32, PathBuf), Vec<PathBuf>) {
        let serial = s.drives[0].drive.serial;
        let p = &s.drives[0].tree.as_ref().unwrap().buckets[0].projects[0];
        (
            (serial, p.path.clone()),
            p.files.iter().map(|f| f.rel_path.clone()).collect(),
        )
    }

    #[test]
    fn set_setting_updates_the_state_and_sends_one_save() {
        let mut s = State::default();
        assert_eq!(s.settings, Settings::default());
        assert!(set_setting(&mut s, SettingChange::KeepInTray(false)));
        assert!(set_setting(&mut s, SettingChange::CacheCapGb(8)));
        assert!(!set_setting(&mut s, SettingChange::CacheCapGb(8)));
        assert!(set_setting(&mut s, SettingChange::Autostart(true)));
        assert_eq!(
            s.settings,
            Settings {
                autostart: true,
                keep_in_tray: false,
                cache_cap_gb: 8
            }
        );
        assert_eq!(
            s.cache_cmds.last(),
            Some(&CacheCmd::SaveSettings(s.settings.clone()))
        );
        assert_eq!(s.cache_cmds.len(), 3);
    }

    #[test]
    fn drain_installs_loaded_settings_unless_the_user_already_changed_one() {
        let (tx, rx) = mpsc::channel();
        let mut s = State {
            settings_rx: Some(rx),
            view: View::Settings,
            ..State::default()
        };
        let loaded = Settings {
            autostart: true,
            keep_in_tray: true,
            cache_cap_gb: 16,
        };
        tx.send(SettingsMsg::Loaded(loaded.clone())).unwrap();
        assert!(drain(&mut s));
        assert_eq!(s.settings, loaded);
        let mut t = State::default();
        set_setting(&mut t, SettingChange::KeepInTray(false));
        let (tx, rx) = mpsc::channel();
        t.settings_rx = Some(rx);
        tx.send(SettingsMsg::Loaded(loaded)).unwrap();
        assert!(!drain(&mut t));
        assert!(!t.settings.keep_in_tray);
    }

    #[test]
    fn toggle_star_moves_the_file_to_the_front_of_picks() {
        let mut s = State::default();
        fixture(&mut s);
        let serial = s.drives[0].drive.serial;
        plan_previews(&mut s, serial);
        let (key, files) = first_project(&s);
        let sixth = files[5].clone();
        assert_ne!(s.picks[&key][0], sixth);
        assert!(!s.is_starred(serial, &sixth));

        assert!(toggle_star(&mut s, serial, &sixth));
        assert!(s.is_starred(serial, &sixth));
        assert_eq!(s.picks[&key][0], sixth);
        assert_eq!(s.picks[&key].len(), 6);
        assert!(s.thumbs.contains_key(&(serial, sixth.clone())));

        assert!(toggle_star(&mut s, serial, &sixth));
        assert!(!s.is_starred(serial, &sixth));
        assert_ne!(s.picks[&key][0], sixth);
    }

    #[test]
    fn loaded_stars_replan_picks() {
        let mut s = State::default();
        fixture(&mut s);
        let serial = s.drives[0].drive.serial;
        plan_previews(&mut s, serial);
        let (key, files) = first_project(&s);
        let fourth = files[3].clone();
        load_stars(&mut s, serial);
        assert!(apply_stars(
            &mut s,
            StarsMsg::Loaded {
                serial,
                seq: 1,
                stars: vec![fourth.clone()],
            }
        ));
        assert!(s.is_starred(serial, &fourth));
        assert_eq!(s.picks[&key][0], fourth);
        assert_eq!(s.starred_files.len(), 1);
        assert_eq!(s.starred_files[0].rel_path, fourth);
        assert_eq!(s.starred_files[0].project_name, "Club Mixer");
    }

    #[test]
    fn stars_match_case_insensitively() {
        let mut s = State::default();
        fixture(&mut s);
        let serial = s.drives[0].drive.serial;
        plan_previews(&mut s, serial);
        let (key, files) = first_project(&s);
        let third = files[2].clone();
        let upper = PathBuf::from(third.to_string_lossy().to_uppercase());
        assert_ne!(upper, third);
        assert!(toggle_star(&mut s, serial, &upper));
        assert!(s.is_starred(serial, &third));
        assert_eq!(s.picks[&key][0], third, "picks keep the tree's own case");
    }

    #[test]
    fn toggle_star_unknown_serial_is_false() {
        let mut s = State::default();
        fixture(&mut s);
        assert!(!toggle_star(&mut s, 12345, Path::new("a.jpg")));
        assert!(s.stars.is_empty());
    }

    #[test]
    fn loaded_stars_on_a_rescanning_drive_do_not_queue_demand() {
        let mut s = State::default();
        fixture(&mut s);
        let d = s.drives[0].drive.clone();
        let serial = d.serial;
        let tree = s.drives[0].tree.clone().unwrap();
        let (key, files) = first_project(&s);
        let fourth = files[3].clone();
        apply_drive(&mut s, DriveEvent::Removed(serial));
        assert!(apply_drive(&mut s, DriveEvent::Arrived(d)));
        assert_eq!(s.drives[0].status, ScanStatus::Scanning);
        assert!(
            s.drives[0].tree.is_some(),
            "old tree kept during the rescan"
        );

        let seq = s.stars_seq[&serial];
        assert!(apply_stars(
            &mut s,
            StarsMsg::Loaded {
                serial,
                seq,
                stars: vec![fourth.clone()],
            }
        ));
        assert!(s.is_starred(serial, &fourth));
        assert!(!s.thumbs.keys().any(|(ser, _)| *ser == serial));
        assert!(!s.picks.keys().any(|(ser, _)| *ser == serial));

        let cur = s.drives[0].scan_gen;
        assert!(apply_gen(&mut s, serial, cur, ScanMsg::Done(tree)));
        assert_eq!(s.picks[&key][0], fourth);
    }

    #[test]
    fn a_toggle_during_a_load_asks_for_the_stars_again() {
        let mut s = State::default();
        fixture(&mut s);
        let serial = s.drives[0].drive.serial;
        plan_previews(&mut s, serial);
        let (key, files) = first_project(&s);
        let sixth = files[5].clone();
        load_stars(&mut s, serial);
        s.cache_cmds.clear();
        assert!(toggle_star(&mut s, serial, &sixth));
        assert_eq!(
            s.cache_cmds,
            vec![
                CacheCmd::SetStar {
                    serial,
                    rel_path: sixth.clone(),
                    on: true,
                },
                CacheCmd::LoadStars { serial, seq: 2 },
            ]
        );
        // The stale reply, read before the write, is ignored: the toggle stays.
        assert!(!apply_stars(
            &mut s,
            StarsMsg::Loaded {
                serial,
                seq: 1,
                stars: vec![],
            },
        ));
        assert!(s.is_starred(serial, &sixth));
        assert_eq!(s.picks[&key][0], sixth);
        // The fresh reply, read after the write, installs.
        apply_stars(
            &mut s,
            StarsMsg::Loaded {
                serial,
                seq: 2,
                stars: vec![sixth.clone()],
            },
        );
        assert!(s.is_starred(serial, &sixth));
        assert_eq!(s.picks[&key][0], sixth);
        // No load in flight now: a toggle sends only the write.
        s.cache_cmds.clear();
        toggle_star(&mut s, serial, &sixth);
        assert!(matches!(s.cache_cmds[..], [CacheCmd::SetStar { .. }]));
    }

    #[test]
    fn a_second_toggle_between_the_replies_wins() {
        let mut s = State::default();
        fixture(&mut s);
        let serial = s.drives[0].drive.serial;
        plan_previews(&mut s, serial);
        let (_, files) = first_project(&s);
        let sixth = files[5].clone();
        load_stars(&mut s, serial); // seq 1
        toggle_star(&mut s, serial, &sixth); // on; asks again with seq 2
        assert!(!apply_stars(
            &mut s,
            StarsMsg::Loaded {
                serial,
                seq: 1,
                stars: vec![],
            },
        ));
        assert!(s.is_starred(serial, &sixth));
        toggle_star(&mut s, serial, &sixth); // off; seq 2 is still out, so asks with seq 3
        assert_eq!(
            s.cache_cmds.last(),
            Some(&CacheCmd::LoadStars { serial, seq: 3 })
        );
        // Seq 2 was read between the two writes: it says starred, and is dropped.
        assert!(!apply_stars(
            &mut s,
            StarsMsg::Loaded {
                serial,
                seq: 2,
                stars: vec![sixth.clone()],
            },
        ));
        assert!(!s.is_starred(serial, &sixth));
        apply_stars(
            &mut s,
            StarsMsg::Loaded {
                serial,
                seq: 3,
                stars: vec![],
            },
        );
        assert!(!s.is_starred(serial, &sixth));
        assert!(s.starred_files.is_empty());
        assert!(s.stars_inflight.is_empty());
    }

    #[test]
    fn empty_stars_for_a_drive_without_stars_change_nothing() {
        let mut s = State::default();
        fixture(&mut s);
        let serial = s.drives[0].drive.serial;
        plan_previews(&mut s, serial);
        load_stars(&mut s, serial);
        assert!(!apply_stars(
            &mut s,
            StarsMsg::Loaded {
                serial,
                seq: 1,
                stars: vec![],
            }
        ));
    }

    fn dance_night(s: &State) -> PathBuf {
        s.drives[0].tree.as_ref().unwrap().buckets[0].projects[1]
            .path
            .clone()
    }

    #[test]
    fn open_project_sets_the_view_groups_files_and_marks_tiles_pending() {
        let mut s = State::default();
        fixture(&mut s);
        let serial = s.drives[0].drive.serial;
        let path = dance_night(&s);
        assert!(open_project(&mut s, serial, &path));
        assert_eq!(
            s.view,
            View::Project {
                serial,
                path: path.clone()
            }
        );
        let p = s.project.as_ref().unwrap();
        assert_eq!(p.name, "2026.10.24 Dance Night");
        assert_eq!(p.bucket, "Client Work");
        let names: Vec<&str> = p.groups.iter().map(|g| g.name.as_str()).collect();
        assert_eq!(names, ["RAW"]);
        assert_eq!(p.groups[0].files.len(), 6);
        assert_eq!(p.groups[0].shown, 6);
        assert!(p.range.is_some());
        assert_eq!(p.info, None);
        for f in &p.groups[0].files {
            assert!(matches!(
                s.thumbs.get(&(serial, f.rel_path.clone())),
                Some(ThumbState::Pending)
            ));
        }
        assert_eq!(s.demand_order.len(), 6);

        go_library(&mut s);
        assert_eq!(s.view, View::Library);
        assert!(s.project.is_none());
        assert_eq!(s.thumbs.len(), 6, "tiles stay cached");
    }

    #[test]
    fn open_project_unknown_path_or_serial_is_false() {
        let mut s = State::default();
        fixture(&mut s);
        let serial = s.drives[0].drive.serial;
        assert!(!open_project(&mut s, serial, Path::new("F:\\Nope")));
        let path = dance_night(&s);
        assert!(!open_project(&mut s, 1, &path));
        assert_eq!(s.view, View::Library);
        assert!(s.project.is_none());
    }

    #[test]
    fn open_project_on_a_disconnected_drive_opens_without_requests() {
        let mut s = State::default();
        fixture(&mut s);
        let serial = s.drives[0].drive.serial;
        apply_drive(&mut s, DriveEvent::Removed(serial));
        let path = dance_night(&s);
        assert!(open_project(&mut s, serial, &path));
        assert!(s.project.is_some());
        assert!(s.thumbs.is_empty());
    }

    #[test]
    fn open_project_requests_starred_files_too() {
        let mut s = State::default();
        fixture(&mut s);
        let serial = s.drives[0].drive.serial;
        let path = set_dance_night_files(&mut s, (0..70).map(|i| format!("{i:03}.jpg")));
        // Files sort by time, so the 65th file is index 64, past the 60 shown.
        let starred = PathBuf::from("Client Work\\2026.10.24 Dance Night\\064.jpg");
        let shown_dup = PathBuf::from("Client Work\\2026.10.24 Dance Night\\002.jpg");
        let set = s.stars.entry(serial).or_default();
        set.insert(path_key(&starred));
        set.insert(path_key(&shown_dup));
        assert!(open_project(&mut s, serial, &path));
        let p = s.project.as_ref().unwrap();
        assert_eq!(p.groups[0].shown, 60);
        assert!(
            !p.groups[0].files[..60]
                .iter()
                .any(|f| f.rel_path == starred)
        );
        assert!(matches!(
            s.thumbs.get(&(serial, starred.clone())),
            Some(ThumbState::Pending)
        ));
        assert!(
            !s.thumbs
                .contains_key(&(serial, p.groups[0].files[65].rel_path.clone())),
            "an unstarred file past the slice is not asked for"
        );
        assert_eq!(
            s.demand_order.len(),
            61,
            "a shown starred file is requested once"
        );
    }

    #[test]
    fn show_more_in_pages_and_requests_new_tiles() {
        let mut s = State::default();
        fixture(&mut s);
        let serial = s.drives[0].drive.serial;
        let path = dance_night(&s);
        // Grow the project to 200 root files.
        let project = &mut s.drives[0].tree.as_mut().unwrap().buckets[0].projects[1];
        project.files = (0..200u64)
            .map(|i| FileEntry {
                rel_path: PathBuf::from(format!("Client Work\\2026.10.24 Dance Night\\{i:03}.jpg")),
                size: 1,
                modified: std::time::UNIX_EPOCH + Duration::from_secs(i),
                kind: FileKind::Photo,
            })
            .collect();
        assert!(open_project(&mut s, serial, &path));
        assert_eq!(s.project.as_ref().unwrap().groups[0].name, "Files");
        assert_eq!(s.thumbs.len(), 60);
        assert!(show_more_in(&mut s, 0));
        assert_eq!(s.project.as_ref().unwrap().groups[0].shown, 180);
        assert_eq!(s.thumbs.len(), 180);
        assert!(show_more_in(&mut s, 0));
        assert_eq!(s.thumbs.len(), 200);
        assert!(!show_more_in(&mut s, 0));
        assert!(!show_more_in(&mut s, 9));
    }

    #[test]
    fn demand_cap_evicts_oldest_keys_but_never_a_current_pick() {
        let mut s = State::default();
        fixture(&mut s);
        let serial = s.drives[0].drive.serial;
        let root = PathBuf::from("F:\\");
        let file = |i: usize| FileEntry {
            rel_path: PathBuf::from(format!("X\\{i:04}.jpg")),
            size: 1,
            modified: std::time::UNIX_EPOCH,
            kind: FileKind::Photo,
        };
        let first: Vec<FileEntry> = (0..3).map(file).collect();
        request_tiles(&mut s, serial, &root, &first);
        // File 0 becomes a pick of some project after it was requested.
        s.picks.insert(
            (serial, PathBuf::from("F:\\X")),
            vec![first[0].rel_path.clone()],
        );
        let more: Vec<FileEntry> = (3..DEMAND_CAP + 2).map(file).collect();
        request_tiles(&mut s, serial, &root, &more);
        assert_eq!(s.demand_order.len(), DEMAND_CAP);
        let k0 = (serial, first[0].rel_path.clone());
        assert!(s.thumbs.contains_key(&k0));
        assert!(!s.thumbs.contains_key(&(serial, first[1].rel_path.clone())));
        assert!(!s.thumbs.contains_key(&(serial, first[2].rel_path.clone())));
        assert_eq!(s.thumbs.len(), DEMAND_CAP);
        // The pick moved to the back of the queue and stays tracked.
        assert_eq!(s.demand_order.back(), Some(&k0));
    }

    /// Replaces the files of the fixture's Dance Night project and returns its path.
    fn set_dance_night_files(s: &mut State, rels: impl Iterator<Item = String>) -> PathBuf {
        let path = dance_night(s);
        let project = &mut s.drives[0].tree.as_mut().unwrap().buckets[0].projects[1];
        project.files = rels
            .enumerate()
            .map(|(i, rel)| FileEntry {
                rel_path: PathBuf::from(format!("Client Work\\2026.10.24 Dance Night\\{rel}")),
                size: 1,
                modified: std::time::UNIX_EPOCH + Duration::from_secs(i as u64),
                kind: FileKind::Photo,
            })
            .collect();
        path
    }

    fn assert_shown_tiles_present(s: &State) {
        let p = s.project.as_ref().unwrap();
        let mut n = 0;
        for f in shown_files(p) {
            assert!(
                s.thumbs.contains_key(&(p.serial, f.rel_path.clone())),
                "{} was evicted",
                f.rel_path.display()
            );
            n += 1;
        }
        assert!(n > 0);
    }

    #[test]
    fn open_project_with_eleven_groups_keeps_all_shown_tiles() {
        let mut s = State::default();
        fixture(&mut s);
        let serial = s.drives[0].drive.serial;
        let rels = (0..11).flat_map(|g| (0..60).map(move |i| format!("G{g:02}\\{i:03}.jpg")));
        let path = set_dance_night_files(&mut s, rels);
        assert!(open_project(&mut s, serial, &path));
        let p = s.project.as_ref().unwrap();
        assert_eq!(p.groups.len(), 11);
        assert!(p.groups.iter().all(|g| g.shown == 60));
        assert_shown_tiles_present(&s);
        assert_eq!(s.thumbs.len(), 660, "every shown tile is kept past the cap");
        assert_eq!(s.demand_order.len(), 660, "and stays tracked");
    }

    #[test]
    fn show_more_five_times_keeps_the_first_tiles() {
        let mut s = State::default();
        fixture(&mut s);
        let serial = s.drives[0].drive.serial;
        let path = set_dance_night_files(&mut s, (0..1000).map(|i| format!("{i:04}.jpg")));
        assert!(open_project(&mut s, serial, &path));
        let first: Vec<PathBuf> = s.project.as_ref().unwrap().groups[0].files[..60]
            .iter()
            .map(|f| f.rel_path.clone())
            .collect();
        for _ in 0..5 {
            assert!(show_more_in(&mut s, 0));
        }
        assert_eq!(s.project.as_ref().unwrap().groups[0].shown, 660);
        assert_shown_tiles_present(&s);
        for rel in &first {
            assert!(s.thumbs.contains_key(&(serial, rel.clone())));
        }
        // Closing frees the protection: the next request evicts the oldest off-screen tiles.
        go_library(&mut s);
        let extra = FileEntry {
            rel_path: PathBuf::from("X\\extra.jpg"),
            size: 1,
            modified: std::time::UNIX_EPOCH,
            kind: FileKind::Photo,
        };
        request_tiles(&mut s, serial, Path::new("F:\\"), &[extra]);
        assert_eq!(s.thumbs.len(), DEMAND_CAP);
        assert!(!s.thumbs.contains_key(&(serial, first[0].clone())));
    }

    #[test]
    fn rescan_after_re_arrival_requests_the_open_projects_tiles_again() {
        let mut s = State::default();
        fixture(&mut s);
        let d = s.drives[0].drive.clone();
        let path = set_dance_night_files(&mut s, (0..80).map(|i| format!("{i:03}.jpg")));
        assert!(open_project(&mut s, d.serial, &path));
        let tree = s.drives[0].tree.clone().unwrap();
        apply_drive(&mut s, DriveEvent::Removed(d.serial));
        assert!(apply_drive(&mut s, DriveEvent::Arrived(d.clone())));
        assert!(!s.thumbs.keys().any(|(ser, _)| *ser == d.serial));
        assert!(apply(&mut s, d.serial, ScanMsg::Done(tree)));
        assert_shown_tiles_present(&s);
        let p = s.project.as_ref().unwrap();
        let beyond = (d.serial, p.groups[0].files[70].rel_path.clone());
        assert!(
            !s.thumbs.contains_key(&beyond),
            "only the shown slice is asked for"
        );
    }

    #[test]
    fn eviction_keeps_starred_tiles_on_the_starred_screen() {
        let mut s = State::default();
        fixture(&mut s);
        let serial = s.drives[0].drive.serial;
        let (_, files) = first_project(&s);
        s.stars
            .entry(serial)
            .or_default()
            .insert(path_key(&files[1]));
        resolve_starred(&mut s);
        open_starred(&mut s);
        let more: Vec<FileEntry> = (0..DEMAND_CAP + 5)
            .map(|i| FileEntry {
                rel_path: PathBuf::from(format!("X\\{i:04}.jpg")),
                size: 1,
                modified: std::time::UNIX_EPOCH,
                kind: FileKind::Photo,
            })
            .collect();
        request_tiles(&mut s, serial, Path::new("F:\\"), &more);
        assert!(s.thumbs.contains_key(&(serial, files[1].clone())));
        assert_eq!(s.thumbs.len(), DEMAND_CAP);
    }

    #[test]
    fn apply_info_installs_only_for_the_open_project() {
        let mut s = State::default();
        fixture(&mut s);
        let serial = s.drives[0].drive.serial;
        let path = dance_night(&s);
        let rel = PathBuf::from("Client Work\\2026.10.24 Dance Night");
        let info = crate::info::ProjectInfo {
            camera: Some("Sony a7 IV".into()),
            ..Default::default()
        };
        let msg = |rel: PathBuf| InfoMsg::Ready {
            serial,
            rel,
            info: info.clone(),
        };
        assert!(!apply_info(&mut s, msg(rel.clone())), "no project open");
        open_project(&mut s, serial, &path);
        assert!(!apply_info(&mut s, msg(PathBuf::from("Other"))));
        assert_eq!(s.project.as_ref().unwrap().info, None);
        let (tx, rx) = mpsc::channel();
        s.irx = Some(rx);
        tx.send(msg(rel)).unwrap();
        assert!(drain(&mut s));
        assert_eq!(s.project.as_ref().unwrap().info.as_ref(), Some(&info));
    }

    #[test]
    fn info_reply_survives_a_letter_change_and_the_worker_respawns() {
        let mut s = State::default();
        fixture(&mut s);
        let d = s.drives[0].drive.clone();
        let path = dance_night(&s);
        let (itx, irx) = mpsc::channel();
        s.itx = Some(itx);
        s.irx = Some(irx);
        s.wake = Some(std::sync::Arc::new(|| {}));
        assert!(open_project(&mut s, d.serial, &path));
        // The first worker's reply is still in flight when the drive comes back as G:.
        let rel = s.project.as_ref().unwrap().rel.clone();
        let g_tree = retarget(s.drives[0].tree.as_ref().unwrap(), 'G');
        apply_drive(&mut s, DriveEvent::Removed(d.serial));
        let mut g = d.clone();
        g.letter = 'G';
        apply_drive(&mut s, DriveEvent::Arrived(g));
        assert!(apply(&mut s, d.serial, ScanMsg::Done(g_tree)));
        assert!(s.project.as_ref().unwrap().path.starts_with("G:\\"));
        let info = crate::info::ProjectInfo {
            camera: Some("Sony a7 IV".into()),
            ..Default::default()
        };
        assert!(apply_info(
            &mut s,
            InfoMsg::Ready {
                serial: d.serial,
                rel,
                info: info.clone()
            }
        ));
        assert_eq!(s.project.as_ref().unwrap().info.as_ref(), Some(&info));
        // With no info yet, a rebuild starts the worker again (it finds no files on a missing
        // drive and replies with an empty info for the same relative path).
        s.project.as_mut().unwrap().info = None;
        let again = retarget(s.drives[0].tree.as_ref().unwrap(), 'G');
        s.drives[0].status = ScanStatus::Scanning;
        assert!(apply(&mut s, d.serial, ScanMsg::Done(again)));
        let deadline = Instant::now() + Duration::from_secs(10);
        while s.project.as_ref().unwrap().info.is_none() {
            assert!(Instant::now() < deadline, "no info reply after the rebuild");
            std::thread::sleep(Duration::from_millis(10));
            drain(&mut s);
        }
    }

    #[test]
    fn tile_requests_use_the_live_letter_while_rescanning_and_failed_tiles_retry() {
        let mut s = State::default();
        fixture(&mut s);
        let d = s.drives[0].drive.clone();
        let path = set_dance_night_files(&mut s, (0..200).map(|i| format!("{i:03}.jpg")));
        assert!(open_project(&mut s, d.serial, &path));
        assert_eq!(drive_root(&s, d.serial), Some(PathBuf::from("F:\\")));
        let g_tree = retarget(s.drives[0].tree.as_ref().unwrap(), 'G');
        apply_drive(&mut s, DriveEvent::Removed(d.serial));
        let mut g = d.clone();
        g.letter = 'G';
        apply_drive(&mut s, DriveEvent::Arrived(g));
        assert_eq!(s.drives[0].status, ScanStatus::Scanning);
        assert_eq!(
            s.drives[0].tree.as_ref().unwrap().root,
            PathBuf::from("F:\\"),
            "the kept tree still has the old letter"
        );
        assert_eq!(drive_root(&s, d.serial), Some(PathBuf::from("G:\\")));
        assert!(show_more_in(&mut s, 0), "requests go out against G:");

        // A tile that failed during the window is retried once the scan is Done.
        let shown = s.project.as_ref().unwrap().groups[0].files[0]
            .rel_path
            .clone();
        s.thumbs
            .insert((d.serial, shown.clone()), ThumbState::Failed);
        assert!(apply(&mut s, d.serial, ScanMsg::Done(g_tree)));
        assert_eq!(drive_root(&s, d.serial), Some(PathBuf::from("G:\\")));
        assert!(matches!(
            s.thumbs.get(&(d.serial, shown)),
            Some(ThumbState::Pending)
        ));
    }

    #[test]
    fn starred_files_follow_toggles_incrementally_in_tree_order() {
        let mut s = State::default();
        fixture(&mut s);
        let serial = s.drives[0].drive.serial;
        let (_, files) = first_project(&s);
        let other = s.drives[0].tree.as_ref().unwrap().buckets[0].projects[1]
            .files
            .first()
            .unwrap()
            .rel_path
            .clone();
        let full = |s: &State| {
            let mut c = State {
                drives: s.drives.clone(),
                stars: s.stars.clone(),
                ..State::default()
            };
            resolve_starred(&mut c);
            c.starred_files
                .iter()
                .map(|e| (e.rel_path.clone(), e.project_rel.clone()))
                .collect::<Vec<_>>()
        };
        let mine = |s: &State| {
            s.starred_files
                .iter()
                .map(|e| (e.rel_path.clone(), e.project_rel.clone()))
                .collect::<Vec<_>>()
        };
        // Out of tree order on purpose: later project first, then an earlier one, then an
        // earlier file of that project.
        for f in [&other, &files[3], &files[1]] {
            assert!(toggle_star(&mut s, serial, f));
            assert_eq!(mine(&s), full(&s));
        }
        assert_eq!(s.starred_files.len(), 3);
        for f in [&files[3], &other, &files[1]] {
            assert!(toggle_star(&mut s, serial, f));
            assert_eq!(mine(&s), full(&s));
        }
        assert!(s.starred_files.is_empty());
    }

    #[test]
    fn replan_picks_reports_changed_when_not_done() {
        let mut s = State::default();
        fixture(&mut s);
        let serial = s.drives[0].drive.serial;
        let (key, files) = first_project(&s);
        plan_previews(&mut s, serial);
        s.drives[0].status = ScanStatus::Scanning;
        s.stars
            .entry(serial)
            .or_default()
            .insert(path_key(&files[5]));
        assert!(replan_picks(&mut s, serial, None));
        assert_eq!(s.picks[&key][0], files[5]);
        assert!(
            !replan_picks(&mut s, serial, None),
            "nothing left to change"
        );
    }

    #[test]
    fn open_starred_requests_starred_tiles_on_connected_drives() {
        let mut s = State::default();
        fixture(&mut s);
        let serial = s.drives[0].drive.serial;
        let (_, files) = first_project(&s);
        s.stars
            .entry(serial)
            .or_default()
            .insert(path_key(&files[1]));
        resolve_starred(&mut s);
        open_starred(&mut s);
        assert_eq!(s.view, View::Starred);
        assert_eq!(s.thumbs.len(), 1);
        assert!(s.thumbs.contains_key(&(serial, files[1].clone())));
    }

    #[test]
    fn removal_keeps_the_open_project() {
        let mut s = State::default();
        fixture(&mut s);
        let serial = s.drives[0].drive.serial;
        let path = dance_night(&s);
        open_project(&mut s, serial, &path);
        apply_drive(&mut s, DriveEvent::Removed(serial));
        assert!(s.project.is_some());
        assert!(matches!(s.view, View::Project { .. }));
    }

    /// `tree` with every path's `F:\` swapped for `{letter}:\`.
    fn retarget(tree: &Tree, letter: char) -> Tree {
        let swap = |p: &Path| {
            PathBuf::from(
                p.to_string_lossy()
                    .replacen("F:\\", &format!("{letter}:\\"), 1),
            )
        };
        let mut t = tree.clone();
        t.root = swap(&t.root);
        for b in &mut t.buckets {
            b.path = swap(&b.path);
            for p in &mut b.projects {
                p.path = swap(&p.path);
            }
        }
        t
    }

    #[test]
    fn re_arrival_under_a_new_letter_rebuilds_the_open_project() {
        let mut s = State::default();
        fixture(&mut s);
        let d = s.drives[0].drive.clone();
        let path = set_dance_night_files(&mut s, (0..200).map(|i| format!("{i:03}.jpg")));
        assert!(open_project(&mut s, d.serial, &path));
        assert!(show_more_in(&mut s, 0));
        assert_eq!(s.project.as_ref().unwrap().groups[0].shown, 180);
        let mut g_tree = retarget(s.drives[0].tree.as_ref().unwrap(), 'G');
        let gone = PathBuf::from("Client Work\\2026.10.24 Dance Night\\000.jpg");
        g_tree.buckets[0].projects[1]
            .files
            .retain(|f| f.rel_path != gone);

        apply_drive(&mut s, DriveEvent::Removed(d.serial));
        let mut g = d.clone();
        g.letter = 'G';
        assert!(apply_drive(&mut s, DriveEvent::Arrived(g)));
        assert!(apply(&mut s, d.serial, ScanMsg::Done(g_tree)));

        let p = s.project.as_ref().expect("still open");
        assert!(p.path.starts_with("G:\\"), "{}", p.path.display());
        assert_eq!(p.rel, PathBuf::from("Client Work\\2026.10.24 Dance Night"));
        assert_eq!(p.groups[0].files.len(), 199);
        assert!(!p.groups[0].files.iter().any(|f| f.rel_path == gone));
        assert_eq!(p.groups[0].shown, 180, "paging survives the re-plug");
        assert_eq!(
            s.view,
            View::Project {
                serial: d.serial,
                path: p.path.clone()
            }
        );
        assert_shown_tiles_present(&s);
    }

    #[test]
    fn a_project_gone_after_re_arrival_closes_the_screen() {
        let mut s = State::default();
        fixture(&mut s);
        let d = s.drives[0].drive.clone();
        let path = dance_night(&s);
        assert!(open_project(&mut s, d.serial, &path));
        let mut tree = s.drives[0].tree.clone().unwrap();
        tree.buckets[0].projects.remove(1);
        apply_drive(&mut s, DriveEvent::Removed(d.serial));
        apply_drive(&mut s, DriveEvent::Arrived(d.clone()));
        assert!(apply(&mut s, d.serial, ScanMsg::Done(tree)));
        assert!(s.project.is_none());
        assert_eq!(s.view, View::Library);
    }

    /// The fixture with Dance Night grown to 20 photos, a paused one-worker pipeline and the
    /// drive's picks planned; returns the project key and its first non-pick file.
    fn twenty_with_pipeline(s: &mut State, dir: &Path) -> ((u32, PathBuf), PathBuf) {
        fixture(s);
        let serial = s.drives[0].drive.serial;
        let path = set_dance_night_files(s, (0..20).map(|i| format!("{i:03}.jpg")));
        let (ptx, prx) = mpsc::channel();
        s.prx = Some(prx);
        let pipe = Pipeline::start(dir.to_path_buf(), 1, ptx, Arc::new(|| {}));
        pipe.pause_for_test();
        s.pipeline = Some(pipe);
        plan_previews(s, serial);
        let key = (serial, path);
        let project = &s.drives[0].tree.as_ref().unwrap().buckets[0].projects[1];
        let off = project
            .files
            .iter()
            .map(|f| f.rel_path.clone())
            .find(|r| !s.picks[&key].contains(r))
            .unwrap();
        (key, off)
    }

    #[test]
    fn a_star_on_a_disconnected_drive_repicks_without_demand_jobs() {
        let dir = tempfile::tempdir().unwrap();
        // Connected: the newly picked file is asked for.
        let mut s = State::default();
        let (key, off) = twenty_with_pipeline(&mut s, dir.path());
        let serial = key.0;
        let before = s.pipeline.as_ref().unwrap().pending().0;
        assert!(toggle_star(&mut s, serial, &off));
        assert_eq!(s.picks[&key][0], off);
        // The star re-spreads the other picks too, so at least the starred file is new.
        assert!(s.pipeline.as_ref().unwrap().pending().0 > before);
        assert!(matches!(
            s.thumbs.get(&(serial, off.clone())),
            Some(ThumbState::Pending)
        ));

        // Disconnected: the picks change, nothing is queued and no tile goes Pending.
        let dir2 = tempfile::tempdir().unwrap();
        let mut s = State::default();
        let (key, off) = twenty_with_pipeline(&mut s, dir2.path());
        apply_drive(&mut s, DriveEvent::Removed(serial));
        assert!(toggle_star(&mut s, serial, &off));
        assert!(s.is_starred(serial, &off));
        assert_eq!(s.picks[&key][0], off);
        assert!(!s.thumbs.contains_key(&(serial, off.clone())));
        assert_eq!(s.pipeline.as_ref().unwrap().pending(), (0, 0, 0));
    }

    #[test]
    fn starred_files_of_the_open_project_survive_eviction_beyond_the_shown_slice() {
        let mut s = State::default();
        fixture(&mut s);
        let serial = s.drives[0].drive.serial;
        let path = set_dance_night_files(&mut s, (0..80).map(|i| format!("{i:03}.jpg")));
        let starred: Vec<PathBuf> = (70..78)
            .map(|i| PathBuf::from(format!("Client Work\\2026.10.24 Dance Night\\{i:03}.jpg")))
            .collect();
        let set = s.stars.entry(serial).or_default();
        for r in &starred {
            set.insert(path_key(r));
        }
        resolve_starred(&mut s);
        assert_eq!(s.starred_files.len(), 8);
        assert!(open_project(&mut s, serial, &path));
        let more: Vec<FileEntry> = (0..DEMAND_CAP + 5)
            .map(|i| FileEntry {
                rel_path: PathBuf::from(format!("X\\{i:04}.jpg")),
                size: 1,
                modified: std::time::UNIX_EPOCH,
                kind: FileKind::Photo,
            })
            .collect();
        request_tiles(&mut s, serial, Path::new("F:\\"), &more);
        for r in &starred {
            assert!(s.thumbs.contains_key(&(serial, r.clone())), "{r:?} evicted");
        }
    }

    #[test]
    fn a_stars_reply_asks_for_the_open_projects_new_starred_tiles() {
        let mut s = State::default();
        fixture(&mut s);
        let serial = s.drives[0].drive.serial;
        let path = set_dance_night_files(&mut s, (0..80).map(|i| format!("{i:03}.jpg")));
        assert!(open_project(&mut s, serial, &path));
        let far = PathBuf::from("Client Work\\2026.10.24 Dance Night\\075.jpg");
        assert!(!s.thumbs.contains_key(&(serial, far.clone())));
        load_stars(&mut s, serial);
        assert!(apply_stars(
            &mut s,
            StarsMsg::Loaded {
                serial,
                seq: 1,
                stars: vec![far.clone()],
            }
        ));
        assert!(s.thumbs.contains_key(&(serial, far)));
    }

    #[test]
    fn toggle_star_finds_the_owner_by_the_longest_project_prefix() {
        let mut s = State::default();
        fixture(&mut s);
        let tree = s.drives[0].tree.as_ref().unwrap();
        assert_eq!(
            owner_project(
                tree,
                Path::new("client work\\2026.10.24 dance night\\RAW\\x.ARW")
            ),
            Some(PathBuf::from("Client Work\\2026.10.24 Dance Night"))
        );
        assert_eq!(owner_project(tree, Path::new("Client Work\\x.jpg")), None);
        assert_eq!(
            owner_project(tree, Path::new("Client Work\\2026.10.24 Dance Night")),
            None
        );
    }

    #[test]
    fn other_files_are_never_requested() {
        let mut s = State::default();
        fixture(&mut s);
        let serial = s.drives[0].drive.serial;
        let xmp = FileEntry {
            rel_path: PathBuf::from("X\\a.xmp"),
            size: 1,
            modified: std::time::UNIX_EPOCH,
            kind: FileKind::Other,
        };
        assert_eq!(request_tiles(&mut s, serial, Path::new("F:\\"), &[xmp]), 0);
        assert!(s.thumbs.is_empty());
    }

    #[test]
    fn duplicate_removed_and_arrived_of_connected_serial_return_false() {
        let mut s = State::default();
        fixture(&mut s);
        let d = s.drives[0].drive.clone();
        assert!(!apply_drive(&mut s, DriveEvent::Arrived(d.clone())));
        assert!(apply_drive(&mut s, DriveEvent::Removed(d.serial)));
        assert!(!apply_drive(&mut s, DriveEvent::Removed(d.serial)));
    }

    /// Compile-time check: adding a `View` variant breaks this match until it is handled.
    fn view_name(v: &View) -> &'static str {
        match v {
            View::Library => "library",
            View::Project { .. } => "project",
            View::Starred => "starred",
            View::Colors => "colors",
            View::Storage { .. } => "storage",
            View::Settings => "settings",
        }
    }

    const FX: u32 = 0xF00D_CAFE;
    const MIB: u64 = 1024 * 1024;

    fn oct24() -> Date {
        Date {
            year: 2026,
            month: 10,
            day: 24,
        }
    }

    fn raw(rel: &str, size: u64) -> FileEntry {
        FileEntry {
            rel_path: PathBuf::from(rel),
            size,
            modified: std::time::UNIX_EPOCH,
            kind: FileKind::Raw,
        }
    }

    fn hash_msg(serial: u32, rel: &str, h: u8) -> HashMsg {
        HashMsg {
            serial,
            scan_gen: 0,
            rel_path: PathBuf::from(rel),
            result: Ok([h; 32]),
        }
    }

    /// A one-project tree whose files are all tier-2 candidates of one size.
    fn candidate_tree(names: &[&str]) -> Tree {
        let files: Vec<FileEntry> = names
            .iter()
            .map(|n| raw(&format!("Gym\\Meet\\{n}"), 3 * MIB))
            .collect();
        Tree {
            root: PathBuf::from("F:\\"),
            buckets: vec![Bucket {
                name: "Gym".into(),
                path: PathBuf::from("F:\\Gym"),
                projects: vec![Project {
                    name: "Meet".into(),
                    path: PathBuf::from("F:\\Gym\\Meet"),
                    date: None,
                    stats: st(names.len() as u64, 3 * MIB * names.len() as u64, 0, 0, 0),
                    files,
                }],
                loose: Stats::default(),
                loose_files: Vec::new(),
            }],
            loose: Stats::default(),
            loose_files: Vec::new(),
            empty_dirs: Vec::new(),
        }
    }

    #[test]
    fn view_names_cover_every_variant() {
        assert_eq!(view_name(&View::Storage { serial: 1 }), "storage");
        assert_eq!(view_name(&View::default()), "library");
    }

    #[test]
    fn open_storage_builds_the_model_and_go_library_leaves_it() {
        let mut s = State::default();
        fixture(&mut s);
        assert!(!open_storage(&mut s, 7), "unknown serial");
        assert_eq!(s.view, View::Library);
        assert_eq!(storage_serial(&s), Some(FX));
        assert!(open_storage(&mut s, FX));
        assert_eq!(s.view, View::Storage { serial: FX });
        assert!(s.storage.contains_key(&FX));
        go_library(&mut s);
        assert_eq!(s.view, View::Library);
        assert!(s.project.is_none());
    }

    #[test]
    fn storage_model_on_the_fixture_finds_the_overlap_and_the_tier_one_group() {
        let mut s = State::default();
        fixture(&mut s);
        let m = StorageModel::build(&s.drives[0]).unwrap();
        assert_eq!(m.serial, FX);
        assert_eq!(m.used, 1_270_000_000_000);
        assert_eq!(m.overlaps.len(), 1);
        assert_eq!(m.overlaps[0].day.date, oct24());
        assert_eq!(m.overlaps[0].project_name, "2026.10.24 Dance Night");
        assert!(m.checked.is_empty(), "nothing is checked before hashing");
        assert_eq!(m.unchecked.len(), 1);
        assert!(!m.unchecked[0].verified);
        assert_eq!(m.unchecked[0].size, FIXTURE_DUP_SIZE);
        assert_eq!(m.unchecked[0].files.len(), 2);
        assert_eq!(m.recoverable(), 0);
        assert_eq!(m.candidates_pending, 0);
        assert_eq!(m.housekeeping.loose_files.len(), 1);
        assert_eq!(m.largest.len(), 8);
        assert_eq!(m.largest[0].0, "2026.10.24 Dance Night");

        let cols: Vec<&str> = m.columns.iter().map(|c| c.bucket.as_str()).collect();
        assert_eq!(cols, vec!["Client Work", "Gym", "Dump"]);
        let client: Vec<&str> = m.columns[0]
            .cells
            .iter()
            .map(|c| c.project.as_deref().unwrap())
            .collect();
        assert_eq!(client.last(), Some(&"2 smaller"), "the two Julian shoots");
        let dump = &m.columns[2].cells;
        assert!(dump[0].matched_dump);
        assert_eq!(dump[0].project.as_deref(), Some("2026"));

        let mut empty = s.drives[0].clone();
        empty.tree = None;
        assert!(StorageModel::build(&empty).is_none());
    }

    #[test]
    fn run_compare_stores_the_result_for_the_overlap() {
        let mut s = State::default();
        fixture(&mut s);
        assert!(!run_compare(&mut s, FX, oct24()), "no model yet");
        open_storage(&mut s, FX);
        let other = Date {
            year: 2020,
            month: 1,
            day: 1,
        };
        assert!(!run_compare(&mut s, FX, other));
        assert!(run_compare(&mut s, FX, oct24()));
        let (date, c) = s.storage[&FX].compare.clone().unwrap();
        assert_eq!(date, oct24());
        assert_eq!(c.matched.len(), 1);
        assert_eq!(c.matched_bytes, FIXTURE_DUP_SIZE);
        assert_eq!(c.dump_only.len(), 2);
        assert_eq!(c.project_only.len(), 5);
    }

    #[test]
    fn run_compare_uses_every_project_of_the_date() {
        let mut s = State::default();
        fixture(&mut s);
        // A second project dated Oct 24 holding the dump's DSC07.ARW.
        let tree = s.drives[0].tree.as_mut().unwrap();
        let gym = tree.buckets.iter_mut().find(|b| b.name == "Gym").unwrap();
        gym.projects.push(Project {
            name: "2026.10.24 Second Shooter".into(),
            path: PathBuf::from("F:\\Gym\\2026.10.24 Second Shooter"),
            date: Some(oct24()),
            stats: st(1, 48_234_496, 0, 1, 0),
            files: vec![raw("Gym\\2026.10.24 Second Shooter\\DSC07.ARW", 48_234_496)],
        });
        open_storage(&mut s, FX);
        assert_eq!(s.storage[&FX].overlaps.len(), 2);
        assert!(run_compare(&mut s, FX, oct24()));
        let (_, c) = s.storage[&FX].compare.clone().unwrap();
        assert_eq!(
            c.matched.len(),
            2,
            "DSC06 in Dance Night, DSC07 in the second"
        );
        assert_eq!(c.dump_only.len(), 1);
        assert_eq!(c.project_only.len(), 5);
    }

    #[test]
    fn apply_hash_groups_equal_hashes_into_a_checked_group() {
        let mut s = State::default();
        fixture(&mut s);
        open_storage(&mut s, FX);
        let big = 200 * MIB;
        begin_hashing(
            &mut s,
            FX,
            vec![
                vec![
                    raw("A\\x.ARW", big),
                    raw("B\\y.ARW", big),
                    raw("C\\z.ARW", big),
                ],
                vec![raw("A\\lone.ARW", 2 * MIB), raw("B\\other.ARW", 2 * MIB)],
            ],
        );
        assert_eq!(s.storage[&FX].candidates_pending, 5);
        assert!(!apply_hash(&mut s, hash_msg(FX, "nowhere.ARW", 1)));
        assert!(
            !apply_hash(&mut s, hash_msg(7, "A\\x.ARW", 1)),
            "unknown serial"
        );
        assert!(apply_hash(&mut s, hash_msg(FX, "A\\x.ARW", 1)));
        assert!(apply_hash(&mut s, hash_msg(FX, "B\\y.ARW", 2)));
        assert!(
            s.storage[&FX].checked.is_empty(),
            "set incomplete: nothing checked"
        );
        assert_eq!(s.storage[&FX].unchecked.len(), 1, "the fixture's pair");
        assert!(apply_hash(&mut s, hash_msg(FX, "C\\z.ARW", 1)));
        assert!(
            !apply_hash(&mut s, hash_msg(FX, "C\\z.ARW", 1)),
            "already resolved"
        );
        let m = &s.storage[&FX];
        assert_eq!(m.candidates_pending, 2);
        assert_eq!(m.checked.len(), 1);
        assert!(m.checked[0].verified);
        let names: Vec<&Path> = m.checked[0]
            .files
            .iter()
            .map(|f| f.rel_path.as_path())
            .collect();
        assert_eq!(names, vec![Path::new("A\\x.ARW"), Path::new("C\\z.ARW")]);
        assert_eq!(m.recoverable(), big, "checked groups only");
        assert_eq!(
            m.unchecked.len(),
            1,
            "the fixture's pair was not in these sets"
        );

        // A lone hash and a failure make no group.
        assert!(apply_hash(&mut s, hash_msg(FX, "A\\lone.ARW", 3)));
        assert!(apply_hash(
            &mut s,
            HashMsg {
                serial: FX,
                scan_gen: 0,
                rel_path: PathBuf::from("B\\other.ARW"),
                result: Err("changed".into()),
            }
        ));
        assert_eq!(s.storage[&FX].checked.len(), 1);
        assert_eq!(s.storage[&FX].candidates_pending, 0);
    }

    #[test]
    fn apply_hash_is_false_when_the_storage_view_is_not_open() {
        let mut s = State::default();
        fixture(&mut s);
        open_storage(&mut s, FX);
        go_library(&mut s);
        begin_hashing(
            &mut s,
            FX,
            vec![vec![raw("A\\x.ARW", MIB), raw("B\\y.ARW", MIB)]],
        );
        assert!(!apply_hash(&mut s, hash_msg(FX, "A\\x.ARW", 1)));
        assert!(!apply_hash(&mut s, hash_msg(FX, "B\\y.ARW", 1)));
        assert_eq!(s.storage[&FX].checked.len(), 1, "the model still updates");
        assert_eq!(s.storage[&FX].candidates_pending, 0);

        // On the Storage screen the same kind of result redraws.
        open_storage(&mut s, FX);
        begin_hashing(
            &mut s,
            FX,
            vec![vec![raw("A\\x.ARW", MIB), raw("B\\y.ARW", MIB)]],
        );
        assert!(apply_hash(&mut s, hash_msg(FX, "A\\x.ARW", 1)));
    }

    fn evicts(s: &State) -> Vec<(u64, Vec<u32>)> {
        s.cache_cmds
            .iter()
            .filter_map(|c| match c {
                CacheCmd::Evict {
                    cap_bytes,
                    connected,
                } => Some((*cap_bytes, connected.clone())),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn eviction_waits_for_the_drives_rest_tier_and_runs_once_per_scan() {
        let mut s = State::default();
        fixture(&mut s);
        s.startup_evicted = true;
        let mut tx = Tx::default();
        s.test_rest_pending = Some(40);
        s.test_previews_pending = Some((0, 0));
        assert!(apply(
            &mut s,
            FX,
            ScanMsg::Done(candidate_tree(&["a.ARW", "b.ARW"]))
        ));
        poll_cache(&mut s, 1.0, &mut tx);
        assert!(evicts(&s).is_empty(), "rest tier still queued");
        s.test_rest_pending = Some(0);
        s.test_previews_pending = Some((0, 2));
        poll_cache(&mut s, 2.0, &mut tx);
        assert!(evicts(&s).is_empty(), "picks still running");
        s.test_previews_pending = Some((0, 0));
        assert!(!poll_cache(&mut s, 3.0, &mut tx), "not a visible change");
        let sent = evicts(&s);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].0, cap_bytes(4));
        // The connected drive is spared whole.
        assert_eq!(sent[0].1, vec![FX]);
        poll_cache(&mut s, 4.0, &mut tx);
        assert_eq!(evicts(&s).len(), 1, "once per scan");
    }

    #[test]
    fn the_startup_eviction_comes_after_thirty_seconds_and_spares_connected_drives_only() {
        let mut s = State::default();
        fixture(&mut s);
        let mut gone = s.drives[0].clone();
        gone.drive.serial = 0xBEEF;
        gone.status = ScanStatus::Disconnected;
        s.drives.push(gone);
        let mut tx = Tx::default();
        poll_cache(&mut s, 10.0, &mut tx);
        assert!(evicts(&s).is_empty());
        poll_cache(&mut s, 30.0, &mut tx);
        assert_eq!(
            evicts(&s),
            vec![(cap_bytes(4), vec![FX])],
            "an unplugged drive is not spared"
        );
        poll_cache(&mut s, 60.0, &mut tx);
        assert_eq!(evicts(&s).len(), 1);
    }

    #[test]
    fn usage_per_drive_counts_only_connected_drives() {
        let mut s = State::default();
        fixture(&mut s);
        let (utx, urx) = mpsc::channel();
        s.usage_rx = Some(urx);
        open_settings(&mut s);
        utx.send(CacheMsg::Usage {
            bytes: 5_500_000_000,
            by_drive: vec![(FX, 5_000_000_000), (0xBEEF, 500_000_000)],
        })
        .unwrap();
        assert!(drain(&mut s));
        assert_eq!(connected_cache_bytes(&s), 5_000_000_000);
    }

    #[test]
    fn leaving_the_settings_screen_disarms_clear_cache() {
        let mut s = State::default();
        fixture(&mut s);
        s.startup_evicted = true;
        open_settings(&mut s);
        press_clear(&mut s, Instant::now());
        let mut tx = Tx::default();
        poll_cache(&mut s, 1.0, &mut tx);
        assert!(s.clear_armed(), "still on Settings");
        go_library(&mut s);
        assert!(!poll_cache(&mut s, 2.0, &mut tx), "nothing visible changed");
        assert!(!s.clear_armed());
    }

    #[test]
    fn a_settings_reply_redraws_only_the_settings_screen() {
        let mut s = State::default();
        fixture(&mut s);
        let (stx, srx) = mpsc::channel();
        s.settings_rx = Some(srx);
        let other = Settings {
            cache_cap_gb: 8,
            ..Settings::default()
        };
        stx.send(SettingsMsg::Loaded(other.clone())).unwrap();
        assert!(!drain(&mut s), "the Library does not show settings");
        assert_eq!(s.settings, other);
        assert!(s.settings_loaded());
    }

    static WRITES: std::sync::Mutex<Vec<bool>> = std::sync::Mutex::new(Vec::new());

    fn counting_writer(on: bool) -> std::io::Result<()> {
        WRITES.lock().unwrap().push(on);
        Ok(())
    }

    #[test]
    fn autostart_without_a_writer_changes_the_setting_only() {
        let mut s = State::default();
        assert!(s.autostart_writer.is_none());
        assert!(set_setting(&mut s, SettingChange::Autostart(true)));
        assert!(s.settings.autostart);
        assert_eq!(
            s.cache_cmds.last(),
            Some(&CacheCmd::SaveSettings(s.settings.clone()))
        );
        assert!(
            s.autostart_tx.is_none(),
            "no registry thread, no registry call"
        );
    }

    #[test]
    fn autostart_with_a_writer_calls_it_once_with_the_new_value() {
        let mut s = State {
            autostart_writer: Some(counting_writer),
            ..State::default()
        };
        assert!(set_setting(&mut s, SettingChange::Autostart(true)));
        let deadline = Instant::now() + Duration::from_secs(5);
        while WRITES.lock().unwrap().is_empty() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(*WRITES.lock().unwrap(), vec![true]);
        // Setting the same value again is no change and no write.
        assert!(!set_setting(&mut s, SettingChange::Autostart(true)));
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(*WRITES.lock().unwrap(), vec![true]);
    }

    #[test]
    fn a_cache_dir_override_must_be_absolute_and_off_the_viewed_drives() {
        assert_eq!(
            override_problem(Path::new("cache"), &['F']),
            Some("not an absolute path")
        );
        assert_eq!(
            override_problem(Path::new(r"f:\dv-cache"), &['F']),
            Some("it is on a drive DriveViewer views")
        );
        assert_eq!(override_problem(Path::new(r"C:\Temp\dv"), &['F']), None);
    }

    /// Thumbs of an unplugged drive (serial 5), 100 bytes each.
    fn seed_unplugged_thumbs(dir: &Path, n: usize) {
        let mut c = Cache::open(dir).unwrap();
        let t = std::time::UNIX_EPOCH + Duration::from_secs(5);
        for i in 0..n {
            let rel = PathBuf::from(format!("g{i}.jpg"));
            let key = dv_cache::FileKey {
                serial: 5,
                rel_path: &rel,
                size: 1,
                modified: t,
            };
            let thumb = dv_preview::Thumb {
                width: 1,
                height: 1,
                jpeg: vec![0u8; 100],
            };
            c.store(&key, &thumb).unwrap();
        }
    }

    #[test]
    fn shutdown_saves_a_star_set_just_before_it_while_an_eviction_runs() {
        let dir = tempfile::tempdir().unwrap();
        seed_unplugged_thumbs(dir.path(), 200);
        // 200 files at 50 ms each: 10 s of eviction unless shutdown interrupts it.
        let mut s = State {
            cache_ops: Some(CacheOps::start_slow(
                dir.path().to_path_buf(),
                Replies {
                    stars: mpsc::channel().0,
                    colors: mpsc::channel().0,
                    settings: mpsc::channel().0,
                    cache: mpsc::channel().0,
                },
                std::sync::Arc::new(|| {}),
                Duration::from_millis(50),
            )),
            ..State::default()
        };
        send_cache(
            &mut s,
            CacheCmd::Evict {
                cap_bytes: 0,
                connected: vec![],
            },
        );
        std::thread::sleep(Duration::from_millis(300));
        // What a star toggle sends.
        send_cache(
            &mut s,
            CacheCmd::SetStar {
                serial: 5,
                rel_path: PathBuf::from(r"Trip\g1.jpg"),
                on: true,
            },
        );
        let t = Instant::now();
        shutdown(&mut s);
        let took = t.elapsed();
        assert!(took < FLUSH_WAIT + SHUTDOWN_WAIT, "took {took:?}");
        assert!(
            took < Duration::from_secs(2),
            "the eviction stopped: {took:?}"
        );
        let json = std::fs::read_to_string(dir.path().join("stars.json")).unwrap();
        assert!(json.contains(r"Trip\\g1.jpg"), "{json}");
        let c = Cache::open(dir.path()).unwrap();
        assert_eq!(c.stars_for(5).unwrap(), vec![PathBuf::from(r"Trip\g1.jpg")]);
        assert!(c.thumbs_bytes() > 0, "the eviction did not run to the end");
    }

    #[cfg(windows)]
    #[test]
    fn shutdown_kills_registered_decoder_children() {
        let child = std::process::Command::new("ping")
            .args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let child = dv_preview::video::RegisteredChild::register(
            child,
            Path::new(r"Q:\dv-shutdown-test\clip.mp4"),
        );
        assert!(matches!(child.try_wait(), Ok(None)));
        let t = Instant::now();
        shutdown(&mut State::default());
        assert!(t.elapsed() < SHUTDOWN_WAIT);
        assert!(
            matches!(child.try_wait(), Ok(Some(_))),
            "the child is gone after shutdown"
        );
        assert!(child.was_killed());
    }

    #[test]
    fn shown_tiles_are_touched_in_batches_and_usage_replies_redraw_only_settings() {
        let mut s = State::default();
        fixture(&mut s);
        s.startup_evicted = true;
        let rel = PathBuf::from("Client Work\\2026.10.24 Dance Night\\RAW\\DSC01.ARW");
        s.thumbs.insert((FX, rel.clone()), ThumbState::Pending);
        let mut m = msg("x", Tier::Demand, Ok(None));
        m.rel_path = rel.clone();
        m.serial = FX;
        m.result = Ok(Some(crate::previews::Tile {
            width: 1,
            height: 1,
            rgba: vec![0; 4],
        }));
        apply_preview(&mut s, m);
        let mut tx = Tx::default();
        poll_cache(&mut s, 100.0, &mut tx);
        let touches = |s: &State| {
            s.cache_cmds
                .iter()
                .filter(|c| matches!(c, CacheCmd::Touch(_)))
                .count()
        };
        assert_eq!(touches(&s), 0, "a small batch waits");
        poll_cache(&mut s, 100.0 + TOUCH_SECS, &mut tx);
        assert_eq!(
            s.cache_cmds.last(),
            Some(&CacheCmd::Touch(vec![(FX, rel.clone())]))
        );
        assert!(s.touched.is_empty());

        let (utx, urx) = mpsc::channel();
        s.usage_rx = Some(urx);
        let usage = |bytes| CacheMsg::Usage {
            bytes,
            by_drive: vec![(FX, bytes)],
        };
        utx.send(usage(5)).unwrap();
        assert!(!drain(&mut s), "the Library does not show the size");
        assert_eq!(s.cache_bytes, Some(5));
        open_settings(&mut s);
        utx.send(usage(9)).unwrap();
        assert!(drain(&mut s));
        utx.send(usage(9)).unwrap();
        assert!(!drain(&mut s), "the same size is no change");
    }

    #[test]
    fn hashing_waits_for_the_picks_and_starts_once() {
        let mut s = State::default();
        fixture(&mut s);
        s.test_previews_pending = Some((0, 12));
        assert!(apply(
            &mut s,
            FX,
            ScanMsg::Done(candidate_tree(&["a.ARW", "b.ARW"]))
        ));
        assert!(s.hash_submitted.is_empty(), "picks pending: no hashing yet");
        assert!(!s.hashing.contains_key(&FX));
        assert!(!start_waiting_hashing(&mut s));
        assert!(s.hash_submitted.is_empty());

        // Demand work blocks it too.
        s.test_previews_pending = Some((3, 0));
        start_waiting_hashing(&mut s);
        assert!(s.hash_submitted.is_empty());

        s.test_previews_pending = Some((0, 0));
        start_waiting_hashing(&mut s);
        assert_eq!(s.hash_submitted.len(), 2, "both candidates, once");
        assert_eq!(s.storage[&FX].candidates_pending, 2);
        start_waiting_hashing(&mut s);
        assert_eq!(s.hash_submitted.len(), 2, "not submitted again");

        // A removed drive's wait is dropped.
        s.test_previews_pending = Some((0, 5));
        assert!(apply(
            &mut s,
            FX,
            ScanMsg::Done(candidate_tree(&["a.ARW", "b.ARW"]))
        ));
        assert!(apply_drive(&mut s, DriveEvent::Removed(FX)));
        s.test_previews_pending = Some((0, 0));
        start_waiting_hashing(&mut s);
        assert_eq!(s.hash_submitted.len(), 2);
    }

    #[test]
    fn removal_cancels_hashing_and_later_results_are_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = State::default();
        fixture(&mut s);
        let (htx, _hrx) = mpsc::channel();
        s.hasher = Some(Hasher::start(
            dir.path().to_path_buf(),
            1,
            htx,
            Arc::new(|| {}),
        ));
        open_storage(&mut s, FX);
        begin_hashing(&mut s, FX, vec![vec![raw("a.ARW", MIB), raw("b.ARW", MIB)]]);
        assert!(apply_drive(&mut s, DriveEvent::Removed(FX)));
        assert!(!s.hashing.contains_key(&FX));
        assert_eq!(s.storage[&FX].candidates_pending, 0);
        assert!(!apply_hash(&mut s, hash_msg(FX, "a.ARW", 1)));
        if let Some(h) = s.hasher.take() {
            h.shutdown();
        }
    }

    #[test]
    fn done_rebuilds_the_model_and_starts_hashing_with_fresh_results() {
        let mut s = State::default();
        fixture(&mut s);
        let serial = FX;
        assert!(apply(
            &mut s,
            serial,
            ScanMsg::Done(candidate_tree(&["a.ARW", "b.ARW"]))
        ));
        start_waiting_hashing(&mut s);
        let m = &s.storage[&serial];
        assert_eq!(m.candidates_pending, 2);
        assert!(m.overlaps.is_empty(), "rebuilt from the new tree");
        apply_hash(&mut s, hash_msg(serial, "Gym\\Meet\\a.ARW", 1));
        assert_eq!(s.storage[&serial].candidates_pending, 1);

        // A rescan without `a.ARW`: its stale hash is gone with the old run.
        assert!(apply(
            &mut s,
            serial,
            ScanMsg::Done(candidate_tree(&["b.ARW", "c.ARW"]))
        ));
        start_waiting_hashing(&mut s);
        assert_eq!(s.storage[&serial].candidates_pending, 2);
        // The Library is showing, so results do not redraw; they still land.
        assert!(!apply_hash(&mut s, hash_msg(serial, "Gym\\Meet\\a.ARW", 1)));
        assert!(s.hashing[&serial].results.is_empty());
        apply_hash(&mut s, hash_msg(serial, "Gym\\Meet\\b.ARW", 4));
        apply_hash(&mut s, hash_msg(serial, "Gym\\Meet\\c.ARW", 4));
        let m = &s.storage[&serial];
        assert_eq!(m.candidates_pending, 0);
        assert_eq!(m.checked.len(), 1);
        assert!(m.checked[0].verified);
    }

    #[test]
    fn start_hashing_skips_a_drive_that_is_not_done() {
        let mut s = State::default();
        fixture(&mut s);
        open_storage(&mut s, FX);
        s.drives[0].status = ScanStatus::Scanning;
        s.drives[0].tree = Some(candidate_tree(&["a.ARW", "b.ARW"]));
        start_hashing(&mut s, FX);
        assert!(!s.hashing.contains_key(&FX));
        assert_eq!(s.storage[&FX].candidates_pending, 0);
    }

    const MARINA: &str = "Client Work\\2026.10.10 Marina Wedding\\2026.10.10 Marina Wedding-1.jpg";

    #[test]
    fn one_drag_per_press_after_six_points_and_none_while_one_runs() {
        use rune::Phase;
        let mut s = State::default();
        fixture(&mut s);
        let paths = |s: &State| file_drag_paths(s, FX, Path::new(MARINA));
        assert!(!drag_phase(&mut s, Phase::Down, 0.0, 0.0, paths));
        assert!(!drag_phase(&mut s, Phase::Move, 3.0, 4.0, paths), "5 pt");
        assert!(drag_phase(&mut s, Phase::Move, 6.0, 1.0, paths));
        assert!(
            !drag_phase(&mut s, Phase::Move, 40.0, 1.0, paths),
            "same press"
        );
        assert!(!drag_phase(&mut s, Phase::Up, 40.0, 1.0, paths));
        assert_eq!(s.drags_started, [vec![PathBuf::from("F:\\").join(MARINA)]]);
        assert!(s.drag_active);
        // A new press while the drag runs starts nothing.
        drag_phase(&mut s, Phase::Down, 0.0, 0.0, paths);
        assert!(!drag_phase(&mut s, Phase::Move, 20.0, 0.0, paths));
        assert_eq!(s.drags_started.len(), 1);
        // The outcome arrives through the channel; drain frees the slot.
        s.drag_tx
            .as_ref()
            .unwrap()
            .send(DragOutcome::Cancelled)
            .unwrap();
        assert!(drain(&mut s));
        assert_eq!(s.last_drag, Some(DragOutcome::Cancelled));
        assert!(!s.drag_active);
        assert_eq!(s.drag_note(), None);
        // A disconnected drive's file drags nothing.
        s.drives[0].status = ScanStatus::Disconnected;
        drag_phase(&mut s, Phase::Down, 0.0, 0.0, paths);
        assert!(!drag_phase(&mut s, Phase::Move, 20.0, 0.0, paths));
        assert!(!start_drag(&mut s, Vec::new()));
        assert_eq!(s.drags_started.len(), 1);
        assert!(!s.drag_active);
    }

    #[test]
    fn a_copied_drop_shows_copied_for_three_seconds() {
        let mut s = State::default();
        fixture(&mut s);
        let mut tx = Tx::default();
        assert!(apply_drag(&mut s, DragOutcome::Copied { skipped: 0 }));
        assert!(poll(&mut s, 10.0, &mut tx));
        assert_eq!(s.drag_note().as_deref(), Some("Copied"));
        assert!(!poll(&mut s, 12.5, &mut tx));
        assert_eq!(s.drag_note().as_deref(), Some("Copied"));
        assert!(poll(&mut s, 13.0, &mut tx));
        assert_eq!(s.drag_note(), None);
    }

    #[test]
    fn the_tray_notes_skipped_files_and_failures_but_not_a_cancel() {
        assert_eq!(
            drag_note_text(&DragOutcome::Copied { skipped: 2 }, 5).as_deref(),
            Some("2 of 5 files were not available")
        );
        assert_eq!(
            drag_note_text(&DragOutcome::Failed("files are not available".into()), 3).as_deref(),
            Some("Files are not available")
        );
        assert_eq!(drag_note_text(&DragOutcome::Cancelled, 3), None);
        // Through the state: a drag of 3 files where one was gone.
        let mut s = State::default();
        fixture(&mut s);
        let mut tx = Tx::default();
        assert!(start_drag(
            &mut s,
            vec!["F:\\a.jpg".into(), "F:\\b.jpg".into(), "F:\\c.jpg".into()]
        ));
        s.drag_tx
            .as_ref()
            .unwrap()
            .send(DragOutcome::Copied { skipped: 1 })
            .unwrap();
        assert!(poll(&mut s, 1.0, &mut tx));
        assert_eq!(
            s.drag_note().as_deref(),
            Some("1 of 3 files were not available")
        );
        // A cancel shows nothing new.
        assert!(apply_drag(&mut s, DragOutcome::Cancelled));
        assert_eq!(s.drag_note(), None);
        poll(&mut s, 2.0, &mut tx);
        assert_eq!(s.drag_note(), None);
    }

    #[test]
    fn the_watchdog_frees_a_drag_that_never_reports_back() {
        let mut s = State::default();
        fixture(&mut s);
        let mut tx = Tx::default();
        assert!(start_drag(&mut s, vec![PathBuf::from("F:\\a.jpg")]));
        assert!(!poll(&mut s, 100.0, &mut tx), "stamps the start");
        assert!(!poll(&mut s, 159.0, &mut tx), "59 s: still running");
        assert!(s.drag_active);
        assert!(poll(&mut s, 160.0, &mut tx), "60 s: freed");
        assert!(!s.drag_active);
        assert_eq!(s.last_drag, Some(DragOutcome::Failed(DRAG_STUCK.into())));
        assert_eq!(s.drag_note().as_deref(), Some("The drag did not finish"));
        // The slot is free again: the next press can drag.
        assert!(start_drag(&mut s, vec![PathBuf::from("F:\\b.jpg")]));
        assert!(!poll(&mut s, 161.0, &mut tx));
        assert!(s.drag_active, "a new drag gets its own 60 s");
    }

    #[test]
    fn colors_refresh_at_most_once_a_second_while_the_screen_shows() {
        let mut s = State::default();
        fixture(&mut s);
        fixture_colors(&mut s);
        let mut tx = Tx::default();
        // Not on the Colors screen: a dirty index waits.
        s.colors_dirty = true;
        assert!(!poll(&mut s, 0.0, &mut tx));
        assert!(s.color_hits.is_empty());
        open_colors(&mut s);
        assert!(!s.colors_dirty);
        let first = s.color_hits.len();
        assert!(first > 0);
        assert!(!poll(&mut s, 1.0, &mut tx), "nothing changed");
        // A new orange file lands: searched again, but not twice within a second.
        let slots = *s
            .color_index
            .get(FX, Path::new(MARINA))
            .expect("synthetic entry");
        let rel =
            PathBuf::from("Client Work\\2026.10.18 Julian Party\\2026.10.18 Julian Party-3.jpg");
        s.color_index.insert(FX, rel.clone(), slots);
        s.colors_dirty = true;
        assert!(poll(&mut s, 2.5, &mut tx));
        assert_eq!(s.color_hits.len(), first + 1);
        assert!(s.color_hits.iter().any(|r| r.file.rel_path == rel));
        s.colors_dirty = true;
        assert!(!poll(&mut s, 3.0, &mut tx));
        assert!(s.colors_dirty, "waits for the second to pass");
        assert!(
            !poll(&mut s, 3.6, &mut tx),
            "same results: no visible change"
        );
        assert!(!s.colors_dirty);
    }
}
