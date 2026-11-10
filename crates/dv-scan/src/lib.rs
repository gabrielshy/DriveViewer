//! Walks a drive into a tree of buckets and projects. No UI, no Windows API.

pub mod date;
pub mod kind;
pub mod picks;
pub mod tree;

pub use date::{Date, date_in_name};
pub use kind::{FileKind, kind_of};
pub use picks::{PICKS, contact_sheet_picks};
pub use tree::{Bucket, FileEntry, Progress, Project, SKIP_DIRS, Stats, Tree, scan};
pub mod worker;
pub use worker::{ScanMsg, Wake, scan_in_background};
