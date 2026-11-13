use rune::{El, col, el, row, text};

use crate::format;
use crate::project::View;
use crate::state::{
    DriveView, ScanStatus, State, go_library, open_colors, open_settings, open_starred,
    open_storage, storage_serial,
};
use crate::theme::{self, RADIUS_CARD, RADIUS_CONTROL, palette};

use super::RAIL_WIDTH;

pub fn rail(s: &State) -> El {
    let p = palette();
    let mut rail = col()
        .key("rail")
        .w(RAIL_WIDTH)
        .h_full()
        .fill(p.panel)
        .border_sides([0.0, 1.0, 0.0, 0.0], p.border)
        .padding(14.0)
        .gap(22.0);

    let mut drives = col().gap(8.0);
    for d in &s.drives {
        drives = drives.child(drive_card(d));
    }
    rail = rail.child(drives);

    // Starred files on connected drives: the same list the Starred screen shows.
    let stars: usize = s.visible_starred().count();
    // (library, starred, colors, storage) highlight.
    let (on_library, on_starred, on_colors, on_storage) = match s.view {
        View::Library | View::Project { .. } => (true, false, false, false),
        View::Starred => (false, true, false, false),
        View::Colors => (false, false, true, false),
        View::Storage { .. } => (false, false, false, true),
        View::Settings => (false, false, false, false),
    };
    let on_settings = s.view == View::Settings;
    let nav = col()
        .gap(2.0)
        .child(
            nav_item("nav-library", "Library", on_library, None)
                .on_press(|s: &mut State| go_library(s)),
        )
        .child(
            nav_item(
                "nav-starred",
                "Starred",
                on_starred,
                (stars > 0).then_some(stars),
            )
            .on_press(|s: &mut State| open_starred(s)),
        )
        .child(
            nav_item("nav-colors", "Colors", on_colors, None)
                .on_press(|s: &mut State| open_colors(s)),
        )
        .child(
            nav_item("nav-storage", "Storage", on_storage, None).on_press(|s: &mut State| {
                if let Some(serial) = storage_serial(s) {
                    open_storage(s, serial);
                }
            }),
        );
    rail = rail.child(nav);

    let files = s.total_files();
    let status = if s.drives.iter().any(|d| d.status == ScanStatus::Scanning) {
        format!("Scanning. {} files so far.", format::count(files))
    } else if s.drives.is_empty() {
        "Waiting for a drive.".to_string()
    } else {
        format!("{} files.", format::count(files))
    };
    rail.child(el().grow(1.0))
        .child(
            nav_item("nav-settings", "Settings", on_settings, None)
                .on_press(|s: &mut State| open_settings(s)),
        )
        .child(text(status).font(theme::MONO).color(p.muted).wrap())
}

fn drive_card(d: &DriveView) -> El {
    let p = palette();
    let used = d.drive.used_bytes();
    let frac = if d.drive.total_bytes > 0 {
        used as f32 / d.drive.total_bytes as f32
    } else {
        0.0
    };
    let label = if d.drive.label.is_empty() {
        format!("Drive {}", d.drive.letter)
    } else {
        d.drive.label.clone()
    };
    let bar = row()
        .w_full()
        .h(8.0)
        .radius(2.0)
        .fill(p.border)
        .child(el().grow(frac.max(0.01)).h(8.0).radius(2.0).fill(p.text2))
        .child(el().grow((1.0 - frac).max(0.0)));
    col()
        .key(format!("drive-{:08X}", d.drive.serial))
        .padding(12.0)
        .gap(10.0)
        .radius(RADIUS_CARD)
        .fill(p.card)
        .border(1.0, p.border)
        .child(
            row()
                .justify_between()
                .gap(8.0)
                .child(
                    text(label)
                        .font(theme::UI_MED)
                        .color(p.text)
                        .truncate()
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(
                    text(format!("{}:", d.drive.letter))
                        .font(theme::MONO)
                        .color(p.muted),
                ),
        )
        .child(bar)
        .child(
            row()
                .justify_between()
                .child(
                    text(format!("{} used", format::bytes(used)))
                        .font(theme::MONO)
                        .color(p.text2),
                )
                .child(
                    text(if d.status == ScanStatus::Disconnected {
                        "Disconnected".to_string()
                    } else {
                        format!("{} free", format::bytes(d.drive.free_bytes))
                    })
                    .font(theme::MONO)
                    .color(p.muted),
                ),
        )
}

fn nav_item(key: &'static str, label: &'static str, on: bool, count: Option<usize>) -> El {
    let p = palette();
    let (fill, ink) = if on {
        (p.accent_bg, p.accent)
    } else {
        (rune::Color::TRANSPARENT, p.text2)
    };
    let item = row()
        .key(key)
        .role("button")
        .label(label)
        .h(36.0)
        .px(10.0)
        .center_y()
        .radius(RADIUS_CONTROL)
        .fill(fill)
        .hover(p.raised)
        .justify_between()
        .child(text(label).font(theme::UI_MED).color(ink));
    match count {
        Some(n) => item.child(
            text(format::count(n as u64))
                .font(theme::MONO)
                .color(p.muted),
        ),
        None => item,
    }
}
