//! Harness for `dv-dragout`: one element that starts an OLE file drag once the pointer travels
//! 6 pt from the press. The dragged file is created at startup in
//! `%TEMP%\dv-dragout-source\dv-dragout-test.txt`; drop it on an Explorer window to copy it there.
//!
//! `cargo run -p dv-app --example dragout` (set `DV_DRAG_TRACE=1` to trace the OLE calls).
//! `tests/acceptance/dragout.ps1` drives it with synthesized mouse input.

use std::path::PathBuf;
use std::sync::OnceLock;

use rune::tok::{self, type_};
use rune::{AppSpec, Cx, Drag, El, Phase, Tx, col, el, text};

/// The window title the acceptance script looks for.
const TITLE: &str = "DV dragout harness";
/// Travel from the press, in points, before the drag starts.
const THRESHOLD: f32 = 6.0;

static SOURCE: OnceLock<PathBuf> = OnceLock::new();

#[derive(Default)]
struct State {
    /// A drag already started for the current press.
    started: bool,
}

fn source_file() -> PathBuf {
    let dir = std::env::temp_dir().join("dv-dragout-source");
    std::fs::create_dir_all(&dir).expect("create the source folder");
    let file = dir.join("dv-dragout-test.txt");
    std::fs::write(&file, b"DriveViewer drag-out test file\r\n").expect("write the source file");
    file
}

fn on_drag(s: &mut State, d: &mut Drag, _: &mut Tx) {
    if std::env::var_os("DV_DRAG_TRACE").is_some() && d.phase != Phase::Move {
        eprintln!("dv-dragout example: {:?} dx {} dy {}", d.phase, d.dx, d.dy);
    }
    match d.phase {
        Phase::Down => s.started = false,
        Phase::Move => {
            if !s.started && (d.dx * d.dx + d.dy * d.dy).sqrt() > THRESHOLD {
                s.started = true;
                let file = SOURCE.get().expect("source file").clone();
                println!("dragout: start {}", file.display());
                dv_dragout::drag_files(vec![file], |outcome| {
                    println!("dragout: outcome {outcome:?}");
                });
            }
        }
        Phase::Up => s.started = false,
    }
}

fn view(_: &State, _: &mut Cx<State>) -> El {
    let t = tok::theme(true);
    let handle = el()
        .key("drag-me")
        .size(240.0, 96.0)
        .radius(12.0)
        .fill(tok::accent(0, true))
        .center()
        .on_drag(on_drag)
        .child(text("Drag me to Explorer").font(type_::TITLE).color(t.text));
    col().w_full().h_full().center().fill(t.bg).child(handle)
}

fn main() {
    let file = source_file();
    println!("dragout: source {}", file.display());
    SOURCE.set(file).expect("set once");
    rune::run(AppSpec {
        min_size: Some((400.0, 200.0)),
        ..AppSpec::new(TITLE, (400.0, 200.0), State::default, view)
    });
}
