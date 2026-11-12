//! DriveViewer: the Rune app crate. Everything that knows about Rune lives here.

pub mod cache_ops;
pub mod colors;
pub mod format;
pub mod info;
pub mod previews;
pub mod project;
pub mod shell;
pub mod state;
pub mod storage;
pub mod theme;
pub mod view;

pub use info::{InfoMsg, ProjectInfo};
pub use project::{Group, ProjectModel, View};
pub use state::{
    DriveView, ScanStatus, State, ThumbState, apply_hash, fixture, go_library, open_project,
    open_starred, open_storage, plan_previews, poll, run_compare, setup, show_more_in,
    start_hashing,
};
pub use storage::{HkKind, StorageModel, TreemapCell, TreemapColumn, treemap};
pub use view::view;

use rune::{AppSpec, Key, KeyEvent, Tx};

pub fn spec() -> AppSpec<State> {
    AppSpec::<State> {
        fonts: theme::FONTS,
        families: theme::FAMILIES,
        min_size: Some((960.0, 600.0)),
        setup: Some(setup),
        poll: Some(poll),
        on_key: Some(on_key),
        scenes: &[
            ("fixture", fixture),
            ("fixture-project", fixture_project),
            ("fixture-storage", fixture_storage),
        ],
        ..AppSpec::new("DriveViewer", (1440.0, 900.0), State::default, view)
    }
}

/// Escape leaves a project, the Starred screen or the Storage screen for the Library.
pub fn on_key(s: &mut State, ev: &KeyEvent, _tx: &mut Tx) -> bool {
    if ev.key == Key::Escape && s.view != View::Library {
        go_library(s);
        true
    } else {
        false
    }
}

/// The fixture with Dance Night open and one file starred, so the starred strip shows.
/// `--scene fixture-project` draws it.
pub fn fixture_project(s: &mut State) {
    fixture(s);
    state::toggle_star(
        s,
        0xF00D_CAFE,
        std::path::Path::new("Client Work\\2026.10.24 Dance Night\\RAW\\DSC02.ARW"),
    );
    open_project(
        s,
        0xF00D_CAFE,
        std::path::Path::new("F:\\Client Work\\2026.10.24 Dance Night"),
    );
}

/// The fixture on the Storage screen. `--scene fixture-storage` draws it.
pub fn fixture_storage(s: &mut State) {
    fixture(s);
    open_storage(s, 0xF00D_CAFE);
}
