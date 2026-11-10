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
                .child(text("Waiting for a drive").font(theme::TITLE).color(p.text))
                .child(
                    text("Plug in a card or an SSD. It appears here within a couple of seconds.")
                        .font(theme::UI)
                        .color(p.text2)
                        .wrap(),
                ),
        );
    }

    for d in &s.drives {
        let serial = d.drive.serial;
        let status = match d.status {
            ScanStatus::Scanning => "Scanning",
            ScanStatus::Disconnected => "Disconnected",
            ScanStatus::Failed(_) => "Could not read",
            ScanStatus::Done => "",
        };
        let name = if d.drive.label.is_empty() {
            format!("Drive {}", d.drive.letter)
        } else {
            d.drive.label.clone()
        };
        let mut head = row()
            .key(format!("drive-head-{serial:08X}"))
            .items_end()
            .gap(14.0)
            .child(text(name).font(theme::H1).color(p.text))
            .child(
                text(format!("{}:", d.drive.letter))
                    .font(theme::MONO)
                    .color(p.muted),
            )
            .child(
                text(format!(
                    "{} of {}",
                    format::bytes(d.drive.used_bytes()),
                    format::bytes(d.drive.total_bytes)
                ))
                .font(theme::MONO)
                .color(p.muted),
            );
        if !status.is_empty() {
            head = head.child(text(status).font(theme::UI).color(p.text2));
        }
        let mut set = col()
            .key(format!("drive-set-{serial:08X}"))
            .w_full()
            .gap(28.0)
            .child(head);

        match (&d.tree, &d.status) {
            (Some(tree), _) => {
                if tree.buckets.is_empty() {
                    set = set.child(
                        text(format!("No project folders on {}:", d.drive.letter))
                            .font(theme::UI)
                            .color(p.text2),
                    );
                }
                for b in &tree.buckets {
                    set = set.child(shelf(s, serial, b));
                }
            }
            (None, ScanStatus::Failed(e)) => {
                set = set.child(
                    text(format!("Could not read {}: {e}", d.drive.letter))
                        .font(theme::UI)
                        .color(p.text2),
                );
            }
            (None, ScanStatus::Disconnected) => {}
            (None, _) => {
                set = set.child(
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
        if d.status == ScanStatus::Disconnected {
            set = set.opacity(0.45);
        }
        page = page.child(set);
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
