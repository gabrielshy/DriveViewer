//! The window: a 40 pt title band, the rail, and the content area with the Library, a
//! project, the Starred, Colors or Storage screen, and the collage tray under some of them.

pub mod card;
pub mod colors;
pub mod library;
pub mod project;
pub mod rail;
pub mod settings;
pub mod starred;
pub mod storage;

use rune::{Color, Cx, El, ScrollSpec, col, row, text};
use rune_kit::{ScrollBar, ScrollBarStyle};

use crate::project::View;
use crate::state::State;
use crate::theme::{self, palette};

pub const TITLEBAR_HEIGHT: f32 = 40.0;
pub const RAIL_WIDTH: f32 = 240.0;

pub fn view(s: &State, cx: &mut Cx<State>) -> El {
    let p = palette();
    cx.caption_color(Color::WHITE);
    let insets = cx.chrome_insets();

    let titlebar = row()
        .key("titlebar")
        .w_full()
        .h(TITLEBAR_HEIGHT)
        .fill(p.panel)
        .center_y()
        .window_drag()
        .pl(insets.leading + 14.0)
        .pr(insets.trailing + 14.0)
        .gap(8.0)
        .child(text("DriveViewer").font(theme::UI_MED).color(p.text2));

    let content = col()
        .key("content")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .fill(p.bg)
        .child(screen(s));

    col()
        .key("root")
        .w_full()
        .h_full()
        .fill(p.bg)
        .child(titlebar)
        .child(
            row()
                .grow(1.0)
                .min_h(0.0)
                .w_full()
                .child(rail::rail(s))
                .child(content),
        )
}

/// The scroll bar every scrolling screen wears: a pill over the page's right edge, shown while
/// the pointer is over the page and the content overflows. Drag it, or press the track to page.
pub fn scroll_bar_style() -> ScrollBarStyle {
    let p = crate::theme::palette();
    ScrollBarStyle::native(p.scroll_thumb, p.muted)
        .inside()
        .width(6.0)
        .hover_width(10.0)
}

/// The content area's screen for `s.view`. The Project screen scrolls inside itself, beside
/// its fixed details rail; the others scroll whole.
fn screen(s: &State) -> El {
    let scrolled = |e: El| {
        e.scroll(ScrollSpec {
            stick_bottom: false,
        })
        .grow(1.0)
        .min_h(0.0)
        .scroll_bar_styled(scroll_bar_style())
    };
    let body = match &s.view {
        View::Project { .. } => match s.project {
            Some(_) => project::project(s),
            None => scrolled(library::library(s)),
        },
        View::Starred => scrolled(starred::starred(s)),
        View::Colors => scrolled(colors::colors(s)),
        View::Storage { .. } => scrolled(storage::storage(s)),
        View::Settings => scrolled(settings::settings(s)),
        View::Library => scrolled(library::library(s)),
    };
    // The collage tray stays under the screen, outside its scroll.
    if colors::tray_shows(s) {
        col()
            .grow(1.0)
            .min_h(0.0)
            .w_full()
            .child(body)
            .child(colors::tray(s))
    } else {
        body
    }
}
