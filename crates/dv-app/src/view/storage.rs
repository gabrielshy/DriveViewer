//! The Storage screen: a treemap of the drive by top-level folder and project on the left, and
//! a column of cards on the right: the largest folders, card-dump days that match a project
//! (with an inline Compare), duplicates that could be reclaimed, and housekeeping lists. The
//! app only reports; every list opens Explorer and nothing else.

use std::path::{Component, Path, PathBuf};

use dv_scan::{Date, Tree};
use rune::{El, col, el, row, text};

use crate::format;
use crate::shell;
use crate::state::{ScanStatus, State, open_project, open_storage, run_compare};
use crate::storage::{HkKind, StorageModel, TreemapCell};
use crate::theme::{self, RADIUS_CARD, RADIUS_CONTROL, palette};

use super::card::display_name_str;
use super::project::{find_project, path_id};

/// Height of the treemap.
pub const TREEMAP_HEIGHT: f32 = 560.0;
/// Width of the right column of cards.
pub const SIDE_WIDTH: f32 = 320.0;
/// A cell shows its name and bytes when it holds at least this share of the treemap.
pub const LABEL_SHARE: f32 = 0.015;
/// Duplicate groups listed before "Show all".
pub const RECLAIM_SHOWN: usize = 12;
/// Duplicate groups listed after "Show all"; the rest is one "and N more" line.
pub const RECLAIM_MAX: usize = 200;
/// Entries listed when a Housekeeping row is expanded.
pub const HK_SHOWN: usize = 20;

/// "2026-10-24", for keys and the overlap rows.
fn iso(d: Date) -> String {
    format!("{:04}-{:02}-{:02}", d.year, d.month, d.day)
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!(
        "{} {}",
        format::count(n as u64),
        if n == 1 { one } else { many }
    )
}

/// The `tm-` key of a treemap cell.
fn cell_key(serial: u32, cell: &TreemapCell) -> String {
    let project = cell.project.as_deref().unwrap_or("Loose files");
    let id = path_id(Path::new(&format!("{}/{project}", cell.bucket)));
    format!("tm-{serial:08X}-{id}")
}

/// The folder holding a file: "Client Work / Dance Night / RAW" (bucket, project by its display
/// name, then any subfolders); the bucket alone for a bucket's loose file; "Drive root" for a
/// file at the root.
fn place(rel: &Path) -> String {
    let comps: Vec<String> = rel
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    match comps.len() {
        0 | 1 => "Drive root".to_string(),
        2 => comps[0].clone(),
        n => {
            let mut parts = vec![comps[0].clone(), display_name_str(&comps[1])];
            parts.extend(comps[2..n - 1].iter().cloned());
            parts.join(" / ")
        }
    }
}

fn file_name(rel: &Path) -> String {
    rel.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| rel.display().to_string())
}

/// An Explorer text button: `folder` opens the path itself, otherwise Explorer opens its
/// parent with the file selected. Dimmed with no handler while the drive is disconnected.
fn open_button(key: String, label: &'static str, path: PathBuf, folder: bool, online: bool) -> El {
    let p = palette();
    let b = text(label)
        .key(key)
        .role("button")
        .label(label)
        .font(theme::UI_MED)
        .color(p.text2);
    if !online {
        return b.disabled(true).opacity(0.45);
    }
    b.on_press(move |_s: &mut State| {
        if folder {
            shell::open_folder(path.clone());
        } else {
            shell::reveal(path.clone());
        }
    })
}

/// A right-column card: a title and its body.
fn card(key: &'static str, title: &str) -> El {
    let p = palette();
    col()
        .key(key)
        .w_full()
        .padding(16.0)
        .gap(12.0)
        .radius(RADIUS_CARD)
        .fill(p.card)
        .border(1.0, p.border)
        .child(text(title.to_string()).font(theme::UI_STRONG).color(p.text))
}

fn note(t: impl Into<String>) -> El {
    let p = palette();
    text(t.into())
        .font(theme::UI)
        .color(p.text2)
        .wrap()
        .w_full()
}

pub fn storage(s: &State) -> El {
    let p = palette();
    let serial = match s.view {
        crate::project::View::Storage { serial } => serial,
        crate::project::View::Library
        | crate::project::View::Project { .. }
        | crate::project::View::Starred
        | crate::project::View::Colors
        | crate::project::View::Settings => 0,
    };
    let drive = s.drives.iter().find(|d| d.drive.serial == serial);
    let online = s.is_connected(serial);
    let tree = drive.and_then(|d| d.tree.as_ref());
    let model = s.storage.get(&serial);

    let mut head = col().gap(10.0).child(
        row()
            .gap(14.0)
            .items_end()
            .child(text("Storage").font(theme::H1).color(p.text))
            .child(
                text(drive.map_or_else(String::new, |d| {
                    if d.drive.label.is_empty() {
                        format!("Drive {}", d.drive.letter)
                    } else {
                        d.drive.label.clone()
                    }
                }))
                .font(theme::UI_MED)
                .color(p.text2),
            ),
    );

    let mut meta = row().gap(14.0).center_y();
    if let Some(m) = model {
        meta = meta.child(
            text(format!(
                "{} of {}",
                format::bytes(m.used),
                format::bytes(m.total)
            ))
            .font(theme::MONO)
            .color(p.text2),
        );
    }
    if let Some(t) = tree {
        let projects: usize = t.buckets.iter().map(|b| b.projects.len()).sum();
        meta = meta.child(
            text(format!(
                "{}, {}, {}",
                plural(t.buckets.len(), "folder", "folders"),
                plural(projects, "project", "projects"),
                plural(t.stats().files as usize, "file", "files"),
            ))
            .font(theme::UI)
            .color(p.muted),
        );
    }
    if !online {
        meta = meta.child(text("Disconnected").font(theme::UI).color(p.text2));
    }
    head = head.child(meta);

    // Drive chips: only when there is more than one connected drive with a tree to show.
    let choices: Vec<_> = s
        .drives
        .iter()
        .filter(|d| d.status != ScanStatus::Disconnected && d.tree.is_some())
        .collect();
    if choices.len() > 1 {
        let mut chips = row().gap(8.0).pt(4.0);
        for d in choices {
            let on = d.drive.serial == serial;
            let other = d.drive.serial;
            let label = if d.drive.label.is_empty() {
                format!("Drive {}", d.drive.letter)
            } else {
                format!("{} ({}:)", d.drive.label, d.drive.letter)
            };
            chips = chips.child(
                row()
                    .key(format!("storage-drive-{other:08X}"))
                    .role("button")
                    .label(label.clone())
                    .h(28.0)
                    .px(10.0)
                    .center_y()
                    .radius(RADIUS_CONTROL)
                    .fill(if on { p.accent_bg } else { p.raised })
                    .border(1.0, if on { p.accent_border } else { p.border })
                    .hover(p.card)
                    .on_press(move |s: &mut State| {
                        open_storage(s, other);
                    })
                    .child(
                        text(label)
                            .font(theme::UI)
                            .color(if on { p.accent } else { p.text2 }),
                    ),
            );
        }
        head = head.child(chips);
    }

    let page = col()
        .key("storage-view")
        .w_full()
        .padding(32.0)
        .gap(28.0)
        .child(head);

    let (Some(m), Some(t)) = (model, tree) else {
        return page.child(note("Scanning. Storage appears when the scan finishes."));
    };
    let root = t.root.as_path();

    let left = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(10.0)
        .child(treemap(s, m, t))
        .child(legend());
    let right = col()
        .w(SIDE_WIDTH)
        .gap(16.0)
        .child(largest_card(m))
        .child(overlap_card(m, root, online))
        .child(reclaim_card(s, m, root, online))
        .child(housekeeping_card(s, m, root, online));

    page.child(
        row()
            .w_full()
            .gap(24.0)
            .items_start()
            .child(left)
            .child(right),
    )
}

/// Columns are top-level folders sized by bytes; cells are their projects.
fn treemap(s: &State, m: &StorageModel, t: &Tree) -> El {
    let p = palette();
    let grays = p.treemap;
    let serial = m.serial;
    let map_width = rune::memo::layout_size("treemap").map(|[w, _]| w);
    let mut map = row().key("treemap").w_full().h(TREEMAP_HEIGHT).gap(2.0);
    for (ci, column) in m.columns.iter().enumerate() {
        let gray = grays[ci % grays.len()];
        let mut c = col()
            .key(format!(
                "tmcol-{serial:08X}-{}",
                path_id(Path::new(&column.bucket))
            ))
            .grow(column.share)
            .min_w(0.0)
            .min_h(0.0)
            .h_full()
            .gap(2.0);
        for cell in &column.cells {
            let whole = column.share * cell.share;
            let name = display_name_str(cell.project.as_deref().unwrap_or("Loose files"));
            let mut e = col()
                .key(cell_key(serial, cell))
                .grow(cell.share)
                .w_full()
                .min_w(0.0)
                .min_h(0.0)
                .radius(RADIUS_CONTROL);
            e = if cell.matched_dump {
                e.fill(p.dump_fill).border(1.0, p.dump_outline)
            } else {
                e.fill(gray)
            };
            // The cell's size, estimated from its shares (the treemap's width as measured last
            // frame), decides between two lines, one line, or no label at all.
            let height = TREEMAP_HEIGHT * cell.share;
            let width = map_width.map_or(f32::MAX, |w| w * column.share);
            if whole < LABEL_SHARE || width < 48.0 || height < 24.0 {
                // Too small for a label.
            } else if height < 48.0 {
                e = e
                    .px(8.0)
                    .justify_center()
                    .clip_rounded(RADIUS_CONTROL)
                    .child(
                        row()
                            .w_full()
                            .gap(8.0)
                            .center_y()
                            .child(
                                text(name.clone())
                                    .font(theme::UI_MED)
                                    .color(p.text)
                                    .truncate()
                                    .grow(1.0)
                                    .min_w(0.0),
                            )
                            .child(
                                text(format::bytes(cell.bytes))
                                    .font(theme::MONO)
                                    .color(p.text2),
                            ),
                    );
            } else {
                e = e
                    .padding(8.0)
                    .gap(2.0)
                    .clip_rounded(RADIUS_CONTROL)
                    .child(
                        text(name.clone())
                            .font(theme::UI_MED)
                            .color(p.text)
                            .truncate()
                            .w_full()
                            .min_w(0.0),
                    )
                    .child(
                        text(format::bytes(cell.bytes))
                            .font(theme::MONO)
                            .color(p.text2)
                            .truncate()
                            .w_full()
                            .min_w(0.0),
                    );
            }
            // A matched dump cell runs Compare for its day; a project cell opens the project.
            let day = cell.matched_dump.then(|| {
                m.overlaps.iter().find(|o| {
                    let dir = t.root.join(&o.day.dir);
                    dir.starts_with(&cell.path) || cell.path.starts_with(&dir)
                })
            });
            if let Some(Some(o)) = day {
                let date = o.day.date;
                let target = format!("compare-{serial:08X}-{}", iso(date));
                e = e
                    .role("button")
                    .label(format!("Compare {name}"))
                    .on_press_tx(move |s: &mut State, tx| {
                        if run_compare(s, serial, date) {
                            tx.scroll_into_view(target.clone());
                        }
                    });
            } else if find_project(s, serial, &cell.path).is_some() {
                let path = cell.path.clone();
                e = e.role("button").label(format!("Open {name}")).on_press(
                    move |s: &mut State| {
                        open_project(s, serial, &path);
                    },
                );
            }
            c = c.child(e);
        }
        map = map.child(c);
    }
    map
}

fn swatch(fill: rune::Color, outline: Option<rune::Color>) -> El {
    let e = el().w(10.0).h(10.0).radius(2.0).fill(fill);
    match outline {
        Some(o) => e.border(1.0, o),
        None => e,
    }
}

fn legend() -> El {
    let p = palette();
    let grays = p.treemap;
    row()
        .key("treemap-legend")
        .gap(8.0)
        .center_y()
        .child(swatch(grays[0], None))
        .child(
            text("Columns are top-level folders, cells are projects, sized by bytes")
                .font(theme::UI)
                .color(p.muted),
        )
        .child(el().w(10.0))
        .child(swatch(p.dump_fill, Some(p.dump_outline)))
        .child(
            text("Dump day already in a project")
                .font(theme::UI)
                .color(p.muted),
        )
}

fn largest_card(m: &StorageModel) -> El {
    let p = palette();
    let serial = m.serial;
    let max = m.largest.first().map_or(1, |l| l.2.max(1));
    let mut c = card("storage-largest", "Largest folders");
    if m.largest.is_empty() {
        return c.child(note("No projects yet."));
    }
    for (i, (name, path, bytes)) in m.largest.iter().enumerate() {
        let name = &display_name_str(name);
        let frac = *bytes as f32 / max as f32;
        let path = path.clone();
        c = c.child(
            col()
                .key(format!("largest-{i}"))
                .role("button")
                .label(format!("Open {name}"))
                .w_full()
                .gap(5.0)
                .on_press(move |s: &mut State| {
                    open_project(s, serial, &path);
                })
                .child(
                    row()
                        .w_full()
                        .gap(12.0)
                        .justify_between()
                        .child(
                            text(name.clone())
                                .font(theme::UI)
                                .color(p.text)
                                .truncate()
                                .grow(1.0)
                                .min_w(0.0),
                        )
                        .child(text(format::bytes(*bytes)).font(theme::MONO).color(p.text2)),
                )
                .child(
                    row()
                        .w_full()
                        .h(3.0)
                        .child(el().grow(frac.max(0.005)).h(3.0).radius(1.5).fill(p.text2))
                        .child(el().grow((1.0 - frac).max(0.0))),
                ),
        );
    }
    c
}

fn overlap_card(m: &StorageModel, root: &Path, online: bool) -> El {
    let p = palette();
    let serial = m.serial;
    let mut c = card("storage-overlap", "Dump days that match a project").child(note(
        "Card dumps from a day that also has a project folder. Compare shows which files have a same-name, same-size copy there.",
    ));
    if m.overlaps.is_empty() {
        return c.child(note("No dump day matches a project."));
    }
    // One row per date: the first (biggest) overlap's dump day, naming every project of that
    // date, which Compare checks together.
    let mut seen: Vec<Date> = Vec::new();
    for o in &m.overlaps {
        let date = o.day.date;
        if seen.contains(&date) {
            continue;
        }
        seen.push(date);
        let names: Vec<String> = m
            .overlaps
            .iter()
            .filter(|x| x.day.date == date)
            .map(|x| display_name_str(&x.project_name))
            .collect();
        let several = names.len() > 1;
        let d = iso(date);
        let key = format!("overlap-{serial:08X}-{d}");
        let line2 = row()
            .w_full()
            .gap(12.0)
            .center_y()
            .child(
                text(names.join(", "))
                    .font(theme::UI)
                    .color(p.text2)
                    .truncate()
                    .grow(1.0)
                    .min_w(0.0),
            )
            .child(
                text("Compare")
                    .key(format!("{key}-compare"))
                    .role("button")
                    .label("Compare")
                    .font(theme::UI_MED)
                    .color(p.accent)
                    .on_press_tx(move |s: &mut State, tx| {
                        if run_compare(s, serial, date) {
                            tx.scroll_into_view(format!("compare-{serial:08X}-{}", iso(date)));
                        }
                    }),
            );
        let mut item = col()
            .key(key)
            .w_full()
            .gap(4.0)
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .child(text(d.clone()).font(theme::MONO).color(p.text))
                    .child(
                        text(format::bytes(o.day.bytes))
                            .font(theme::MONO)
                            .color(p.text2),
                    ),
            )
            .child(line2);
        if let Some((cd, cmp)) = &m.compare
            && *cd == date
        {
            let n = cmp.matched.len();
            let project = if several { "projects" } else { "project" };
            let summary = format!(
                "{} the same name and size in the {project} ({}), {} only in the dump, {} only in the {project}",
                if n == 1 {
                    "1 file has".to_string()
                } else {
                    format!("{} files have", format::count(n as u64))
                },
                format::bytes(cmp.matched_bytes),
                format::count(cmp.dump_only.len() as u64),
                format::count(cmp.project_only.len() as u64),
            );
            let ckey = format!("compare-{serial:08X}-{d}");
            item = item.child(
                col()
                    .key(ckey.clone())
                    .w_full()
                    .mt(4.0)
                    .padding(10.0)
                    .gap(10.0)
                    .radius(RADIUS_CONTROL)
                    .fill(p.bg)
                    .border(1.0, p.border)
                    .child(
                        text(summary)
                            .key(format!("{ckey}-summary"))
                            .font(theme::UI)
                            .color(p.text)
                            .wrap()
                            .w_full(),
                    )
                    .child(
                        row()
                            .gap(16.0)
                            .child(open_button(
                                format!("{ckey}-open-dump"),
                                "Open dump day",
                                root.join(&o.day.dir),
                                true,
                                online,
                            ))
                            .child(open_button(
                                format!("{ckey}-open-project"),
                                "Open project",
                                o.project_path.clone(),
                                true,
                                online,
                            )),
                    ),
            );
        }
        c = c.child(item);
    }
    c
}

fn reclaim_card(s: &State, m: &StorageModel, root: &Path, online: bool) -> El {
    let p = palette();
    let mut c = card("storage-reclaim", "Reclaim");
    let (nc, nu) = (m.checked.len(), m.unchecked.len());
    let headline = if nc > 0 {
        format!(
            "Duplicates: {}, {} recoverable",
            plural(nc, "group", "groups"),
            format::bytes(m.recoverable())
        )
    } else if nu == 0 && m.candidates_pending == 0 {
        "No duplicates found.".to_string()
    } else {
        "No checked duplicates yet.".to_string()
    };
    c = c.child(
        text(headline)
            .key("reclaim-summary")
            .font(theme::UI)
            .color(p.text2)
            .wrap()
            .w_full(),
    );
    if nu > 0 {
        let line = if nc > 0 {
            format!(
                "{} more with the same name and size, not yet checked",
                format::count(nu as u64)
            )
        } else {
            format!(
                "{} with the same name and size, not yet checked",
                plural(nu, "group", "groups")
            )
        };
        c = c.child(
            text(line)
                .key("reclaim-unchecked")
                .font(theme::UI)
                .color(p.muted)
                .wrap()
                .w_full(),
        );
    }
    if m.candidates_pending > 0 {
        c = c.child(
            text(format!(
                "Checking {} by start, end and size",
                plural(m.candidates_pending, "file", "files")
            ))
            .key("reclaim-pending")
            .font(theme::UI)
            .color(p.muted)
            .wrap()
            .w_full(),
        );
    }
    let total = nc + nu;
    let shown = if s.storage_expand_dupes {
        total.min(RECLAIM_MAX)
    } else {
        total.min(RECLAIM_SHOWN)
    };
    for g in m.all_groups().take(shown) {
        let Some(first) = g.files.first() else {
            continue;
        };
        // A group's names differ when hashing matched renamed copies: then every row names its file.
        let names_differ = g
            .files
            .iter()
            .any(|f| f.rel_path.file_name() != first.rel_path.file_name());
        let mut group = col()
            .key(format!("dup-{}", path_id(&first.rel_path)))
            .w_full()
            .gap(6.0)
            .pt(10.0)
            .border_sides([1.0, 0.0, 0.0, 0.0], p.border)
            .child(
                row()
                    .w_full()
                    .gap(10.0)
                    .center_y()
                    .child(
                        text(file_name(&first.rel_path))
                            .font(theme::MONO)
                            .color(p.text)
                            .truncate()
                            .grow(1.0)
                            .min_w(0.0),
                    )
                    .child(
                        text(if g.verified {
                            "start, end and size match"
                        } else {
                            "same name and size, not checked"
                        })
                        .font(theme::MONO_SMALL)
                        .color(p.muted),
                    ),
            )
            .child(
                text(format!("{} each", format::bytes(g.size)))
                    .font(theme::MONO)
                    .color(p.text2),
            );
        for f in &g.files {
            let label = if names_differ {
                format!("{} / {}", place(&f.rel_path), file_name(&f.rel_path))
            } else {
                place(&f.rel_path)
            };
            group = group.child(
                row()
                    .w_full()
                    .gap(12.0)
                    .center_y()
                    .child(
                        text(label)
                            .font(theme::UI)
                            .color(p.text2)
                            .truncate()
                            .grow(1.0)
                            .min_w(0.0),
                    )
                    .child(open_button(
                        format!("open-{}", path_id(&f.rel_path)),
                        "Open",
                        root.join(&f.rel_path),
                        false,
                        online,
                    )),
            );
        }
        c = c.child(group);
    }
    if s.storage_expand_dupes && total > RECLAIM_MAX {
        c = c.child(
            text(format!(
                "and {} more",
                format::count((total - RECLAIM_MAX) as u64)
            ))
            .key("reclaim-more")
            .font(theme::UI)
            .color(p.muted),
        );
    }
    if total > RECLAIM_SHOWN {
        let label = if s.storage_expand_dupes {
            "Show fewer".to_string()
        } else {
            format!("Show all {}", format::count(total as u64))
        };
        c = c.child(
            text(label.clone())
                .key("reclaim-show-all")
                .role("button")
                .label(label)
                .font(theme::UI_MED)
                .color(p.text2)
                .on_press(|s: &mut State| {
                    s.storage_expand_dupes = !s.storage_expand_dupes;
                }),
        );
    }
    c
}

/// One housekeeping entry: what to show, the absolute path, and whether it is a folder.
fn hk_entries(m: &StorageModel, root: &Path, kind: HkKind) -> Vec<(String, PathBuf, bool)> {
    let h = &m.housekeeping;
    match kind {
        HkKind::EmptyFolders => h
            .empty_dirs
            .iter()
            .map(|d| (d.display().to_string(), root.join(d), true))
            .collect(),
        HkKind::Sidecars => h
            .orphan_sidecars
            .iter()
            .map(|f| {
                (
                    f.rel_path.display().to_string(),
                    root.join(&f.rel_path),
                    false,
                )
            })
            .collect(),
        HkKind::Loose => h
            .loose_files
            .iter()
            .map(|f| {
                (
                    f.rel_path.display().to_string(),
                    root.join(&f.rel_path),
                    false,
                )
            })
            .collect(),
        HkKind::RawNoEdits => h
            .raw_without_edits
            .iter()
            .map(|(name, path)| (name.clone(), path.clone(), true))
            .collect(),
    }
}

fn hk_count(m: &StorageModel, kind: HkKind) -> usize {
    let h = &m.housekeeping;
    match kind {
        HkKind::EmptyFolders => h.empty_dirs.len(),
        HkKind::Sidecars => h.orphan_sidecars.len(),
        HkKind::Loose => h.loose_files.len(),
        HkKind::RawNoEdits => h.raw_without_edits.len(),
    }
}

fn housekeeping_card(s: &State, m: &StorageModel, root: &Path, online: bool) -> El {
    let p = palette();
    let mut c = col().w_full().gap(2.0);
    for kind in HkKind::ALL {
        let n = hk_count(m, kind);
        let open = s.storage_hk_open == Some(kind);
        let slug = kind.slug();
        c = c.child(
            row()
                .key(format!("hk-{slug}"))
                .role("button")
                .label(kind.label())
                .w_full()
                .h(30.0)
                .px(8.0)
                .gap(12.0)
                .center_y()
                .justify_between()
                .radius(RADIUS_CONTROL)
                .fill(if open {
                    p.raised
                } else {
                    rune::Color::TRANSPARENT
                })
                .hover(p.raised)
                .on_press(move |s: &mut State| {
                    s.storage_hk_open = if s.storage_hk_open == Some(kind) {
                        None
                    } else {
                        Some(kind)
                    };
                })
                .child(
                    text(kind.label())
                        .font(theme::UI)
                        .color(p.text)
                        .truncate()
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(
                    text(format::count(n as u64))
                        .font(theme::MONO)
                        .color(if n > 0 { p.text2 } else { p.muted }),
                ),
        );
        if !open {
            continue;
        }
        let entries = hk_entries(m, root, kind);
        let mut list = col()
            .key(format!("hk-{slug}-list"))
            .w_full()
            .gap(6.0)
            .px(8.0)
            .py(6.0);
        if entries.is_empty() {
            list = list.child(note("Nothing here."));
        }
        for (i, (shown, path, folder)) in entries.iter().take(HK_SHOWN).enumerate() {
            list = list.child(
                row()
                    .key(format!("hk-{slug}-{i}"))
                    .w_full()
                    .gap(12.0)
                    .center_y()
                    .child(
                        text(shown.clone())
                            .font(theme::MONO_SMALL)
                            .color(p.text2)
                            .truncate()
                            .grow(1.0)
                            .min_w(0.0),
                    )
                    .child(open_button(
                        format!("hk-{slug}-{i}-open"),
                        "Open",
                        path.clone(),
                        *folder,
                        online,
                    )),
            );
        }
        if entries.len() > HK_SHOWN {
            list = list.child(
                text(format!(
                    "and {} more",
                    format::count((entries.len() - HK_SHOWN) as u64)
                ))
                .font(theme::UI)
                .color(p.muted),
            );
        }
        c = c.child(list);
    }
    card("storage-housekeeping", "Housekeeping").child(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn place_names_bucket_and_project() {
        assert_eq!(
            place(Path::new("Client Work\\Dance\\RAW\\a.ARW")),
            "Client Work / Dance / RAW"
        );
        assert_eq!(
            place(Path::new("Client Work\\2026.10.24 Dance\\a.ARW")),
            "Client Work / Dance"
        );
        assert_eq!(place(Path::new("Dump\\import log.txt")), "Dump");
        assert_eq!(place(Path::new("READ ME.txt")), "Drive root");
    }

    #[test]
    fn iso_dates_pad() {
        assert_eq!(
            iso(Date {
                year: 2026,
                month: 1,
                day: 4
            }),
            "2026-01-04"
        );
    }
}
