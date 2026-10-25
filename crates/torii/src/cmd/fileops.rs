//! `torii rm` and `torii mv` — tracked-file operations.
//!
//! Both touch two places at once: the libgit2 index (so the change is
//! staged for the next `torii save`) and the working tree on disk.
//!
//! - `rm`: removes the file(s) from disk and the index. `--cached` keeps
//!   the file on disk (untracks only). `-r` allows directories.
//! - `mv`: rename or move tracked files. Atomic from git's perspective —
//!   the old path becomes a delete + the new path an add, but `torii
//!   status` and `torii log --follow` recognise it as a rename.
//!
//! Both refuse to overwrite uncommitted modifications by default; pass
//! `--force` to override.

use crate::core::GitRepo;
use crate::core_files::RemoveOpts;
use crate::error::Result;
use std::path::{Path, PathBuf};

// -- rm ---------------------------------------------------------------------

#[derive(Debug, Default)]
pub struct RmOpts {
    /// Don't actually delete from disk, just untrack.
    pub cached: bool,
    /// Allow removing directories recursively.
    pub recursive: bool,
    /// Proceed even if the file has uncommitted modifications.
    pub force: bool,
}

pub fn rm(repo_path: &Path, paths: &[PathBuf], opts: &RmOpts) -> Result<()> {
    let lib_opts = RemoveOpts {
        cached: opts.cached,
        recursive: opts.recursive,
        force: opts.force,
    };
    GitRepo::open(repo_path)?.remove_files(paths, &lib_opts)?;
    for path in paths {
        println!("🗑  {}", path.display());
    }
    println!(
        "\n✅ Removed {} path(s) — stage already updated.",
        paths.len()
    );
    Ok(())
}

// -- mv ---------------------------------------------------------------------

#[derive(Debug, Default)]
pub struct MvOpts {
    /// Allow overwriting `to` if it already exists.
    pub force: bool,
}

pub fn mv(repo_path: &Path, from: &Path, to: &Path, opts: &MvOpts) -> Result<()> {
    GitRepo::open(repo_path)?.move_file(from, to, opts.force)?;
    println!("🔀 {} → {}", from.display(), to.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use git2::Repository;

    /// Temp repo with `dir/a.txt`, `dir/sub/b.txt` tracked and
    /// `dir/untracked.txt` on disk only.
    fn repo_with_tracked_dir() -> (tempfile::TempDir, Repository) {
        let tmp = tempfile::tempdir().unwrap();
        let repo = Repository::init(tmp.path()).unwrap();
        std::fs::create_dir_all(tmp.path().join("dir/sub")).unwrap();
        std::fs::write(tmp.path().join("dir/a.txt"), "a").unwrap();
        std::fs::write(tmp.path().join("dir/sub/b.txt"), "b").unwrap();
        std::fs::write(tmp.path().join("dir/untracked.txt"), "u").unwrap();
        let mut index = repo.index().unwrap();
        index.add_path(Path::new("dir/a.txt")).unwrap();
        index.add_path(Path::new("dir/sub/b.txt")).unwrap();
        index.write().unwrap();
        (tmp, repo)
    }

    fn index_paths(repo: &Repository) -> Vec<String> {
        // git2 caches the Index per Repository instance — force a re-read
        // so we observe what `mv` (which opened its own Repository) wrote.
        let mut index = repo.index().unwrap();
        index.read(true).unwrap();
        index
            .iter()
            .map(|e| String::from_utf8_lossy(&e.path).to_string())
            .collect()
    }

    #[test]
    fn mv_directory_moves_disk_and_reindexes_tracked_entries() {
        let (tmp, repo) = repo_with_tracked_dir();
        let opts = MvOpts { force: false };

        mv(tmp.path(), Path::new("dir"), Path::new("renamed"), &opts)
            .expect("mv of a tracked directory must succeed");

        // Disk: everything moved, source gone.
        assert!(!tmp.path().join("dir").exists());
        assert!(tmp.path().join("renamed/a.txt").exists());
        assert!(tmp.path().join("renamed/sub/b.txt").exists());
        assert!(tmp.path().join("renamed/untracked.txt").exists());

        // Index: tracked entries re-recorded under the new prefix;
        // the untracked file stays untracked.
        let paths = index_paths(&repo);
        assert!(
            paths.contains(&"renamed/a.txt".to_string()),
            "index: {paths:?}"
        );
        assert!(
            paths.contains(&"renamed/sub/b.txt".to_string()),
            "index: {paths:?}"
        );
        assert!(
            !paths.iter().any(|p| p.starts_with("dir/")),
            "index: {paths:?}"
        );
        assert!(
            !paths.contains(&"renamed/untracked.txt".to_string()),
            "index: {paths:?}"
        );
    }

    #[test]
    fn mv_single_file_still_works() {
        let (tmp, repo) = repo_with_tracked_dir();
        let opts = MvOpts { force: false };

        mv(
            tmp.path(),
            Path::new("dir/a.txt"),
            Path::new("dir/c.txt"),
            &opts,
        )
        .unwrap();

        assert!(tmp.path().join("dir/c.txt").exists());
        let paths = index_paths(&repo);
        assert!(paths.contains(&"dir/c.txt".to_string()));
        assert!(!paths.contains(&"dir/a.txt".to_string()));
    }

    #[test]
    fn mv_directory_with_trailing_slash_normalizes() {
        let (tmp, repo) = repo_with_tracked_dir();
        let opts = MvOpts { force: false };

        mv(tmp.path(), Path::new("dir/"), Path::new("renamed/"), &opts)
            .expect("trailing slashes must not break prefix matching");

        let paths = index_paths(&repo);
        assert!(
            paths.contains(&"renamed/a.txt".to_string()),
            "index: {paths:?}"
        );
    }
}
