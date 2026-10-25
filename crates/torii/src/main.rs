// ── Binary-side modules ──────────────────────────────────────────────────────
//
//   - cli/ : clap parser + per-command handlers (presentation layer)
//   - cmd/ : thin wrappers around `git` subcommands
//   - tui/ : interactive terminal UI
mod cli;
mod cmd;
mod tui;

// ── Library re-exports ───────────────────────────────────────────────────────
//
// All domain logic lives in the `torii-core` crate. The binary-side code
// (cli/, cmd/, tui/) predates the split and references `crate::core::`,
// `crate::error::`, etc. — re-exposing the library modules at this crate's
// root keeps every one of those call-sites compiling. New code should
// prefer `torii_lib::…` paths directly.
pub use torii_lib::{cloud, error, platforms, transport, util, vcs, versioning, workspace};

// platforms/
pub use torii_lib::{issue, package, pipeline, platforms_registry, pr, release, runner, variable};

// vcs/
pub use torii_lib::{
    commit_scan, core, core_extensions, core_files, core_tag, history_filter, history_reauthor,
    history_reword, patch, scanner, sign, snapshot, tag,
};

// workspace/
pub use torii_lib::{mirror, remote};

// util/
pub use torii_lib::{
    auth, config, duration, gpg, graph, hooks, http, oauth, ssh, toriignore, updater, url,
};

// cmd/ (binary-local)
pub use cmd::archive;
pub use cmd::bisect;
pub use cmd::clean;
pub use cmd::describe;
pub use cmd::fileops;
pub use cmd::grep;
pub use cmd::ignore_rules;
pub use cmd::notes;
pub use cmd::restore;
pub use cmd::stats;
pub use cmd::submodule;
pub use cmd::subtree;
pub use cmd::worktree;

use anyhow::Result;
use clap::Parser;
use cli::Cli;

/// Restore the default SIGPIPE disposition (terminate). The Rust runtime
/// sets SIGPIPE to ignore before `main()`, which turns writes to a closed
/// pipe into `Err(EPIPE)` — and `println!` panics on that. With SIG_DFL,
/// `torii log | head` dies quietly mid-pipe, exactly like git does.
#[cfg(unix)]
fn reset_sigpipe() {
    // SAFETY: trivial signal-disposition change before any other code
    // runs; no handlers or signal-unsafe state involved.
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
}

#[cfg(not(unix))]
fn reset_sigpipe() {}

fn main() -> Result<()> {
    reset_sigpipe();
    transport::register_all();
    let cli = Cli::parse();
    let result = cli.execute();
    updater::maybe_notify();
    result
}
