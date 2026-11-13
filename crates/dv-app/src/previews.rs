//! The preview pipeline: a small pool of worker threads that turns files into tiles, picks
//! first, everything else after. Plain Rust, no Rune: the UI only sees `PreviewMsg`.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex, Once};
use std::thread::JoinHandle;
use std::time::Instant;

use dv_cache::{Cache, FileKey, Lookup};
use dv_preview::thumb::tile_rgba;
use dv_preview::video::MAX_FFMPEG;
use dv_preview::{ColorSlot, Kind, PreviewError, SLOTS, TILE_LONG_EDGE, dominant_colors, for_file};
use dv_scan::{FileEntry, FileKind, Wake};

use crate::logging;

#[derive(Clone, Debug)]
pub struct PreviewJob {
    pub serial: u32,
    /// The drive's scan generation the job was made for; echoed on every `PreviewMsg` for it,
    /// so a result that arrives after a re-plug and rescan is dropped.
    pub scan_gen: u32,
    pub root: PathBuf,
    pub entry: FileEntry,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tier {
    /// Asked for right now (a star, an opened project): ahead of everything else.
    Demand,
    Picks,
    Rest,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tile {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Debug)]
pub struct PreviewMsg {
    pub serial: u32,
    /// The `scan_gen` of the job this result is for.
    pub scan_gen: u32,
    pub rel_path: PathBuf,
    pub tier: Tier,
    /// `Ok(Some(tile))` for demand and picks; `Ok(None)` for a Rest-tier file that is now cached (the UI
    /// does not show those yet, so no tile is decoded); `Err` when no preview could be made.
    pub result: Result<Option<Tile>, String>,
    /// The file's dominant colors, when a thumb exists (made now or cached): from the cache's
    /// colors table when it has them, else from a 64 px decode of the thumb. A Rest message
    /// carries them itself. A Demand or Picks tile message carries none: its colors follow in
    /// a second, `colors_only` message, so the tile never waits on color work.
    pub colors: Option<[ColorSlot; SLOTS]>,
    /// True for the colors message that follows a Demand or Picks job's tile message: only
    /// `colors` counts (`result` is `Ok(None)` and means nothing).
    pub colors_only: bool,
}

/// What `make_tile` produced for one job.
struct Made {
    result: Result<Option<Tile>, String>,
    colors: Option<[ColorSlot; SLOTS]>,
    /// True when the colors came from decoding the thumb (not from the cache). Read by tests.
    #[cfg_attr(not(test), allow(dead_code))]
    colors_decoded: bool,
    /// Demand and Picks: the thumb JPEG whose colors the worker works out after it has sent
    /// the tile.
    colors_later: Option<Vec<u8>>,
}

impl Made {
    fn err(e: impl Into<String>) -> Made {
        Made {
            result: Err(e.into()),
            colors: None,
            colors_decoded: false,
            colors_later: None,
        }
    }

    /// A Demand or Picks result: the tile now, colors from `jpeg` after it is sent.
    fn tile(result: Result<Option<Tile>, String>, jpeg: Vec<u8>) -> Made {
        Made {
            result,
            colors: None,
            colors_decoded: false,
            colors_later: Some(jpeg),
        }
    }
}

/// Long edge of the decode the colors are computed from.
const COLOR_LONG_EDGE: u32 = 64;

struct Queues {
    demand: VecDeque<PreviewJob>,
    picks: VecDeque<PreviewJob>,
    rest: VecDeque<PreviewJob>,
    /// `(serial, rel_path)` of every job in the three queues, with the tier it waits in; a
    /// worker removes the key when it takes the job, so a file is queued at most once.
    queued: HashMap<(u32, PathBuf), Tier>,
    picks_submitted: usize,
    picks_done: usize,
    picks_started: Option<Instant>,
    /// Picks jobs submitted and not yet finished, per drive serial.
    picks_open: HashMap<u32, usize>,
    /// Rest jobs queued and not yet taken by a worker, per drive serial.
    rest_open: HashMap<u32, usize>,
    /// Rest jobs finished this session and when the first one was taken, for the `DV_TIMING`
    /// throughput line every `REST_LOG_EVERY` jobs.
    rest_done: usize,
    rest_started: Option<Instant>,
    paused: bool,
    stop: bool,
}

struct Shared {
    queues: Mutex<Queues>,
    ready: Condvar,
    /// Workers with an index below this take video jobs; the rest skip them. At most
    /// `MAX_FFMPEG` ffmpeg processes run at once, so a worker beyond that would only park on
    /// the ffmpeg slot while photos wait in the queue.
    video_workers: usize,
    /// Test-only: `(worker index, kind)` for every job taken, in order.
    #[cfg(test)]
    taken: Mutex<Vec<(usize, FileKind)>>,
    /// Test-only: jobs whose colors came from decoding a thumb rather than the cache.
    #[cfg(test)]
    color_decodes: std::sync::atomic::AtomicUsize,
}

pub struct Pipeline {
    shared: Arc<Shared>,
    /// The starter thread; it returns the worker handles once it has spawned them.
    starter: Option<JoinHandle<Vec<JoinHandle<()>>>>,
    stopped: Arc<AtomicBool>,
}

impl Pipeline {
    /// Starts `workers` threads, each with its own cache connection to `cache_dir`. Returns at
    /// once: a starter thread opens the cache, then spawns the workers, so the UI thread never
    /// touches the filesystem here. Jobs submitted meanwhile wait in the queue.
    pub fn start(
        cache_dir: PathBuf,
        workers: usize,
        tx: Sender<PreviewMsg>,
        wake: Wake,
    ) -> Pipeline {
        Pipeline::start_with_video_workers(cache_dir, workers, MAX_FFMPEG, tx, wake)
    }

    /// Like `start`, but only the first `video_workers` workers (at least one) take video
    /// jobs; the others take photos and raws only.
    pub fn start_with_video_workers(
        cache_dir: PathBuf,
        workers: usize,
        video_workers: usize,
        tx: Sender<PreviewMsg>,
        wake: Wake,
    ) -> Pipeline {
        let shared = Arc::new(Shared {
            queues: Mutex::new(Queues {
                demand: VecDeque::new(),
                picks: VecDeque::new(),
                rest: VecDeque::new(),
                queued: HashMap::new(),
                picks_submitted: 0,
                picks_done: 0,
                picks_started: None,
                picks_open: HashMap::new(),
                rest_open: HashMap::new(),
                rest_done: 0,
                rest_started: None,
                paused: false,
                stop: false,
            }),
            ready: Condvar::new(),
            video_workers: video_workers.max(1),
            #[cfg(test)]
            taken: Mutex::new(Vec::new()),
            #[cfg(test)]
            color_decodes: std::sync::atomic::AtomicUsize::new(0),
        });
        let stopped = Arc::new(AtomicBool::new(false));
        let starter_shared = shared.clone();
        let starter = std::thread::Builder::new()
            .name("dv-preview-start".into())
            .spawn(move || {
                // Create the schema, switch to WAL and migrate once, before the workers race to
                // do it on their own connections: a concurrent first open can fail with
                // "database is locked" even with the busy timeout.
                drop(Cache::open(&cache_dir));
                (0..workers.max(1))
                    .map(|i| {
                        let shared = starter_shared.clone();
                        let tx = tx.clone();
                        let wake = wake.clone();
                        let cache_dir = cache_dir.clone();
                        std::thread::Builder::new()
                            .name(format!("dv-preview-{i}"))
                            .spawn(move || worker(shared, i, cache_dir, tx, wake))
                            .expect("spawn preview worker")
                    })
                    .collect()
            })
            .expect("spawn preview starter");
        Pipeline {
            shared,
            starter: Some(starter),
            stopped,
        }
    }

    /// Queues `jobs` and wakes every worker: one that skipped a video job must re-check. A job
    /// whose file is already queued is skipped, except that a Demand or Picks job takes over a
    /// queued Rest job for the same file (a Rest result carries no tile, and both want one).
    /// Promotions are collected and removed from the Rest queue in one pass per call. A Demand
    /// batch goes to the front of the Demand queue, in its own order: the newest ask is what
    /// the screen shows now.
    pub fn submit(&self, tier: Tier, jobs: Vec<PreviewJob>) {
        let mut q = self.shared.queues.lock().unwrap();
        let mut fresh = Vec::with_capacity(jobs.len());
        let mut promoted: HashMap<u32, HashSet<PathBuf>> = HashMap::new();
        for j in jobs {
            let key = (j.serial, j.entry.rel_path.clone());
            match q.queued.get_mut(&key) {
                // Already queued as Demand or Picks (both yield a tile), or a Rest resubmit.
                Some(_) if tier == Tier::Rest => continue,
                Some(t) if *t != Tier::Rest => continue,
                Some(t) => {
                    *t = tier;
                    promoted.entry(key.0).or_default().insert(key.1);
                }
                None => {
                    q.queued.insert(key, tier);
                }
            }
            fresh.push(j);
        }
        if !promoted.is_empty() {
            q.rest.retain(|r| {
                !promoted
                    .get(&r.serial)
                    .is_some_and(|set| set.contains(&r.entry.rel_path))
            });
            for (serial, set) in &promoted {
                if let Some(open) = q.rest_open.get_mut(serial) {
                    *open = open.saturating_sub(set.len());
                }
            }
        }
        match tier {
            Tier::Demand => {
                for j in fresh.into_iter().rev() {
                    q.demand.push_front(j);
                }
            }
            Tier::Picks => {
                q.picks_submitted += fresh.len();
                for j in &fresh {
                    *q.picks_open.entry(j.serial).or_default() += 1;
                }
                if q.picks_started.is_none() && !fresh.is_empty() {
                    q.picks_started = Some(Instant::now());
                }
                q.picks.extend(fresh);
            }
            Tier::Rest => {
                for j in &fresh {
                    *q.rest_open.entry(j.serial).or_default() += 1;
                }
                q.rest.extend(fresh);
            }
        }
        drop(q);
        self.shared.ready.notify_all();
    }

    /// `(demand, picks, rest)` jobs not yet taken by a worker.
    pub fn pending(&self) -> (usize, usize, usize) {
        let q = self.shared.queues.lock().unwrap();
        (q.demand.len(), q.picks.len(), q.rest.len())
    }

    /// `(demand, picks)` for one drive: its Demand jobs not yet taken by a worker, and its
    /// Picks jobs submitted and not yet finished (queued or running).
    pub fn pending_for(&self, serial: u32) -> (usize, usize) {
        let q = self.shared.queues.lock().unwrap();
        let demand = q.demand.iter().filter(|j| j.serial == serial).count();
        (demand, q.picks_open.get(&serial).copied().unwrap_or(0))
    }

    /// Rest jobs for one drive still queued (not yet taken by a worker).
    pub fn rest_pending_for(&self, serial: u32) -> usize {
        let q = self.shared.queues.lock().unwrap();
        q.rest_open.get(&serial).copied().unwrap_or(0)
    }

    /// Drops every queued job for `serial`. Running jobs finish; their results arrive and the
    /// state layer decides what to do with them.
    pub fn cancel(&self, serial: u32) {
        let mut q = self.shared.queues.lock().unwrap();
        q.demand.retain(|j| j.serial != serial);
        let before = q.picks.len();
        q.picks.retain(|j| j.serial != serial);
        let removed_picks = before - q.picks.len();
        q.picks_submitted = q.picks_submitted.saturating_sub(removed_picks);
        if let Some(open) = q.picks_open.get_mut(&serial) {
            *open = open.saturating_sub(removed_picks);
        }
        q.rest.retain(|j| j.serial != serial);
        q.rest_open.remove(&serial);
        q.queued.retain(|(s, _), _| *s != serial);
        if q.picks_submitted == q.picks_done {
            q.picks_submitted = 0;
            q.picks_done = 0;
            q.picks_started = None;
        }
    }

    /// Stops the workers after their current job. Queued jobs are dropped.
    pub fn shutdown(mut self) {
        self.shared.queues.lock().unwrap().stop = true;
        self.shared.ready.notify_all();
        self.stopped.store(true, Ordering::SeqCst);
        let workers = self
            .starter
            .take()
            .and_then(|s| s.join().ok())
            .unwrap_or_default();
        for h in workers {
            let _ = h.join();
        }
    }

    /// Test-only: the kinds of the queued picks, in the order workers will take them.
    #[cfg(test)]
    pub(crate) fn queued_pick_kinds(&self) -> Vec<FileKind> {
        let q = self.shared.queues.lock().unwrap();
        q.picks.iter().map(|j| j.entry.kind).collect()
    }

    /// Test-only: `(worker index, kind)` for every job taken so far.
    #[cfg(test)]
    fn taken_for_test(&self) -> Vec<(usize, FileKind)> {
        self.shared.taken.lock().unwrap().clone()
    }

    #[cfg(test)]
    pub(crate) fn pause_for_test(&self) {
        self.shared.queues.lock().unwrap().paused = true;
    }

    #[cfg(test)]
    fn resume_for_test(&self) {
        self.shared.queues.lock().unwrap().paused = false;
        self.shared.ready.notify_all();
    }
}

impl Drop for Pipeline {
    fn drop(&mut self) {
        if !self.stopped.load(Ordering::SeqCst) {
            self.shared.queues.lock().unwrap().stop = true;
            self.shared.ready.notify_all();
        }
    }
}

/// The next job for worker `worker_index`: demand first, then picks, then rest. A worker at or beyond
/// `video_workers` skips video jobs and takes the first non-video one instead; with only
/// videos queued it waits for the next submit.
fn next_job(shared: &Shared, worker_index: usize) -> Option<(Tier, PreviewJob)> {
    let takes_video = worker_index < shared.video_workers;
    let mut q = shared.queues.lock().unwrap();
    loop {
        if q.stop {
            return None;
        }
        if !q.paused
            && let Some(found) = take_job(&mut q, takes_video)
        {
            #[cfg(test)]
            shared
                .taken
                .lock()
                .unwrap()
                .push((worker_index, found.1.entry.kind));
            return Some(found);
        }
        q = shared.ready.wait(q).unwrap();
    }
}

fn take_job(q: &mut Queues, takes_video: bool) -> Option<(Tier, PreviewJob)> {
    let found = take_from_queues(q, takes_video)?;
    q.queued
        .remove(&(found.1.serial, found.1.entry.rel_path.clone()));
    if found.0 == Tier::Rest {
        q.rest_started.get_or_insert_with(Instant::now);
        if let Some(open) = q.rest_open.get_mut(&found.1.serial) {
            *open = open.saturating_sub(1);
        }
    }
    Some(found)
}

/// Rest jobs between two `DV_TIMING` throughput lines.
const REST_LOG_EVERY: usize = 2_000;

/// Counts one finished Rest job; under `DV_TIMING` logs the tier's throughput every
/// `REST_LOG_EVERY` jobs (time since the first Rest job was taken).
fn finish_rest(shared: &Shared) {
    let mut q = shared.queues.lock().unwrap();
    q.rest_done += 1;
    if q.rest_done.is_multiple_of(REST_LOG_EVERY)
        && std::env::var_os("DV_TIMING").is_some()
        && let Some(t0) = q.rest_started
    {
        let secs = t0.elapsed().as_secs_f64();
        eprintln!(
            "dv: rest tier {} done in {secs:.1} s ({:.0}/s)",
            q.rest_done,
            q.rest_done as f64 / secs.max(0.001)
        );
    }
}

fn take_from_queues(q: &mut Queues, takes_video: bool) -> Option<(Tier, PreviewJob)> {
    let takes = |j: &PreviewJob| takes_video || j.entry.kind != FileKind::Video;
    for tier in [Tier::Demand, Tier::Picks, Tier::Rest] {
        let queue = match tier {
            Tier::Demand => &mut q.demand,
            Tier::Picks => &mut q.picks,
            Tier::Rest => &mut q.rest,
        };
        if let Some(i) = queue.iter().position(takes) {
            return queue.remove(i).map(|j| (tier, j));
        }
    }
    None
}

fn finish_pick(shared: &Shared, serial: u32) {
    let mut q = shared.queues.lock().unwrap();
    q.picks_done += 1;
    if let Some(open) = q.picks_open.get_mut(&serial) {
        *open = open.saturating_sub(1);
    }
    if q.picks_done == q.picks_submitted
        && std::env::var_os("DV_TIMING").is_some()
        && let Some(t0) = q.picks_started
    {
        eprintln!(
            "dv: picks tier complete: {} files in {} ms",
            q.picks_done,
            t0.elapsed().as_millis()
        );
    }
    if q.picks_done == q.picks_submitted {
        q.picks_done = 0;
        q.picks_submitted = 0;
        q.picks_started = None;
    }
}

static CACHE_UNAVAILABLE_LOGGED: Once = Once::new();

fn worker(
    shared: Arc<Shared>,
    index: usize,
    cache_dir: PathBuf,
    tx: Sender<PreviewMsg>,
    wake: Wake,
) {
    let mut cache = match Cache::open(&cache_dir) {
        Ok(c) => Some(c),
        Err(e) => {
            CACHE_UNAVAILABLE_LOGGED.call_once(|| {
                logging::log(format!(
                    "dv: preview cache unavailable ({e}); previews will be made but not cached"
                ));
            });
            None
        }
    };
    while let Some((tier, job)) = next_job(&shared, index) {
        // AssertUnwindSafe is acceptable: the only panic sources are the file read and the
        // image decoder, which run outside any SQLite transaction, and rusqlite rolls back an
        // open transaction on drop. Even so, the connection is reopened after a panic below.
        let made = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            make_tile(cache.as_mut(), &job, tier)
        })) {
            Ok(r) => r,
            Err(_) => {
                cache = Cache::open(&cache_dir).ok();
                Made::err("preview worker panicked")
            }
        };
        #[cfg(test)]
        if made.colors_decoded {
            shared.color_decodes.fetch_add(1, Ordering::SeqCst);
        }
        match tier {
            Tier::Picks => finish_pick(&shared, job.serial),
            Tier::Rest => finish_rest(&shared),
            Tier::Demand => {}
        }
        if tx
            .send(PreviewMsg {
                serial: job.serial,
                scan_gen: job.scan_gen,
                rel_path: job.entry.rel_path.clone(),
                tier,
                result: made.result,
                colors: made.colors,
                colors_only: false,
            })
            .is_err()
        {
            return;
        }
        (*wake)();
        // Demand and Picks: the tile is out; now the colors, sent before they are stored.
        let Some(jpeg) = made.colors_later else {
            continue;
        };
        let key = file_key(&job);
        let found = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            colors_for_tile(cache.as_ref(), &key, &jpeg)
        }))
        .unwrap_or((None, false));
        let (Some(colors), decoded) = found else {
            continue;
        };
        #[cfg(test)]
        if decoded {
            shared.color_decodes.fetch_add(1, Ordering::SeqCst);
        }
        if tx
            .send(PreviewMsg {
                serial: job.serial,
                scan_gen: job.scan_gen,
                rel_path: job.entry.rel_path.clone(),
                tier,
                result: Ok(None),
                colors: Some(colors),
                colors_only: true,
            })
            .is_err()
        {
            return;
        }
        (*wake)();
        if decoded {
            store_colors(cache.as_mut(), &key, &colors);
        }
    }
}

fn file_key(job: &PreviewJob) -> FileKey<'_> {
    FileKey {
        serial: job.serial,
        rel_path: &job.entry.rel_path,
        size: job.entry.size,
        modified: job.entry.modified,
    }
}

/// The colors of a file whose tile was just sent: the cached ones, else decoded from `jpeg`
/// (then `.1` is true and the caller stores them once they are sent).
fn colors_for_tile(
    cache: Option<&Cache>,
    key: &FileKey,
    jpeg: &[u8],
) -> (Option<[ColorSlot; SLOTS]>, bool) {
    if let Some(c) = cache.and_then(|c| lookup_colors(c, key)) {
        return (Some(c), false);
    }
    (decode_colors(jpeg), true)
}

/// The cache's colors for `key`, `None` on a miss or an error (logged).
fn lookup_colors(c: &Cache, key: &FileKey) -> Option<[ColorSlot; SLOTS]> {
    c.colors_lookup(key.serial, key.rel_path, key.size, key.modified)
        .unwrap_or_else(|e| {
            logging::log(format!(
                "dv: color lookup failed for {}: {e}",
                key.rel_path.display()
            ));
            None
        })
}

/// Demand and picks get a tile; Rest-tier files are only cached (`Ok(None)`). Only errors that say
/// something about the file itself are remembered as failed: an IO error (a yanked drive, a
/// file that vanished) is reported but not recorded, so the next run tries again.
///
/// Rest carries the file's colors once a thumb exists: `colors_lookup` first, and only when the
/// cache has none, a 64 px decode of the thumb JPEG in hand (stored afterwards). A Rest-tier
/// cache hit with cached colors never reads the thumb file. Demand and Picks hand the thumb
/// JPEG back in `colors_later` instead: the worker sends the tile first, then the colors.
fn make_tile(mut cache: Option<&mut Cache>, job: &PreviewJob, tier: Tier) -> Made {
    let kind = match job.entry.kind {
        FileKind::Raw => Kind::Raw,
        FileKind::Photo => Kind::Photo,
        FileKind::Video => Kind::Video,
        FileKind::Other => return Made::err("unsupported: not an image"),
    };
    let key = file_key(job);
    let want_tile = matches!(tier, Tier::Demand | Tier::Picks);

    if let Some(c) = cache.as_deref() {
        let found = c.lookup(&key).unwrap_or_else(|e| {
            logging::log(format!(
                "dv: cache lookup failed for {}: {e}; making the preview again",
                job.entry.rel_path.display()
            ));
            Lookup::Miss
        });
        match found {
            Lookup::Hit(path) if want_tile => {
                let jpeg = match std::fs::read(&path) {
                    Ok(j) => j,
                    Err(e) => return Made::err(e.to_string()),
                };
                return Made::tile(tile_from_jpeg(&jpeg).map(Some), jpeg);
            }
            Lookup::Hit(path) => {
                let colors = lookup_colors(c, &key);
                if colors.is_some() {
                    return Made {
                        result: Ok(None),
                        colors,
                        colors_decoded: false,
                        colors_later: None,
                    };
                }
                // A Rest file stays cached; on a failed read only its colors are missing.
                let colors = std::fs::read(&path)
                    .ok()
                    .and_then(|jpeg| colors_from_jpeg(cache.as_deref_mut(), &key, &jpeg));
                return Made {
                    result: Ok(None),
                    colors,
                    colors_decoded: true,
                    colors_later: None,
                };
            }
            Lookup::Failed => return Made::err("previously failed"),
            Lookup::Miss => {}
        }
    }

    let full = job.root.join(&job.entry.rel_path);
    match for_file(&full, kind) {
        Ok(thumb) => {
            if let Some(c) = cache.as_deref_mut()
                && let Err(e) = c.store(&key, &thumb)
            {
                logging::log(format!(
                    "dv: could not cache {}: {e}",
                    job.entry.rel_path.display()
                ));
            }
            if want_tile {
                return Made::tile(tile_from_jpeg(&thumb.jpeg).map(Some), thumb.jpeg);
            }
            let (colors, colors_decoded) =
                match cache.as_deref().and_then(|c| lookup_colors(c, &key)) {
                    Some(c) => (Some(c), false),
                    None => (
                        colors_from_jpeg(cache.as_deref_mut(), &key, &thumb.jpeg),
                        true,
                    ),
                };
            Made {
                result: Ok(None),
                colors,
                colors_decoded,
                colors_later: None,
            }
        }
        Err(e) => {
            let msg = e.to_string();
            if is_about_the_file(&e)
                && let Some(c) = cache
            {
                let _ = c.record_failed(&key, &msg);
            }
            Made::err(msg)
        }
    }
}

/// Dominant colors from a 64 px decode of a thumb JPEG, stored in the cache when there is one.
/// `None` when the thumb does not decode.
fn colors_from_jpeg(
    cache: Option<&mut Cache>,
    key: &FileKey,
    jpeg: &[u8],
) -> Option<[ColorSlot; SLOTS]> {
    let colors = decode_colors(jpeg)?;
    store_colors(cache, key, &colors);
    Some(colors)
}

/// Dominant colors from a 64 px decode of a thumb JPEG; `None` when it does not decode.
fn decode_colors(jpeg: &[u8]) -> Option<[ColorSlot; SLOTS]> {
    let (w, h, rgba) = tile_rgba(jpeg, COLOR_LONG_EDGE).ok()?;
    Some(dominant_colors(&rgba, w, h))
}

/// Stores `colors` in the cache when there is one; a failure is logged, not fatal.
fn store_colors(cache: Option<&mut Cache>, key: &FileKey, colors: &[ColorSlot; SLOTS]) {
    if let Some(c) = cache
        && let Err(e) = c.colors_store(key.serial, key.rel_path, key.size, key.modified, colors)
    {
        logging::log(format!(
            "dv: could not cache colors of {}: {e}",
            key.rel_path.display()
        ));
    }
}

/// True when `e` is a verdict on the file itself, worth remembering as failed. An IO error
/// (a yanked drive, a vanished file, an ffmpeg timeout) or a missing decoder is not: the next
/// run, or an installed ffmpeg, may well succeed.
fn is_about_the_file(e: &PreviewError) -> bool {
    match e {
        PreviewError::NotTiff
        | PreviewError::NoEmbeddedJpeg
        | PreviewError::BadJpeg(_)
        | PreviewError::Unsupported(_)
        | PreviewError::Decode(_) => true,
        PreviewError::Io(_) | PreviewError::NoDecoder(_) => false,
    }
}

fn tile_from_jpeg(jpeg: &[u8]) -> Result<Tile, String> {
    let (width, height, rgba) = tile_rgba(jpeg, TILE_LONG_EDGE).map_err(|e| e.to_string())?;
    Ok(Tile {
        width,
        height,
        rgba,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::sync::mpsc;
    use std::time::Duration;

    fn jpg_bytes(w: u32, h: u32) -> Vec<u8> {
        use image::codecs::jpeg::JpegEncoder;
        use image::{DynamicImage, ImageBuffer, Rgb};
        let img = ImageBuffer::from_fn(w, h, |_, _| Rgb([40u8, 180, 90]));
        let mut out = std::io::Cursor::new(Vec::new());
        DynamicImage::ImageRgb8(img)
            .write_with_encoder(JpegEncoder::new_with_quality(&mut out, 85))
            .unwrap();
        out.into_inner()
    }

    fn job(root: &std::path::Path, rel: &str, kind: FileKind) -> PreviewJob {
        let full = root.join(rel);
        let meta = std::fs::metadata(&full).unwrap();
        PreviewJob {
            serial: 0xF00D_CAFE,
            scan_gen: 0,
            root: root.to_path_buf(),
            entry: FileEntry {
                rel_path: PathBuf::from(rel),
                size: meta.len(),
                modified: meta.modified().unwrap(),
                kind,
            },
        }
    }

    /// The next `n` messages of any kind, in arrival order.
    fn collect_all(rx: &mpsc::Receiver<PreviewMsg>, n: usize) -> Vec<PreviewMsg> {
        let mut out = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(20);
        while out.len() < n && Instant::now() < deadline {
            if let Ok(m) = rx.recv_timeout(Duration::from_millis(200)) {
                out.push(m);
            }
        }
        out
    }

    /// The next `n` tile messages; the colors-only messages that follow Demand and Picks
    /// tiles are skipped.
    fn collect(rx: &mpsc::Receiver<PreviewMsg>, n: usize) -> Vec<PreviewMsg> {
        let mut out = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(20);
        while out.len() < n && Instant::now() < deadline {
            if let Ok(m) = rx.recv_timeout(Duration::from_millis(200))
                && !m.colors_only
            {
                out.push(m);
            }
        }
        out
    }

    /// True when no tile message arrives within 300 ms (colors-only messages are skipped).
    fn no_more_tiles(rx: &mpsc::Receiver<PreviewMsg>) -> bool {
        let deadline = Instant::now() + Duration::from_millis(300);
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            match rx.recv_timeout(left) {
                Ok(m) if m.colors_only => continue,
                Ok(_) => return false,
                Err(_) => return true,
            }
        }
        true
    }

    #[test]
    fn a_tile_message_comes_before_its_colors_message() {
        let drive = tempfile::tempdir().unwrap();
        let cache_dir = tempfile::tempdir().unwrap();
        std::fs::write(drive.path().join("p.jpg"), jpg_bytes(800, 600)).unwrap();
        std::fs::write(drive.path().join("d.jpg"), jpg_bytes(600, 800)).unwrap();
        let wake: Wake = Arc::new(|| {});
        // Twice: a cache miss (colors decoded), then a cache hit (colors looked up).
        for round in 0..2 {
            let (tx, rx) = mpsc::channel();
            let pipe = Pipeline::start(cache_dir.path().to_path_buf(), 1, tx, wake.clone());
            pipe.pause_for_test();
            pipe.submit(
                Tier::Picks,
                vec![job(drive.path(), "p.jpg", FileKind::Photo)],
            );
            pipe.submit(
                Tier::Demand,
                vec![job(drive.path(), "d.jpg", FileKind::Photo)],
            );
            pipe.resume_for_test();
            let msgs = collect_all(&rx, 4);
            let decodes = pipe.shared.color_decodes.load(Ordering::SeqCst);
            pipe.shutdown();
            let seen: Vec<(&str, Tier, bool)> = msgs
                .iter()
                .map(|m| (m.rel_path.to_str().unwrap(), m.tier, m.colors_only))
                .collect();
            assert_eq!(
                seen,
                [
                    ("d.jpg", Tier::Demand, false),
                    ("d.jpg", Tier::Demand, true),
                    ("p.jpg", Tier::Picks, false),
                    ("p.jpg", Tier::Picks, true),
                ],
                "round {round}"
            );
            for m in &msgs {
                if m.colors_only {
                    assert!(m.colors.is_some_and(|c| c[0].weight > 0.9));
                } else {
                    assert!(matches!(m.result, Ok(Some(_))), "the tile itself");
                    assert_eq!(m.colors, None, "the tile does not wait on colors");
                }
            }
            assert_eq!(decodes, if round == 0 { 2 } else { 0 }, "round {round}");
        }
        // The colors were stored after they were sent.
        let cache = Cache::open(cache_dir.path()).unwrap();
        let p = job(drive.path(), "p.jpg", FileKind::Photo);
        assert!(lookup_colors(&cache, &file_key(&p)).is_some());
    }

    #[test]
    fn every_message_carries_its_jobs_scan_generation() {
        let drive = tempfile::tempdir().unwrap();
        let cache_dir = tempfile::tempdir().unwrap();
        std::fs::write(drive.path().join("p.jpg"), jpg_bytes(400, 300)).unwrap();
        std::fs::write(drive.path().join("r.jpg"), jpg_bytes(400, 300)).unwrap();
        let (tx, rx) = mpsc::channel();
        let pipe = Pipeline::start(cache_dir.path().to_path_buf(), 1, tx, Arc::new(|| {}));
        let mut p = job(drive.path(), "p.jpg", FileKind::Photo);
        p.scan_gen = 5;
        let mut r = job(drive.path(), "r.jpg", FileKind::Photo);
        r.scan_gen = 6;
        pipe.submit(Tier::Picks, vec![p]);
        pipe.submit(Tier::Rest, vec![r]);
        let msgs = collect_all(&rx, 3);
        pipe.shutdown();
        let seen: Vec<(&str, bool, u32)> = msgs
            .iter()
            .map(|m| (m.rel_path.to_str().unwrap(), m.colors_only, m.scan_gen))
            .collect();
        assert_eq!(
            seen,
            [("p.jpg", false, 5), ("p.jpg", true, 5), ("r.jpg", false, 6)]
        );
    }

    #[test]
    fn photos_become_tiles_and_a_second_run_is_served_from_the_cache() {
        let drive = tempfile::tempdir().unwrap();
        let cache_dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(drive.path().join("Trip")).unwrap();
        std::fs::write(drive.path().join("Trip/a.jpg"), jpg_bytes(800, 600)).unwrap();
        std::fs::write(drive.path().join("Trip/b.jpg"), jpg_bytes(600, 800)).unwrap();

        let wakes = Arc::new(AtomicUsize::new(0));
        let w = wakes.clone();
        let wake: Wake = Arc::new(move || {
            w.fetch_add(1, Ordering::SeqCst);
        });
        let (tx, rx) = mpsc::channel();
        let pipe = Pipeline::start(cache_dir.path().to_path_buf(), 2, tx, wake.clone());
        pipe.submit(
            Tier::Picks,
            vec![
                job(drive.path(), "Trip\\a.jpg", FileKind::Photo),
                job(drive.path(), "Trip\\b.jpg", FileKind::Photo),
            ],
        );
        let msgs = collect(&rx, 2);
        assert_eq!(msgs.len(), 2);
        for m in &msgs {
            assert_eq!(m.tier, Tier::Picks);
            let tile = m
                .result
                .as_ref()
                .unwrap()
                .as_ref()
                .expect("picks carry a tile");
            assert_eq!(tile.width.max(tile.height), TILE_LONG_EDGE);
            assert_eq!(tile.rgba.len(), (tile.width * tile.height * 4) as usize);
        }
        pipe.shutdown();
        // Shutdown joined the workers, so each post-send wake has run: a tile and a colors
        // message per pick.
        assert_eq!(wakes.load(Ordering::SeqCst), 4);

        let cache = Cache::open(cache_dir.path()).unwrap();
        assert_eq!(cache.count(0xF00D_CAFE).unwrap(), (2, 0));

        // Second run: capture b's job, delete every source file, and resubmit it unchanged.
        // The tile can only come from the cache.
        let b_job = job(drive.path(), "Trip\\b.jpg", FileKind::Photo);
        std::fs::remove_file(drive.path().join("Trip/a.jpg")).unwrap();
        std::fs::remove_file(drive.path().join("Trip/b.jpg")).unwrap();
        let (tx, rx) = mpsc::channel();
        let pipe = Pipeline::start(cache_dir.path().to_path_buf(), 1, tx, wake);
        pipe.submit(Tier::Picks, vec![b_job]);
        let msgs = collect(&rx, 1);
        assert_eq!(msgs.len(), 1);
        let tile = msgs[0].result.as_ref().unwrap().as_ref().unwrap();
        assert_eq!(tile.width.max(tile.height), TILE_LONG_EDGE);
        pipe.shutdown();
    }

    fn weight_sum(c: &[ColorSlot; SLOTS]) -> f32 {
        c.iter().map(|s| s.weight).sum()
    }

    #[test]
    fn every_tier_carries_colors_and_a_rest_hit_reuses_cached_colors() {
        let drive = tempfile::tempdir().unwrap();
        let cache_dir = tempfile::tempdir().unwrap();
        std::fs::write(drive.path().join("pick.jpg"), jpg_bytes(800, 600)).unwrap();
        std::fs::write(drive.path().join("rest.jpg"), jpg_bytes(640, 480)).unwrap();
        let wake: Wake = Arc::new(|| {});

        // First run: both are made from the source, colors decoded from the fresh thumbs.
        let (tx, rx) = mpsc::channel();
        let pipe = Pipeline::start(cache_dir.path().to_path_buf(), 1, tx, wake.clone());
        pipe.submit(
            Tier::Picks,
            vec![job(drive.path(), "pick.jpg", FileKind::Photo)],
        );
        pipe.submit(
            Tier::Rest,
            vec![job(drive.path(), "rest.jpg", FileKind::Photo)],
        );
        let msgs = collect_all(&rx, 3);
        assert_eq!(msgs.len(), 3);
        assert!(matches!(msgs[0].result, Ok(Some(_))));
        assert!(msgs[1].colors_only, "the pick's colors follow its tile");
        assert!(matches!(msgs[2].result, Ok(None)));
        assert!(!msgs[2].colors_only, "Rest carries its colors itself");
        let mut first_rest = None;
        for m in msgs
            .iter()
            .filter(|m| m.tier == Tier::Rest || m.colors_only)
        {
            let c = m.colors.expect("colors for every tier");
            assert!((weight_sum(&c) - 1.0).abs() < 0.01, "{c:?}");
            // The test photo is one green: the main slot holds nearly everything.
            assert!(c[0].weight > 0.9, "{c:?}");
            assert!(c[0].a < -0.05, "green has negative a: {c:?}");
            if m.tier == Tier::Rest {
                first_rest = Some(c);
            }
        }
        assert_eq!(pipe.shared.color_decodes.load(Ordering::SeqCst), 2);
        pipe.shutdown();
        let first_rest = first_rest.unwrap();

        // Second run, the thumb deleted: the preview is made again from the source, but the
        // colors come from the cache, not from decoding the new thumb.
        let cache = Cache::open(cache_dir.path()).unwrap();
        let rest_rel = std::path::Path::new("rest.jpg");
        std::fs::remove_file(cache.thumb_path(0xF00D_CAFE, rest_rel)).unwrap();
        let (tx, rx) = mpsc::channel();
        let pipe = Pipeline::start(cache_dir.path().to_path_buf(), 1, tx, wake.clone());
        pipe.submit(
            Tier::Rest,
            vec![job(drive.path(), "rest.jpg", FileKind::Photo)],
        );
        let msgs = collect(&rx, 1);
        assert_eq!(msgs.len(), 1);
        assert!(matches!(msgs[0].result, Ok(None)), "Rest stays tileless");
        assert_eq!(msgs[0].colors, Some(first_rest));
        assert_eq!(pipe.shared.color_decodes.load(Ordering::SeqCst), 0);
        pipe.shutdown();

        // Third run, a cache hit with the thumb file replaced by junk: a Rest hit with cached
        // colors never reads (or decodes) the thumb.
        std::fs::write(cache.thumb_path(0xF00D_CAFE, rest_rel), b"junk").unwrap();
        let (tx, rx) = mpsc::channel();
        let pipe = Pipeline::start(cache_dir.path().to_path_buf(), 1, tx, wake);
        pipe.submit(
            Tier::Rest,
            vec![job(drive.path(), "rest.jpg", FileKind::Photo)],
        );
        let msgs = collect(&rx, 1);
        assert!(matches!(msgs[0].result, Ok(None)));
        assert_eq!(msgs[0].colors, Some(first_rest));
        assert_eq!(pipe.shared.color_decodes.load(Ordering::SeqCst), 0);
        pipe.shutdown();
    }

    #[test]
    fn picks_are_processed_before_rest() {
        let drive = tempfile::tempdir().unwrap();
        let cache_dir = tempfile::tempdir().unwrap();
        for i in 0..6 {
            std::fs::write(drive.path().join(format!("r{i}.jpg")), jpg_bytes(400, 300)).unwrap();
        }
        std::fs::write(drive.path().join("pick.jpg"), jpg_bytes(400, 300)).unwrap();
        let (tx, rx) = mpsc::channel();
        let wake: Wake = Arc::new(|| {});
        let pipe = Pipeline::start(cache_dir.path().to_path_buf(), 1, tx, wake);
        pipe.pause_for_test();
        pipe.submit(
            Tier::Rest,
            (0..6)
                .map(|i| job(drive.path(), &format!("r{i}.jpg"), FileKind::Photo))
                .collect(),
        );
        pipe.submit(
            Tier::Picks,
            vec![job(drive.path(), "pick.jpg", FileKind::Photo)],
        );
        assert_eq!(pipe.pending(), (0, 1, 6));
        pipe.resume_for_test();
        let msgs = collect(&rx, 7);
        assert_eq!(
            msgs[0].rel_path,
            PathBuf::from("pick.jpg"),
            "the pick came out first"
        );
        assert!(matches!(msgs[0].result, Ok(Some(_))));
        assert_eq!(msgs.len(), 7);
        for m in &msgs[1..] {
            assert_eq!(m.tier, Tier::Rest);
            assert!(
                matches!(m.result, Ok(None)),
                "rest-tier results carry no tile"
            );
        }
        pipe.shutdown();
        let cache = Cache::open(cache_dir.path()).unwrap();
        assert_eq!(cache.count(0xF00D_CAFE).unwrap(), (7, 0));
    }

    #[test]
    fn a_bad_file_reports_an_error_and_is_remembered_as_failed() {
        let drive = tempfile::tempdir().unwrap();
        let cache_dir = tempfile::tempdir().unwrap();
        std::fs::write(drive.path().join("junk.arw"), b"this is not a tiff").unwrap();
        let (tx, rx) = mpsc::channel();
        let wake: Wake = Arc::new(|| {});
        let pipe = Pipeline::start(cache_dir.path().to_path_buf(), 1, tx, wake);
        pipe.submit(
            Tier::Picks,
            vec![job(drive.path(), "junk.arw", FileKind::Raw)],
        );
        let msgs = collect(&rx, 1);
        assert!(msgs[0].result.as_ref().unwrap_err().contains("TIFF"));
        pipe.shutdown();
        let cache = Cache::open(cache_dir.path()).unwrap();
        assert_eq!(cache.count(0xF00D_CAFE).unwrap(), (0, 1));
    }

    #[test]
    fn other_kinds_are_reported_unsupported_without_touching_the_cache() {
        let drive = tempfile::tempdir().unwrap();
        let cache_dir = tempfile::tempdir().unwrap();
        std::fs::write(drive.path().join("c.xml"), b"<xml/>").unwrap();
        let (tx, rx) = mpsc::channel();
        let wake: Wake = Arc::new(|| {});
        let pipe = Pipeline::start(cache_dir.path().to_path_buf(), 1, tx, wake);
        pipe.submit(
            Tier::Rest,
            vec![job(drive.path(), "c.xml", FileKind::Other)],
        );
        let msgs = collect(&rx, 1);
        assert!(msgs[0].result.as_ref().unwrap_err().contains("unsupported"));
        pipe.shutdown();
        let cache = Cache::open(cache_dir.path()).unwrap();
        assert_eq!(cache.count(0xF00D_CAFE).unwrap(), (0, 0));
    }

    #[test]
    fn a_missing_source_file_is_an_error_but_is_not_remembered() {
        let drive = tempfile::tempdir().unwrap();
        let cache_dir = tempfile::tempdir().unwrap();
        std::fs::write(drive.path().join("gone.arw"), b"soon deleted").unwrap();
        let gone = job(drive.path(), "gone.arw", FileKind::Raw);
        std::fs::remove_file(drive.path().join("gone.arw")).unwrap();
        let (tx, rx) = mpsc::channel();
        let wake: Wake = Arc::new(|| {});
        let pipe = Pipeline::start(cache_dir.path().to_path_buf(), 1, tx, wake);
        pipe.submit(Tier::Picks, vec![gone]);
        let msgs = collect(&rx, 1);
        assert_eq!(msgs.len(), 1);
        assert!(msgs[0].result.is_err(), "{:?}", msgs[0].result);
        pipe.shutdown();
        let cache = Cache::open(cache_dir.path()).unwrap();
        assert_eq!(
            cache.count(0xF00D_CAFE).unwrap(),
            (0, 0),
            "an IO error must not poison the cache"
        );
    }

    #[test]
    fn only_verdicts_on_the_file_are_about_the_file() {
        use std::io::{Error, ErrorKind};
        assert!(is_about_the_file(&PreviewError::NotTiff));
        assert!(is_about_the_file(&PreviewError::NoEmbeddedJpeg));
        assert!(is_about_the_file(&PreviewError::BadJpeg("x".into())));
        assert!(is_about_the_file(&PreviewError::Unsupported("x")));
        assert!(is_about_the_file(&PreviewError::Decode("x".into())));
        assert!(!is_about_the_file(&PreviewError::NoDecoder("video")));
        assert!(!is_about_the_file(&PreviewError::Io(Error::new(
            ErrorKind::TimedOut,
            "ffmpeg timed out"
        ))));
    }

    /// A job for a video that does not exist: it fails fast on the metadata check.
    fn fake_video(root: &std::path::Path, rel: &str) -> PreviewJob {
        PreviewJob {
            serial: 0xF00D_CAFE,
            scan_gen: 0,
            root: root.to_path_buf(),
            entry: FileEntry {
                rel_path: PathBuf::from(rel),
                size: 1,
                modified: std::time::SystemTime::UNIX_EPOCH,
                kind: FileKind::Video,
            },
        }
    }

    #[test]
    fn workers_beyond_the_video_threshold_never_take_video_jobs() {
        let drive = tempfile::tempdir().unwrap();
        let cache_dir = tempfile::tempdir().unwrap();
        std::fs::write(drive.path().join("p.jpg"), jpg_bytes(400, 300)).unwrap();
        std::fs::write(drive.path().join("q.jpg"), jpg_bytes(400, 300)).unwrap();
        let (tx, rx) = mpsc::channel();
        let wake: Wake = Arc::new(|| {});
        // Two workers; only worker 0 may run ffmpeg.
        let pipe =
            Pipeline::start_with_video_workers(cache_dir.path().to_path_buf(), 2, 1, tx, wake);
        pipe.pause_for_test();
        pipe.submit(
            Tier::Picks,
            vec![
                fake_video(drive.path(), "v0.mp4"),
                job(drive.path(), "p.jpg", FileKind::Photo),
                fake_video(drive.path(), "v1.mp4"),
            ],
        );
        pipe.submit(
            Tier::Rest,
            vec![
                fake_video(drive.path(), "v2.mp4"),
                job(drive.path(), "q.jpg", FileKind::Photo),
            ],
        );
        pipe.resume_for_test();
        let msgs = collect(&rx, 5);
        assert_eq!(msgs.len(), 5, "every job finished, videos included");
        let taken = pipe.taken_for_test();
        pipe.shutdown();
        assert_eq!(taken.len(), 5);
        assert!(
            taken
                .iter()
                .all(|&(w, kind)| w == 0 || kind != FileKind::Video),
            "worker 1 took a video job: {taken:?}"
        );
        let videos = taken.iter().filter(|(_, k)| *k == FileKind::Video).count();
        assert_eq!(videos, 3);
    }

    #[test]
    fn a_non_video_worker_skips_a_queued_video_for_the_photo_behind_it() {
        let mut q = Queues {
            demand: VecDeque::new(),
            picks: VecDeque::new(),
            rest: VecDeque::new(),
            queued: HashMap::new(),
            picks_submitted: 0,
            picks_done: 0,
            picks_started: None,
            picks_open: HashMap::new(),
            rest_open: HashMap::new(),
            rest_done: 0,
            rest_started: None,
            paused: false,
            stop: false,
        };
        let drive = tempfile::tempdir().unwrap();
        std::fs::write(drive.path().join("p.jpg"), b"x").unwrap();
        q.picks.push_back(fake_video(drive.path(), "v.mp4"));
        q.picks
            .push_back(job(drive.path(), "p.jpg", FileKind::Photo));
        let (tier, j) = take_job(&mut q, false).unwrap();
        assert_eq!((tier, j.entry.kind), (Tier::Picks, FileKind::Photo));
        assert!(take_job(&mut q, false).is_none(), "only a video is left");
        let (_, j) = take_job(&mut q, true).unwrap();
        assert_eq!(j.entry.kind, FileKind::Video);
    }

    #[test]
    fn demand_jobs_run_before_picks_and_are_deduplicated() {
        let drive = tempfile::tempdir().unwrap();
        let cache_dir = tempfile::tempdir().unwrap();
        std::fs::write(drive.path().join("a.jpg"), jpg_bytes(400, 300)).unwrap();
        std::fs::write(drive.path().join("b.jpg"), jpg_bytes(400, 300)).unwrap();
        let (tx, rx) = mpsc::channel();
        let wake: Wake = Arc::new(|| {});
        let pipe = Pipeline::start(cache_dir.path().to_path_buf(), 1, tx, wake);
        pipe.pause_for_test();
        pipe.submit(
            Tier::Picks,
            vec![job(drive.path(), "a.jpg", FileKind::Photo)],
        );
        pipe.submit(
            Tier::Demand,
            vec![job(drive.path(), "b.jpg", FileKind::Photo)],
        );
        pipe.submit(
            Tier::Demand,
            vec![job(drive.path(), "b.jpg", FileKind::Photo)],
        );
        assert_eq!(pipe.pending(), (1, 1, 0));
        pipe.resume_for_test();
        let msgs = collect(&rx, 2);
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0].rel_path, PathBuf::from("b.jpg"));
        assert_eq!(msgs[0].tier, Tier::Demand);
        assert!(
            matches!(msgs[0].result, Ok(Some(_))),
            "demand carries a tile"
        );
        assert_eq!(msgs[1].rel_path, PathBuf::from("a.jpg"));
        assert!(no_more_tiles(&rx), "the duplicate demand job never ran");
        // Once taken, the key may be queued again.
        pipe.pause_for_test();
        pipe.submit(
            Tier::Demand,
            vec![job(drive.path(), "b.jpg", FileKind::Photo)],
        );
        assert_eq!(pipe.pending(), (1, 0, 0));
        pipe.cancel(0xF00D_CAFE);
        assert_eq!(pipe.pending(), (0, 0, 0), "cancel clears demand too");
        pipe.resume_for_test();
        pipe.shutdown();
    }

    #[test]
    fn demand_promotes_a_job_queued_in_rest() {
        let drive = tempfile::tempdir().unwrap();
        let cache_dir = tempfile::tempdir().unwrap();
        std::fs::write(drive.path().join("r.jpg"), jpg_bytes(400, 300)).unwrap();
        let (tx, rx) = mpsc::channel();
        let wake: Wake = Arc::new(|| {});
        let pipe = Pipeline::start(cache_dir.path().to_path_buf(), 1, tx, wake);
        pipe.pause_for_test();
        pipe.submit(
            Tier::Rest,
            vec![job(drive.path(), "r.jpg", FileKind::Photo)],
        );
        pipe.submit(
            Tier::Demand,
            vec![job(drive.path(), "r.jpg", FileKind::Photo)],
        );
        assert_eq!(pipe.pending(), (1, 0, 0), "moved from rest to demand");
        pipe.resume_for_test();
        let msgs = collect(&rx, 1);
        assert_eq!(msgs[0].tier, Tier::Demand);
        assert!(matches!(msgs[0].result, Ok(Some(_))));
        pipe.shutdown();
    }

    #[test]
    fn many_demand_promotions_out_of_a_large_rest_queue() {
        let drive = tempfile::tempdir().unwrap();
        let cache_dir = tempfile::tempdir().unwrap();
        let (tx, _rx) = mpsc::channel();
        let wake: Wake = Arc::new(|| {});
        let pipe = Pipeline::start(cache_dir.path().to_path_buf(), 1, tx, wake);
        pipe.pause_for_test();
        let jobs: Vec<PreviewJob> = (0..5000)
            .map(|i| {
                let mut j = fake_video(drive.path(), &format!("r{i:05}.jpg"));
                j.entry.kind = FileKind::Photo;
                j
            })
            .collect();
        pipe.submit(Tier::Rest, jobs.clone());
        assert_eq!(pipe.pending(), (0, 0, 5000));
        pipe.submit(Tier::Demand, jobs[1000..1200].to_vec());
        assert_eq!(pipe.pending(), (200, 0, 4800));
        pipe.cancel(0xF00D_CAFE);
        pipe.resume_for_test();
        pipe.shutdown();
    }

    #[test]
    fn a_newer_demand_batch_runs_first_in_its_own_order() {
        let drive = tempfile::tempdir().unwrap();
        let cache_dir = tempfile::tempdir().unwrap();
        let (tx, _rx) = mpsc::channel();
        let wake: Wake = Arc::new(|| {});
        let pipe = Pipeline::start(cache_dir.path().to_path_buf(), 1, tx, wake);
        pipe.pause_for_test();
        let j = |n: &str| {
            let mut j = fake_video(drive.path(), n);
            j.entry.kind = FileKind::Photo;
            j
        };
        pipe.submit(Tier::Demand, vec![j("a.jpg"), j("b.jpg")]);
        pipe.submit(Tier::Demand, vec![j("c.jpg"), j("d.jpg")]);
        let order: Vec<PathBuf> = {
            let q = pipe.shared.queues.lock().unwrap();
            q.demand.iter().map(|j| j.entry.rel_path.clone()).collect()
        };
        assert_eq!(
            order,
            ["c.jpg", "d.jpg", "a.jpg", "b.jpg"].map(PathBuf::from)
        );
        pipe.cancel(0xF00D_CAFE);
        pipe.resume_for_test();
        pipe.shutdown();
    }

    #[test]
    fn picks_promote_a_job_queued_in_rest() {
        let drive = tempfile::tempdir().unwrap();
        let cache_dir = tempfile::tempdir().unwrap();
        std::fs::write(drive.path().join("r.jpg"), jpg_bytes(400, 300)).unwrap();
        let (tx, rx) = mpsc::channel();
        let wake: Wake = Arc::new(|| {});
        let pipe = Pipeline::start(cache_dir.path().to_path_buf(), 1, tx, wake);
        pipe.pause_for_test();
        pipe.submit(
            Tier::Rest,
            vec![job(drive.path(), "r.jpg", FileKind::Photo)],
        );
        let serial = job(drive.path(), "r.jpg", FileKind::Photo).serial;
        assert_eq!(pipe.rest_pending_for(serial), 1);
        pipe.submit(
            Tier::Picks,
            vec![job(drive.path(), "r.jpg", FileKind::Photo)],
        );
        assert_eq!(pipe.pending(), (0, 1, 0), "moved from rest to picks");
        assert_eq!(pipe.rest_pending_for(serial), 0, "promoted out of rest");
        // A second Picks or a Rest submit of the same file is skipped.
        pipe.submit(
            Tier::Picks,
            vec![job(drive.path(), "r.jpg", FileKind::Photo)],
        );
        pipe.submit(
            Tier::Rest,
            vec![job(drive.path(), "r.jpg", FileKind::Photo)],
        );
        assert_eq!(pipe.pending(), (0, 1, 0));
        pipe.resume_for_test();
        let msgs = collect(&rx, 1);
        assert_eq!(msgs[0].tier, Tier::Picks);
        assert!(matches!(msgs[0].result, Ok(Some(_))));
        assert!(no_more_tiles(&rx), "the file ran once");
        pipe.shutdown();
    }

    #[test]
    fn cancel_removes_queued_jobs_for_one_serial_only() {
        let drive = tempfile::tempdir().unwrap();
        let cache_dir = tempfile::tempdir().unwrap();
        for i in 0..4 {
            std::fs::write(drive.path().join(format!("f{i}.jpg")), jpg_bytes(200, 100)).unwrap();
        }
        let (tx, _rx) = mpsc::channel();
        let wake: Wake = Arc::new(|| {});
        let pipe = Pipeline::start(cache_dir.path().to_path_buf(), 1, tx, wake);
        pipe.pause_for_test();
        let mut a = job(drive.path(), "f0.jpg", FileKind::Photo);
        a.serial = 1;
        let mut b = job(drive.path(), "f1.jpg", FileKind::Photo);
        b.serial = 2;
        let mut c = job(drive.path(), "f2.jpg", FileKind::Photo);
        c.serial = 1;
        pipe.submit(Tier::Picks, vec![a, b]);
        pipe.submit(Tier::Rest, vec![c]);
        assert_eq!(pipe.pending(), (0, 2, 1));
        pipe.cancel(1);
        assert_eq!(pipe.pending(), (0, 1, 0));
        pipe.resume_for_test();
        pipe.shutdown();
    }

    #[test]
    fn pending_for_counts_one_drives_picks_until_they_finish() {
        let drive = tempfile::tempdir().unwrap();
        let cache_dir = tempfile::tempdir().unwrap();
        for i in 0..3 {
            std::fs::write(drive.path().join(format!("f{i}.jpg")), jpg_bytes(200, 100)).unwrap();
        }
        let (tx, rx) = mpsc::channel();
        let wake: Wake = Arc::new(|| {});
        let pipe = Pipeline::start(cache_dir.path().to_path_buf(), 1, tx, wake);
        pipe.pause_for_test();
        let mut a = job(drive.path(), "f0.jpg", FileKind::Photo);
        a.serial = 1;
        let mut b = job(drive.path(), "f1.jpg", FileKind::Photo);
        b.serial = 2;
        let mut c = job(drive.path(), "f2.jpg", FileKind::Photo);
        c.serial = 1;
        pipe.submit(Tier::Picks, vec![a, b]);
        pipe.submit(Tier::Demand, vec![c]);
        assert_eq!(pipe.pending_for(1), (1, 1));
        assert_eq!(pipe.pending_for(2), (0, 1));
        assert_eq!(pipe.pending_for(3), (0, 0));
        pipe.resume_for_test();
        let msgs = collect(&rx, 3);
        assert_eq!(msgs.len(), 3);
        assert_eq!(
            pipe.pending_for(1),
            (0, 0),
            "finished picks are no longer open"
        );
        assert_eq!(pipe.pending_for(2), (0, 0));
        pipe.shutdown();
    }
}
