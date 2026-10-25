//! `torii restore` — put a tracked file back the way it was.
//!
//! The verb the toolbox was missing. `remove` deletes a file, `clean` deletes
//! untracked ones, `snapshot` saves the whole work-in-progress; none of them
//! undoes an edit to a single tracked file, which left `git checkout --` as
//! the only way out.
//!
//! Two jobs, one for each place a change can sit:
//!
//! - the working tree: `torii restore <path>` throws the edit away and writes
//!   back what the index holds (which is what HEAD holds, unless the path was
//!   staged).
//! - the index: `torii restore --staged <path>` takes the path out of the
//!   next commit and leaves the file on disk exactly as it is.
//!
//! Throwing away an edit destroys work that was never committed, so — same
//! rule as `worktree remove` — a snapshot is taken first and its id printed.
//! Nothing is at risk when the path is already clean, and no snapshot is
//! taken then.

use crate::core::GitRepo;
use crate::error::{Result, ToriiError};
use git2::Repository;
use std::path::{Path, PathBuf};

#[derive(Debug, Default)]
pub struct Opts {
    /// Take the path out of the index instead of off the disk.
    pub staged: bool,
    /// Skip the safety snapshot. Off by default — opt-in skip.
    pub no_snapshot: bool,
}

pub fn restore(repo_path: &Path, paths: &[PathBuf], opts: &Opts) -> Result<()> {
    if paths.is_empty() {
        return Err(ToriiError::Usage(
            "`restore` needs at least one path".into(),
        ));
    }
    // `discover`, not `open`: torii may run from a subdirectory.
    let repo = Repository::discover(repo_path).map_err(ToriiError::Git)?;
    if repo.workdir().is_none() {
        return Err(ToriiError::RepoState("bare repo".into()));
    }
    let specs = paths
        .iter()
        .map(|p| relative_spec(&repo, p))
        .collect::<Result<Vec<_>>>()?;

    let out = GitRepo::open(repo_path)?.restore_files(&specs, opts.staged, !opts.no_snapshot)?;
    if opts.staged {
        for spec in &out.changed {
            println!("✅ Unstaged: {spec}");
        }
        return Ok(());
    }
    if out.changed.is_empty() {
        for spec in &out.unchanged {
            println!("✅ Already as committed: {spec}");
        }
        return Ok(());
    }
    if let Some(id) = &out.snapshot {
        println!("📸 Snapshot: {id} (revert with: torii snapshot restore {id})");
    }
    if let Some(e) = &out.snapshot_error {
        eprintln!("⚠  Snapshot failed (proceeding anyway): {e}");
    }
    for spec in &out.changed {
        println!("✅ Restored: {spec}");
    }
    Ok(())
}

/// Paths arrive as the user typed them — absolute, or relative to wherever
/// they are standing. git wants them relative to the work tree root.
fn relative_spec(repo: &Repository, path: &Path) -> Result<String> {
    let workdir = repo
        .workdir()
        .ok_or_else(|| ToriiError::RepoState("bare repo".into()))?;
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|e| ToriiError::Fs(e.to_string()))?
            .join(path)
    };
    // The file may be gone (that is one reason to restore it), so canonicalise
    // the root only and strip textually.
    let root = workdir
        .canonicalize()
        .unwrap_or_else(|_| workdir.to_path_buf());
    let abs = abs.canonicalize().unwrap_or(abs);
    let rel = abs
        .strip_prefix(&root)
        .map_err(|_| ToriiError::Usage(format!("{} is outside this repository", path.display())))?;
    Ok(rel.to_string_lossy().replace('\\', "/"))
}
