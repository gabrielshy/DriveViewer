use dv_scan::Bucket;
use rune::{El, col, el, row, text};

use crate::format;
use crate::state::{ScanStatus, State};
use crate::theme::{self, palette};

use super::card::card;

const CARDS_PER_ROW: usize = 4;
const GAP: f32 = 20.0;

pub fn library(s: &State) -> El {
    let p = palette();
    let mut page = col().w_full().padding(32.0).gap(36.0);

    if s.drives.is_empty() {
        return page.child(
            col()
                .gap(8.0)
                .child(text("No drives to show").font(theme::TITLE).color(p.text))
                .child(text("Plug in a drive. DriveViewer lists every drive except the one Windows runs from.").font(theme::UI).color(p.text2).wrap()),
        );
    }

    for d in &s.drives {
        match (&d.tree, &d.status) {
            (Some(tree), _) => {
                if tree.buckets.is_empty() {
                    page = page.child(
                        text(format!("No project folders on {}:", d.drive.letter))
                            .font(theme::UI)
                            .color(p.text2),
                    );
                }
                for b in &tree.buckets {
                    page = page.child(shelf(s, d.drive.serial, b));
                }
            }
            (None, ScanStatus::Failed(e)) => {
                page = page.child(
                    text(format!("Could not read {}: {e}", d.drive.letter))
                        .font(theme::UI)
                        .color(p.text2),
                );
            }
            (None, _) => {
                page = page.child(
                    text(format!(
                        "Scanning {}:  {} files so far",
                        d.drive.letter,
                        format::count(d.progress.files)
                    ))
                    .font(theme::UI)
                    .color(p.text2),
                );
            }
        }
    }
    page
}

fn shelf(s: &State, serial: u32, b: &Bucket) -> El {
    let p = palette();
    let stats = b.stats();
    let meta = format!(
        "{} projects · {}",
        b.projects.len(),
        format::bytes(stats.bytes)
    );
    let header = row()
        .items_end()
        .gap(14.0)
        .pb(14.0)
        .child(text(b.name.clone()).font(theme::TITLE).color(p.text))
        .child(text(meta).font(theme::MONO).color(p.muted));

    let mut grid = col().gap(GAP);
    for chunk in b.projects.chunks(CARDS_PER_ROW) {
        let mut r = row().gap(GAP).w_full();
        for proj in chunk {
            r = r.child(card(s, serial, &b.name, proj));
        }
        for _ in chunk.len()..CARDS_PER_ROW {
            r = r.child(el().grow(1.0).min_w(0.0));
        }
        grid = grid.child(r);
    }

    col()
        .key(format!("shelf-{:08X}-{}", serial, b.name))
        .w_full()
        .child(header)
        .child(grid)
}
