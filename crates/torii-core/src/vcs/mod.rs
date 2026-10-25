//! Version-control core: libgit2-based wrappers around the operations
//! that touch the object database (commit, tag, snapshot, reauthor,
//! scanner, patch). Everything in here is purely local; network ops
//! live in [`crate::workspace`] (mirror / remote / workspace) and
//! platform-side APIs live in [`crate::platforms`].

pub mod commit_scan;
pub mod conflict;
pub use conflict::IntegrateOutcome;
pub mod core;
pub mod core_extensions;
pub mod core_files;
pub mod core_integrate;
pub mod core_read;
pub mod core_tag;
pub mod history_filter;
pub mod history_reauthor;
pub mod history_reword;
pub mod patch;
pub mod scanner;
pub mod sign;
pub mod snapshot;
pub mod tag;
