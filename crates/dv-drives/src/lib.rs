//! Lists the volumes attached to this machine. Windows only; other platforms see none.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::Sender;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

#[cfg(windows)]
mod device_window;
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

/// What a `WM_DEVICECHANGE` notice means for the volume list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeviceNotice {
    VolumeArrived,
    VolumeRemoved,
}

// dbt.h values, kept here so the parser stays pure and testable on every platform.
const DBT_DEVICEARRIVAL: usize = 0x8000;
const DBT_DEVICEREMOVECOMPLETE: usize = 0x8004;
const DBT_DEVTYP_VOLUME: u32 = 2;
const DBT_DEVTYP_DEVICEINTERFACE: u32 = 5;

/// Maps a `WM_DEVICECHANGE` `wParam` and the `dbch_devicetype` of its `DEV_BROADCAST_HDR` to a
/// notice worth re-reading the volume list for. Volume broadcasts (type 2, sent by Windows and by
/// `DefineDosDevice`/`subst` to top-level windows) and volume-interface notices (type 5, which
/// the watcher registers for with `GUID_DEVINTERFACE_VOLUME`) both count.
pub fn parse_device_notice(wparam: usize, devicetype: u32) -> Option<DeviceNotice> {
    if devicetype != DBT_DEVTYP_VOLUME && devicetype != DBT_DEVTYP_DEVICEINTERFACE {
        return None;
    }
    match wparam {
        DBT_DEVICEARRIVAL => Some(DeviceNotice::VolumeArrived),
        DBT_DEVICEREMOVECOMPLETE => Some(DeviceNotice::VolumeRemoved),
        _ => None,
    }
}

/// `true` for the `wParam` values whose `lParam` points at a `DEV_BROADCAST_HDR`.
pub(crate) fn notice_has_header(wparam: usize) -> bool {
    wparam == DBT_DEVICEARRIVAL || wparam == DBT_DEVICEREMOVECOMPLETE
}

/// Milliseconds after a device notice at which the volume list is read again: at once, then
/// twice more because a volume mounts (and gets its letter) a moment after the notice. A burst of
/// notices restarts the delayed reads instead of stacking them.
pub const SETTLE_SCHEDULE_MS: [u32; 3] = [0, 300, 1_000];

/// The safety poll of the event watcher, for volume changes that send no device message.
pub const SAFETY_POLL: Duration = Duration::from_secs(5);

/// The poll interval when the device window could not be created.
const FALLBACK_POLL: Duration = Duration::from_secs(2);

/// How long stopping waits for the watcher thread before leaving it detached.
const STOP_WAIT: Duration = Duration::from_secs(2);

/// What made the watcher read the volume list, for the `DV_TIMING` line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Via {
    DeviceMessage,
    Poll,
}

impl Via {
    fn label(self) -> &'static str {
        match self {
            Via::DeviceMessage => "device message",
            Via::Poll => "poll",
        }
    }
}

/// The one place the volume list is re-read and diffed, shared by the device messages, the
/// delayed re-reads and the polls, so a change is reported exactly once whichever path sees it.
pub(crate) struct Refresher {
    last: Vec<Drive>,
    tx: Sender<DriveEvent>,
    wake: Wake,
    lister: fn() -> Vec<Drive>,
    timing: bool,
}

impl Refresher {
    fn new(
        last: Vec<Drive>,
        tx: Sender<DriveEvent>,
        wake: Wake,
        lister: fn() -> Vec<Drive>,
    ) -> Self {
        Refresher {
            last,
            tx,
            wake,
            lister,
            timing: std::env::var_os("DV_TIMING").is_some(),
        }
    }

    /// Reads the volume list, sends what changed since the last read and wakes the app. `false`
    /// once the receiver is gone.
    pub(crate) fn refresh(&mut self, via: Via) -> bool {
        let now = (self.lister)();
        let events = diff(&self.last, &now);
        let previous = std::mem::replace(&mut self.last, now);
        for e in events {
            if self.timing {
                eprintln!("{}", timing_line(&e, &previous, via));
            }
            if self.tx.send(e).is_err() {
                return false;
            }
            (*self.wake)();
        }
        true
    }
}

/// `dv: drive event <Arrived|Removed> <letter>: via <device message|poll>`; a removal's letter
/// comes from the list before the change.
fn timing_line(e: &DriveEvent, previous: &[Drive], via: Via) -> String {
    let (kind, letter) = match e {
        DriveEvent::Arrived(d) => ("Arrived", d.letter),
        DriveEvent::Removed(serial) => (
            "Removed",
            previous
                .iter()
                .find(|d| d.serial == *serial)
                .map_or('?', |d| d.letter),
        ),
    };
    format!("dv: drive event {kind} {letter}: via {}", via.label())
}

/// Keeps the watcher thread running; stop it with [`WatchHandle::stop`] or by dropping it. Both
/// wait at most about 2 s for the thread, then leave it detached.
pub struct WatchHandle {
    stop: Arc<AtomicBool>,
    /// The event watcher's Win32 thread id once its message queue exists; 0 before then and for
    /// the polling watcher.
    thread_id: Arc<AtomicU32>,
    thread: Option<JoinHandle<()>>,
}

impl WatchHandle {
    /// Asks the watcher to stop and waits for it (bounded, see the type docs).
    pub fn stop(mut self) {
        self.shutdown();
    }

    fn shutdown(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let Some(t) = self.thread.take() else {
            return;
        };
        let deadline = Instant::now() + STOP_WAIT;
        loop {
            // Posted again each round: the first post can land before the queue exists.
            #[cfg(windows)]
            device_window::post_quit(self.thread_id.load(Ordering::SeqCst));
            if t.is_finished() {
                let _ = t.join();
                return;
            }
            if Instant::now() >= deadline {
                eprintln!("dv: drive watcher did not stop within 2 s; leaving it detached");
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[cfg(test)]
    fn is_finished(&self) -> bool {
        self.thread.as_ref().is_none_or(|t| t.is_finished())
    }
}

impl Drop for WatchHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Polls the volume list every `interval` and reports changes against `initial`; callers seed
/// `initial` with `candidates()` so only later changes are reported. The thread exits when the
/// receiver is gone or when the returned handle is stopped or dropped.
pub fn watch(
    interval: Duration,
    initial: Vec<Drive>,
    tx: Sender<DriveEvent>,
    wake: Wake,
) -> WatchHandle {
    spawn_watch(interval, initial, tx, wake, candidates)
}

fn spawn_watch(
    interval: Duration,
    initial: Vec<Drive>,
    tx: Sender<DriveEvent>,
    wake: Wake,
    lister: fn() -> Vec<Drive>,
) -> WatchHandle {
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    let thread = std::thread::Builder::new()
        .name("dv-drives-watch".into())
        .spawn(move || poll_loop(interval, Refresher::new(initial, tx, wake, lister), &flag))
        .expect("spawn drive watcher");
    WatchHandle {
        stop,
        thread_id: Arc::new(AtomicU32::new(0)),
        thread: Some(thread),
    }
}

fn poll_loop(interval: Duration, mut refresher: Refresher, flag: &AtomicBool) {
    const SLICE: Duration = Duration::from_millis(100);
    loop {
        let mut slept = Duration::ZERO;
        while slept < interval {
            if flag.load(Ordering::SeqCst) {
                return;
            }
            let step = SLICE.min(interval - slept);
            std::thread::sleep(step);
            slept += step;
        }
        if flag.load(Ordering::SeqCst) || !refresher.refresh(Via::Poll) {
            return;
        }
    }
}

/// Reports volume changes against `initial` the moment Windows announces them. On Windows a
/// thread `dv-drives-events` owns a hidden window that receives `WM_DEVICECHANGE`; each volume
/// notice re-reads the list at once and again after 300 ms and 1 s, and a 5 s poll on the same
/// thread catches changes that send no message. Without the window (or off Windows) it polls
/// every 2 s. Stops like [`watch`].
pub fn watch_events(initial: Vec<Drive>, tx: Sender<DriveEvent>, wake: Wake) -> WatchHandle {
    spawn_events(initial, tx, wake, candidates)
}

fn spawn_events(
    initial: Vec<Drive>,
    tx: Sender<DriveEvent>,
    wake: Wake,
    lister: fn() -> Vec<Drive>,
) -> WatchHandle {
    let stop = Arc::new(AtomicBool::new(false));
    let thread_id = Arc::new(AtomicU32::new(0));
    let (flag, tid) = (stop.clone(), thread_id.clone());
    let thread = std::thread::Builder::new()
        .name("dv-drives-events".into())
        .spawn(move || {
            let refresher = Refresher::new(initial, tx, wake, lister);
            #[cfg(windows)]
            let refresher = match device_window::run(refresher, flag.clone(), &tid) {
                Ok(()) => return,
                Err((refresher, why)) => {
                    eprintln!("dv: drive watcher has no device window ({why}); polling every 2 s");
                    refresher
                }
            };
            #[cfg(not(windows))]
            let _ = &tid;
            poll_loop(FALLBACK_POLL, refresher, &flag);
        })
        .expect("spawn drive event watcher");
    WatchHandle {
        stop,
        thread_id,
        thread: Some(thread),
    }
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
    fn watch_stops_when_asked() {
        let (tx, _rx) = std::sync::mpsc::channel();
        let wake: Wake = std::sync::Arc::new(|| {});
        let handle = watch(Duration::from_secs(30), list(), tx, wake);
        let start = std::time::Instant::now();
        handle.stop();
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "stop must not wait out the interval"
        );
    }

    #[test]
    fn watch_exits_when_the_receiver_is_dropped() {
        fn one_drive() -> Vec<Drive> {
            vec![Drive {
                letter: 'X',
                label: "Card".into(),
                serial: 99,
                filesystem: "exFAT".into(),
                total_bytes: 10,
                free_bytes: 5,
                removable: true,
            }]
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let wake: Wake = std::sync::Arc::new(|| {});
        // Empty initial list: the first tick emits Arrived for the drive, and the send fails.
        let handle = spawn_watch(Duration::from_millis(20), Vec::new(), tx, wake, one_drive);
        drop(rx);
        let start = std::time::Instant::now();
        while !handle.is_finished() {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "watcher did not exit"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn device_notices_map_arrival_and_removal_of_volumes_only() {
        assert_eq!(
            parse_device_notice(0x8000, 2),
            Some(DeviceNotice::VolumeArrived)
        );
        assert_eq!(
            parse_device_notice(0x8004, 2),
            Some(DeviceNotice::VolumeRemoved)
        );
        // Registered volume-interface notices count too.
        assert_eq!(
            parse_device_notice(0x8000, 5),
            Some(DeviceNotice::VolumeArrived)
        );
        assert_eq!(
            parse_device_notice(0x8004, 5),
            Some(DeviceNotice::VolumeRemoved)
        );
        // Other device types (ports, handles, OEM) and other wParams do not.
        assert_eq!(parse_device_notice(0x8000, 3), None);
        assert_eq!(parse_device_notice(0x8004, 6), None);
        // DBT_DEVICEQUERYREMOVE, DBT_DEVICEREMOVEPENDING, DBT_DEVNODES_CHANGED.
        assert_eq!(parse_device_notice(0x8001, 2), None);
        assert_eq!(parse_device_notice(0x8003, 2), None);
        assert_eq!(parse_device_notice(0x0007, 2), None);
        assert!(notice_has_header(0x8000) && notice_has_header(0x8004));
        assert!(!notice_has_header(0x0007));
    }

    #[test]
    fn settle_schedule_reads_at_once_then_twice_before_the_safety_poll() {
        assert_eq!(SETTLE_SCHEDULE_MS, [0, 300, 1_000]);
        assert!(SETTLE_SCHEDULE_MS.windows(2).all(|w| w[0] < w[1]));
        assert!(u128::from(SETTLE_SCHEDULE_MS[2]) < SAFETY_POLL.as_millis());
        assert_eq!(SAFETY_POLL, Duration::from_secs(5));
    }

    #[test]
    fn refresh_reports_each_change_once_whichever_path_reads_first() {
        use std::sync::atomic::AtomicUsize;
        static STEP: AtomicUsize = AtomicUsize::new(0);
        fn lister() -> Vec<Drive> {
            if STEP.load(Ordering::SeqCst) == 0 {
                vec![]
            } else {
                vec![drive('Q', 7)]
            }
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let wakes = Arc::new(AtomicUsize::new(0));
        let w = wakes.clone();
        let wake: Wake = Arc::new(move || {
            w.fetch_add(1, Ordering::SeqCst);
        });
        let mut r = Refresher::new(vec![], tx, wake, lister);
        assert!(r.refresh(Via::Poll));
        assert!(rx.try_recv().is_err());
        STEP.store(1, Ordering::SeqCst);
        // The device message, its delayed re-reads and the poll all see the same new drive.
        assert!(r.refresh(Via::DeviceMessage));
        assert!(r.refresh(Via::DeviceMessage));
        assert!(r.refresh(Via::Poll));
        let got: Vec<DriveEvent> = rx.try_iter().collect();
        assert_eq!(got, vec![DriveEvent::Arrived(drive('Q', 7))]);
        assert_eq!(wakes.load(Ordering::SeqCst), 1);
        drop(rx);
        STEP.store(0, Ordering::SeqCst);
        assert!(!r.refresh(Via::Poll), "a gone receiver ends the watcher");
    }

    #[test]
    fn timing_line_names_the_letter_and_the_path() {
        let before = vec![drive('Q', 7)];
        assert_eq!(
            timing_line(
                &DriveEvent::Arrived(drive('R', 8)),
                &before,
                Via::DeviceMessage
            ),
            "dv: drive event Arrived R: via device message"
        );
        assert_eq!(
            timing_line(&DriveEvent::Removed(7), &before, Via::Poll),
            "dv: drive event Removed Q: via poll"
        );
    }

    #[test]
    fn watch_events_starts_and_stops_within_two_seconds() {
        let (tx, _rx) = std::sync::mpsc::channel();
        let wake: Wake = Arc::new(|| {});
        let start = std::time::Instant::now();
        let handle = watch_events(candidates(), tx, wake);
        // Let the thread reach its message loop before stopping it.
        std::thread::sleep(Duration::from_millis(100));
        handle.stop();
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn watch_events_stops_even_when_dropped_at_once() {
        let (tx, _rx) = std::sync::mpsc::channel();
        let wake: Wake = Arc::new(|| {});
        let start = std::time::Instant::now();
        drop(watch_events(Vec::new(), tx, wake));
        assert!(start.elapsed() < Duration::from_secs(2));
    }
}
