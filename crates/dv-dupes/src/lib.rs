//! Duplicate detection by head-and-tail hashing: BLAKE3 over the first MiB, the last MiB and the
//! file size. The middle of a large file is never read, so a hash is fast on a spinning or
//! slow-USB drive, and a match means "verified by head, tail and size", not byte-identical.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

use dv_cache::Cache;
use dv_scan::{FileEntry, Wake};

const MIB: u64 = 1024 * 1024;

/// BLAKE3 over the first 1 MiB, the last 1 MiB and the 8-byte little-endian size. A file under
/// 2 MiB is read once, whole. `size` is the size the caller expects; it is hashed as given.
pub fn head_tail_hash(path: &Path, size: u64) -> io::Result<[u8; 32]> {
    let mut file = File::open(path)?;
    let mut hasher = blake3::Hasher::new();
    if size < 2 * MIB {
        let mut buf = Vec::with_capacity(size as usize);
        file.read_to_end(&mut buf)?;
        hasher.update(&buf);
    } else {
        let mut buf = vec![0u8; MIB as usize];
        file.read_exact(&mut buf)?;
        hasher.update(&buf);
        file.seek(SeekFrom::Start(size - MIB))?;
        file.read_exact(&mut buf)?;
        hasher.update(&buf);
    }
    hasher.update(&size.to_le_bytes());
    Ok(*hasher.finalize().as_bytes())
}

#[derive(Clone, Debug)]
pub struct HashJob {
    pub serial: u32,
    /// The drive's scan generation the job was made for; echoed on its `HashMsg`, so a result
    /// that arrives after the drive was re-plugged and rescanned can be told apart.
    pub scan_gen: u32,
    pub root: PathBuf,
    pub entry: FileEntry,
}

#[derive(Debug)]
pub struct HashMsg {
    pub serial: u32,
    /// The `scan_gen` of the job this result is for.
    pub scan_gen: u32,
    pub rel_path: PathBuf,
    pub result: Result<[u8; 32], String>,
}

struct Queue {
    jobs: VecDeque<HashJob>,
    stop: bool,
    #[cfg(test)]
    paused: bool,
}

struct Shared {
    queue: Mutex<Queue>,
    ready: Condvar,
}

pub struct Hasher {
    shared: Arc<Shared>,
    /// The starter thread; it returns the worker handles once it has spawned them.
    starter: Option<JoinHandle<Vec<JoinHandle<()>>>>,
    stopped: Arc<AtomicBool>,
}

impl Hasher {
    /// Starts `workers` threads (at least one), each with its own cache connection. Returns at
    /// once: a starter thread opens the cache and spawns the workers, so the caller never
    /// touches the filesystem. Jobs submitted meanwhile wait in the queue.
    pub fn start(cache_dir: PathBuf, workers: usize, tx: Sender<HashMsg>, wake: Wake) -> Hasher {
        Hasher::start_inner(cache_dir, workers.max(1), tx, wake)
    }

    fn start_inner(cache_dir: PathBuf, workers: usize, tx: Sender<HashMsg>, wake: Wake) -> Hasher {
        let shared = Arc::new(Shared {
            queue: Mutex::new(Queue {
                jobs: VecDeque::new(),
                stop: false,
                #[cfg(test)]
                paused: false,
            }),
            ready: Condvar::new(),
        });
        let starter_shared = shared.clone();
        let starter = std::thread::Builder::new()
            .name("dv-hash-start".into())
            .spawn(move || {
                // Create the schema and switch to WAL once, before the workers race to do it.
                drop(Cache::open(&cache_dir));
                (0..workers)
                    .map(|i| {
                        let shared = starter_shared.clone();
                        let tx = tx.clone();
                        let wake = wake.clone();
                        let cache_dir = cache_dir.clone();
                        std::thread::Builder::new()
                            .name(format!("dv-hash-{i}"))
                            .spawn(move || worker(shared, cache_dir, tx, wake))
                            .expect("spawn hash worker")
                    })
                    .collect()
            })
            .expect("spawn hash starter");
        Hasher {
            shared,
            starter: Some(starter),
            stopped: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Queues `jobs` in order and wakes the workers.
    pub fn submit(&self, jobs: Vec<HashJob>) {
        let mut q = self.shared.queue.lock().unwrap();
        q.jobs.extend(jobs);
        drop(q);
        self.shared.ready.notify_all();
    }

    /// Drops every queued job for `serial`. Running jobs finish and still send their message.
    pub fn cancel(&self, serial: u32) {
        self.shared
            .queue
            .lock()
            .unwrap()
            .jobs
            .retain(|j| j.serial != serial);
    }

    /// Jobs not yet taken by a worker.
    pub fn pending(&self) -> usize {
        self.shared.queue.lock().unwrap().jobs.len()
    }

    /// Stops the workers after their current job. Queued jobs are dropped.
    pub fn shutdown(mut self) {
        self.shared.queue.lock().unwrap().stop = true;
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

    #[cfg(test)]
    fn pause_for_test(&self) {
        self.shared.queue.lock().unwrap().paused = true;
    }

    #[cfg(test)]
    fn resume_for_test(&self) {
        self.shared.queue.lock().unwrap().paused = false;
        self.shared.ready.notify_all();
    }
}

impl Drop for Hasher {
    fn drop(&mut self) {
        if !self.stopped.load(Ordering::SeqCst) {
            self.shared.queue.lock().unwrap().stop = true;
            self.shared.ready.notify_all();
        }
    }
}

fn next_job(shared: &Shared) -> Option<HashJob> {
    let mut q = shared.queue.lock().unwrap();
    loop {
        if q.stop {
            return None;
        }
        #[cfg(test)]
        let paused = q.paused;
        #[cfg(not(test))]
        let paused = false;
        if !paused && let Some(j) = q.jobs.pop_front() {
            return Some(j);
        }
        q = shared.ready.wait(q).unwrap();
    }
}

fn worker(shared: Arc<Shared>, cache_dir: PathBuf, tx: Sender<HashMsg>, wake: Wake) {
    let mut cache = Cache::open(&cache_dir).ok();
    if cache.is_none() {
        eprintln!("dv: hash cache unavailable; hashes will be made but not cached");
    }
    while let Some(job) = next_job(&shared) {
        let result = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            hash_one(cache.as_mut(), &job)
        })) {
            Ok(r) => r,
            Err(_) => {
                cache = Cache::open(&cache_dir).ok();
                Err("hash worker panicked".to_string())
            }
        };
        if tx
            .send(HashMsg {
                serial: job.serial,
                scan_gen: job.scan_gen,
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

/// Checks the file is still there at the size and modified time the scan saw, then serves the
/// hash from the cache or computes and stores it. Errors (IO, a changed file) are reported and
/// never stored.
fn hash_one(cache: Option<&mut Cache>, job: &HashJob) -> Result<[u8; 32], String> {
    let e = &job.entry;
    let full = job.root.join(&e.rel_path);
    let meta = std::fs::metadata(&full).map_err(|err| err.to_string())?;
    // A same-size re-save since the scan would otherwise be hashed fresh and stored under the
    // scan's (older) mtime.
    let modified = meta.modified().map_err(|err| err.to_string())?;
    if !meta.is_file() || meta.len() != e.size || modified != e.modified {
        return Err("changed".into());
    }
    if let Some(c) = cache.as_deref() {
        match c.hash_lookup(job.serial, &e.rel_path, e.size, e.modified) {
            Ok(Some(h)) => return Ok(h),
            Ok(None) => {}
            Err(err) => eprintln!(
                "dv: hash lookup failed for {}: {err}; hashing again",
                e.rel_path.display()
            ),
        }
    }
    let hash = head_tail_hash(&full, e.size).map_err(|err| err.to_string())?;
    if let Some(c) = cache
        && let Err(err) = c.hash_store(job.serial, &e.rel_path, e.size, e.modified, hash)
    {
        eprintln!(
            "dv: could not cache hash for {}: {err}",
            e.rel_path.display()
        );
    }
    Ok(hash)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dv_scan::FileKind;
    use std::sync::atomic::AtomicUsize;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    fn pattern(len: usize) -> Vec<u8> {
        (0..len).map(|i| (i % 251) as u8).collect()
    }

    fn write(dir: &Path, name: &str, data: &[u8]) -> PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, data).unwrap();
        p
    }

    fn hash_of(p: &Path) -> [u8; 32] {
        head_tail_hash(p, std::fs::metadata(p).unwrap().len()).unwrap()
    }

    fn job(root: &Path, rel: &str) -> HashJob {
        let meta = std::fs::metadata(root.join(rel)).unwrap();
        HashJob {
            serial: 0xBEEF,
            scan_gen: 0,
            root: root.to_path_buf(),
            entry: FileEntry {
                rel_path: PathBuf::from(rel),
                size: meta.len(),
                modified: meta.modified().unwrap(),
                kind: FileKind::Photo,
            },
        }
    }

    fn collect(rx: &mpsc::Receiver<HashMsg>, n: usize) -> Vec<HashMsg> {
        let mut out = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(10);
        while out.len() < n && Instant::now() < deadline {
            if let Ok(m) = rx.recv_timeout(Duration::from_millis(100)) {
                out.push(m);
            }
        }
        out
    }

    #[test]
    fn identical_content_under_different_names_hashes_equal() {
        let d = tempfile::tempdir().unwrap();
        let data = pattern(3 * MIB as usize + 5);
        let a = write(d.path(), "a.arw", &data);
        let b = write(d.path(), "copy of a.arw", &data);
        assert_eq!(hash_of(&a), hash_of(&b));
    }

    #[test]
    fn a_change_in_the_first_mib_changes_the_hash() {
        let d = tempfile::tempdir().unwrap();
        let mut data = pattern(3 * MIB as usize);
        let a = write(d.path(), "a", &data);
        data[100] ^= 1;
        let b = write(d.path(), "b", &data);
        assert_ne!(hash_of(&a), hash_of(&b));
    }

    #[test]
    fn a_change_in_the_last_mib_changes_the_hash() {
        let d = tempfile::tempdir().unwrap();
        let mut data = pattern(3 * MIB as usize);
        let a = write(d.path(), "a", &data);
        let n = data.len();
        data[n - 10] ^= 1;
        let b = write(d.path(), "b", &data);
        assert_ne!(hash_of(&a), hash_of(&b));
    }

    #[test]
    fn a_different_size_changes_the_hash() {
        let d = tempfile::tempdir().unwrap();
        let mut data = pattern(3 * MIB as usize);
        let a = write(d.path(), "a", &data);
        data.insert(MIB as usize + 7, 0); // grows by one byte in the unread middle
        let b = write(d.path(), "b", &data);
        assert_ne!(hash_of(&a), hash_of(&b));
    }

    #[test]
    fn a_middle_only_change_in_a_large_file_is_not_detected() {
        // Known limit: this is why a match is labelled "verified by head, tail and size".
        let d = tempfile::tempdir().unwrap();
        let mut data = pattern(3 * MIB as usize);
        let a = write(d.path(), "a", &data);
        data[(3 * MIB / 2) as usize] ^= 0xFF;
        let b = write(d.path(), "b", &data);
        assert_eq!(hash_of(&a), hash_of(&b));
    }

    #[test]
    fn small_files_are_read_whole() {
        let d = tempfile::tempdir().unwrap();
        let mut data = pattern(1000);
        let a = write(d.path(), "a", &data);
        let empty = write(d.path(), "e", b"");
        assert_eq!(head_tail_hash(&empty, 0).unwrap(), hash_of(&empty));
        data[500] ^= 1; // the middle of a small file is read
        let b = write(d.path(), "b", &data);
        assert_ne!(hash_of(&a), hash_of(&b));
        // Matches BLAKE3 over content + size, so the whole file went in once.
        let mut h = blake3::Hasher::new();
        h.update(&pattern(1000));
        h.update(&1000u64.to_le_bytes());
        assert_eq!(hash_of(&a), *h.finalize().as_bytes());
    }

    #[test]
    fn a_missing_file_is_an_io_error() {
        let d = tempfile::tempdir().unwrap();
        assert!(head_tail_hash(&d.path().join("nope"), 10).is_err());
    }

    #[test]
    fn pool_hashes_identical_files_equal_then_serves_the_cache_after_deletion() {
        let drive = tempfile::tempdir().unwrap();
        let cache_dir = tempfile::tempdir().unwrap();
        let data = pattern(2 * MIB as usize + 123);
        write(drive.path(), "a.arw", &data);
        write(drive.path(), "b.arw", &data);
        let (ja, jb) = (job(drive.path(), "a.arw"), job(drive.path(), "b.arw"));

        let wakes = Arc::new(AtomicUsize::new(0));
        let w = wakes.clone();
        let wake: Wake = Arc::new(move || {
            w.fetch_add(1, Ordering::SeqCst);
        });
        let (tx, rx) = mpsc::channel();
        let pool = Hasher::start(cache_dir.path().to_path_buf(), 2, tx, wake.clone());
        pool.submit(vec![ja.clone(), jb.clone()]);
        let msgs = collect(&rx, 2);
        assert_eq!(msgs.len(), 2);
        let hashes: Vec<[u8; 32]> = msgs.iter().map(|m| *m.result.as_ref().unwrap()).collect();
        assert_eq!(hashes[0], hashes[1]);
        pool.shutdown();
        assert_eq!(wakes.load(Ordering::SeqCst), 2, "one wake per job");

        std::fs::remove_file(drive.path().join("a.arw")).unwrap();
        std::fs::remove_file(drive.path().join("b.arw")).unwrap();
        let (tx, rx) = mpsc::channel();
        let pool = Hasher::start(cache_dir.path().to_path_buf(), 1, tx, wake);
        pool.submit(vec![ja.clone()]);
        let msgs = collect(&rx, 1);
        assert_eq!(msgs.len(), 1);
        assert!(msgs[0].result.is_err(), "source gone: existence check");
        pool.shutdown();

        let cache = Cache::open(cache_dir.path()).unwrap();
        let got = cache
            .hash_lookup(
                ja.serial,
                &ja.entry.rel_path,
                ja.entry.size,
                ja.entry.modified,
            )
            .unwrap();
        assert_eq!(got, Some(hashes[0]), "the cache still holds the hash");
    }

    #[test]
    fn a_second_run_is_served_from_the_cache() {
        let drive = tempfile::tempdir().unwrap();
        let cache_dir = tempfile::tempdir().unwrap();
        let data = pattern(5000);
        let p = write(drive.path(), "a.jpg", &data);
        let j = job(drive.path(), "a.jpg");
        // Plant a fake hash for this size and mtime: only the cache can return it.
        let mut cache = Cache::open(cache_dir.path()).unwrap();
        cache
            .hash_store(
                j.serial,
                &j.entry.rel_path,
                j.entry.size,
                j.entry.modified,
                [7u8; 32],
            )
            .unwrap();
        drop(cache);
        let (tx, rx) = mpsc::channel();
        let pool = Hasher::start(cache_dir.path().to_path_buf(), 1, tx, Arc::new(|| {}));
        pool.submit(vec![j]);
        let msgs = collect(&rx, 1);
        assert_eq!(msgs[0].result.as_ref().unwrap(), &[7u8; 32]);
        pool.shutdown();
        assert_ne!(hash_of(&p), [7u8; 32]);
    }

    #[test]
    fn a_changed_or_missing_file_is_an_error_and_not_stored() {
        let drive = tempfile::tempdir().unwrap();
        let cache_dir = tempfile::tempdir().unwrap();
        write(drive.path(), "grew.bin", &pattern(100));
        let mut grew = job(drive.path(), "grew.bin");
        grew.entry.size = 99; // the scan saw a different size
        let mut gone = grew.clone();
        gone.entry.rel_path = PathBuf::from("gone.bin");
        let (tx, rx) = mpsc::channel();
        let pool = Hasher::start(cache_dir.path().to_path_buf(), 1, tx, Arc::new(|| {}));
        pool.submit(vec![grew.clone(), gone.clone()]);
        let msgs = collect(&rx, 2);
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0].result.as_ref().unwrap_err(), "changed");
        assert!(msgs[1].result.is_err());
        pool.shutdown();
        let cache = Cache::open(cache_dir.path()).unwrap();
        for j in [&grew, &gone] {
            assert_eq!(
                cache
                    .hash_lookup(j.serial, &j.entry.rel_path, j.entry.size, j.entry.modified)
                    .unwrap(),
                None
            );
        }
    }

    #[test]
    fn a_file_whose_mtime_changed_is_reported_changed_and_not_stored() {
        let drive = tempfile::tempdir().unwrap();
        let cache_dir = tempfile::tempdir().unwrap();
        write(drive.path(), "edited.jpg", &pattern(5000));
        let mut edited = job(drive.path(), "edited.jpg");
        // Same size, but the scan saw an older modified time: the file was re-saved since.
        edited.entry.modified -= Duration::from_secs(60);
        // A hash cached for the scan's (size, mtime) must not be served either.
        let mut cache = Cache::open(cache_dir.path()).unwrap();
        cache
            .hash_store(
                edited.serial,
                &edited.entry.rel_path,
                edited.entry.size,
                edited.entry.modified,
                [9u8; 32],
            )
            .unwrap();
        drop(cache);
        let current = job(drive.path(), "edited.jpg");
        let (tx, rx) = mpsc::channel();
        let pool = Hasher::start(cache_dir.path().to_path_buf(), 1, tx, Arc::new(|| {}));
        pool.submit(vec![edited.clone()]);
        let msgs = collect(&rx, 1);
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].result.as_ref().unwrap_err(), "changed");
        pool.shutdown();
        let cache = Cache::open(cache_dir.path()).unwrap();
        assert_eq!(
            cache
                .hash_lookup(
                    current.serial,
                    &current.entry.rel_path,
                    current.entry.size,
                    current.entry.modified
                )
                .unwrap(),
            None,
            "nothing stored for the file as it is now"
        );
    }

    #[test]
    fn a_result_carries_its_jobs_scan_generation() {
        let drive = tempfile::tempdir().unwrap();
        let cache_dir = tempfile::tempdir().unwrap();
        write(drive.path(), "a.bin", &pattern(100));
        let mut j = job(drive.path(), "a.bin");
        j.scan_gen = 7;
        let (tx, rx) = mpsc::channel();
        let pool = Hasher::start(cache_dir.path().to_path_buf(), 1, tx, Arc::new(|| {}));
        pool.submit(vec![j]);
        let msgs = collect(&rx, 1);
        assert_eq!(msgs[0].scan_gen, 7);
        assert!(msgs[0].result.is_ok());
        pool.shutdown();
    }

    #[test]
    fn cancel_removes_queued_jobs_for_one_serial_only() {
        let drive = tempfile::tempdir().unwrap();
        let cache_dir = tempfile::tempdir().unwrap();
        for i in 0..3 {
            write(drive.path(), &format!("f{i}"), &pattern(100 + i));
        }
        let (tx, rx) = mpsc::channel();
        let pool = Hasher::start(cache_dir.path().to_path_buf(), 1, tx, Arc::new(|| {}));
        pool.pause_for_test();
        let mut a = job(drive.path(), "f0");
        a.serial = 1;
        let mut b = job(drive.path(), "f1");
        b.serial = 2;
        let mut c = job(drive.path(), "f2");
        c.serial = 1;
        pool.submit(vec![a, b, c]);
        assert_eq!(pool.pending(), 3);
        pool.cancel(1);
        assert_eq!(pool.pending(), 1);
        pool.resume_for_test();
        let msgs = collect(&rx, 1);
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].serial, 2);
        assert!(rx.recv_timeout(Duration::from_millis(300)).is_err());
        pool.shutdown();
    }
}
