//! The window: a 40 pt title band, the rail, and the content area with the Library.

pub mod card;
pub mod library;
pub mod rail;

use rune::{Color, Cx, El, ScrollSpec, col, row, text};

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
        .child(
            library::library(s)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .grow(1.0)
                .min_h(0.0),
        );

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
