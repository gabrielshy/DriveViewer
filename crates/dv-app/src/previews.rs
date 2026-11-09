//! The preview pipeline: a small pool of worker threads that turns files into tiles, picks
//! first, everything else after. Plain Rust, no Rune: the UI only sees `PreviewMsg`.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::Instant;

use dv_cache::{Cache, FileKey, Lookup};
use dv_preview::thumb::tile_rgba;
use dv_preview::{Kind, TILE_LONG_EDGE, for_file};
use dv_scan::{FileEntry, FileKind, Wake};

#[derive(Clone, Debug)]
pub struct PreviewJob {
    pub serial: u32,
    pub root: PathBuf,
    pub entry: FileEntry,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tier {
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
    pub rel_path: PathBuf,
    pub result: Result<Tile, String>,
}

struct Queues {
    picks: VecDeque<PreviewJob>,
    rest: VecDeque<PreviewJob>,
    picks_submitted: usize,
    picks_done: usize,
    picks_started: Option<Instant>,
    paused: bool,
    stop: bool,
}

struct Shared {
    queues: Mutex<Queues>,
    ready: Condvar,
}

pub struct Pipeline {
    shared: Arc<Shared>,
    workers: Vec<JoinHandle<()>>,
    stopped: Arc<AtomicBool>,
}

impl Pipeline {
    /// Starts `workers` threads, each with its own cache connection to `cache_dir`.
    pub fn start(
        cache_dir: PathBuf,
        workers: usize,
        tx: Sender<PreviewMsg>,
        wake: Wake,
    ) -> Pipeline {
        let shared = Arc::new(Shared {
            queues: Mutex::new(Queues {
                picks: VecDeque::new(),
                rest: VecDeque::new(),
                picks_submitted: 0,
                picks_done: 0,
                picks_started: None,
                paused: false,
                stop: false,
            }),
            ready: Condvar::new(),
        });
        // Create the schema and switch the database to WAL once, before the workers race to do
        // it on their own connections (switching journal mode can fail with "database is locked").
        drop(Cache::open(&cache_dir));
        let stopped = Arc::new(AtomicBool::new(false));
        let handles = (0..workers.max(1))
            .map(|i| {
                let shared = shared.clone();
                let tx = tx.clone();
                let wake = wake.clone();
                let cache_dir = cache_dir.clone();
                std::thread::Builder::new()
                    .name(format!("dv-preview-{i}"))
                    .spawn(move || worker(shared, cache_dir, tx, wake))
                    .expect("spawn preview worker")
            })
            .collect();
        Pipeline {
            shared,
            workers: handles,
            stopped,
        }
    }

    pub fn submit(&self, tier: Tier, jobs: Vec<PreviewJob>) {
        let mut q = self.shared.queues.lock().unwrap();
        match tier {
            Tier::Picks => {
                q.picks_submitted += jobs.len();
                if q.picks_started.is_none() && !jobs.is_empty() {
                    q.picks_started = Some(Instant::now());
                }
                q.picks.extend(jobs);
            }
            Tier::Rest => q.rest.extend(jobs),
        }
        drop(q);
        self.shared.ready.notify_all();
    }

    /// `(picks, rest)` jobs not yet taken by a worker.
    pub fn pending(&self) -> (usize, usize) {
        let q = self.shared.queues.lock().unwrap();
        (q.picks.len(), q.rest.len())
    }

    /// Stops the workers after their current job. Queued jobs are dropped.
    pub fn shutdown(mut self) {
        self.shared.queues.lock().unwrap().stop = true;
        self.shared.ready.notify_all();
        self.stopped.store(true, Ordering::SeqCst);
        for h in self.workers.drain(..) {
            let _ = h.join();
        }
    }

    #[cfg(test)]
    fn pause_for_test(&self) {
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

fn next_job(shared: &Shared) -> Option<(Tier, PreviewJob)> {
    let mut q = shared.queues.lock().unwrap();
    loop {
        if q.stop {
            return None;
        }
        if !q.paused {
            if let Some(j) = q.picks.pop_front() {
                return Some((Tier::Picks, j));
            }
            if let Some(j) = q.rest.pop_front() {
                return Some((Tier::Rest, j));
            }
        }
        q = shared.ready.wait(q).unwrap();
    }
}

fn finish_pick(shared: &Shared) {
    let mut q = shared.queues.lock().unwrap();
    q.picks_done += 1;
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

fn worker(shared: Arc<Shared>, cache_dir: PathBuf, tx: Sender<PreviewMsg>, wake: Wake) {
    let mut cache = match Cache::open(&cache_dir) {
        Ok(c) => Some(c),
        Err(e) => {
            eprintln!("dv: preview cache unavailable ({e}); previews will be made but not cached");
            None
        }
    };
    while let Some((tier, job)) = next_job(&shared) {
        // AssertUnwindSafe is acceptable: the only panic sources are the file read and the
        // image decoder, which run outside any SQLite transaction, and rusqlite rolls back an
        // open transaction on drop. Even so, the connection is reopened after a panic below.
        let result = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            make_tile(cache.as_mut(), &job)
        })) {
            Ok(r) => r,
            Err(_) => {
                cache = Cache::open(&cache_dir).ok();
                Err("preview worker panicked".to_string())
            }
        };
        if tier == Tier::Picks {
            finish_pick(&shared);
        }
        if tx
            .send(PreviewMsg {
                serial: job.serial,
                rel_path: job.entry.rel_path.clone(),
                result,
            })
            .is_err()
        {
            return;
        }
        (*wake)();
    }
}

fn make_tile(cache: Option<&mut Cache>, job: &PreviewJob) -> Result<Tile, String> {
    let kind = match job.entry.kind {
        FileKind::Raw => Kind::Raw,
        FileKind::Photo => Kind::Photo,
        FileKind::Video => return Err("unsupported: video".into()),
        FileKind::Other => return Err("unsupported: not an image".into()),
    };
    let key = FileKey {
        serial: job.serial,
        rel_path: &job.entry.rel_path,
        size: job.entry.size,
        modified: job.entry.modified,
    };

    if let Some(c) = cache.as_deref() {
        match c.lookup(&key).map_err(|e| e.to_string())? {
            Lookup::Hit(path) => {
                let jpeg = std::fs::read(&path).map_err(|e| e.to_string())?;
                return tile_from_jpeg(&jpeg);
            }
            Lookup::Failed => return Err("previously failed".into()),
            Lookup::Miss => {}
        }
    }

    let full = job.root.join(&job.entry.rel_path);
    match for_file(&full, kind) {
        Ok(thumb) => {
            if let Some(c) = cache
                && let Err(e) = c.store(&key, &thumb)
            {
                eprintln!("dv: could not cache {}: {e}", job.entry.rel_path.display());
            }
            tile_from_jpeg(&thumb.jpeg)
        }
        Err(e) => {
            let msg = e.to_string();
            if let Some(c) = cache {
                let _ = c.record_failed(&key, &msg);
            }
            Err(msg)
        }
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
    use std::time::{Duration, SystemTime};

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
            root: root.to_path_buf(),
            entry: FileEntry {
                rel_path: PathBuf::from(rel),
                size: meta.len(),
                modified: meta.modified().unwrap(),
                kind,
            },
        }
    }

    fn collect(rx: &mpsc::Receiver<PreviewMsg>, n: usize) -> Vec<PreviewMsg> {
        let mut out = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(20);
        while out.len() < n && Instant::now() < deadline {
            if let Ok(m) = rx.recv_timeout(Duration::from_millis(200)) {
                out.push(m);
            }
        }
        out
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
            let tile = m.result.as_ref().unwrap();
            assert_eq!(tile.width.max(tile.height), TILE_LONG_EDGE);
            assert_eq!(tile.rgba.len(), (tile.width * tile.height * 4) as usize);
        }
        assert_eq!(wakes.load(Ordering::SeqCst), 2);
        pipe.shutdown();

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
        let tile = msgs[0].result.as_ref().unwrap();
        assert_eq!(tile.width.max(tile.height), TILE_LONG_EDGE);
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
        assert_eq!(pipe.pending(), (1, 6));
        pipe.resume_for_test();
        let msgs = collect(&rx, 7);
        assert_eq!(
            msgs[0].rel_path,
            PathBuf::from("pick.jpg"),
            "the pick came out first"
        );
        pipe.shutdown();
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
    fn videos_and_other_kinds_are_reported_unsupported_without_touching_the_cache() {
        let drive = tempfile::tempdir().unwrap();
        let cache_dir = tempfile::tempdir().unwrap();
        std::fs::write(drive.path().join("c.mp4"), b"mp4").unwrap();
        let (tx, rx) = mpsc::channel();
        let wake: Wake = Arc::new(|| {});
        let pipe = Pipeline::start(cache_dir.path().to_path_buf(), 1, tx, wake);
        pipe.submit(
            Tier::Rest,
            vec![job(drive.path(), "c.mp4", FileKind::Video)],
        );
        let msgs = collect(&rx, 1);
        assert!(msgs[0].result.as_ref().unwrap_err().contains("unsupported"));
        pipe.shutdown();
        let cache = Cache::open(cache_dir.path()).unwrap();
        assert_eq!(cache.count(0xF00D_CAFE).unwrap(), (0, 0));
        let _ = SystemTime::now();
    }
}
