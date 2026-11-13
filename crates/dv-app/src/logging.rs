//! The log file: `log.txt` in the cache directory, written by one `dv-log` thread so callers
//! never wait on the disk. Rotates to `log.1.txt` at 2 MB. Before `init` (or when it failed)
//! `log` falls back to stderr.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Sender};
use std::sync::{Mutex, OnceLock};
use std::thread::JoinHandle;

/// The size at which `log.txt` moves to `log.1.txt`.
pub const ROTATE_BYTES: u64 = 2 * 1024 * 1024;

/// The writer thread's queue; `None` after `flush`.
static SENDER: OnceLock<Mutex<Option<Sender<String>>>> = OnceLock::new();
static WRITER: Mutex<Option<JoinHandle<()>>> = Mutex::new(None);
/// The log directory, once `init` started the writer.
static LOG_DIR: OnceLock<PathBuf> = OnceLock::new();

/// Starts the `dv-log` thread writing into `dir` and installs the panic hook (once per
/// process; a second call is ignored). Failure to start leaves `log` on stderr.
pub fn init(dir: &Path) {
    if SENDER.get().is_some() {
        return;
    }
    let Ok((tx, handle)) = spawn_writer(dir.to_path_buf(), ROTATE_BYTES) else {
        eprintln!("dv: could not start the log thread; logging to stderr");
        return;
    };
    if SENDER.set(Mutex::new(Some(tx))).is_err() {
        return;
    }
    *WRITER.lock().unwrap_or_else(|e| e.into_inner()) = Some(handle);
    let _ = LOG_DIR.set(dir.to_path_buf());
    install_panic_hook(dir.to_path_buf());
}

/// Chains a panic hook that appends the panic to `dir/log.txt` synchronously (open, write,
/// flush) before the previous hook runs: a panic that ends the process is still on disk.
fn install_panic_hook(dir: PathBuf) {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let payload = info.payload();
        let msg = payload
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "non-string payload".to_string());
        let place = info.location().map_or("unknown location".to_string(), |l| {
            format!("{}:{}", l.file(), l.line())
        });
        let thread = std::thread::current();
        let line = format!(
            "panic in thread {}: {msg} at {place}",
            thread.name().unwrap_or("unnamed")
        );
        let _ = append_line(&dir, &line, ROTATE_BYTES);
        previous(info);
    }));
}

/// Writes one line to the log file, or to stderr when `init` never ran. After `flush` the
/// line is appended synchronously.
pub fn log(line: impl Into<String>) {
    let line = line.into();
    if let Some(tx) = SENDER.get()
        && let Ok(tx) = tx.lock()
        && let Some(tx) = tx.as_ref()
        && tx.send(line.clone()).is_ok()
    {
        return;
    }
    if let Some(dir) = LOG_DIR.get()
        && append_line(dir, &line, ROTATE_BYTES).is_ok()
    {
        return;
    }
    eprintln!("{line}");
}

/// At exit: closes the writer's queue and waits up to `within` for the queued lines to be
/// written. Later `log` calls write synchronously.
pub fn flush(within: std::time::Duration) {
    if let Some(tx) = SENDER.get() {
        tx.lock().unwrap_or_else(|e| e.into_inner()).take();
    }
    let Some(handle) = WRITER.lock().unwrap_or_else(|e| e.into_inner()).take() else {
        return;
    };
    let deadline = std::time::Instant::now() + within;
    while !handle.is_finished() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    if handle.is_finished() {
        let _ = handle.join();
    }
}

/// The writer thread over a channel; dropping the sender ends it after the queued lines.
fn spawn_writer(dir: PathBuf, max_bytes: u64) -> std::io::Result<(Sender<String>, JoinHandle<()>)> {
    fs::create_dir_all(&dir)?;
    let (tx, rx) = mpsc::channel::<String>();
    let handle = std::thread::Builder::new()
        .name("dv-log".into())
        .spawn(move || {
            for line in rx {
                // A log that cannot be written must not take the app down.
                let _ = append_line(&dir, &line, max_bytes);
            }
        })?;
    Ok((tx, handle))
}

/// Appends `line` to `dir/log.txt`, first moving a file of `max_bytes` or more to `log.1.txt`
/// (replacing the previous one).
fn append_line(dir: &Path, line: &str, max_bytes: u64) -> std::io::Result<()> {
    let current = dir.join("log.txt");
    if fs::metadata(&current).is_ok_and(|m| m.len() >= max_bytes) {
        let old = dir.join("log.1.txt");
        let _ = fs::remove_file(&old);
        fs::rename(&current, &old)?;
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let mut f = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&current)?;
    writeln!(f, "[{}.{:03}] {line}", now.as_secs(), now.subsec_millis())?;
    f.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_log_rotates_to_log_1_and_starts_again() {
        let dir = tempfile::tempdir().unwrap();
        append_line(dir.path(), "first", 40).unwrap();
        append_line(dir.path(), "second line that is long enough", 40).unwrap();
        // The file is now over 40 bytes: the next line rotates it.
        append_line(dir.path(), "third", 40).unwrap();
        let old = fs::read_to_string(dir.path().join("log.1.txt")).unwrap();
        let new = fs::read_to_string(dir.path().join("log.txt")).unwrap();
        assert!(old.contains("first") && old.contains("second"));
        assert!(new.contains("third") && !new.contains("first"));
        // A second rotation replaces log.1.txt.
        append_line(dir.path(), "x".repeat(60).as_str(), 40).unwrap();
        append_line(dir.path(), "fifth", 40).unwrap();
        let old = fs::read_to_string(dir.path().join("log.1.txt")).unwrap();
        assert!(old.contains("third") || old.contains("xxxx"));
        assert!(!old.contains("first"));
    }

    #[test]
    fn the_writer_thread_appends_lines_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, handle) = spawn_writer(dir.path().to_path_buf(), ROTATE_BYTES).unwrap();
        tx.send("one".into()).unwrap();
        tx.send("two".into()).unwrap();
        drop(tx);
        handle.join().unwrap();
        let text = fs::read_to_string(dir.path().join("log.txt")).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].ends_with("] one") && lines[1].ends_with("] two"));
    }

    #[test]
    fn a_panic_is_written_to_the_log_file_before_the_hook_returns() {
        let dir = tempfile::tempdir().unwrap();
        install_panic_hook(dir.path().to_path_buf());
        let marker = format!("dv-test-panic-{}", std::process::id());
        let m = marker.clone();
        let joined = std::thread::Builder::new()
            .name("dv-panicker".into())
            .spawn(move || std::panic::catch_unwind(|| panic!("{m}")).is_err())
            .unwrap()
            .join()
            .unwrap();
        assert!(joined, "the panic was caught");
        // No writer thread to wait for: the hook wrote it synchronously.
        let text = fs::read_to_string(dir.path().join("log.txt")).unwrap();
        assert!(
            text.contains(&marker) && text.contains("dv-panicker"),
            "{text}"
        );
    }

    #[test]
    fn log_without_init_does_not_panic() {
        // Falls back to stderr (or the process-wide writer if another test ran `setup`).
        log("fallback line");
    }
}
