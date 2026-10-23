//! Read-only domain API: history and per-file diffs as plain data.
//!
//! Same contract as [`GitRepo::status`]: no `git2` types cross the boundary
//! and nothing is printed, so the GUI and the IDE can render the result.
//! The printing `log` / `diff` in `core_extensions` stay for the CLI.

use crate::core::GitRepo;
use crate::error::Result;
use git2::{DiffFormat, DiffOptions, Sort};

/// Lines past this are dropped from a [`FileDiff`]: a generated or minified
/// file must not hand the caller megabytes to render.
pub const MAX_DIFF_LINES: usize = 5000;

/// One commit in a history page.
#[derive(Debug, Clone, serde::Serialize)]
pub struct CommitSummary {
    pub id: String,
    pub short_id: String,
    /// First line of the commit message.
    pub summary: String,
    pub author: String,
    pub email: String,
    /// Author time as seconds since the Unix epoch.
    pub time: i64,
    pub parents: usize,
}

/// Which side of the index a diff compares.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DiffSide {
    /// Index against HEAD (an unborn HEAD counts as the empty tree).
    Staged,
    /// Work tree against the index, untracked files included.
    Unstaged,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct DiffLine {
    /// `+`, `-`, ` ` or `@` (hunk header).
    pub origin: char,
    pub old_line: Option<u32>,
    pub new_line: Option<u32>,
    pub text: String,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct FileDiff {
    pub path: String,
    pub binary: bool,
    /// More than [`MAX_DIFF_LINES`] lines; the rest were dropped.
    pub truncated: bool,
    pub lines: Vec<DiffLine>,
}

impl GitRepo {
    /// A page of history reachable from HEAD, newest first. An unborn HEAD
    /// (no commits yet) is an empty history, not an error.
    pub fn log_entries(&self, skip: usize, limit: usize) -> Result<Vec<CommitSummary>> {
        if self.repo.head().is_err() {
            return Ok(Vec::new());
        }
        let mut walk = self.repo.revwalk()?;
        walk.set_sorting(Sort::TOPOLOGICAL | Sort::TIME)?;
        walk.push_head()?;
        let mut out = Vec::with_capacity(limit);
        for oid in walk.skip(skip).take(limit) {
            let commit = self.repo.find_commit(oid?)?;
            let id = commit.id().to_string();
            let author = commit.author();
            out.push(CommitSummary {
                short_id: id[..7].to_string(),
                id,
                summary: commit.summary().unwrap_or("").to_string(),
                author: author.name().unwrap_or("").to_string(),
                email: author.email().unwrap_or("").to_string(),
                time: commit.time().seconds(),
                parents: commit.parent_count(),
            });
        }
        Ok(out)
    }

    /// Diff of one path on one side of the index, as lines.
    pub fn file_diff(&self, path: &str, side: DiffSide) -> Result<FileDiff> {
        let mut opts = DiffOptions::new();
        opts.pathspec(path).disable_pathspec_match(true);
        let diff = match side {
            DiffSide::Staged => {
                let head = match self.repo.head() {
                    Ok(h) => Some(h.peel_to_tree()?),
                    Err(_) => None,
                };
                self.repo
                    .diff_tree_to_index(head.as_ref(), None, Some(&mut opts))?
            }
            DiffSide::Unstaged => {
                opts.include_untracked(true)
                    .recurse_untracked_dirs(true)
                    .show_untracked_content(true);
                self.repo.diff_index_to_workdir(None, Some(&mut opts))?
            }
        };

        let mut out = FileDiff {
            path: path.to_string(),
            binary: false,
            truncated: false,
            lines: Vec::new(),
        };
        let printed = diff.print(DiffFormat::Patch, |delta, _hunk, line| {
            if delta.flags().is_binary() {
                out.binary = true;
                return true;
            }
            let origin = match line.origin() {
                '+' | '-' | ' ' => line.origin(),
                'H' => '@',
                // File headers and "no newline" markers carry nothing to show.
                _ => return true,
            };
            if out.lines.len() >= MAX_DIFF_LINES {
                out.truncated = true;
                return false;
            }
            out.lines.push(DiffLine {
                origin,
                old_line: line.old_lineno(),
                new_line: line.new_lineno(),
                text: String::from_utf8_lossy(line.content())
                    .trim_end_matches(['\n', '\r'])
                    .to_string(),
            });
            true
        });
        match printed {
            Ok(()) => Ok(out),
            // Returning `false` above to stop at the cap surfaces as a user error.
            Err(e) if out.truncated && e.code() == git2::ErrorCode::User => Ok(out),
            Err(e) => Err(e.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::Path;
    use tempfile::TempDir;

    fn commit_all(raw: &git2::Repository, msg: &str) {
        let mut index = raw.index().unwrap();
        index
            .add_all(["*"].iter(), git2::IndexAddOption::DEFAULT, None)
            .unwrap();
        index.write().unwrap();
        let tree = raw.find_tree(index.write_tree().unwrap()).unwrap();
        let sig = git2::Signature::now("Test", "test@example.com").unwrap();
        let parent = raw.head().ok().and_then(|h| h.peel_to_commit().ok());
        let parents: Vec<&git2::Commit> = parent.iter().collect();
        raw.commit(Some("HEAD"), &sig, &sig, msg, &tree, &parents)
            .unwrap();
    }

    fn fresh() -> (TempDir, git2::Repository) {
        let tmp = TempDir::new().unwrap();
        let raw = git2::Repository::init(tmp.path()).unwrap();
        (tmp, raw)
    }

    #[test]
    fn log_entries_on_unborn_head_is_empty() {
        let (tmp, _raw) = fresh();
        let repo = GitRepo::open(tmp.path()).unwrap();
        assert!(repo.log_entries(0, 50).unwrap().is_empty());
    }

    #[test]
    fn log_entries_pages_newest_first() {
        let (tmp, raw) = fresh();
        for i in 0..3 {
            fs::write(tmp.path().join("a.txt"), format!("{i}\n")).unwrap();
            commit_all(&raw, &format!("c{i}"));
        }
        let repo = GitRepo::open(tmp.path()).unwrap();
        let first = repo.log_entries(0, 2).unwrap();
        let summaries: Vec<_> = first.iter().map(|c| c.summary.as_str()).collect();
        assert_eq!(summaries, ["c2", "c1"]);
        let rest = repo.log_entries(2, 2).unwrap();
        assert_eq!(rest.len(), 1);
        assert_eq!(rest[0].summary, "c0");
        assert_eq!(rest[0].parents, 0);
    }

    #[test]
    fn file_diff_shows_each_side() {
        let (tmp, raw) = fresh();
        fs::write(tmp.path().join("a.txt"), "one\n").unwrap();
        commit_all(&raw, "first");
        fs::write(tmp.path().join("a.txt"), "one\ntwo\n").unwrap();
        let repo = GitRepo::open(tmp.path()).unwrap();

        let unstaged = repo.file_diff("a.txt", DiffSide::Unstaged).unwrap();
        assert!(unstaged
            .lines
            .iter()
            .any(|l| l.origin == '+' && l.text == "two"));
        assert!(repo
            .file_diff("a.txt", DiffSide::Staged)
            .unwrap()
            .lines
            .is_empty());

        let mut index = raw.index().unwrap();
        index.add_path(Path::new("a.txt")).unwrap();
        index.write().unwrap();
        let staged = repo.file_diff("a.txt", DiffSide::Staged).unwrap();
        assert!(staged
            .lines
            .iter()
            .any(|l| l.origin == '+' && l.text == "two"));
    }

    #[test]
    fn file_diff_covers_untracked_and_unborn_head() {
        let (tmp, _raw) = fresh();
        fs::write(tmp.path().join("new.txt"), "hello\n").unwrap();
        let repo = GitRepo::open(tmp.path()).unwrap();
        let d = repo.file_diff("new.txt", DiffSide::Unstaged).unwrap();
        assert!(d.lines.iter().any(|l| l.origin == '+' && l.text == "hello"));

        repo.add(&["new.txt"]).unwrap();
        let d = repo.file_diff("new.txt", DiffSide::Staged).unwrap();
        assert!(d.lines.iter().any(|l| l.origin == '+' && l.text == "hello"));
    }

    #[test]
    fn file_diff_stops_at_the_cap() {
        let (tmp, _raw) = fresh();
        let body: String = (0..MAX_DIFF_LINES + 10).map(|i| format!("{i}\n")).collect();
        fs::write(tmp.path().join("big.txt"), body).unwrap();
        let repo = GitRepo::open(tmp.path()).unwrap();
        let d = repo.file_diff("big.txt", DiffSide::Unstaged).unwrap();
        assert!(d.truncated);
        assert_eq!(d.lines.len(), MAX_DIFF_LINES);
    }
}
