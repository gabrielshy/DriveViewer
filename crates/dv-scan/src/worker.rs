use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::thread::{self, JoinHandle};

use crate::tree::{Progress, Tree, scan};

#[derive(Debug)]
pub enum ScanMsg {
    Progress(Progress),
    Done(Tree),
    Failed(String),
}

/// Called after each message so a UI can poll. Rune's `Waker` is this exact type.
pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// Scans `root` on a new thread. Every `Progress`, then one `Done` or `Failed`, goes to `tx`,
/// and `wake` runs after each send. The thread name shows in profilers and panics.
pub fn scan_in_background(root: PathBuf, tx: Sender<ScanMsg>, wake: Wake) -> JoinHandle<()> {
    thread::Builder::new()
        .name(format!("dv-scan {}", root.display()))
        .spawn(move || {
            // `wake` is an `Arc<dyn Fn()>`, which is not itself callable: deref it first.
            let send = |msg: ScanMsg| {
                if tx.send(msg).is_ok() {
                    (*wake)();
                }
            };
            let result = scan(&root, &mut |p| send(ScanMsg::Progress(p)));
            match result {
                Ok(tree) => send(ScanMsg::Done(tree)),
                Err(e) => send(ScanMsg::Failed(format!("{}: {e}", root.display()))),
            }
        })
        .expect("spawn scan thread")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;

    #[test]
    fn worker_sends_progress_then_done_and_wakes_each_time() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("Gym/2026.01.31 Meet")).unwrap();
        fs::write(dir.path().join("Gym/2026.01.31 Meet/a.jpg"), b"x").unwrap();

        let wakes = Arc::new(AtomicUsize::new(0));
        let w = wakes.clone();
        let wake: Wake = Arc::new(move || {
            w.fetch_add(1, Ordering::SeqCst);
        });
        let (tx, rx) = mpsc::channel();
        let handle = scan_in_background(dir.path().to_path_buf(), tx, wake);
        handle.join().unwrap();

        let msgs: Vec<ScanMsg> = rx.try_iter().collect();
        assert!(matches!(
            msgs[0],
            ScanMsg::Progress(Progress {
                bucket_done: Some(_),
                ..
            })
        ));
        let ScanMsg::Done(tree) = msgs.last().unwrap() else {
            panic!("last message is Done")
        };
        assert_eq!(tree.buckets[0].name, "Gym");
        assert_eq!(wakes.load(Ordering::SeqCst), msgs.len());
    }

    #[test]
    fn worker_reports_failure_for_missing_root() {
        let (tx, rx) = mpsc::channel();
        let wake: Wake = Arc::new(|| {});
        scan_in_background(PathBuf::from("Z:/nope/nope"), tx, wake)
            .join()
            .unwrap();
        let msgs: Vec<ScanMsg> = rx.try_iter().collect();
        assert_eq!(msgs.len(), 1);
        assert!(matches!(msgs[0], ScanMsg::Failed(_)));
    }
}
