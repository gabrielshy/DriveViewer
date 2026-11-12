//! The Colors screen (picker, the drives' palette, results) and the collage tray, which also
//! sits under the Project and Starred screens while it holds files.

use std::path::Path;

use rune::{Drag, El, SurfaceFit, TextEdit, Tx, col, el, row, text, text_input};

use crate::colors::{name_for, parse_hex};
use crate::format;
use crate::project::View;
use crate::state::{
    COLOR_THUMBS, State, ThumbState, apply_hex, collage_paths_text, drag_phase, set_main_only,
    set_query_color, set_tolerance, show_more_colors, tolerance_level,
};
use crate::theme::{self, RADIUS_CARD, RADIUS_CONTROL, palette};

use super::project::{TileAt, TileSpec, button, columns, grid, tile};

/// Tray thumbnails shown; the rest are counted.
const TRAY_ITEMS: usize = 12;

fn hex_edit(s: &mut State) -> &mut TextEdit {
    &mut s.color_hex
}

/// "red" to "Red".
fn capitalized(name: &str) -> String {
    let mut c = name.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

/// "F:", "F: and E:", "F:, E: and G:".
fn letters_phrase(letters: &[String]) -> String {
    match letters {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

fn label(t: &str) -> El {
    text(t.to_string()).font(theme::UI).color(palette().muted)
}

/// A labelled picker control; every control row is 36 pt tall, so the labels line up.
fn control(name: &str, body: El) -> El {
    col()
        .gap(6.0)
        .child(label(name))
        .child(body.h(36.0).center_y())
}

/// The picker: the chosen color's swatch, the hex field, ten tolerance segments and the mode.
fn picker(s: &State) -> El {
    let p = palette();
    let q = &s.color_query;
    let swatch = el()
        .key("color-swatch")
        .label("The chosen color")
        .w(56.0)
        .h(56.0)
        .radius(RADIUS_CONTROL)
        .fill(theme::lab(q.lab))
        .border(1.0, p.border);

    let valid = parse_hex(&s.color_hex.text).is_some();
    let hex = text_input(&s.color_hex, theme::MONO)
        .key("color-hex")
        .label("Hex color")
        .single_line()
        .w(110.0)
        .px(10.0)
        .py(8.0)
        .radius(RADIUS_CONTROL)
        .fill(p.bg)
        .border(1.0, if valid { p.border } else { p.text2 })
        .color(p.text)
        .caret(p.accent, p.accent_border)
        .placeholder("#rrggbb", p.muted)
        .on_edit(hex_edit)
        .on_submit(|s: &mut State, _tx: &mut Tx| {
            apply_hex(s);
        });

    let level = tolerance_level(q);
    let mut segments = row().gap(3.0).center_y();
    for n in 1..=10u32 {
        let lit = n <= level;
        segments = segments.child(
            el().key(format!("tol-{n}"))
                .role("button")
                .label(format!("Tolerance {n} of 10"))
                .w(14.0)
                .h(22.0)
                .radius(2.0)
                .fill(if lit { p.accent } else { p.border })
                .hover(if lit { p.accent } else { p.raised })
                .on_press(move |s: &mut State| set_tolerance(s, n)),
        );
    }

    let mode = |key: &'static str, t: &'static str, main: bool| {
        let on = q.main_only == main;
        let (fill, border, ink) = if on {
            (p.accent_bg, p.accent_border, p.accent)
        } else {
            (p.raised, p.border, p.text2)
        };
        let b = row()
            .key(key)
            .role("button")
            .label(t)
            .h(30.0)
            .px(12.0)
            .center_y()
            .radius(RADIUS_CONTROL)
            .fill(fill)
            .border(1.0, border)
            .child(text(t).font(theme::UI).color(ink))
            .on_press(move |s: &mut State| set_main_only(s, main));
        if on { b } else { b.hover(p.card) }
    };

    row()
        .key("color-picker")
        .gap(28.0)
        .center_y()
        .padding(16.0)
        .radius(RADIUS_CARD)
        .fill(p.card)
        .border(1.0, p.border)
        .child(swatch)
        .child(control(
            if valid { "Hex" } else { "Hex, as #rrggbb" },
            row().child(hex),
        ))
        .child(control(
            "Tolerance",
            row()
                .gap(10.0)
                .child(segments)
                .child(text(format!("{level}/10")).font(theme::MONO).color(p.muted)),
        ))
        .child(control(
            "Match",
            row()
                .gap(6.0)
                .child(mode("mode-main", "Main color", true))
                .child(mode("mode-any", "Any shade", false)),
        ))
}

/// "What your drives look like": the index's palette, darkest first; a press searches it.
fn palette_strip(s: &State) -> El {
    let p = palette();
    let head = text("What your drives look like")
        .font(theme::UI_STRONG)
        .color(p.text);
    if s.palette.is_empty() {
        return col().gap(12.0).child(head).child(
            text("The palette appears once previews settle.")
                .font(theme::UI)
                .color(p.text2),
        );
    }
    let mut strip = row().gap(6.0).w_full();
    for (i, lab) in s.palette.iter().copied().enumerate() {
        let chosen = lab == s.color_query.lab;
        strip = strip.child(
            el().key(format!("pal-{i}"))
                .role("button")
                .label(format!("Search {}", name_for(lab)))
                .grow(1.0)
                .max_w(56.0)
                .h(32.0)
                .radius(RADIUS_CONTROL)
                .fill(theme::lab(lab))
                .border(
                    if chosen { 2.0 } else { 1.0 },
                    if chosen { p.accent } else { p.border },
                )
                .on_press(move |s: &mut State| set_query_color(s, lab, false)),
        );
    }
    col().gap(12.0).child(head).child(strip)
}

/// The results: header, grid of tiles, "Show all", or an empty state.
fn results(s: &State) -> El {
    let p = palette();
    let empty = |t: &'static str| {
        text(t)
            .key("colors-empty")
            .font(theme::UI)
            .color(p.text2)
            .wrap()
    };
    if s.color_index.is_empty() {
        return empty("Colors appear as previews finish.");
    }
    if s.color_hits.is_empty() {
        return empty("No photo is led by this color. Raise the tolerance or switch to any shade.");
    }
    let n = s.color_hits.len();
    let name = capitalized(name_for(s.color_query.lab));
    let noun = if n == 1 { "photo" } else { "photos" };
    // Letters of the drives with results, in rail order.
    let letters: Vec<String> = s
        .drives
        .iter()
        .filter(|d| s.color_hits.iter().any(|r| r.hit.serial == d.drive.serial))
        .map(|d| format!("{}:", d.drive.letter))
        .collect();
    let head = row()
        .gap(12.0)
        .items_end()
        .child(
            text(format!(
                "{name} leads in {} {noun}",
                format::count(n as u64)
            ))
            .key("colors-count")
            .font(theme::UI_STRONG)
            .color(p.text),
        )
        .child(
            text(format!(
                "Across {}, closest first",
                letters_phrase(&letters)
            ))
            .font(theme::UI)
            .color(p.muted),
        );

    // Bounded: the grid builds at most `COLOR_THUMBS` tiles per frame however many hits.
    let shown = s.color_shown.min(COLOR_THUMBS).min(n);
    let mut tiles = Vec::with_capacity(shown);
    for r in &s.color_hits[..shown] {
        let Some(root) = s
            .drives
            .iter()
            .find(|d| d.drive.serial == r.hit.serial)
            .and_then(|d| d.tree.as_ref())
            .map(|t| t.root.as_path())
        else {
            continue;
        };
        let at = TileAt {
            serial: r.hit.serial,
            root,
            project_rel: r.project_rel.as_deref().unwrap_or(Path::new("")),
        };
        tiles.push(tile(
            s,
            &TileSpec {
                caption: Some(format!("{} / {}", r.bucket, r.project)),
                stem: "cres-",
                star: r.project_rel.is_some(),
                colors: Some(&r.slots),
                ..TileSpec::new(&at, &r.file)
            },
        ));
    }
    let mut out = col()
        .w_full()
        .gap(16.0)
        .child(head)
        .child(grid(tiles, columns(0.0)));
    if shown < n.min(COLOR_THUMBS) {
        out = out.child(
            text("Show more")
                .key("colors-show-more")
                .role("button")
                .font(theme::UI_MED)
                .color(p.text2)
                .on_press(|s: &mut State| show_more_colors(s)),
        );
    } else if shown < n {
        out = out.child(
            text(format!(
                "The closest {} are shown. Narrow the tolerance to see a tighter set.",
                format::count(shown as u64)
            ))
            .key("colors-capped")
            .font(theme::UI)
            .color(p.muted)
            .wrap(),
        );
    }
    out
}

/// The Colors screen's scrolling content (the tray sits under it, outside the scroll).
pub fn colors(s: &State) -> El {
    let p = palette();
    let head = col()
        .gap(8.0)
        .child(text("Colors").font(theme::H1).color(p.text))
        .child(
            text("Pick a color to find the photos it leads, on every drive at once, from the previews already made.")
                .font(theme::UI)
                .color(p.text2)
                .wrap(),
        );
    col()
        .key("colors-view")
        .w_full()
        .padding(32.0)
        .gap(28.0)
        .child(head)
        .child(picker(s))
        .child(palette_strip(s))
        .child(results(s))
}

/// The six-dot grip: two columns of three small squares.
fn grip(color: rune::Color) -> El {
    let column = || {
        col()
            .gap(2.0)
            .child(el().w(3.0).h(3.0).fill(color))
            .child(el().w(3.0).h(3.0).fill(color))
            .child(el().w(3.0).h(3.0).fill(color))
    };
    row().gap(2.0).child(column()).child(column())
}

/// The collage tray: title and totals, the drag handle, Copy paths and Clear, then the first
/// `TRAY_ITEMS` thumbnails.
pub fn tray(s: &State) -> El {
    let p = palette();
    let n = s.collage.len();
    let has = n > 0;
    let noun = if n == 1 { "photo" } else { "photos" };
    let offline = n - s.collage.online_count(s);
    // The bytes count only connected drives' files, so the offline ones are named apart.
    let offline_part = if offline > 0 {
        format!(" ({} offline)", format::count(offline as u64))
    } else {
        String::new()
    };
    let totals = format!(
        "{} {noun}{offline_part} · {}",
        format::count(n as u64),
        format::bytes(s.collage.bytes(s))
    );

    // Neutral styling: the accent is reserved for selection, stars, scan progress and nav.
    let ink = if has { p.text } else { p.muted };
    let note = s.drag_note();
    let handle_text = note
        .as_deref()
        .unwrap_or("Drag into Canva, Photoshop or Resolve")
        .to_string();
    let mut handle = row()
        .key("tray-drag")
        .role("button")
        .label("Drag the collage into another app")
        .h(32.0)
        .px(12.0)
        .gap(10.0)
        .center_y()
        .radius(RADIUS_CONTROL)
        .fill(p.raised)
        .border(1.0, p.border)
        .child(grip(ink))
        .child(
            text(handle_text)
                .key("tray-note")
                .font(theme::UI_MED)
                .color(ink),
        );
    handle = if has {
        handle.on_drag(|s: &mut State, d: &mut Drag, _tx: &mut Tx| {
            drag_phase(s, d.phase, d.dx, d.dy, |s| s.collage.absolute_paths(s));
        })
    } else {
        handle.disabled(true).opacity(0.6)
    };

    let mut copy = button("tray-copy", "Copy paths", has);
    if has {
        copy = copy.on_press_tx(|s: &mut State, tx: &mut Tx| {
            let paths = collage_paths_text(s);
            if !paths.is_empty() {
                tx.copy(paths.clone());
                s.copied_paths = Some(paths);
            }
        });
    }
    let mut clear = button("tray-clear", "Clear", has);
    if has {
        clear = clear.on_press(|s: &mut State| s.collage.clear());
    }

    let top = row()
        .w_full()
        .gap(12.0)
        .center_y()
        .child(text("Collage").font(theme::UI_STRONG).color(p.text))
        .child(
            text(totals)
                .key("tray-count")
                .font(theme::MONO)
                .color(p.muted),
        )
        .child(el().grow(1.0).min_w(0.0))
        .child(
            text("Files are handed over as copies, never moved.")
                .font(theme::UI)
                .color(p.muted)
                .truncate()
                .min_w(0.0),
        )
        .child(handle)
        .child(copy)
        .child(clear);

    let items = if has {
        let mut r = row().gap(6.0).center_y();
        for (i, (serial, rel)) in s.collage.items().iter().take(TRAY_ITEMS).enumerate() {
            let base = el()
                .key(format!("tray-item-{i}"))
                .w(64.0)
                .h(44.0)
                .radius(RADIUS_CONTROL)
                .clip_rounded(RADIUS_CONTROL);
            r = r.child(match s.thumbs.get(&(*serial, rel.clone())) {
                Some(ThumbState::Ready(img)) => base
                    .fill(p.tile_a)
                    .pixels_fit(img.pixels(), SurfaceFit::Fill),
                Some(ThumbState::Pending) => base.fill(p.tile_b),
                _ => base.fill(p.tile_a),
            });
        }
        if n > TRAY_ITEMS {
            r = r.child(
                text(format!("+{}", format::count((n - TRAY_ITEMS) as u64)))
                    .font(theme::MONO)
                    .color(p.muted),
            );
        }
        r
    } else {
        row().h(44.0).center_y().child(
            text("Press + on a photo to add it here.")
                .font(theme::UI)
                .color(p.text2),
        )
    };

    col()
        .key("tray")
        .w_full()
        .fill(p.panel)
        .border_sides([1.0, 0.0, 0.0, 0.0], p.border)
        .px(32.0)
        .py(14.0)
        .gap(12.0)
        .child(top)
        .child(items)
}

/// True when the tray shows under the screen for `view`: always on Colors, and on the Project
/// and Starred screens while the collage holds files.
pub fn tray_shows(s: &State) -> bool {
    match s.view {
        View::Colors => true,
        View::Project { .. } | View::Starred => !s.collage.is_empty(),
        View::Library | View::Storage { .. } | View::Settings => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drive_letters_read_as_a_phrase() {
        let l = |v: &[&str]| letters_phrase(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(l(&[]), "");
        assert_eq!(l(&["F:"]), "F:");
        assert_eq!(l(&["F:", "E:"]), "F: and E:");
        assert_eq!(l(&["F:", "E:", "G:"]), "F:, E: and G:");
        assert_eq!(capitalized("amber"), "Amber");
    }
}
