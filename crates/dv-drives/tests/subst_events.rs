//! A `subst` letter over a temp folder arrives and leaves through `watch_events`, no hardware
//! needed. Skips (passes with a note) when `subst` cannot map a letter.
#![cfg(windows)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use dv_drives::{DriveEvent, Wake, candidates, watch_events};

/// Unmaps the letter (if mapped) and removes the folder on every exit path, panics included.
struct Cleanup {
    letter: char,
    mapped: bool,
    dir: PathBuf,
}

impl Cleanup {
    fn unmap(&mut self) -> bool {
        if !self.mapped {
            return true;
        }
        let ok = subst(&[&format!("{}:", self.letter), "/D"]);
        self.mapped = !ok;
        ok
    }
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        self.unmap();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn subst(args: &[&str]) -> bool {
    Command::new("subst")
        .args(args)
        .output()
        .is_ok_and(|o| o.status.success())
}

fn free_letter() -> Option<char> {
    "QRSTUVWXYZ"
        .chars()
        .find(|l| !Path::new(&format!("{l}:\\")).exists())
}

/// The first event `want` accepts before `deadline`, ignoring others (a real drive may come or go).
fn wait_for(
    rx: &Receiver<DriveEvent>,
    deadline: Instant,
    want: impl Fn(&DriveEvent) -> bool,
) -> Option<DriveEvent> {
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return None;
        }
        match rx.recv_timeout(left) {
            Ok(e) if want(&e) => return Some(e),
            Ok(_) => {}
            Err(RecvTimeoutError::Timeout) => return None,
            Err(RecvTimeoutError::Disconnected) => panic!("watcher hung up"),
        }
    }
}

#[test]
fn a_subst_letter_arrives_and_leaves() {
    let Some(letter) = free_letter() else {
        eprintln!("skipped: no free drive letter in Q..Z");
        return;
    };
    let dir = std::env::temp_dir().join(format!("dv-drives-subst-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let mut cleanup = Cleanup {
        letter,
        mapped: false,
        dir: dir.clone(),
    };

    let (tx, rx) = std::sync::mpsc::channel();
    let wake: Wake = Arc::new(|| {});
    let handle = watch_events(candidates(), tx, wake);
    // Let the watcher reach its message loop so the broadcast is not missed.
    std::thread::sleep(Duration::from_millis(200));

    let mapped_at = Instant::now();
    if !subst(&[&format!("{letter}:"), &dir.to_string_lossy()]) {
        eprintln!("skipped: subst {letter}: failed");
        handle.stop();
        return;
    }
    cleanup.mapped = true;

    let arrived = wait_for(
        &rx,
        mapped_at + Duration::from_secs(8),
        |e| matches!(e, DriveEvent::Arrived(d) if d.letter == letter),
    );
    let Some(DriveEvent::Arrived(drive)) = arrived else {
        panic!("no Arrived for {letter}: within 8 s");
    };
    eprintln!(
        "arrived {letter}: after {} ms",
        mapped_at.elapsed().as_millis()
    );

    let unmapped_at = Instant::now();
    assert!(cleanup.unmap(), "subst {letter}: /D failed");
    let removed = wait_for(&rx, unmapped_at + Duration::from_secs(8), |e| {
        *e == DriveEvent::Removed(drive.serial)
    });
    assert!(removed.is_some(), "no Removed for {letter}: within 8 s");
    eprintln!(
        "removed {letter}: after {} ms",
        unmapped_at.elapsed().as_millis()
    );
    handle.stop();
}
