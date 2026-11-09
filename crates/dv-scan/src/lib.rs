//! Walks a drive into a tree of buckets and projects. No UI, no Windows API.

pub mod date;
pub mod kind;

pub use date::{Date, date_in_name};
pub use kind::{FileKind, kind_of};
