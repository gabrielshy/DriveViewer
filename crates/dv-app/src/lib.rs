//! DriveViewer: the Rune app crate. Everything that knows about Rune lives here.

pub mod format;
pub mod state;
pub mod theme;

pub use state::{State, fixture, poll, setup};

use rune::{AppSpec, Cx, El, col, oklch, text};

pub fn view(_s: &State, _cx: &mut Cx<State>) -> El {
    col()
        .w_full()
        .h_full()
        .center()
        .fill(oklch(0.18, 0.0, 0.0))
        .child(text("DriveViewer").color(oklch(0.93, 0.0, 0.0)))
}

pub fn spec() -> AppSpec<State> {
    AppSpec::new("DriveViewer", (1440.0, 900.0), State::default, view)
}
