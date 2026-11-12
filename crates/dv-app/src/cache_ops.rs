//! The cache writer: one thread that owns one cache connection and does every star read and
//! write, so SQLite never runs on the UI thread.

use std::path::PathBuf;
use std::sync::Once;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::JoinHandle;

use dv_cache::{Cache, ColorRow};
use dv_scan::Wake;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CacheCmd {
    SetStar {
        serial: u32,
        rel_path: PathBuf,
        on: bool,
    },
    /// `seq` comes back in the reply, so the state can drop a reply a newer load supersedes.
    LoadStars { serial: u32, seq: u64 },
    /// Every cached color row of one drive; the reply is a `ColorsMsg::Loaded`.
    LoadColors { serial: u32 },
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

/// Where the cache thread sends its replies.
pub struct Replies {
    pub stars: Sender<StarsMsg>,
    pub colors: Sender<ColorsMsg>,
}

pub struct CacheOps {
    /// `None` only during `shutdown`/`drop`: dropping the sender ends the thread's loop.
    tx: Option<Sender<CacheCmd>>,
    thread: Option<JoinHandle<()>>,
}

impl CacheOps {
    /// Starts the `dv-cache-ops` thread. Returns at once: the thread opens the cache itself.
    pub fn start(cache_dir: PathBuf, tx: Replies, wake: Wake) -> CacheOps {
        let (ctx, crx) = mpsc::channel::<CacheCmd>();
        let thread = std::thread::Builder::new()
            .name("dv-cache-ops".into())
            .spawn(move || run(cache_dir, crx, tx, wake))
            .expect("spawn cache ops thread");
        CacheOps {
            tx: Some(ctx),
            thread: Some(thread),
        }
    }

    /// Queues `cmd`. Never blocks; a command sent after the thread died is dropped.
    pub fn send(&self, cmd: CacheCmd) {
        if let Some(tx) = self.tx.as_ref() {
            let _ = tx.send(cmd);
        }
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

fn run(cache_dir: PathBuf, rx: Receiver<CacheCmd>, tx: Replies, wake: Wake) {
    let mut cache = match Cache::open(&cache_dir) {
        Ok(c) => Some(c),
        Err(e) => {
            OPEN_FAILED.call_once(|| {
                eprintln!("dv: star cache unavailable ({e}); stars will not be saved");
            });
            None
        }
    };
    for cmd in rx {
        match cmd {
            CacheCmd::SetStar {
                serial,
                rel_path,
                on,
            } => {
                if let Some(c) = cache.as_mut()
                    && let Err(e) = c.set_star(serial, &rel_path, on)
                {
                    WRITE_FAILED.call_once(|| eprintln!("dv: could not save a star: {e}"));
                }
            }
            CacheCmd::LoadStars { serial, seq } => {
                let stars = match cache.as_ref().map(|c| c.stars_for(serial)) {
                    Some(Ok(stars)) => stars,
                    Some(Err(e)) => {
                        READ_FAILED.call_once(|| eprintln!("dv: could not load stars: {e}"));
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
                        COLORS_FAILED.call_once(|| eprintln!("dv: could not load colors: {e}"));
                        Vec::new()
                    }
                    None => Vec::new(),
                };
                if tx.colors.send(ColorsMsg::Loaded { serial, rows }).is_err() {
                    return;
                }
                (*wake)();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dv_preview::{ColorSlot, SLOTS};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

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
