//! The in-memory color index: every previewed file's five dominant colors (OKLab), searchable
//! by color, and a drive-wide palette from weighted k-means. Pure apart from `spawn_palette`,
//! which runs `palette` on its own thread.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::time::Instant;

use dv_cache::path_key;
use dv_preview::color::distance;
use dv_preview::{ColorSlot, SLOTS};
use dv_scan::Wake;

/// Palette size the app asks for.
pub const PALETTE_K: usize = 14;
/// k-means rounds for the palette.
const PALETTE_ITERATIONS: usize = 10;
/// `main_only` matches only a first slot at least this heavy.
pub const MAIN_WEIGHT: f32 = 0.35;
/// Default `ColorQuery::tolerance` (OKLab distance), and its allowed range: tolerance segment
/// `n` of 10 is `n * 0.04`, so the default lights segment 5 exactly.
pub const DEFAULT_TOLERANCE: f32 = 0.20;
pub const MIN_TOLERANCE: f32 = 0.04;
pub const MAX_TOLERANCE: f32 = 0.40;
/// A query (or palette point) with OKLab chroma at or above this is chromatic: it has a hue.
pub const CHROMATIC: f32 = 0.04;
/// An achromatic query matches only slots with chroma below this.
const ACHROMATIC_SLOT: f32 = 0.05;
/// A chromatic query never matches a slot with chroma below this (nor below half its own).
const MIN_SLOT_CHROMA: f32 = 0.03;
/// Hue difference a chromatic query allows: this much at the tightest tolerance ...
const HUE_BASE_DEG: f32 = 20.0;
/// ... plus this much times the tolerance as a fraction of `MAX_TOLERANCE`.
const HUE_SPAN_DEG: f32 = 60.0;
/// At most this many achromatic (black, gray, white) swatches in the drive palette.
pub const PALETTE_ACHROMATIC: usize = 3;

pub type Entry = (u32, PathBuf, [ColorSlot; SLOTS]);

/// Colors per `(serial, rel_path)`; a second insert for the same file (case-insensitively)
/// replaces the first.
#[derive(Clone, Debug, Default)]
pub struct ColorIndex {
    entries: Vec<Entry>,
    by_key: HashMap<(u32, String), usize>,
}

impl ColorIndex {
    pub fn new() -> ColorIndex {
        ColorIndex::default()
    }

    /// True when the file was not in the index before or its colors changed.
    pub fn insert(&mut self, serial: u32, rel_path: PathBuf, slots: [ColorSlot; SLOTS]) -> bool {
        let key = (serial, path_key(&rel_path));
        match self.by_key.get(&key) {
            Some(&i) => {
                let changed = self.entries[i].2 != slots;
                self.entries[i] = (serial, rel_path, slots);
                changed
            }
            None => {
                self.by_key.insert(key, self.entries.len());
                self.entries.push((serial, rel_path, slots));
                true
            }
        }
    }

    pub fn contains(&self, serial: u32, rel_path: &Path) -> bool {
        self.by_key.contains_key(&(serial, path_key(rel_path)))
    }

    pub fn get(&self, serial: u32, rel_path: &Path) -> Option<&[ColorSlot; SLOTS]> {
        self.by_key
            .get(&(serial, path_key(rel_path)))
            .map(|&i| &self.entries[i].2)
    }

    /// Drops every entry of one drive.
    pub fn remove_drive(&mut self, serial: u32) {
        let before = self.entries.len();
        self.entries.retain(|e| e.0 != serial);
        if self.entries.len() == before {
            return;
        }
        self.by_key = self
            .entries
            .iter()
            .enumerate()
            .map(|(i, e)| ((e.0, path_key(&e.1)), i))
            .collect();
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &Entry> {
        self.entries.iter()
    }

    /// Just the slots, for the palette worker.
    pub fn slots_snapshot(&self) -> Vec<[ColorSlot; SLOTS]> {
        self.entries.iter().map(|e| e.2).collect()
    }
}

/// The color the Colors screen starts on, as `#rrggbb`: a warm orange.
pub const DEFAULT_HEX: &str = "#D9822B";

/// `#rrggbb` or `rrggbb` (either case, surrounding spaces ignored) to its three bytes; `None`
/// for anything else.
pub fn parse_hex(s: &str) -> Option<[u8; 3]> {
    let s = s.trim();
    let h = s.strip_prefix('#').unwrap_or(s);
    if h.len() != 6 || !h.bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let ch = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
    Some([ch(0)?, ch(2)?, ch(4)?])
}

/// Three bytes as `#RRGGBB`.
pub fn hex_of([r, g, b]: [u8; 3]) -> String {
    format!("#{r:02X}{g:02X}{b:02X}")
}

/// `#rrggbb` to OKLab, `None` when it does not parse.
pub fn lab_of_hex(s: &str) -> Option<[f32; 3]> {
    parse_hex(s).map(|[r, g, b]| dv_preview::color::srgb_to_oklab(r, g, b))
}

/// One color search result resolved against its drive tree: the file, where it sits and its
/// five colors (for the tile's color bar).
#[derive(Clone, Debug, PartialEq)]
pub struct ColorResult {
    pub hit: Hit,
    pub file: dv_scan::FileEntry,
    pub bucket: String,
    /// The project's display name, or "Loose files" for a file outside any project.
    pub project: String,
    /// The project's path relative to the drive root; `None` for a loose file.
    pub project_rel: Option<PathBuf>,
    pub slots: [ColorSlot; SLOTS],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColorQuery {
    /// OKLab `[l, a, b]`.
    pub lab: [f32; 3],
    /// Largest OKLab distance that still matches, `MIN_TOLERANCE..=MAX_TOLERANCE`.
    pub tolerance: f32,
    /// Only files whose main (first, heaviest) color matches and covers at least
    /// `MAIN_WEIGHT` of the picture.
    pub main_only: bool,
}

impl ColorQuery {
    pub fn new(lab: [f32; 3]) -> ColorQuery {
        ColorQuery {
            lab,
            tolerance: DEFAULT_TOLERANCE,
            main_only: false,
        }
    }
}

impl Default for ColorQuery {
    /// `DEFAULT_HEX` at the default tolerance, any shade.
    fn default() -> ColorQuery {
        ColorQuery::new(lab_of_hex(DEFAULT_HEX).unwrap_or([0.7, 0.07, 0.12]))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    pub serial: u32,
    pub rel_path: PathBuf,
    pub score: f32,
}

/// OKLab chroma of `[_, a, b]`.
fn chroma(a: f32, b: f32) -> f32 {
    (a * a + b * b).sqrt()
}

/// Hue angle in degrees, 0..360.
fn hue_deg(a: f32, b: f32) -> f32 {
    b.atan2(a).to_degrees().rem_euclid(360.0)
}

/// The smaller angle between two hues, 0..=180.
fn hue_gap(x: f32, y: f32) -> f32 {
    let d = (x - y).abs().rem_euclid(360.0);
    d.min(360.0 - d)
}

/// How well one slot answers `q` at `tolerance` (already clamped): 0 when it cannot match.
///
/// - A chromatic query (chroma >= `CHROMATIC`) matches only a slot with chroma at least
///   `max(MIN_SLOT_CHROMA, half the query's)` whose hue is within
///   `HUE_BASE_DEG + HUE_SPAN_DEG * tolerance / MAX_TOLERANCE` degrees: blacks, grays and other
///   hues drop out however close they sit in OKLab.
/// - An achromatic query matches only a slot with chroma below `ACHROMATIC_SLOT` whose
///   lightness is within the tolerance.
///
/// A slot that passes scores `weight * (1 - distance / tolerance)`, 0 at the tolerance's edge.
fn slot_score(s: &ColorSlot, q: [f32; 3], tolerance: f32) -> f32 {
    if s.weight <= 0.0 {
        return 0.0;
    }
    let qc = chroma(q[1], q[2]);
    let sc = chroma(s.a, s.b);
    if qc >= CHROMATIC {
        let max_gap = HUE_BASE_DEG + HUE_SPAN_DEG * (tolerance / MAX_TOLERANCE);
        if sc < MIN_SLOT_CHROMA.max(0.5 * qc)
            || hue_gap(hue_deg(s.a, s.b), hue_deg(q[1], q[2])) > max_gap
        {
            return 0.0;
        }
    } else if sc >= ACHROMATIC_SLOT || (s.l - q[0]).abs() > tolerance {
        return 0.0;
    }
    s.weight * (1.0 - distance(s, q) / tolerance).max(0.0)
}

/// Files with a color near `q.lab`, best first (see `slot_score`). Per entry the score is its
/// best slot's; with `main_only`, only the first slot counts, and only when it weighs at least
/// `MAIN_WEIGHT`. Entries scoring 0 are dropped. The tolerance is clamped to the allowed range.
/// Ties keep index order. At most `limit` hits; only those are cloned.
pub fn query(index: &ColorIndex, q: &ColorQuery, limit: usize) -> Vec<Hit> {
    let tolerance = q.tolerance.clamp(MIN_TOLERANCE, MAX_TOLERANCE);
    let mut scored: Vec<(f32, usize)> = Vec::new();
    for (i, (_, _, slots)) in index.entries.iter().enumerate() {
        let score = if q.main_only {
            let s = &slots[0];
            if s.weight >= MAIN_WEIGHT {
                slot_score(s, q.lab, tolerance)
            } else {
                0.0
            }
        } else {
            slots
                .iter()
                .map(|s| slot_score(s, q.lab, tolerance))
                .fold(0.0, f32::max)
        };
        if score > 0.0 {
            scored.push((score, i));
        }
    }
    // Best score first, then index order: a total order, so the partial select is exact.
    let order = |x: &(f32, usize), y: &(f32, usize)| y.0.total_cmp(&x.0).then(x.1.cmp(&y.1));
    if limit == 0 {
        return Vec::new();
    }
    if scored.len() > limit {
        scored.select_nth_unstable_by(limit - 1, order);
        scored.truncate(limit);
    }
    scored.sort_by(order);
    scored
        .into_iter()
        .map(|(score, i)| {
            let (serial, rel_path, _) = &index.entries[i];
            Hit {
                serial: *serial,
                rel_path: rel_path.clone(),
                score,
            }
        })
        .collect()
}

/// `k` palette colors for the whole index, darkest first; see `palette_split`.
pub fn palette(index: &ColorIndex, k: usize) -> Vec<[f32; 3]> {
    let points: Vec<&ColorSlot> = index.entries.iter().flat_map(|e| e.2.iter()).collect();
    palette_split(&points, k)
}

/// `palette_of` with at most `PALETTE_ACHROMATIC` achromatic centers (the black, gray and
/// white ends, from the points with chroma below `CHROMATIC`); the rest of the `k` come from
/// the chromatic points, so the strip shows the drive's actual hues. Sorted by lightness.
fn palette_split(points: &[&ColorSlot], k: usize) -> Vec<[f32; 3]> {
    let (achromatic, chromatic): (Vec<&ColorSlot>, Vec<&ColorSlot>) = points
        .iter()
        .copied()
        .partition(|s| chroma(s.a, s.b) < CHROMATIC);
    let mut centers = palette_of(&achromatic, PALETTE_ACHROMATIC.min(k));
    centers.extend(palette_of(&chromatic, k - centers.len()));
    centers.sort_by(|x, y| x[0].total_cmp(&y[0]));
    centers
}

/// Weighted k-means over the slots (zero-weight slots ignored), `PALETTE_ITERATIONS` rounds.
/// Deterministic seeds: the heaviest slot, then repeatedly the slot with the largest
/// `weight * squared distance` to the seeds so far. Fewer than `k` centers only when there are
/// fewer distinct colors than that. Sorted by lightness.
fn palette_of(points: &[&ColorSlot], k: usize) -> Vec<[f32; 3]> {
    let pts: Vec<([f32; 3], f32)> = points
        .iter()
        .filter(|s| s.weight > 0.0)
        .map(|s| ([s.l, s.a, s.b], s.weight))
        .collect();
    if pts.is_empty() || k == 0 {
        return Vec::new();
    }
    let d2 = |p: [f32; 3], c: [f32; 3]| {
        let (x, y, z) = (p[0] - c[0], p[1] - c[1], p[2] - c[2]);
        x * x + y * y + z * z
    };
    let first = pts
        .iter()
        .enumerate()
        .max_by(|(i, a), (j, b)| a.1.total_cmp(&b.1).then(j.cmp(i)))
        .map(|(_, p)| p.0)
        .unwrap_or(pts[0].0);
    let mut centers = vec![first];
    let mut nearest: Vec<f32> = pts.iter().map(|p| d2(p.0, first)).collect();
    while centers.len() < k {
        let mut best: Option<(usize, f32)> = None;
        for (i, p) in pts.iter().enumerate() {
            let score = p.1 * nearest[i];
            if score > 0.0 && best.is_none_or(|(_, b)| score > b) {
                best = Some((i, score));
            }
        }
        let Some((i, _)) = best else {
            break;
        };
        let c = pts[i].0;
        centers.push(c);
        for (n, p) in nearest.iter_mut().zip(&pts) {
            *n = n.min(d2(p.0, c));
        }
    }
    for _ in 0..PALETTE_ITERATIONS {
        let mut sums = vec![[0.0f64; 3]; centers.len()];
        let mut weights = vec![0.0f64; centers.len()];
        for (p, w) in &pts {
            let mut best = 0;
            let mut best_d = f32::INFINITY;
            for (j, c) in centers.iter().enumerate() {
                let d = d2(*p, *c);
                if d < best_d {
                    best_d = d;
                    best = j;
                }
            }
            for (s, v) in sums[best].iter_mut().zip(p) {
                *s += (*v * *w) as f64;
            }
            weights[best] += *w as f64;
        }
        for (j, c) in centers.iter_mut().enumerate() {
            if weights[j] > 0.0 {
                *c = sums[j].map(|s| (s / weights[j]) as f32);
            }
        }
    }
    centers.sort_by(|x, y| x[0].total_cmp(&y[0]));
    centers
}

/// Sends the palette worker's reply exactly once: the centers through `send`, or an empty
/// list from `Drop` when the worker panicked or never started, so the state's
/// `palette_running` flag always clears.
struct PaletteReply {
    tx: Sender<Vec<[f32; 3]>>,
    wake: Wake,
    sent: bool,
}

impl PaletteReply {
    fn send(mut self, centers: Vec<[f32; 3]>) {
        self.sent = true;
        if self.tx.send(centers).is_ok() {
            (*self.wake)();
        }
    }
}

impl Drop for PaletteReply {
    fn drop(&mut self) {
        if !self.sent && self.tx.send(Vec::new()).is_ok() {
            (*self.wake)();
        }
    }
}

/// Runs `palette_split` over `snapshot` on its own thread, sends the centers and wakes the UI.
/// A worker that panics or cannot start sends an empty list instead.
pub fn spawn_palette(snapshot: Vec<[ColorSlot; SLOTS]>, tx: Sender<Vec<[f32; 3]>>, wake: Wake) {
    spawn_palette_with(snapshot, tx, wake, |points| {
        palette_split(points, PALETTE_K)
    });
}

fn spawn_palette_with(
    snapshot: Vec<[ColorSlot; SLOTS]>,
    tx: Sender<Vec<[f32; 3]>>,
    wake: Wake,
    run: fn(&[&ColorSlot]) -> Vec<[f32; 3]>,
) {
    let reply = PaletteReply {
        tx,
        wake,
        sent: false,
    };
    let spawned = std::thread::Builder::new()
        .name("dv-palette".into())
        .spawn(move || {
            let reply = reply;
            let t0 = Instant::now();
            let points: Vec<&ColorSlot> = snapshot.iter().flatten().collect();
            let centers = run(&points);
            if std::env::var_os("DV_TIMING").is_some() {
                eprintln!("dv: palette in {} ms", t0.elapsed().as_millis());
            }
            reply.send(centers);
        });
    if let Err(e) = spawned {
        crate::logging::log(format!("dv: could not start the palette thread: {e}"));
    }
}

/// A plain color name for an OKLab color, from its lightness, chroma and hue angle.
pub fn name_for(lab: [f32; 3]) -> &'static str {
    let [l, a, b] = lab;
    let chroma = (a * a + b * b).sqrt();
    if l < 0.2 || (chroma < 0.035 && l < 0.3) {
        return "black";
    }
    if chroma < 0.035 {
        return if l > 0.9 { "white" } else { "gray" };
    }
    let hue = b.atan2(a).to_degrees().rem_euclid(360.0);
    // Dark, muted reds to yellows read as brown (#4F2B23, #6B3A2A), not red or orange.
    if l < 0.5 && chroma < 0.12 && (20.0..95.0).contains(&hue) {
        return "brown";
    }
    match hue {
        h if !(10.0..335.0).contains(&h) => "pink",
        h if h < 45.0 => "red",
        h if h < 95.0 && l < 0.6 => "brown",
        h if h < 75.0 => "orange",
        h if h < 95.0 => "amber",
        h if h < 125.0 => "yellow",
        h if h < 175.0 => "green",
        h if h < 225.0 => "teal",
        h if h < 275.0 => "blue",
        h if h < 305.0 => "indigo",
        _ => "violet",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dv_preview::color::srgb_to_oklab;

    fn slot(lab: [f32; 3], weight: f32) -> ColorSlot {
        ColorSlot {
            l: lab[0],
            a: lab[1],
            b: lab[2],
            weight,
        }
    }

    const EMPTY: ColorSlot = ColorSlot {
        l: 0.0,
        a: 0.0,
        b: 0.0,
        weight: 0.0,
    };

    /// One main color at `w`, the rest of the weight in a gray.
    fn entry(main: [f32; 3], w: f32) -> [ColorSlot; SLOTS] {
        [
            slot(main, w),
            slot([0.6, 0.0, 0.0], 1.0 - w),
            EMPTY,
            EMPTY,
            EMPTY,
        ]
    }

    const RED: [f32; 3] = [0.63, 0.22, 0.13];
    const BLUE: [f32; 3] = [0.45, -0.03, -0.31];

    #[test]
    fn insert_replaces_case_insensitively_and_remove_drive_reindexes() {
        let mut ix = ColorIndex::new();
        assert!(ix.insert(1, PathBuf::from("A\\x.jpg"), entry(RED, 0.5)));
        assert!(ix.insert(1, PathBuf::from("A\\y.jpg"), entry(BLUE, 0.5)));
        assert!(ix.insert(2, PathBuf::from("A\\x.jpg"), entry(BLUE, 0.5)));
        assert!(
            ix.insert(1, PathBuf::from("a\\X.JPG"), entry(BLUE, 0.9)),
            "changed colors count as a change"
        );
        assert!(
            !ix.insert(1, PathBuf::from("a\\X.JPG"), entry(BLUE, 0.9)),
            "identical colors do not"
        );
        assert_eq!(ix.len(), 3);
        assert_eq!(ix.get(1, Path::new("A\\x.jpg")).unwrap()[0].weight, 0.9);
        ix.remove_drive(1);
        assert_eq!(ix.len(), 1);
        assert!(!ix.contains(1, Path::new("A\\y.jpg")));
        assert!(ix.contains(2, Path::new("a\\x.jpg")));
        assert!(ix.insert(2, PathBuf::from("A\\X.jpg"), entry(RED, 0.4)));
        assert_eq!(ix.iter().count(), 1);
    }

    #[test]
    fn query_respects_tolerance_orders_by_score_and_limits() {
        let mut ix = ColorIndex::new();
        ix.insert(1, PathBuf::from("exact_heavy.jpg"), entry(RED, 0.8));
        ix.insert(1, PathBuf::from("exact_light.jpg"), entry(RED, 0.2));
        let near = [RED[0] + 0.1, RED[1], RED[2]];
        ix.insert(1, PathBuf::from("near.jpg"), entry(near, 0.8));
        ix.insert(1, PathBuf::from("blue.jpg"), entry(BLUE, 0.9));
        let q = ColorQuery::new(RED);
        let hits = query(&ix, &q, 10);
        let names: Vec<_> = hits.iter().map(|h| h.rel_path.to_str().unwrap()).collect();
        // Halfway to the tolerance edge halves the score: the near heavy one beats the exact
        // light one, and the exact heavy one leads.
        assert_eq!(names, ["exact_heavy.jpg", "near.jpg", "exact_light.jpg"]);
        assert!(hits.windows(2).all(|w| w[0].score > w[1].score));
        // A tight tolerance drops the near one.
        let tight = ColorQuery {
            tolerance: 0.05,
            ..q
        };
        assert_eq!(query(&ix, &tight, 10).len(), 2);
        // Limit.
        assert_eq!(query(&ix, &q, 1).len(), 1);
        assert_eq!(
            query(&ix, &q, 1)[0].rel_path,
            PathBuf::from("exact_heavy.jpg")
        );
        // A secondary gray slot matches a gray query unless main_only.
        let gray = ColorQuery::new([0.6, 0.0, 0.0]);
        assert_eq!(query(&ix, &gray, 10).len(), 4);
        let gray_main = ColorQuery {
            main_only: true,
            ..gray
        };
        assert!(query(&ix, &gray_main, 10).is_empty());
    }

    #[test]
    fn main_only_needs_the_first_slot_at_the_weight_floor() {
        let mut ix = ColorIndex::new();
        ix.insert(1, PathBuf::from("main.jpg"), entry(RED, 0.35));
        ix.insert(1, PathBuf::from("small.jpg"), entry(RED, 0.34));
        let mut second = entry(BLUE, 0.6);
        second[1] = slot(RED, 0.4);
        ix.insert(1, PathBuf::from("second.jpg"), second);
        let q = ColorQuery {
            main_only: true,
            ..ColorQuery::new(RED)
        };
        let hits = query(&ix, &q, 10);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].rel_path, PathBuf::from("main.jpg"));
        let all = query(&ix, &ColorQuery::new(RED), 10);
        assert_eq!(all.len(), 3);
    }

    fn hex(s: &str) -> [f32; 3] {
        lab_of_hex(s).unwrap()
    }

    fn names(hits: &[Hit]) -> Vec<&str> {
        hits.iter().map(|h| h.rel_path.to_str().unwrap()).collect()
    }

    /// One color filling the frame.
    fn solid(lab: [f32; 3]) -> [ColorSlot; SLOTS] {
        [slot(lab, 1.0), EMPTY, EMPTY, EMPTY, EMPTY]
    }

    #[test]
    fn a_brown_query_ranks_the_brown_photo_and_never_near_black_or_gray() {
        let mut ix = ColorIndex::new();
        ix.insert(1, PathBuf::from("black.jpg"), solid(hex("#101010")));
        let mut gray = solid(hex("#303030"));
        gray[0].weight = 0.8;
        gray[1] = slot(hex("#101010"), 0.2);
        ix.insert(1, PathBuf::from("gray.jpg"), gray);
        // A brown accent in an otherwise dark gray frame.
        let mut brown = solid(hex("#303030"));
        brown[0].weight = 0.8;
        brown[1] = slot(hex("#6B3A2A"), 0.2);
        ix.insert(1, PathBuf::from("brown.jpg"), brown);
        ix.insert(1, PathBuf::from("dress.jpg"), entry(hex("#8A1C1C"), 0.2));
        let q = ColorQuery {
            tolerance: 0.20,
            main_only: false,
            ..ColorQuery::new(hex("#4F2B23"))
        };
        let hits = query(&ix, &q, 10);
        assert_eq!(names(&hits)[0], "brown.jpg", "{hits:?}");
        assert!(!names(&hits).contains(&"black.jpg"), "{hits:?}");
        assert!(!names(&hits).contains(&"gray.jpg"), "{hits:?}");
        // Even at the widest tolerance the near-black never matches a chromatic query.
        let wide = ColorQuery {
            tolerance: MAX_TOLERANCE,
            ..q
        };
        let hits = query(&ix, &wide, 10);
        assert!(!names(&hits).contains(&"black.jpg"), "{hits:?}");
        assert!(!names(&hits).contains(&"gray.jpg"), "{hits:?}");
        assert_eq!(names(&hits)[0], "brown.jpg");
    }

    #[test]
    fn a_gray_query_does_not_match_saturated_photos() {
        let mut ix = ColorIndex::new();
        ix.insert(1, PathBuf::from("red.jpg"), solid(RED));
        ix.insert(1, PathBuf::from("blue.jpg"), solid(BLUE));
        ix.insert(1, PathBuf::from("gray.jpg"), solid(hex("#808080")));
        ix.insert(1, PathBuf::from("white.jpg"), solid(hex("#F4F4F4")));
        let q = ColorQuery {
            tolerance: MAX_TOLERANCE,
            ..ColorQuery::new(hex("#8A8A8A"))
        };
        let hits = query(&ix, &q, 10);
        assert_eq!(names(&hits), ["gray.jpg", "white.jpg"]);
        // A tighter tolerance keeps only grays of a similar lightness.
        let tight = ColorQuery {
            tolerance: 0.08,
            ..q
        };
        assert_eq!(names(&query(&ix, &tight, 10)), ["gray.jpg"]);
    }

    #[test]
    fn a_far_hue_is_gated_out_even_within_the_distance() {
        // Same lightness and chroma, 90 degrees round the hue circle: 0.14 away, inside a
        // 0.20 tolerance by distance alone.
        let q = [0.6, 0.1, 0.0];
        let mut ix = ColorIndex::new();
        ix.insert(1, PathBuf::from("same.jpg"), solid([0.6, 0.09, 0.01]));
        ix.insert(1, PathBuf::from("turned.jpg"), solid([0.6, 0.0, 0.1]));
        let hits = query(&ix, &ColorQuery::new(q), 10);
        assert_eq!(names(&hits), ["same.jpg"]);
    }

    #[test]
    fn the_score_falls_to_zero_at_the_tolerance_edge() {
        let tol = 0.20;
        let q = ColorQuery {
            tolerance: tol,
            ..ColorQuery::new(RED)
        };
        let at = |d: f32| {
            let mut ix = ColorIndex::new();
            ix.insert(
                1,
                PathBuf::from("x.jpg"),
                solid([RED[0] + d, RED[1], RED[2]]),
            );
            query(&ix, &q, 10).first().map(|h| h.score).unwrap_or(0.0)
        };
        assert!((at(0.0) - 1.0).abs() < 1e-5);
        assert!((at(0.5 * tol) - 0.5).abs() < 1e-3);
        assert!(at(0.9 * tol) > 0.0 && at(0.9 * tol) < 0.11);
        assert!(at(tol) < 1e-4, "{}", at(tol));
        assert_eq!(at(1.05 * tol), 0.0, "beyond the edge: no hit");
    }

    #[test]
    fn the_palette_keeps_at_most_three_achromatic_swatches() {
        let mut ix = ColorIndex::new();
        // A drive of mostly blacks, grays and whites, heavy, with some hues in the accents.
        for i in 0..40 {
            let l = 0.05 + 0.023 * i as f32;
            let h = i as f32 * 0.9;
            let accent = [0.55, 0.12 * h.cos(), 0.12 * h.sin()];
            ix.insert(
                1,
                PathBuf::from(format!("f{i}.jpg")),
                [
                    slot([l, 0.0, 0.0], 0.8),
                    slot(accent, 0.2),
                    EMPTY,
                    EMPTY,
                    EMPTY,
                ],
            );
        }
        let p = palette(&ix, PALETTE_K);
        assert_eq!(p.len(), PALETTE_K);
        let achromatic = p.iter().filter(|c| chroma(c[1], c[2]) < CHROMATIC).count();
        assert!(achromatic <= PALETTE_ACHROMATIC, "{achromatic}: {p:?}");
        assert!(achromatic >= 1, "the neutrals still show: {p:?}");
        assert!(p.windows(2).all(|w| w[0][0] <= w[1][0]), "{p:?}");
    }

    #[test]
    fn a_failed_palette_worker_still_replies() {
        let (tx, rx) = std::sync::mpsc::channel();
        spawn_palette_with(
            synthetic().slots_snapshot(),
            tx,
            std::sync::Arc::new(|| {}),
            |_| panic!("injected palette panic"),
        );
        let got = rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
        assert!(got.is_empty());
    }

    #[test]
    fn empty_slots_never_match_black() {
        let mut ix = ColorIndex::new();
        ix.insert(1, PathBuf::from("a.jpg"), entry(RED, 1.0));
        assert!(query(&ix, &ColorQuery::new([0.0, 0.0, 0.0]), 10).is_empty());
    }

    fn synthetic() -> ColorIndex {
        let mut ix = ColorIndex::new();
        let mut n = 0;
        for i in 0..20 {
            for j in 0..10 {
                let l = 0.1 + 0.04 * i as f32;
                let h = j as f32 * 0.628;
                let lab = [l, 0.12 * h.cos(), 0.12 * h.sin()];
                ix.insert(1, PathBuf::from(format!("f{n}.jpg")), entry(lab, 0.7));
                n += 1;
            }
        }
        ix
    }

    #[test]
    fn palette_is_deterministic_k_centers_sorted_by_lightness() {
        let ix = synthetic();
        let p = palette(&ix, PALETTE_K);
        assert_eq!(p.len(), PALETTE_K);
        assert!(p.windows(2).all(|w| w[0][0] <= w[1][0]), "{p:?}");
        assert_eq!(p, palette(&ix, PALETTE_K));
        for c in &p {
            assert!(c.iter().all(|v| v.is_finite()));
        }
        assert!(palette(&ColorIndex::new(), PALETTE_K).is_empty());
        // Two distinct colors only: two centers.
        let mut two = ColorIndex::new();
        two.insert(
            1,
            PathBuf::from("a"),
            [slot(RED, 1.0), EMPTY, EMPTY, EMPTY, EMPTY],
        );
        two.insert(
            1,
            PathBuf::from("b"),
            [slot(BLUE, 1.0), EMPTY, EMPTY, EMPTY, EMPTY],
        );
        let p = palette(&two, PALETTE_K);
        assert_eq!(p.len(), 2);
        assert!((p[0][0] - BLUE[0]).abs() < 1e-5 && (p[1][0] - RED[0]).abs() < 1e-5);
    }

    #[test]
    fn spawn_palette_sends_the_same_centers() {
        let ix = synthetic();
        let (tx, rx) = std::sync::mpsc::channel();
        spawn_palette(ix.slots_snapshot(), tx, std::sync::Arc::new(|| {}));
        let got = rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
        assert_eq!(got, palette(&ix, PALETTE_K));
    }

    #[test]
    fn names_for_obvious_colors() {
        let name = |r, g, b| name_for(srgb_to_oklab(r, g, b));
        assert_eq!(name(0, 0, 0), "black");
        assert_eq!(name(20, 20, 25), "black");
        assert_eq!(name(255, 255, 255), "white");
        assert_eq!(name(128, 128, 128), "gray");
        assert_eq!(name(255, 0, 0), "red");
        assert_eq!(name(128, 0, 0), "red");
        assert_eq!(name(255, 140, 0), "orange");
        assert_eq!(name(255, 200, 0), "amber");
        assert_eq!(name(255, 255, 0), "yellow");
        assert_eq!(name(0, 160, 0), "green");
        assert_eq!(name(0, 128, 128), "teal");
        assert_eq!(name(0, 0, 255), "blue");
        assert_eq!(name(75, 0, 130), "indigo");
        assert_eq!(name(128, 0, 128), "violet");
        assert_eq!(name(255, 105, 180), "pink");
        assert_eq!(name(255, 192, 203), "pink");
        assert_eq!(name(139, 69, 19), "brown");
        assert_eq!(name(0x4F, 0x2B, 0x23), "brown");
        assert_eq!(name(0x6B, 0x3A, 0x2A), "brown");
    }
}
