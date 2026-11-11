//! The cache writer: one thread that owns one cache connection and does every star read and
//! write, so SQLite never runs on the UI thread.

use std::path::PathBuf;
use std::sync::Once;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::JoinHandle;

use dv_cache::Cache;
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

pub struct CacheOps {
    /// `None` only during `shutdown`/`drop`: dropping the sender ends the thread's loop.
    tx: Option<Sender<CacheCmd>>,
    thread: Option<JoinHandle<()>>,
}

impl CacheOps {
    /// Starts the `dv-cache-ops` thread. Returns at once: the thread opens the cache itself.
    pub fn start(cache_dir: PathBuf, tx: Sender<StarsMsg>, wake: Wake) -> CacheOps {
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

fn run(cache_dir: PathBuf, rx: Receiver<CacheCmd>, tx: Sender<StarsMsg>, wake: Wake) {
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
                if tx.send(StarsMsg::Loaded { serial, seq, stars }).is_err() {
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
        let ops = CacheOps::start(dir.path().to_path_buf(), tx, Arc::new(|| {}));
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
}
