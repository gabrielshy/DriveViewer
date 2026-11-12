//! Drag files out of DriveViewer into another app (Explorer, Photoshop, DaVinci Resolve, a
//! browser) with an OLE drag carrying `CF_HDROP`.
//!
//! Only `DROPEFFECT_COPY` is ever offered, so a drop target can copy the files but never move
//! them: the app must not move or delete a source file.
//!
//! Set `DV_DRAG_TRACE=1` to trace the OLE calls on stderr.
//!
//! # Threading
//!
//! `DoDragDrop` runs its own modal loop until the drop, so it runs on a dedicated thread
//! (`dv-dragout`, `OleInitialize` = STA) and the UI thread keeps drawing. That thread first
//! calls `AttachThreadInput` to join the UI thread's input queue, which owns the mouse capture
//! taken by the press. Measured with `tests/acceptance/dragout.ps1` (synthesized `SendInput`
//! press, move and release onto Explorer, Windows 11):
//!
//! - without `AttachThreadInput`, `DoDragDrop` started but never called `QueryContinueDrag`
//!   and never returned: the mouse messages stayed in the UI thread's queue;
//! - with it, the drag tracked the pointer, Explorer pulled `CF_HDROP` and copied the file,
//!   and `DoDragDrop` returned `DRAGDROP_S_DROP` with `DROPEFFECT_COPY`.
//!
//! So the brief's fallback (running the drag on the UI thread through a subclassed window
//! message) was not needed.

mod data_object;
mod drop_source;

use std::path::PathBuf;

/// How a drag ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DragOutcome {
    /// A target accepted the drop and copied the files.
    Copied,
    /// Escape, a drop where no target accepted, or a target that refused.
    Cancelled,
    /// The drag could not start (no paths, a missing file, an OLE error).
    Failed(String),
}

/// Starts an OLE drag of `paths` and returns at once; `on_done` runs once with the outcome, on
/// the drag thread. Call it from the UI thread while the left mouse button is held (from a drag
/// handler's move phase). An empty list or a path that does not exist gives `Failed` without
/// starting a drag.
pub fn drag_files(paths: Vec<PathBuf>, on_done: impl FnOnce(DragOutcome) + Send + 'static) {
    let paths = match checked(paths) {
        Ok(paths) => paths,
        Err(why) => return on_done(DragOutcome::Failed(why)),
    };
    // SAFETY: GetCurrentThreadId has no preconditions.
    let ui_thread = unsafe { windows::Win32::System::Threading::GetCurrentThreadId() };
    let spawned = std::thread::Builder::new()
        .name("dv-dragout".into())
        .spawn(move || on_done(run_drag(&paths, ui_thread)));
    if let Err(e) = spawned {
        trace(&format!("spawn failed: {e}"));
    }
}

/// The `CF_HDROP` block: a 20-byte `DROPFILES` header (`pFiles` = 20, `pt` = 0,0, `fNC` = 0,
/// `fWide` = 1), then each path as UTF-16LE with a NUL, then one more NUL. An empty list gives
/// the header and a double NUL.
pub fn hdrop_bytes(paths: &[PathBuf]) -> Vec<u8> {
    const HEADER: u32 = 20;
    let mut out = Vec::with_capacity(HEADER as usize + 4);
    out.extend_from_slice(&HEADER.to_le_bytes()); // pFiles
    out.extend_from_slice(&0i32.to_le_bytes()); // pt.x
    out.extend_from_slice(&0i32.to_le_bytes()); // pt.y
    out.extend_from_slice(&0i32.to_le_bytes()); // fNC
    out.extend_from_slice(&1i32.to_le_bytes()); // fWide
    for path in paths {
        for unit in path.as_os_str().to_string_lossy().encode_utf16() {
            out.extend_from_slice(&unit.to_le_bytes());
        }
        out.extend_from_slice(&[0, 0]);
    }
    if paths.is_empty() {
        out.extend_from_slice(&[0, 0]);
    }
    out.extend_from_slice(&[0, 0]);
    out
}

/// Absolute paths of files that exist, or why the drag cannot start.
fn checked(paths: Vec<PathBuf>) -> Result<Vec<PathBuf>, String> {
    if paths.is_empty() {
        return Err("no files to drag".into());
    }
    paths
        .into_iter()
        .map(|p| {
            if !p.exists() {
                return Err(format!("{} does not exist", p.display()));
            }
            std::path::absolute(&p).map_err(|e| format!("{}: {e}", p.display()))
        })
        .collect()
}

fn run_drag(paths: &[PathBuf], ui_thread: u32) -> DragOutcome {
    use windows::Win32::Foundation::{DRAGDROP_S_CANCEL, DRAGDROP_S_DROP};
    use windows::Win32::System::Com::IDataObject;
    use windows::Win32::System::Ole::{
        DROPEFFECT, DROPEFFECT_COPY, DoDragDrop, IDropSource, OleInitialize, OleUninitialize,
    };
    use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};

    // SAFETY: called once on this fresh thread, paired with OleUninitialize below.
    if let Err(e) = unsafe { OleInitialize(None) } {
        return DragOutcome::Failed(format!("OleInitialize: {e}"));
    }
    // SAFETY: GetCurrentThreadId has no preconditions.
    let me = unsafe { GetCurrentThreadId() };
    // Share the UI thread's input queue, which holds the mouse capture of the press (see the
    // crate docs: without this DoDragDrop never sees the mouse).
    // SAFETY: both ids are live threads of this process; detached again below.
    let attached = unsafe { AttachThreadInput(me, ui_thread, true) }.as_bool();
    trace(&format!(
        "drag thread {me}, ui thread {ui_thread}, attached {attached}"
    ));
    for p in paths {
        trace(&format!("path {}", p.display()));
    }

    let data: IDataObject = data_object::DataObject::new(hdrop_bytes(paths)).into();
    let source: IDropSource = drop_source::DropSource::default().into();
    let mut effect = DROPEFFECT(0);
    // SAFETY: both COM objects live across the call; `effect` is a valid out pointer.
    let hr = unsafe { DoDragDrop(&data, &source, DROPEFFECT_COPY, &mut effect) };
    trace(&format!("DoDragDrop -> {hr:?}, effect {}", effect.0));

    if attached {
        // SAFETY: undoes the attach above on the same pair of threads.
        unsafe {
            let _ = AttachThreadInput(me, ui_thread, false);
        }
    }
    drop((data, source));
    // SAFETY: pairs the successful OleInitialize above on this thread.
    unsafe { OleUninitialize() };

    if hr == DRAGDROP_S_DROP && effect.contains(DROPEFFECT_COPY) {
        DragOutcome::Copied
    } else if hr == DRAGDROP_S_DROP || hr == DRAGDROP_S_CANCEL {
        DragOutcome::Cancelled
    } else {
        DragOutcome::Failed(format!("DoDragDrop: {hr:?}"))
    }
}

/// `eprintln!` when `DV_DRAG_TRACE` is set.
pub(crate) fn trace(message: &str) {
    if std::env::var_os("DV_DRAG_TRACE").is_some() {
        eprintln!("dv-dragout: {message}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u32_at(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
    }

    fn wide(s: &str) -> Vec<u8> {
        s.encode_utf16().flat_map(|u| u.to_le_bytes()).collect()
    }

    #[test]
    fn header_is_twenty_bytes_wide_with_files_at_twenty() {
        let b = hdrop_bytes(&[PathBuf::from(r"C:\a.jpg")]);
        assert_eq!(u32_at(&b, 0), 20, "pFiles");
        assert_eq!(u32_at(&b, 4), 0, "pt.x");
        assert_eq!(u32_at(&b, 8), 0, "pt.y");
        assert_eq!(u32_at(&b, 12), 0, "fNC");
        assert_eq!(u32_at(&b, 16), 1, "fWide");
        assert_eq!(
            std::mem::size_of::<windows::Win32::UI::Shell::DROPFILES>(),
            20
        );
    }

    #[test]
    fn paths_are_utf16_each_nul_terminated_then_one_more_nul() {
        let paths = [PathBuf::from(r"C:\a.jpg"), PathBuf::from(r"D:\b\c.ARW")];
        let b = hdrop_bytes(&paths);
        let mut want = wide(r"C:\a.jpg");
        want.extend([0, 0]);
        want.extend(wide(r"D:\b\c.ARW"));
        want.extend([0, 0, 0, 0]);
        assert_eq!(&b[20..], &want[..]);
    }

    #[test]
    fn spaces_and_commas_pass_through_unchanged() {
        let p = PathBuf::from(r"F:\Dance Night, day 2\DSC 0001.ARW");
        let b = hdrop_bytes(std::slice::from_ref(&p));
        let mut want = wide(r"F:\Dance Night, day 2\DSC 0001.ARW");
        want.extend([0, 0, 0, 0]);
        assert_eq!(&b[20..], &want[..]);
    }

    #[test]
    fn empty_list_is_header_and_double_nul() {
        let b = hdrop_bytes(&[]);
        assert_eq!(b.len(), 24);
        assert_eq!(&b[20..], &[0, 0, 0, 0]);
    }

    #[test]
    fn empty_or_missing_paths_fail_without_a_drag() {
        let (tx, rx) = std::sync::mpsc::channel();
        let t = tx.clone();
        drag_files(vec![], move |o| t.send(o).unwrap());
        assert!(matches!(rx.recv().unwrap(), DragOutcome::Failed(_)));
        let dir = tempfile::tempdir().unwrap();
        drag_files(vec![dir.path().join("nope.jpg")], move |o| {
            tx.send(o).unwrap()
        });
        assert!(matches!(rx.recv().unwrap(), DragOutcome::Failed(_)));
    }
}
