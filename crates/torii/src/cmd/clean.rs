//! `torii clean` — remove files the working tree has but git doesn't track.
//!
//! Equivalent to `git clean`. Defaults to a **dry-run** for safety (git's
//! default behaviour is the same: refuses to delete without `-f`).
//!
//! Flags:
//!   - `-f` / `--force`: actually delete (otherwise dry-run).
//!   - `-d`: include untracked directories.
//!   - `-x`: also remove `.gitignore`-matched files.
//!   - `-X`: only remove `.gitignore`-matched files (inverse of `-x`).
//!
//! 0.7.0 introduces this as a new top-level command. The previous
//! `torii history clean` (GC) is renamed to `torii history gc`; the old
//! name still works as a deprecated alias.

use crate::core::GitRepo;
use crate::core_files::CleanOpts;
use crate::error::{Result, ToriiError};
use std::path::Path;

#[derive(Debug, Default)]
pub struct Opts {
    /// Actually delete files. Without this, just lists what would go.
    pub force: bool,
    /// Recurse into untracked directories.
    pub dirs: bool,
    /// Also remove ignored files.
    pub include_ignored: bool,
    /// Only remove ignored files (no untracked-non-ignored).
    pub only_ignored: bool,
}

pub fn clean(repo_path: &Path, opts: &Opts) -> Result<()> {
    let repo = GitRepo::open(repo_path)?;
    let lib_opts = CleanOpts {
        dirs: opts.dirs,
        include_ignored: opts.include_ignored,
        only_ignored: opts.only_ignored,
    };
    let targets = repo.clean_targets(&lib_opts)?;

    if targets.is_empty() {
        println!("✨ Nothing to clean.");
        return Ok(());
    }

    let action = if opts.force {
        "Removing"
    } else {
        "Would remove"
    };
    println!("🧹 {action}:");
    for t in &targets {
        let tag = if t.ignored { " (ignored)" } else { "" };
        println!("  - {}{tag}", t.path);
    }

    if !opts.force {
        println!(
            "\n(dry-run — pass -f to actually delete. {} entr{} matched.)",
            targets.len(),
            if targets.len() == 1 { "y" } else { "ies" }
        );
        return Ok(());
    }

    let out = repo.clean_files(&lib_opts)?;
    let removed = out.removed.len();
    println!(
        "\n✅ Cleaned {} entr{}.",
        removed,
        if removed == 1 { "y" } else { "ies" }
    );
    if !out.failed.is_empty() {
        eprintln!("\n⚠️  {} path(s) failed to remove:", out.failed.len());
        for (p, e) in &out.failed {
            let root = repo.workdir().unwrap_or(repo_path);
            eprintln!("   {} — {}", root.join(p).display(), e);
        }
        return Err(ToriiError::Fs(format!(
            "clean: {} path(s) failed (see above)",
            out.failed.len()
        )));
    }
    Ok(())
}
