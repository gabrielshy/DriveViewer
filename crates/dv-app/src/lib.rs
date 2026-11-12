//! DriveViewer: the Rune app crate. Everything that knows about Rune lives here.

pub mod cache_ops;
pub mod collage;
pub mod colors;
pub mod format;
pub mod info;
pub mod logging;
pub mod previews;
pub mod project;
pub mod settings;
pub mod shell;
pub mod state;
pub mod storage;
pub mod theme;
pub mod view;

pub use collage::Collage;
pub use info::{InfoMsg, ProjectInfo};
pub use project::{Group, ProjectModel, View};
pub use state::{
    DriveView, ScanStatus, State, ThumbState, apply_hash, fixture, fixture_colors, go_library,
    open_colors, open_project, open_starred, open_storage, plan_previews, poll, run_color_query,
    run_compare, setup, show_more_in, start_hashing,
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
            ("fixture-colors", fixture_colors_scene),
        ],
        ..AppSpec::new("DriveViewer", (1440.0, 900.0), State::default, view)
    }
}

/// Escape leaves a project, the Starred, Colors or Storage screen for the Library.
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

/// The fixture with a synthetic color index, one photo in the collage, on the Colors screen.
/// `--scene fixture-colors` draws it.
pub fn fixture_colors_scene(s: &mut State) {
    fixture(s);
    fixture_colors(s);
    s.collage.add(
        0xF00D_CAFE,
        std::path::Path::new(
            "Client Work\\2026.10.10 Marina Wedding\\2026.10.10 Marina Wedding-1.jpg",
        ),
        1,
    );
    // Tolerance segment 3: tight enough that the twelve synthetic photos split by hue.
    s.color_query.tolerance = 0.12;
    open_colors(s);
}
