//! DriveViewer: the Rune app crate. Everything that knows about Rune lives here.

pub mod cache_ops;
pub mod format;
pub mod info;
pub mod previews;
pub mod project;
pub mod state;
pub mod theme;
pub mod view;

pub use info::{InfoMsg, ProjectInfo};
pub use project::{Group, ProjectModel, View};
pub use state::{
    DriveView, ScanStatus, State, ThumbState, close_project, fixture, open_project, open_starred,
    plan_previews, poll, setup, show_more_in,
};
pub use view::view;

use rune::AppSpec;

pub fn spec() -> AppSpec<State> {
    AppSpec::<State> {
        fonts: theme::FONTS,
        families: theme::FAMILIES,
        min_size: Some((960.0, 600.0)),
        setup: Some(setup),
        poll: Some(poll),
        scenes: &[("fixture", fixture)],
        ..AppSpec::new("DriveViewer", (1440.0, 900.0), State::default, view)
    }
}
