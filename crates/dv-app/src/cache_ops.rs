//! The cache writer: one thread that owns one cache connection and does every star read and
//! write, so SQLite never runs on the UI thread.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Once};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use dv_cache::{Cache, ColorRow};
use dv_scan::Wake;

use crate::logging;
use crate::settings::Settings;

/// How long the cache thread keeps retrying a locked database before giving up on stars.
const OPEN_RETRY: Duration = Duration::from_secs(5);
/// Quiet time after the last `SetStar` before `stars.json` is written.
const EXPORT_DEBOUNCE: Duration = Duration::from_secs(1);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CacheCmd {
    /// Reads the stored settings; the reply is a `SettingsMsg::Loaded`.
    LoadSettings,
    SaveSettings(Settings),
    /// Writes `stars.json` now (a `SetStar` schedules the same write 1 s after the last one).
    ExportStars,
    SetStar {
        serial: u32,
        rel_path: PathBuf,
        on: bool,
    },
    /// `seq` comes back in the reply, so the state can drop a reply a newer load supersedes.
    LoadStars {
        serial: u32,
        seq: u64,
    },
    /// Every cached color row of one drive; the reply is a `ColorsMsg::Loaded`.
    LoadColors {
        serial: u32,
    },
    /// The thumbnails' size on disk; the reply is a `CacheMsg::Usage`.
    Usage,
    /// When the thumbnails take more than `cap_bytes`, evicts thumbnails of drives not in
    /// `connected` (serials), least recently used and starred last, down to 90 percent of the
    /// cap or until none are left (`Cache::evict_to` on the cache's own thumbs folder); a
    /// connected drive's thumbnails are never evicted. Replies with a `CacheMsg::Usage`.
    Evict {
        cap_bytes: u64,
        connected: Vec<u32>,
    },
    /// Deletes every thumbnail and the `files` and `colors` rows (stars, settings and hashes
    /// stay); replies with a `CacheMsg::Usage`.
    Clear,
    /// Marks these thumbnails as just used, for the eviction order. Sent in batches.
    Touch(Vec<(u32, PathBuf)>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CacheMsg {
    /// Bytes of thumbnail files in the cache, in all and per drive serial.
    Usage {
        bytes: u64,
        by_drive: Vec<(u32, u64)>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StarsMsg {
    /// Every star on one drive, original case, newest first, for the `LoadStars` with `seq`.
    Loaded {
        serial: u32,
        seq: u64,
        stars: Vec<PathBuf>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum ColorsMsg {
    /// Every cached color row of one drive, keyed by `dv_cache::path_key` (lowercase), with
    /// the size and modified time each was made for; the state keeps the rows whose key, size
    /// and modified time match a file in its current tree.
    Loaded { serial: u32, rows: Vec<ColorRow> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SettingsMsg {
    Loaded(Settings),
}

/// Where the cache thread sends its replies.
pub struct Replies {
    pub stars: Sender<StarsMsg>,
    pub colors: Sender<ColorsMsg>,
    pub settings: Sender<SettingsMsg>,
    pub cache: Sender<CacheMsg>,
}

/// What the cache thread's channel carries.
enum Msg {
    Cmd(CacheCmd),
    /// Write what is pending now (the debounced `stars.json`), then answer.
    Flush(Sender<()>),
}

pub struct CacheOps {
    /// `None` only during `shutdown`/`drop`: dropping the sender ends the thread's loop.
    tx: Option<Sender<Msg>>,
    thread: Option<JoinHandle<()>>,
    /// Set by `flush`: a running or queued `Evict` or `Clear` stops between files, and no
    /// usage walk runs, so the star writes queued behind them go through at once.
    stopping: Arc<AtomicBool>,
}

impl CacheOps {
    /// Starts the `dv-cache-ops` thread. Returns at once: the thread opens the cache itself.
    pub fn start(cache_dir: PathBuf, tx: Replies, wake: Wake) -> CacheOps {
        Self::start_with(cache_dir, tx, wake, Duration::ZERO)
    }

    /// `start` with every evicted or cleared file taking at least `per_file` (tests stand in
    /// for a slow disk with it).
    fn start_with(cache_dir: PathBuf, tx: Replies, wake: Wake, per_file: Duration) -> CacheOps {
        let (ctx, crx) = mpsc::channel::<Msg>();
        let stopping = Arc::new(AtomicBool::new(false));
        let flag = stopping.clone();
        let thread = std::thread::Builder::new()
            .name("dv-cache-ops".into())
            .spawn(move || run(cache_dir, crx, tx, wake, flag, per_file))
            .expect("spawn cache ops thread");
        CacheOps {
            tx: Some(ctx),
            thread: Some(thread),
            stopping,
        }
    }

    /// Test-only: `start` with a slow eviction and clear.
    #[cfg(test)]
    pub(crate) fn start_slow(
        cache_dir: PathBuf,
        tx: Replies,
        wake: Wake,
        per_file: Duration,
    ) -> CacheOps {
        Self::start_with(cache_dir, tx, wake, per_file)
    }

    /// Queues `cmd`. Never blocks; a command sent after the thread died is dropped.
    pub fn send(&self, cmd: CacheCmd) {
        if let Some(tx) = self.tx.as_ref() {
            let _ = tx.send(Msg::Cmd(cmd));
        }
    }

    /// For shutdown: interrupts a running `Evict` or `Clear`, lets the commands queued so far
    /// (star writes, settings saves) run, writes a pending `stars.json` at once, and waits up
    /// to `within` for that. True when the thread confirmed it in time.
    pub fn flush(&self, within: Duration) -> bool {
        self.stopping.store(true, Ordering::SeqCst);
        let Some(tx) = self.tx.as_ref() else {
            return false;
        };
        let (ack_tx, ack_rx) = mpsc::channel();
        if tx.send(Msg::Flush(ack_tx)).is_err() {
            return false;
        }
        ack_rx.recv_timeout(within).is_ok()
    }

    /// Lets the thread finish queued commands, then joins it.
    pub fn shutdown(mut self) {
        self.tx = None;
        if let Some(h) = self.thread.take() {
            let _ = h.join();
        }
    }
}

impl Drop for CacheOps {
    fn drop(&mut self) {
        // Closing the channel ends the thread after its queued commands; it is not joined here
        // so dropping the state never waits on the disk.
        self.tx = None;
    }
}

static OPEN_FAILED: Once = Once::new();
static WRITE_FAILED: Once = Once::new();
static READ_FAILED: Once = Once::new();
static COLORS_FAILED: Once = Once::new();

fn run(
    cache_dir: PathBuf,
    rx: Receiver<Msg>,
    tx: Replies,
    wake: Wake,
    stopping: Arc<AtomicBool>,
    per_file: Duration,
) {
    // Asked before each evicted or cleared file.
    let mut stop = || {
        if !per_file.is_zero() {
            std::thread::sleep(per_file);
        }
        stopping.load(Ordering::SeqCst)
    };
    let stopped = || stopping.load(Ordering::SeqCst);
    // The preview pipeline's and the hasher's starter threads open the cache at the same moment
    // (first open creates the schema, switches to WAL and migrates), and a concurrent open can
    // fail with "database is locked" even with the busy timeout. Retry rather than lose stars
    // for the whole session.
    let mut cache = match Cache::open_retrying(&cache_dir, OPEN_RETRY) {
        Ok(c) => Some(c),
        Err(e) => {
            OPEN_FAILED.call_once(|| {
                logging::log(format!(
                    "dv: star cache unavailable ({e}); stars will not be saved"
                ));
            });
            None
        }
    };
    let mut export_due: Option<Instant> = None;
    loop {
        let cmd = match export_due {
            Some(due) => match rx.recv_timeout(due.saturating_duration_since(Instant::now())) {
                Ok(cmd) => Some(cmd),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => {
                    // Shutting down: write the star file the last star change is waiting on.
                    export_stars(cache.as_ref(), &cache_dir);
                    return;
                }
            },
            None => match rx.recv() {
                Ok(cmd) => Some(cmd),
                Err(_) => return,
            },
        };
        if let Some(due) = export_due
            && cmd.is_none()
            && Instant::now() >= due
        {
            export_stars(cache.as_ref(), &cache_dir);
            export_due = None;
        }
        let cmd = match cmd {
            None => continue,
            Some(Msg::Flush(ack)) => {
                if export_due.take().is_some() {
                    export_stars(cache.as_ref(), &cache_dir);
                }
                let _ = ack.send(());
                continue;
            }
            Some(Msg::Cmd(cmd)) => cmd,
        };
        match cmd {
            CacheCmd::LoadSettings => {
                let settings = cache.as_ref().map_or_else(Settings::default, |c| {
                    let pairs: Vec<(&'static str, Option<String>)> = Settings::default()
                        .to_pairs()
                        .into_iter()
                        .map(|(k, _)| (k, c.setting_get(k)))
                        .collect();
                    Settings::from_pairs(
                        pairs
                            .iter()
                            .filter_map(|(k, v)| v.as_deref().map(|v| (*k, v))),
                    )
                });
                if tx.settings.send(SettingsMsg::Loaded(settings)).is_err() {
                    return;
                }
                (*wake)();
            }
            CacheCmd::SaveSettings(settings) => {
                if let Some(c) = cache.as_mut() {
                    for (k, v) in settings.to_pairs() {
                        if let Err(e) = c.setting_set(k, &v) {
                            logging::log(format!("dv: could not save setting {k}: {e}"));
                            break;
                        }
                    }
                }
            }
            CacheCmd::ExportStars => {
                export_stars(cache.as_ref(), &cache_dir);
                export_due = None;
            }
            CacheCmd::SetStar {
                serial,
                rel_path,
                on,
            } => {
                if let Some(c) = cache.as_mut() {
                    match c.set_star(serial, &rel_path, on) {
                        Ok(()) => export_due = Some(Instant::now() + EXPORT_DEBOUNCE),
                        Err(e) => WRITE_FAILED.call_once(|| {
                            logging::log(format!("dv: could not save a star: {e}"));
                        }),
                    }
                }
            }
            CacheCmd::LoadStars { serial, seq } => {
                let stars = match cache.as_ref().map(|c| c.stars_for(serial)) {
                    Some(Ok(stars)) => stars,
                    Some(Err(e)) => {
                        READ_FAILED
                            .call_once(|| logging::log(format!("dv: could not load stars: {e}")));
                        Vec::new()
                    }
                    None => Vec::new(),
                };
                if tx
                    .stars
                    .send(StarsMsg::Loaded { serial, seq, stars })
                    .is_err()
                {
                    return;
                }
                (*wake)();
            }
            CacheCmd::LoadColors { serial } => {
                let rows = match cache.as_ref().map(|c| c.colors_for_drive(serial)) {
                    Some(Ok(rows)) => rows,
                    Some(Err(e)) => {
                        COLORS_FAILED
                            .call_once(|| logging::log(format!("dv: could not load colors: {e}")));
                        Vec::new()
                    }
                    None => Vec::new(),
                };
                if tx.colors.send(ColorsMsg::Loaded { serial, rows }).is_err() {
                    return;
                }
                (*wake)();
            }
            CacheCmd::Usage => {
                if !stopped() && !send_usage(cache.as_ref(), &tx, &wake) {
                    return;
                }
            }
            CacheCmd::Evict {
                cap_bytes,
                connected,
            } => {
                if stopped() {
                    continue;
                }
                if let Some(c) = cache.as_mut() {
                    let connected: HashSet<u32> = connected.into_iter().collect();
                    let thumbs = c.thumbs_dir();
                    match c.evict_to(&thumbs, cap_bytes, &connected, &mut stop) {
                        Ok(r) if r.removed > 0 || r.stopped => logging::log(format!(
                            "dv: cache over its cap: removed {} previews, {} -> {} bytes{}",
                            r.removed,
                            r.before,
                            r.after,
                            if r.stopped { " (stopped for exit)" } else { "" }
                        )),
                        Ok(r) if r.after > cap_bytes => logging::log(format!(
                            "dv: cache over its cap ({} bytes) with nothing evictable: the \
                             rest belongs to connected drives",
                            r.after
                        )),
                        Ok(_) => {}
                        Err(e) => logging::log(format!("dv: cache eviction failed: {e}")),
                    }
                }
                if !stopped() && !send_usage(cache.as_ref(), &tx, &wake) {
                    return;
                }
            }
            CacheCmd::Clear => {
                if stopped() {
                    continue;
                }
                if let Some(c) = cache.as_mut() {
                    let thumbs = c.thumbs_dir();
                    match c.clear_thumbs(&thumbs, &mut stop) {
                        Ok(r) => logging::log(format!(
                            "dv: preview cache cleared: {} files, {} bytes{}",
                            r.removed,
                            r.before,
                            if r.stopped { " (stopped for exit)" } else { "" }
                        )),
                        Err(e) => logging::log(format!("dv: could not clear the cache: {e}")),
                    }
                }
                if !stopped() && !send_usage(cache.as_ref(), &tx, &wake) {
                    return;
                }
            }
            CacheCmd::Touch(keys) => {
                if let Some(c) = cache.as_mut()
                    && let Err(e) = c.touch(&keys)
                {
                    TOUCH_FAILED.call_once(|| {
                        logging::log(format!("dv: could not record preview use: {e}"))
                    });
                }
            }
        }
    }
}

static TOUCH_FAILED: Once = Once::new();

/// Sends the thumbnails' size; false when the state is gone.
fn send_usage(cache: Option<&Cache>, tx: &Replies, wake: &Wake) -> bool {
    let bytes = cache.map_or(0, Cache::thumbs_bytes);
    let by_drive = cache.map_or_else(Vec::new, Cache::thumbs_bytes_by_drive);
    if tx.cache.send(CacheMsg::Usage { bytes, by_drive }).is_err() {
        return false;
    }
    (**wake)();
    true
}

/// `[{ "serial": N, "path": "..." }, ...]`, pretty, with JSON string escaping (paths hold
/// backslashes).
pub fn stars_json(stars: &[(u32, String)]) -> String {
    if stars.is_empty() {
        return "[]\n".to_string();
    }
    let mut out = String::from("[\n");
    for (i, (serial, path)) in stars.iter().enumerate() {
        out.push_str("  {\n");
        out.push_str(&format!("    \"serial\": {serial},\n"));
        out.push_str("    \"path\": \"");
        for c in path.chars() {
            match c {
                '"' => out.push_str("\\\""),
                '\\' => out.push_str("\\\\"),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
                c => out.push(c),
            }
        }
        out.push_str("\"\n  }");
        out.push_str(if i + 1 < stars.len() { ",\n" } else { "\n" });
    }
    out.push_str("]\n");
    out
}

/// Writes every star to `dir/stars.json`: a temp file in the same folder, then a rename, so a
/// reader never sees half a file. `dir` is the cache directory, never a viewed drive.
fn export_stars(cache: Option<&Cache>, dir: &Path) {
    let Some(cache) = cache else { return };
    let mut stars = match cache.all_stars() {
        Ok(s) => s
            .into_iter()
            .map(|(serial, p)| (serial, p.to_string_lossy().into_owned()))
            .collect::<Vec<_>>(),
        Err(e) => {
            logging::log(format!("dv: could not read stars for the export: {e}"));
            return;
        }
    };
    // Stable order whatever the stars' times: by drive, then path.
    stars.sort_by_cached_key(|(serial, p)| (*serial, p.to_lowercase()));
    let tmp = dir.join("stars.json.tmp");
    let result = std::fs::write(&tmp, stars_json(&stars))
        .and_then(|()| std::fs::rename(&tmp, dir.join("stars.json")));
    if let Err(e) = result {
        logging::log(format!("dv: could not write stars.json: {e}"));
        let _ = std::fs::remove_file(&tmp);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dv_preview::{ColorSlot, SLOTS};
    use std::sync::Arc;

    fn replies() -> (
        Replies,
        Receiver<StarsMsg>,
        Receiver<ColorsMsg>,
        Receiver<SettingsMsg>,
    ) {
        let (stars, srx) = mpsc::channel();
        let (colors, crx) = mpsc::channel();
        let (settings, trx) = mpsc::channel();
        (
            Replies {
                stars,
                colors,
                settings,
                cache: mpsc::channel().0,
            },
            srx,
            crx,
            trx,
        )
    }

    #[test]
    fn usage_evict_touch_and_clear_run_on_the_cache_thread() {
        let dir = tempfile::tempdir().unwrap();
        let t = std::time::UNIX_EPOCH + Duration::from_secs(5);
        let rels: Vec<PathBuf> = (0..4).map(|i| PathBuf::from(format!("f{i}.jpg"))).collect();
        {
            let mut c = Cache::open(dir.path()).unwrap();
            for rel in &rels {
                let key = dv_cache::FileKey {
                    serial: 7,
                    rel_path: rel,
                    size: 1,
                    modified: t,
                };
                let thumb = dv_preview::Thumb {
                    width: 1,
                    height: 1,
                    jpeg: vec![0u8; 100],
                };
                c.store(&key, &thumb).unwrap();
                // Distinct store times, oldest first.
                std::thread::sleep(Duration::from_millis(5));
            }
            c.set_star(7, &rels[3], true).unwrap();
        }
        let (r, _s, _c, _t) = replies();
        let (cache, urx) = mpsc::channel();
        let ops = CacheOps::start(
            dir.path().to_path_buf(),
            Replies { cache, ..r },
            Arc::new(|| {}),
        );
        let usage = || match urx.recv_timeout(Duration::from_secs(10)).unwrap() {
            CacheMsg::Usage { bytes, by_drive } => (bytes, by_drive),
        };
        ops.send(CacheCmd::Usage);
        assert_eq!(usage(), (400, vec![(7, 400)]));
        // Drive 7 connected: over the cap, but nothing of it goes.
        ops.send(CacheCmd::Evict {
            cap_bytes: 250,
            connected: vec![7],
        });
        assert_eq!(usage().0, 400);
        // Unplugged: f0 is the oldest, but it was just shown; f3 is starred.
        ops.send(CacheCmd::Touch(vec![(7, rels[0].clone())]));
        ops.send(CacheCmd::Evict {
            cap_bytes: 250,
            connected: vec![],
        });
        assert_eq!(usage(), (200, vec![(7, 200)]));
        ops.shutdown();
        let c = Cache::open(dir.path()).unwrap();
        assert!(c.thumb_path(7, &rels[0]).is_file() && c.thumb_path(7, &rels[3]).is_file());
        drop(c);
        let (r, _s, _c, _t) = replies();
        let (cache, urx) = mpsc::channel();
        let ops = CacheOps::start(
            dir.path().to_path_buf(),
            Replies { cache, ..r },
            Arc::new(|| {}),
        );
        ops.send(CacheCmd::Clear);
        let CacheMsg::Usage { bytes, .. } = urx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(bytes, 0);
        ops.shutdown();
        let c = Cache::open(dir.path()).unwrap();
        assert_eq!(c.count(7).unwrap(), (0, 0));
        assert_eq!(c.stars_for(7).unwrap(), vec![rels[3].clone()]);
    }

    /// Thumbs of an unplugged drive (serial 5), 100 bytes each.
    fn seed_thumbs(dir: &Path, n: usize) {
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
    fn flush_interrupts_a_slow_eviction_and_saves_the_star_queued_behind_it() {
        let dir = tempfile::tempdir().unwrap();
        seed_thumbs(dir.path(), 200);
        let (r, _s, _c, _t) = replies();
        // 200 files at 50 ms each: 10 s of eviction unless it is interrupted.
        let ops = CacheOps::start_slow(
            dir.path().to_path_buf(),
            r,
            Arc::new(|| {}),
            Duration::from_millis(50),
        );
        ops.send(CacheCmd::Evict {
            cap_bytes: 0,
            connected: vec![],
        });
        std::thread::sleep(Duration::from_millis(300));
        ops.send(CacheCmd::SetStar {
            serial: 5,
            rel_path: PathBuf::from("g1.jpg"),
            on: true,
        });
        let t = Instant::now();
        assert!(ops.flush(Duration::from_millis(1500)));
        assert!(
            t.elapsed() < Duration::from_millis(1500),
            "{:?}",
            t.elapsed()
        );
        let json = std::fs::read_to_string(dir.path().join("stars.json")).unwrap();
        assert!(json.contains("g1.jpg"), "{json}");
        ops.shutdown();
        let c = Cache::open(dir.path()).unwrap();
        assert_eq!(c.stars_for(5).unwrap(), vec![PathBuf::from("g1.jpg")]);
        assert!(c.thumbs_bytes() > 0, "the eviction stopped early");
    }

    fn wait_for(what: &str, mut ready: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !ready() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn stars_json_escapes_backslashes_and_quotes() {
        assert_eq!(stars_json(&[]), "[]\n");
        let json = stars_json(&[(1, r"A\B".into()), (2, "q\"x".into())]);
        assert_eq!(
            json,
            "[\n  {\n    \"serial\": 1,\n    \"path\": \"A\\\\B\"\n  },\n  {\n    \"serial\": 2,\n    \"path\": \"q\\\"x\"\n  }\n]\n"
        );
    }

    #[test]
    fn settings_save_then_load_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let (r, _s, _c, trx) = replies();
        let ops = CacheOps::start(dir.path().to_path_buf(), r, Arc::new(|| {}));
        ops.send(CacheCmd::LoadSettings);
        assert_eq!(
            trx.recv_timeout(Duration::from_secs(10)).unwrap(),
            SettingsMsg::Loaded(Settings::default())
        );
        let saved = Settings {
            autostart: true,
            keep_in_tray: false,
            cache_cap_gb: 9,
        };
        ops.send(CacheCmd::SaveSettings(saved.clone()));
        ops.send(CacheCmd::LoadSettings);
        assert_eq!(
            trx.recv_timeout(Duration::from_secs(10)).unwrap(),
            SettingsMsg::Loaded(saved)
        );
        ops.shutdown();
    }

    #[test]
    fn set_star_writes_stars_json_after_the_debounce() {
        let dir = tempfile::tempdir().unwrap();
        let (r, _s, _c, _t) = replies();
        let ops = CacheOps::start(dir.path().to_path_buf(), r, Arc::new(|| {}));
        let json = dir.path().join("stars.json");
        ops.send(CacheCmd::SetStar {
            serial: 7,
            rel_path: PathBuf::from(r"Trip\Day\A.JPG"),
            on: true,
        });
        ops.send(CacheCmd::SetStar {
            serial: 3,
            rel_path: PathBuf::from(r"Z\b.jpg"),
            on: true,
        });
        assert!(!json.exists(), "the export waits out the debounce");
        wait_for("stars.json", || json.is_file());
        assert_eq!(
            std::fs::read_to_string(&json).unwrap(),
            stars_json(&[(3, r"Z\b.jpg".into()), (7, r"Trip\Day\A.JPG".into())])
        );
        assert!(!dir.path().join("stars.json.tmp").exists());
        // Unstarring everything rewrites it as an empty list.
        for (serial, p) in [(7, r"Trip\Day\A.JPG"), (3, r"Z\b.jpg")] {
            ops.send(CacheCmd::SetStar {
                serial,
                rel_path: PathBuf::from(p),
                on: false,
            });
        }
        wait_for("empty stars.json", || {
            std::fs::read_to_string(&json).is_ok_and(|t| t == "[]\n")
        });
        ops.shutdown();
    }

    #[test]
    fn shutdown_flushes_a_pending_export_and_export_stars_writes_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let (r, _s, _c, _t) = replies();
        let ops = CacheOps::start(dir.path().to_path_buf(), r, Arc::new(|| {}));
        ops.send(CacheCmd::SetStar {
            serial: 1,
            rel_path: PathBuf::from("a.jpg"),
            on: true,
        });
        ops.send(CacheCmd::ExportStars);
        wait_for("immediate export", || {
            dir.path().join("stars.json").is_file()
        });
        ops.send(CacheCmd::SetStar {
            serial: 1,
            rel_path: PathBuf::from("b.jpg"),
            on: true,
        });
        ops.shutdown();
        let text = std::fs::read_to_string(dir.path().join("stars.json")).unwrap();
        assert!(text.contains("a.jpg") && text.contains("b.jpg"));
    }

    #[test]
    fn stars_still_load_when_other_connections_open_the_cache_at_the_same_time() {
        for round in 0..5 {
            let dir = tempfile::tempdir().unwrap();
            let rel = PathBuf::from(format!(r"Trip\{round}.JPG"));
            // Seed one star so the first open is not the racing one, then drop the database
            // files' WAL state by using a fresh dir per round for the race below.
            let (r, srx, _c, _t) = replies();
            let racers: Vec<_> = (0..4)
                .map(|_| {
                    let d = dir.path().to_path_buf();
                    std::thread::spawn(move || {
                        drop(Cache::open(&d));
                    })
                })
                .collect();
            let ops = CacheOps::start(dir.path().to_path_buf(), r, Arc::new(|| {}));
            ops.send(CacheCmd::SetStar {
                serial: 7,
                rel_path: rel.clone(),
                on: true,
            });
            ops.send(CacheCmd::LoadStars { serial: 7, seq: 1 });
            for h in racers {
                h.join().unwrap();
            }
            assert_eq!(
                recv(&srx),
                StarsMsg::Loaded {
                    serial: 7,
                    seq: 1,
                    stars: vec![rel]
                }
            );
            ops.shutdown();
        }
    }

    fn recv(rx: &Receiver<StarsMsg>) -> StarsMsg {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Ok(m) = rx.recv_timeout(Duration::from_millis(100)) {
                return m;
            }
            assert!(Instant::now() < deadline, "timed out waiting for stars");
        }
    }

    #[test]
    fn set_star_then_load_stars_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, rx) = mpsc::channel();
        let (ctx, _crx) = mpsc::channel();
        let ops = CacheOps::start(
            dir.path().to_path_buf(),
            Replies {
                stars: tx,
                colors: ctx,
                settings: mpsc::channel().0,
                cache: mpsc::channel().0,
            },
            Arc::new(|| {}),
        );
        let a = PathBuf::from(r"Trip\Day\A.JPG");
        let b = PathBuf::from(r"Trip\Day\b.jpg");
        ops.send(CacheCmd::SetStar {
            serial: 7,
            rel_path: a.clone(),
            on: true,
        });
        ops.send(CacheCmd::SetStar {
            serial: 7,
            rel_path: b.clone(),
            on: true,
        });
        ops.send(CacheCmd::SetStar {
            serial: 7,
            rel_path: b,
            on: false,
        });
        ops.send(CacheCmd::LoadStars { serial: 7, seq: 1 });
        assert_eq!(
            recv(&rx),
            StarsMsg::Loaded {
                serial: 7,
                seq: 1,
                stars: vec![a.clone()]
            }
        );
        ops.send(CacheCmd::LoadStars { serial: 8, seq: 2 });
        assert_eq!(
            recv(&rx),
            StarsMsg::Loaded {
                serial: 8,
                seq: 2,
                stars: vec![]
            }
        );
        ops.shutdown();
        // A fresh connection sees the write.
        let cache = Cache::open(dir.path()).unwrap();
        assert_eq!(cache.stars_for(7).unwrap(), vec![a]);
    }

    #[test]
    fn load_colors_returns_the_drives_rows() {
        let dir = tempfile::tempdir().unwrap();
        let slots = [ColorSlot {
            l: 0.5,
            a: 0.1,
            b: -0.1,
            weight: 0.2,
        }; SLOTS];
        let t = std::time::UNIX_EPOCH + Duration::from_secs(5);
        Cache::open(dir.path())
            .unwrap()
            .colors_store(7, std::path::Path::new(r"Trip\A.JPG"), 3, t, &slots)
            .unwrap();
        let (tx, _rx) = mpsc::channel();
        let (ctx, crx) = mpsc::channel();
        let ops = CacheOps::start(
            dir.path().to_path_buf(),
            Replies {
                stars: tx,
                colors: ctx,
                settings: mpsc::channel().0,
                cache: mpsc::channel().0,
            },
            Arc::new(|| {}),
        );
        ops.send(CacheCmd::LoadColors { serial: 7 });
        ops.send(CacheCmd::LoadColors { serial: 8 });
        let got = crx.recv_timeout(Duration::from_secs(10)).unwrap();
        let ColorsMsg::Loaded { serial, rows } = got;
        assert_eq!(serial, 7);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].key, PathBuf::from(r"trip\a.jpg"));
        assert_eq!(rows[0].slots, slots);
        assert!(rows[0].matches(3, t));
        let got = crx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(
            got,
            ColorsMsg::Loaded {
                serial: 8,
                rows: vec![]
            }
        );
        ops.shutdown();
    }
}
