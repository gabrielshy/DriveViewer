//! Lists the volumes attached to this machine. Windows only; other platforms see none.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::thread::JoinHandle;
use std::time::Duration;

#[cfg(windows)]
mod windows;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Drive {
    pub letter: char,
    pub label: String,
    pub serial: u32,
    pub filesystem: String,
    pub total_bytes: u64,
    pub free_bytes: u64,
    /// Windows reports the drive type as removable. External SSDs often report as fixed, so
    /// callers must not rely on this alone.
    pub removable: bool,
}

impl Drive {
    pub fn root(&self) -> PathBuf {
        PathBuf::from(format!("{}:\\", self.letter))
    }

    pub fn used_bytes(&self) -> u64 {
        self.total_bytes.saturating_sub(self.free_bytes)
    }
}

/// Every ready fixed or removable volume with a drive letter.
pub fn list() -> Vec<Drive> {
    #[cfg(windows)]
    {
        windows::list()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// The letter Windows is installed on, `None` off Windows.
pub fn system_letter() -> Option<char> {
    #[cfg(windows)]
    {
        windows::system_letter()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Drives worth showing: not the system drive, and with a known capacity.
pub fn candidates() -> Vec<Drive> {
    let sys = system_letter();
    list()
        .into_iter()
        .filter(|d| Some(d.letter) != sys && d.total_bytes > 0)
        .collect()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DriveEvent {
    Arrived(Drive),
    Removed(u32),
}

pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// Removals (by serial) first, then arrivals, each in drive-letter order.
pub fn diff(before: &[Drive], after: &[Drive]) -> Vec<DriveEvent> {
    let mut events = Vec::new();
    let mut gone: Vec<&Drive> = before
        .iter()
        .filter(|b| !after.iter().any(|a| a.serial == b.serial))
        .collect();
    gone.sort_by_key(|d| d.letter);
    events.extend(gone.into_iter().map(|d| DriveEvent::Removed(d.serial)));
    let mut new: Vec<&Drive> = after
        .iter()
        .filter(|a| !before.iter().any(|b| b.serial == a.serial))
        .collect();
    new.sort_by_key(|d| d.letter);
    events.extend(new.into_iter().map(|d| DriveEvent::Arrived(d.clone())));
    events
}

/// Polls the volume list every `interval` and reports changes. Exits when the receiver is gone,
/// or when the caller has dropped every other reference to `wake` (so tests do not leak threads).
pub fn watch(
    interval: Duration,
    initial: Vec<Drive>,
    tx: Sender<DriveEvent>,
    wake: Wake,
) -> JoinHandle<()> {
    std::thread::Builder::new()
        .name("dv-drives-watch".into())
        .spawn(move || {
            let mut last = initial;
            loop {
                std::thread::sleep(interval);
                let now = candidates();
                let events = diff(&last, &now);
                last = now;
                for e in events {
                    if tx.send(e).is_err() {
                        return;
                    }
                    (*wake)();
                }
                if Arc::strong_count(&wake) == 1 {
                    return;
                }
            }
        })
        .expect("spawn drive watcher")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_is_letter_colon_backslash() {
        let d = Drive {
            letter: 'F',
            label: String::new(),
            serial: 1,
            filesystem: "exFAT".into(),
            total_bytes: 10,
            free_bytes: 4,
            removable: false,
        };
        assert_eq!(d.root(), PathBuf::from("F:\\"));
        assert_eq!(d.used_bytes(), 6);
    }

    #[cfg(windows)]
    #[test]
    fn the_system_drive_is_listed_with_capacity_and_serial() {
        let sys = system_letter().expect("Windows has a system drive");
        let drives = list();
        let c = drives
            .iter()
            .find(|d| d.letter == sys)
            .expect("system drive listed");
        assert!(c.total_bytes > 0);
        assert!(c.free_bytes <= c.total_bytes);
        assert_ne!(c.serial, 0);
        assert!(!c.filesystem.is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn candidates_exclude_the_system_drive() {
        let sys = system_letter().unwrap();
        assert!(candidates().iter().all(|d| d.letter != sys));
    }

    fn drive(letter: char, serial: u32) -> Drive {
        Drive {
            letter,
            label: format!("Drive {letter}"),
            serial,
            filesystem: "exFAT".into(),
            total_bytes: 100,
            free_bytes: 50,
            removable: true,
        }
    }

    #[test]
    fn diff_reports_removals_then_arrivals_by_serial() {
        let before = vec![drive('E', 1), drive('F', 2)];
        let after = vec![drive('F', 2), drive('G', 3), drive('H', 4)];
        assert_eq!(
            diff(&before, &after),
            vec![
                DriveEvent::Removed(1),
                DriveEvent::Arrived(drive('G', 3)),
                DriveEvent::Arrived(drive('H', 4))
            ]
        );
    }

    #[test]
    fn diff_ignores_a_letter_change_for_the_same_serial() {
        let before = vec![drive('F', 2)];
        let after = vec![drive('G', 2)];
        assert!(diff(&before, &after).is_empty());
    }

    #[test]
    fn diff_of_identical_lists_is_empty() {
        let d = vec![drive('F', 2), drive('E', 1)];
        assert!(diff(&d, &d).is_empty());
    }

    #[test]
    fn watch_exits_when_the_receiver_is_dropped() {
        let (tx, rx) = std::sync::mpsc::channel();
        let wake: Wake = std::sync::Arc::new(|| {});
        let h = watch(
            std::time::Duration::from_millis(20),
            list(),
            tx,
            wake.clone(),
        );
        drop(rx);
        drop(wake);
        let start = std::time::Instant::now();
        while !h.is_finished() {
            assert!(
                start.elapsed() < std::time::Duration::from_secs(5),
                "watcher did not exit"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
}
