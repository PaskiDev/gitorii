//! Work-tree file operations as plain data: restore, remove, move and clean.
//!
//! Same contract as [`crate::core_read`]: nothing is printed, so the CLI
//! (`torii restore`, `rm`, `mv`, `clean`) and the GUI share one
//! implementation and each renders the result its own way.
//!
//! Paths are relative to the work tree root. The CLI resolves what the user
//! typed against the directory they stand in before calling here.

use std::path::{Path, PathBuf};

use crate::core::GitRepo;
use crate::error::{Result, ToriiError};
use crate::snapshot::SnapshotManager;
use git2::{Repository, Status, StatusOptions};

/// What [`GitRepo::restore_files`] did.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct Restored {
    /// Paths put back (or taken out of the index, for a staged restore).
    pub changed: Vec<String>,
    /// Paths that already matched the index: nothing to throw away.
    pub unchanged: Vec<String>,
    /// The safety snapshot taken before throwing edits away.
    pub snapshot: Option<String>,
    /// Why the safety snapshot failed; the restore went ahead regardless.
    pub snapshot_error: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, serde::Deserialize)]
#[serde(default)]
pub struct RemoveOpts {
    /// Untrack only; the file stays on disk.
    pub cached: bool,
    /// Allow directories.
    pub recursive: bool,
    /// Proceed even when the file has uncommitted modifications.
    pub force: bool,
}

#[derive(Debug, Clone, Copy, Default, serde::Deserialize)]
#[serde(default)]
pub struct CleanOpts {
    /// Recurse into untracked directories and remove them.
    pub dirs: bool,
    /// Also remove ignored files.
    pub include_ignored: bool,
    /// Only remove ignored files.
    pub only_ignored: bool,
}

/// A path `clean` would remove.
#[derive(Debug, Clone, serde::Serialize)]
pub struct CleanTarget {
    pub path: String,
    pub ignored: bool,
}

/// What [`GitRepo::clean_files`] did.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct Cleaned {
    pub removed: Vec<String>,
    /// Path and the error that kept it on disk.
    pub failed: Vec<(String, String)>,
}

impl GitRepo {
    fn work_root(&self) -> Result<PathBuf> {
        self.repository()
            .workdir()
            .map(Path::to_path_buf)
            .ok_or_else(|| ToriiError::RepoState("bare repo".into()))
    }

    /// `torii restore`: throw away work-tree edits to tracked files, or with
    /// `staged` take them out of the index and leave the disk alone.
    ///
    /// A directory stands for the tracked files under it. Throwing an edit
    /// away destroys work that was never committed, so with `snapshot` the
    /// dirty files are snapshotted first; nothing is at risk when the paths
    /// are already clean, and no snapshot is taken then.
    pub fn restore_files(
        &self,
        paths: &[String],
        staged: bool,
        snapshot: bool,
    ) -> Result<Restored> {
        if paths.is_empty() {
            return Err(ToriiError::Usage(
                "`restore` needs at least one path".into(),
            ));
        }
        let repo = self.repository();
        let root = self.work_root()?;

        let mut specs = Vec::new();
        for spec in paths {
            // git's pathspec would match a directory's name and nothing
            // under it, which looked like "already clean".
            match expand_directory(repo, spec)? {
                Some(files) => specs.extend(files),
                None => {
                    ensure_tracked(repo, spec)?;
                    specs.push(spec.clone());
                }
            }
        }

        if staged {
            let head = repo.head().and_then(|h| h.peel(git2::ObjectType::Commit))?;
            repo.reset_default(Some(&head), specs.iter())?;
            return Ok(Restored {
                changed: specs,
                ..Restored::default()
            });
        }

        let (dirty, unchanged): (Vec<String>, Vec<String>) = specs.into_iter().partition(|spec| {
            repo.status_file(Path::new(spec))
                .map(|s| s.intersects(Status::WT_MODIFIED | Status::WT_TYPECHANGE))
                .unwrap_or(false)
        });
        let mut out = Restored {
            unchanged,
            ..Restored::default()
        };
        if dirty.is_empty() {
            return Ok(out);
        }

        // Before mutating. Only the dirty files are at risk, so only they
        // are saved.
        if snapshot {
            let files: Vec<&str> = dirty.iter().map(String::as_str).collect();
            match SnapshotManager::new(&root)
                .and_then(|mgr| mgr.create_files_snapshot(Some("pre-restore"), &files))
            {
                Ok(id) => out.snapshot = Some(id),
                Err(e) => out.snapshot_error = Some(e.to_string()),
            }
        }

        let mut builder = git2::build::CheckoutBuilder::new();
        builder.force().remove_untracked(false);
        for spec in &dirty {
            builder.path(spec.as_str());
        }
        // The index is the source here, not the target: a staged version of
        // the path must survive a work-tree restore.
        builder.update_index(false);
        repo.checkout_index(None, Some(&mut builder))?;

        out.changed = dirty;
        Ok(out)
    }

    /// `torii rm`: remove paths from the index and, unless `cached`, from
    /// disk. The change is staged for the next save.
    pub fn remove_files(&self, paths: &[PathBuf], opts: &RemoveOpts) -> Result<()> {
        if paths.is_empty() {
            return Err(ToriiError::Usage("`rm` needs at least one path".into()));
        }
        let repo = self.repository();
        let workdir = self.work_root()?;
        let mut index = repo.index()?;

        for path in paths {
            let abs = if path.is_absolute() {
                path.clone()
            } else {
                workdir.join(path)
            };
            let meta = std::fs::symlink_metadata(&abs).ok();

            if !opts.force {
                let status = repo.status_file(path).unwrap_or(Status::empty());
                if status.intersects(Status::WT_MODIFIED | Status::WT_NEW | Status::INDEX_MODIFIED)
                {
                    return Err(ToriiError::RepoState(format!(
                        "{} has staged or local modifications. \
                         Commit/stash or pass --force to drop them.",
                        path.display()
                    )));
                }
            }

            if let Some(m) = &meta {
                if m.is_dir() {
                    if !opts.recursive {
                        return Err(ToriiError::Usage(format!(
                            "{} is a directory — pass -r to recurse.",
                            path.display()
                        )));
                    }
                    index
                        .remove_dir(path, 0)
                        .map_err(|e| ToriiError::RepoState(format!("index remove_dir: {e}")))?;
                } else {
                    index
                        .remove_path(path)
                        .map_err(|e| ToriiError::RepoState(format!("index remove_path: {e}")))?;
                }
            } else if index.get_path(path, 0).is_some() {
                // Already gone from disk but still tracked.
                index
                    .remove_path(path)
                    .map_err(|e| ToriiError::RepoState(format!("index remove_path: {e}")))?;
            }

            if !opts.cached {
                if let Some(m) = &meta {
                    let res = if m.is_dir() {
                        std::fs::remove_dir_all(&abs)
                    } else {
                        std::fs::remove_file(&abs)
                    };
                    res.map_err(|e| ToriiError::Fs(format!("rm {}: {}", abs.display(), e)))?;
                }
            }
        }

        index.write()?;
        Ok(())
    }

    /// `torii mv`: rename or move a file or directory on disk and record it
    /// in the index. Untracked files inside a moved directory move on disk
    /// and stay untracked, as with `git mv`.
    pub fn move_file(&self, from: &Path, to: &Path, force: bool) -> Result<()> {
        let repo = self.repository();
        let workdir = self.work_root()?;
        let abs = |p: &Path| {
            if p.is_absolute() {
                p.to_path_buf()
            } else {
                workdir.join(p)
            }
        };
        let (abs_from, abs_to) = (abs(from), abs(to));

        if !abs_from.exists() {
            return Err(ToriiError::Usage(format!(
                "source {} does not exist",
                from.display()
            )));
        }
        if abs_to.exists() && !force {
            return Err(ToriiError::Usage(format!(
                "target {} already exists. Pass --force to overwrite.",
                to.display()
            )));
        }
        if let Some(parent) = abs_to.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| ToriiError::Fs(format!("mkdir {}: {}", parent.display(), e)))?;
        }

        let from_is_dir = abs_from.is_dir();
        std::fs::rename(&abs_from, &abs_to).map_err(|e| ToriiError::Fs(format!("rename: {e}")))?;

        // Rename detection happens at display time; the index only needs
        // the old path removed and the new one added.
        let mut index = repo.index()?;
        if from_is_dir {
            // `add_path`/`remove_path` only take files: re-record every
            // tracked entry under the old prefix at its new path.
            let norm = |p: &Path| -> String {
                p.to_string_lossy()
                    .replace('\\', "/")
                    .trim_start_matches("./")
                    .trim_end_matches('/')
                    .to_string()
            };
            let from_prefix = format!("{}/", norm(from));
            let to_base = norm(to);
            let moved: Vec<(String, String)> = index
                .iter()
                .filter_map(|e| {
                    let p = String::from_utf8_lossy(&e.path).to_string();
                    p.strip_prefix(&from_prefix)
                        .map(|rest| (p.clone(), format!("{}/{}", to_base, rest)))
                })
                .collect();
            for (old, new) in &moved {
                index
                    .remove_path(Path::new(old))
                    .map_err(|e| ToriiError::RepoState(format!("index remove_path {old}: {e}")))?;
                index
                    .add_path(Path::new(new))
                    .map_err(|e| ToriiError::RepoState(format!("index add_path {new}: {e}")))?;
            }
        } else {
            if index.get_path(from, 0).is_some() {
                index
                    .remove_path(from)
                    .map_err(|e| ToriiError::RepoState(format!("index remove_path: {e}")))?;
            }
            index
                .add_path(to)
                .map_err(|e| ToriiError::RepoState(format!("index add_path: {e}")))?;
        }
        index.write()?;
        Ok(())
    }

    /// What `torii clean` would remove: untracked files, ignored ones as
    /// `opts` says. Nothing is touched.
    pub fn clean_targets(&self, opts: &CleanOpts) -> Result<Vec<CleanTarget>> {
        let mut so = StatusOptions::new();
        so.include_untracked(true);
        so.recurse_untracked_dirs(opts.dirs);
        so.include_ignored(opts.include_ignored || opts.only_ignored);

        let statuses = self.repository().statuses(Some(&mut so))?;
        let mut out = Vec::new();
        for entry in statuses.iter() {
            let st = entry.status();
            let untracked = st.contains(Status::WT_NEW);
            let ignored = st.contains(Status::IGNORED);
            let keep = match (opts.only_ignored, opts.include_ignored) {
                (true, _) => ignored,
                (false, true) => untracked || ignored,
                (false, false) => untracked,
            };
            if keep {
                if let Some(path) = entry.path() {
                    out.push(CleanTarget {
                        path: path.to_string(),
                        ignored,
                    });
                }
            }
        }
        Ok(out)
    }

    /// `torii clean -f`: delete what [`Self::clean_targets`] lists. A path
    /// that cannot be removed is reported and the rest still go.
    /// Directories need `opts.dirs`, as with git.
    pub fn clean_files(&self, opts: &CleanOpts) -> Result<Cleaned> {
        let workdir = self.work_root()?;
        let mut out = Cleaned::default();
        for target in self.clean_targets(opts)? {
            let abs = workdir.join(&target.path);
            let res = match std::fs::symlink_metadata(&abs) {
                Ok(m) if m.is_dir() => {
                    if !opts.dirs {
                        continue;
                    }
                    std::fs::remove_dir_all(&abs)
                }
                Ok(_) => std::fs::remove_file(&abs),
                // Gone already: nothing left to remove.
                Err(_) => continue,
            };
            match res {
                Ok(()) => out.removed.push(target.path),
                Err(e) => out.failed.push((target.path, e.to_string())),
            }
        }
        Ok(out)
    }
}

/// Every tracked file under `spec`, or `None` when `spec` is not a directory
/// git knows about: a tracked file, or nothing at all, which
/// [`ensure_tracked`] reports.
fn expand_directory(repo: &Repository, spec: &str) -> Result<Option<Vec<String>>> {
    let index = repo.index()?;
    if index.get_path(Path::new(spec), 0).is_some() {
        return Ok(None);
    }
    let prefix = format!("{}/", spec.trim_end_matches('/'));
    let under: Vec<String> = index
        .iter()
        .filter_map(|entry| String::from_utf8(entry.path).ok())
        .filter(|p| p.starts_with(&prefix))
        .collect();
    if under.is_empty() {
        return Ok(None);
    }
    Ok(Some(under))
}

/// Restoring only means something for a path git already knows: an
/// untracked file has no earlier version to go back to.
fn ensure_tracked(repo: &Repository, spec: &str) -> Result<()> {
    if repo.index()?.get_path(Path::new(spec), 0).is_some() {
        return Ok(());
    }
    let in_head = repo
        .head()
        .and_then(|h| h.peel_to_tree())
        .map(|tree| tree.get_path(Path::new(spec)).is_ok())
        .unwrap_or(false);
    if in_head {
        return Ok(());
    }
    Err(ToriiError::Usage(format!(
        "{spec} is not tracked — there is no committed version to restore. \
         Use `torii clean -f` to drop untracked files."
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo_with(files: &[(&str, &str)]) -> (tempfile::TempDir, GitRepo) {
        let tmp = tempfile::tempdir().unwrap();
        let repo = Repository::init(tmp.path()).unwrap();
        let mut index = repo.index().unwrap();
        for (path, body) in files {
            let abs = tmp.path().join(path);
            std::fs::create_dir_all(abs.parent().unwrap()).unwrap();
            std::fs::write(abs, body).unwrap();
            index.add_path(Path::new(path)).unwrap();
        }
        index.write().unwrap();
        let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
        let sig = git2::Signature::now("t", "t@t").unwrap();
        repo.commit(Some("HEAD"), &sig, &sig, "init", &tree, &[])
            .unwrap();
        let repo = GitRepo::open(tmp.path()).unwrap();
        (tmp, repo)
    }

    #[test]
    fn restore_puts_back_the_index_and_snapshots_first() {
        let (tmp, repo) = repo_with(&[("a.txt", "one\n"), ("b.txt", "two\n")]);
        std::fs::write(tmp.path().join("a.txt"), "edited\n").unwrap();

        let out = repo
            .restore_files(&["a.txt".into(), "b.txt".into()], false, true)
            .unwrap();
        assert_eq!(out.changed, ["a.txt"]);
        assert_eq!(out.unchanged, ["b.txt"]);
        assert!(out.snapshot.is_some(), "{out:?}");
        assert_eq!(
            std::fs::read_to_string(tmp.path().join("a.txt")).unwrap(),
            "one\n"
        );
    }

    #[test]
    fn restore_refuses_an_untracked_path() {
        let (tmp, repo) = repo_with(&[("a.txt", "one\n")]);
        std::fs::write(tmp.path().join("new.txt"), "x").unwrap();
        assert!(repo
            .restore_files(&["new.txt".into()], false, false)
            .is_err());
    }

    #[test]
    fn clean_lists_then_removes_untracked_files_only() {
        let (tmp, repo) = repo_with(&[("a.txt", "one\n")]);
        std::fs::write(tmp.path().join("junk.txt"), "x").unwrap();
        let opts = CleanOpts::default();

        let targets = repo.clean_targets(&opts).unwrap();
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].path, "junk.txt");

        let out = repo.clean_files(&opts).unwrap();
        assert_eq!(out.removed, ["junk.txt"]);
        assert!(!tmp.path().join("junk.txt").exists());
        assert!(tmp.path().join("a.txt").exists());
    }

    #[test]
    fn remove_refuses_a_modified_file_without_force() {
        let (tmp, repo) = repo_with(&[("a.txt", "one\n")]);
        std::fs::write(tmp.path().join("a.txt"), "edited\n").unwrap();
        let paths = [PathBuf::from("a.txt")];

        assert!(repo.remove_files(&paths, &RemoveOpts::default()).is_err());
        let force = RemoveOpts {
            force: true,
            ..RemoveOpts::default()
        };
        repo.remove_files(&paths, &force).unwrap();
        assert!(!tmp.path().join("a.txt").exists());
    }
}
