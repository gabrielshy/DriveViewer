use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};

use dv_drives::Drive;
use dv_scan::{Bucket, Date, Progress, Project, ScanMsg, Stats, Tree, scan_in_background};
use rune::{Tx, Waker};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScanStatus {
    Scanning,
    Done,
    Failed(String),
}

#[derive(Clone, Debug)]
pub struct DriveView {
    pub drive: Drive,
    pub tree: Option<Tree>,
    pub progress: Progress,
    pub status: ScanStatus,
}

#[derive(Default)]
pub struct State {
    pub drives: Vec<DriveView>,
    rx: Option<Receiver<(u32, ScanMsg)>>,
}

impl State {
    pub fn total_files(&self) -> u64 {
        self.drives
            .iter()
            .map(|d| {
                d.tree
                    .as_ref()
                    .map(|t| t.stats().files)
                    .unwrap_or(d.progress.files)
            })
            .sum()
    }
}

/// Runs once, before the first frame. Lists drives and starts one scan per drive. Messages
/// carry the drive's serial so one channel serves every scan.
pub fn setup(s: &mut State, wake: Waker) {
    // A scene (e.g. fixture) already populated the state; skip real drive enumeration.
    if !s.drives.is_empty() {
        return;
    }
    let (tx, rx) = mpsc::channel::<(u32, ScanMsg)>();
    s.rx = Some(rx);
    for drive in dv_drives::candidates() {
        let serial = drive.serial;
        let (dtx, drx) = mpsc::channel::<ScanMsg>();
        let status = match scan_in_background(drive.root(), dtx, wake.clone()) {
            Ok(_) => {
                // Tag each message with its serial on a tiny relay thread; the scanner stays
                // generic. Wake again after forwarding: the scanner's own wake can fire before
                // the relay has put the message on the shared channel, and a poll that finds
                // it empty sleeps on.
                let relay_tx = tx.clone();
                let relay_wake = wake.clone();
                std::thread::spawn(move || {
                    for msg in drx {
                        if relay_tx.send((serial, msg)).is_err() {
                            break;
                        }
                        (*relay_wake)();
                    }
                });
                ScanStatus::Scanning
            }
            Err(e) => ScanStatus::Failed(format!("could not start scan: {e}")),
        };
        s.drives.push(DriveView {
            drive,
            tree: None,
            progress: Progress::default(),
            status,
        });
    }
}

/// One message into state. Unknown serials (a drive removed meanwhile) are dropped and
/// return false; true means a drive matched and its state changed.
pub fn apply(s: &mut State, serial: u32, msg: ScanMsg) -> bool {
    let Some(view) = s.drives.iter_mut().find(|d| d.drive.serial == serial) else {
        return false;
    };
    match msg {
        ScanMsg::Progress(p) => view.progress = p,
        ScanMsg::Done(tree) => {
            let st = tree.stats();
            view.progress = Progress {
                files: st.files,
                bytes: st.bytes,
                bucket_done: None,
            };
            view.tree = Some(tree);
            view.status = ScanStatus::Done;
        }
        ScanMsg::Failed(e) => view.status = ScanStatus::Failed(e),
    }
    true
}

/// Before every frame. Drains every waiting message; true when any arrived.
pub fn poll(s: &mut State, _now: f64, _tx: &mut Tx) -> bool {
    drain(s)
}

fn drain(s: &mut State) -> bool {
    let Some(rx) = s.rx.as_ref() else {
        return false;
    };
    let pending: Vec<(u32, ScanMsg)> = rx.try_iter().collect();
    let mut changed = false;
    for (serial, msg) in pending {
        changed |= apply(s, serial, msg);
    }
    changed
}

fn st(files: u64, bytes: u64, photos: u64, raws: u64, videos: u64) -> Stats {
    Stats {
        files,
        bytes,
        photos,
        raws,
        videos,
        others: files - photos - raws - videos,
    }
}

fn proj(bucket: &str, name: &str, date: Option<(i32, u32, u32)>, stats: Stats) -> Project {
    Project {
        name: name.to_string(),
        path: PathBuf::from(format!("F:\\{bucket}\\{name}")),
        date: date.map(|(y, m, d)| Date {
            year: y,
            month: m,
            day: d,
        }),
        stats,
        files: Vec::new(),
    }
}

/// A scene with real numbers from the design canvas and no disk. `--scene fixture` draws it.
pub fn fixture(s: &mut State) {
    let client = Bucket {
        name: "Client Work".into(),
        path: PathBuf::from("F:\\Client Work"),
        loose: Stats::default(),
        projects: vec![
            proj(
                "Client Work",
                "2026.10.29 Club Mixer",
                Some((2026, 10, 29)),
                st(50, 16_448_000_000, 6, 0, 44),
            ),
            proj(
                "Client Work",
                "2026.10.24 Dance Night",
                Some((2026, 10, 24)),
                st(3460, 190_028_000_000, 71, 3364, 25),
            ),
            proj(
                "Client Work",
                "2026.10.18 Julian Party",
                Some((2026, 10, 18)),
                st(89, 1_901_000_000, 89, 0, 0),
            ),
            proj(
                "Client Work",
                "2026.10.16 Julian Photoshoot",
                Some((2026, 10, 16)),
                st(88, 1_491_000_000, 88, 0, 0),
            ),
            proj(
                "Client Work",
                "2026.10.10 Marina Wedding",
                Some((2026, 10, 10)),
                st(382, 9_644_000_000, 382, 0, 0),
            ),
            proj(
                "Client Work",
                "MetroPowerlifting",
                None,
                st(3862, 97_558_000_000, 1002, 2860, 0),
            ),
        ],
    };
    let gym = Bucket {
        name: "Gym".into(),
        path: PathBuf::from("F:\\Gym"),
        loose: Stats::default(),
        projects: vec![
            proj(
                "Gym",
                "2026.10.31 H-TOWN SHOWDOWN",
                Some((2026, 10, 31)),
                st(34, 7_168_000_000, 23, 0, 11),
            ),
            proj(
                "Gym",
                "2026.10.21 220kg Deadlift",
                Some((2026, 10, 21)),
                st(6, 7_298_000_000, 0, 0, 6),
            ),
            proj(
                "Gym",
                "Gym Edit Footage",
                None,
                st(43, 34_534_000_000, 0, 0, 43),
            ),
        ],
    };
    let tree = Tree {
        root: PathBuf::from("F:\\"),
        buckets: vec![client, gym],
        loose: st(1, 97, 0, 0, 0),
    };
    let stats = tree.stats();
    s.drives = vec![DriveView {
        drive: Drive {
            letter: 'F',
            label: "Studio SSD".into(),
            serial: 0xF00D_CAFE,
            filesystem: "exFAT".into(),
            total_bytes: 3_700_000_000_000,
            free_bytes: 2_430_000_000_000,
            removable: false,
        },
        tree: Some(tree),
        progress: Progress {
            files: stats.files,
            bytes: stats.bytes,
            bucket_done: None,
        },
        status: ScanStatus::Done,
    }];
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixture_has_one_drive_with_two_buckets() {
        let mut s = State::default();
        fixture(&mut s);
        assert_eq!(s.drives.len(), 1);
        let tree = s.drives[0].tree.as_ref().unwrap();
        assert_eq!(tree.buckets.len(), 2);
        assert_eq!(tree.buckets[0].name, "Client Work");
        assert_eq!(s.drives[0].status, ScanStatus::Done);
        assert_eq!(tree.buckets[0].projects.len(), 6);
        assert_eq!(tree.buckets[1].name, "Gym");
        assert_eq!(tree.buckets[1].projects.len(), 3);
        assert_eq!(s.drives[0].drive.label, "Studio SSD");
        assert_eq!(s.total_files(), tree.stats().files);
    }

    #[test]
    fn setup_skips_enumeration_when_scene_populated_state() {
        let mut s = State::default();
        fixture(&mut s);
        let wake: rune::Waker = std::sync::Arc::new(|| {});
        setup(&mut s, wake);
        assert_eq!(s.drives.len(), 1);
        assert_eq!(s.drives[0].drive.label, "Studio SSD");
    }

    #[test]
    fn drain_applies_channel_messages_once() {
        let mut s = State::default();
        assert!(!drain(&mut s));
        s.drives.push(DriveView {
            drive: Drive {
                letter: 'F',
                label: "SSD".into(),
                serial: 9,
                filesystem: "exFAT".into(),
                total_bytes: 10,
                free_bytes: 5,
                removable: false,
            },
            tree: None,
            progress: Progress::default(),
            status: ScanStatus::Scanning,
        });
        let (tx, rx) = mpsc::channel();
        s.rx = Some(rx);
        tx.send((
            9,
            ScanMsg::Progress(Progress {
                files: 7,
                bytes: 70,
                bucket_done: None,
            }),
        ))
        .unwrap();
        assert!(drain(&mut s));
        assert_eq!(s.drives[0].progress.files, 7);
        assert!(!drain(&mut s));
    }

    #[test]
    fn progress_messages_update_counts_and_done_installs_the_tree() {
        let mut s = State::default();
        s.drives.push(DriveView {
            drive: Drive {
                letter: 'F',
                label: "SSD".into(),
                serial: 42,
                filesystem: "exFAT".into(),
                total_bytes: 10,
                free_bytes: 5,
                removable: false,
            },
            tree: None,
            progress: Progress::default(),
            status: ScanStatus::Scanning,
        });
        apply(
            &mut s,
            42,
            ScanMsg::Progress(Progress {
                files: 500,
                bytes: 1000,
                bucket_done: None,
            }),
        );
        assert_eq!(s.drives[0].progress.files, 500);
        assert_eq!(s.drives[0].status, ScanStatus::Scanning);

        let tree = Tree {
            root: PathBuf::from("F:\\"),
            buckets: Vec::new(),
            loose: Stats::default(),
        };
        apply(&mut s, 42, ScanMsg::Done(tree));
        assert_eq!(s.drives[0].status, ScanStatus::Done);
        assert!(s.drives[0].tree.is_some());
        assert_eq!(s.drives[0].progress.files, 0);

        apply(&mut s, 42, ScanMsg::Failed("boom".into()));
        assert_eq!(s.drives[0].status, ScanStatus::Failed("boom".into()));
    }

    #[test]
    fn messages_for_unknown_serials_are_ignored() {
        let mut s = State::default();
        assert!(!apply(&mut s, 7, ScanMsg::Progress(Progress::default())));
        assert!(s.drives.is_empty());
    }

    #[test]
    fn drain_is_false_when_the_only_message_is_for_an_unknown_serial() {
        let mut s = State::default();
        let (tx, rx) = mpsc::channel();
        s.rx = Some(rx);
        tx.send((7, ScanMsg::Progress(Progress::default())))
            .unwrap();
        assert!(!drain(&mut s));
    }
}
