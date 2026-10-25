//! Read-only domain API: history, per-file diffs, tags and the state of an
//! integration in progress, as plain data.
//!
//! Same contract as [`GitRepo::status`]: no `git2` types cross the boundary
//! and nothing is printed, so the GUI and the IDE can render the result.
//! The printing `log` / `diff` in `core_extensions` stay for the CLI.

use std::collections::HashMap;

use crate::core::GitRepo;
use crate::error::Result;
use crate::vcs::conflict::{self, ConflictFile, OpKind};
use git2::{BranchType, Delta, DiffFormat, DiffOptions, RepositoryState, Sort};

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

/// One tag, with the commit it marks.
#[derive(Debug, Clone, serde::Serialize)]
pub struct TagEntry {
    pub name: String,
    /// The annotation's message; `None` for a lightweight tag.
    pub message: Option<String>,
    pub short_id: String,
    /// First line of the tagged commit's message.
    pub summary: String,
    /// Commit time as seconds since the Unix epoch.
    pub time: i64,
}

/// A merge, rebase or cherry-pick left in progress, and the files it still
/// has in conflict.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Integration {
    pub op: OpKind,
    pub conflicts: Vec<ConflictFile>,
}

/// Which commits a history page keeps. Both parts match case-insensitively
/// as substrings; an empty filter keeps everything.
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct LogFilter {
    /// Matches the whole message, or a prefix of the hash.
    pub text: Option<String>,
    /// Matches the author's name or email.
    pub author: Option<String>,
    /// Walk from this revision (a branch, tag or hash) instead of HEAD.
    pub from: Option<String>,
}

/// How one file changed in a commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FileChange {
    Added,
    Deleted,
    Modified,
    Renamed,
    Copied,
    /// File became a symlink or the reverse.
    Typechange,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct CommitFile {
    pub change: FileChange,
    /// The path before a rename or copy.
    pub old_path: Option<String>,
    pub diff: FileDiff,
}

/// One commit in full: its whole message and what it changed against its
/// first parent (the empty tree for a root commit).
#[derive(Debug, Clone, serde::Serialize)]
pub struct CommitDetail {
    #[serde(flatten)]
    pub summary: CommitSummary,
    pub message: String,
    pub committer: String,
    pub committer_time: i64,
    pub parent_ids: Vec<String>,
    /// Every changed file is listed; past [`MAX_DIFF_LINES`] lines in total
    /// the later files come without lines and with `truncated` set.
    pub files: Vec<CommitFile>,
}

/// One local or remote-tracking branch, with the commit at its tip.
#[derive(Debug, Clone, serde::Serialize)]
pub struct BranchEntry {
    /// `main` for a local branch, `origin/main` for a remote one.
    pub name: String,
    pub remote: bool,
    pub current: bool,
    /// The remote-tracking branch a local branch follows.
    pub upstream: Option<String>,
    /// Commits ahead of and behind `upstream`.
    pub ahead_behind: Option<(usize, usize)>,
    pub short_id: String,
    pub summary: String,
    /// Tip commit time as seconds since the Unix epoch.
    pub time: i64,
}

fn summarize(commit: &git2::Commit) -> CommitSummary {
    let id = commit.id().to_string();
    let author = commit.author();
    CommitSummary {
        short_id: id[..7].to_string(),
        id,
        summary: commit.summary().unwrap_or("").to_string(),
        author: author.name().unwrap_or("").to_string(),
        email: author.email().unwrap_or("").to_string(),
        time: commit.time().seconds(),
        parents: commit.parent_count(),
    }
}

/// A patch line as a [`DiffLine`]; `None` for file headers and "no newline"
/// markers, which carry nothing to show.
fn diff_line(line: &git2::DiffLine) -> Option<DiffLine> {
    let origin = match line.origin() {
        '+' | '-' | ' ' => line.origin(),
        'H' => '@',
        _ => return None,
    };
    Some(DiffLine {
        origin,
        old_line: line.old_lineno(),
        new_line: line.new_lineno(),
        text: String::from_utf8_lossy(line.content())
            .trim_end_matches(['\n', '\r'])
            .to_string(),
    })
}

impl LogFilter {
    fn is_empty(&self) -> bool {
        let blank = |s: &Option<String>| s.as_deref().is_none_or(|s| s.trim().is_empty());
        blank(&self.text) && blank(&self.author)
    }

    fn keeps(&self, commit: &git2::Commit) -> bool {
        let has = |hay: &str, needle: &str| hay.to_lowercase().contains(needle);
        if let Some(text) = self.text.as_deref().map(|t| t.trim().to_lowercase()) {
            if !text.is_empty()
                && !has(commit.message().unwrap_or(""), &text)
                && !commit.id().to_string().starts_with(&text)
            {
                return false;
            }
        }
        if let Some(who) = self.author.as_deref().map(|a| a.trim().to_lowercase()) {
            let author = commit.author();
            if !who.is_empty()
                && !has(author.name().unwrap_or(""), &who)
                && !has(author.email().unwrap_or(""), &who)
            {
                return false;
            }
        }
        true
    }
}

impl GitRepo {
    /// A page of history reachable from HEAD, newest first. An unborn HEAD
    /// (no commits yet) is an empty history, not an error.
    pub fn log_entries(&self, skip: usize, limit: usize) -> Result<Vec<CommitSummary>> {
        self.log_matching(skip, limit, &LogFilter::default())
    }

    /// Like [`log_entries`](Self::log_entries), keeping only the commits
    /// `filter` matches; `skip` and `limit` count matching commits.
    pub fn log_matching(
        &self,
        skip: usize,
        limit: usize,
        filter: &LogFilter,
    ) -> Result<Vec<CommitSummary>> {
        let mut walk = self.repo.revwalk()?;
        walk.set_sorting(Sort::TOPOLOGICAL | Sort::TIME)?;
        match filter.from.as_deref().map(str::trim).filter(|f| !f.is_empty()) {
            Some(from) => walk.push(self.repo.revparse_single(from)?.peel_to_commit()?.id())?,
            None if self.repo.head().is_err() => return Ok(Vec::new()),
            None => walk.push_head()?,
        }
        let all = filter.is_empty();
        let mut out = Vec::with_capacity(limit);
        let mut skipped = 0;
        for oid in walk {
            if out.len() >= limit {
                break;
            }
            let commit = self.repo.find_commit(oid?)?;
            if !all && !filter.keeps(&commit) {
                continue;
            }
            if skipped < skip {
                skipped += 1;
                continue;
            }
            out.push(summarize(&commit));
        }
        Ok(out)
    }

    /// The commit `id` names (any revision git understands), with its diff.
    pub fn commit_detail(&self, id: &str) -> Result<CommitDetail> {
        let commit = self.repo.revparse_single(id)?.peel_to_commit()?;
        let parent = match commit.parent_count() {
            0 => None,
            _ => Some(commit.parent(0)?.tree()?),
        };
        let mut diff =
            self.repo
                .diff_tree_to_tree(parent.as_ref(), Some(&commit.tree()?), None)?;
        diff.find_similar(None)?;

        let path_of = |f: git2::DiffFile| f.path().map(|p| p.to_string_lossy().into_owned());
        let mut files = Vec::new();
        let mut index = HashMap::new();
        for delta in diff.deltas() {
            let change = match delta.status() {
                Delta::Added => FileChange::Added,
                Delta::Deleted => FileChange::Deleted,
                Delta::Renamed => FileChange::Renamed,
                Delta::Copied => FileChange::Copied,
                Delta::Typechange => FileChange::Typechange,
                _ => FileChange::Modified,
            };
            let new = path_of(delta.new_file());
            let old = path_of(delta.old_file());
            let path = new.clone().or_else(|| old.clone()).unwrap_or_default();
            let old_path = matches!(change, FileChange::Renamed | FileChange::Copied)
                .then_some(old)
                .flatten();
            index.insert(path.clone(), files.len());
            files.push(CommitFile {
                change,
                old_path,
                diff: FileDiff {
                    path,
                    binary: delta.flags().is_binary(),
                    truncated: false,
                    lines: Vec::new(),
                },
            });
        }

        let mut total = 0;
        diff.print(DiffFormat::Patch, |delta, _hunk, line| {
            let key = path_of(delta.new_file()).or_else(|| path_of(delta.old_file()));
            let Some(file) = key.and_then(|k| index.get(&k)).map(|&i| &mut files[i]) else {
                return true;
            };
            if delta.flags().is_binary() {
                file.diff.binary = true;
                return true;
            }
            let Some(line) = diff_line(&line) else {
                return true;
            };
            // Keep walking past the cap so every later file is marked.
            if total >= MAX_DIFF_LINES {
                file.diff.truncated = true;
                return true;
            }
            total += 1;
            file.diff.lines.push(line);
            true
        })?;

        let committer = commit.committer();
        Ok(CommitDetail {
            message: commit.message().unwrap_or("").trim_end().to_string(),
            committer: committer.name().unwrap_or("").to_string(),
            committer_time: committer.when().seconds(),
            parent_ids: commit.parent_ids().map(|p| p.to_string()).collect(),
            summary: summarize(&commit),
            files,
        })
    }

    /// Local branches, then remote-tracking ones, each group newest tip
    /// first. A remote's symbolic `HEAD` is not a branch and is left out.
    pub fn branch_entries(&self) -> Result<Vec<BranchEntry>> {
        let mut local = Vec::new();
        let mut remote = Vec::new();
        for item in self.repo.branches(None)? {
            let (branch, kind) = item?;
            let Some(name) = branch.name()?.map(str::to_string) else {
                continue;
            };
            let is_remote = kind == BranchType::Remote;
            if is_remote && name.ends_with("/HEAD") {
                continue;
            }
            let Ok(tip) = branch.get().peel_to_commit() else {
                continue;
            };
            let (upstream, ahead_behind) = match branch.upstream() {
                Ok(up) if !is_remote => {
                    let counts = up
                        .get()
                        .target()
                        .map(|theirs| self.repo.graph_ahead_behind(tip.id(), theirs))
                        .transpose()?;
                    (up.name()?.map(str::to_string), counts)
                }
                _ => (None, None),
            };
            let s = summarize(&tip);
            let entry = BranchEntry {
                current: !is_remote && branch.is_head(),
                remote: is_remote,
                name,
                upstream,
                ahead_behind,
                short_id: s.short_id,
                summary: s.summary,
                time: s.time,
            };
            if is_remote {
                remote.push(entry);
            } else {
                local.push(entry);
            }
        }
        for group in [&mut local, &mut remote] {
            group.sort_by_key(|b| std::cmp::Reverse(b.time));
        }
        local.extend(remote);
        Ok(local)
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
            let Some(line) = diff_line(&line) else {
                return true;
            };
            if out.lines.len() >= MAX_DIFF_LINES {
                out.truncated = true;
                return false;
            }
            out.lines.push(line);
            true
        });
        match printed {
            Ok(()) => Ok(out),
            // Returning `false` above to stop at the cap surfaces as a user error.
            Err(e) if out.truncated && e.code() == git2::ErrorCode::User => Ok(out),
            Err(e) => Err(e.into()),
        }
    }

    /// Every tag that peels to a commit, newest commit first. A tag on a
    /// tree or blob has no place in a history list and is left out.
    pub fn tag_entries(&self) -> Result<Vec<TagEntry>> {
        let mut out = Vec::new();
        for name in self.repo.tag_names(None)?.iter().flatten() {
            let obj = self.repo.revparse_single(&format!("refs/tags/{name}"))?;
            let message = obj
                .as_tag()
                .and_then(|t| t.message())
                .map(|m| m.trim_end().to_string());
            let Ok(commit) = obj.peel_to_commit() else {
                continue;
            };
            let id = commit.id().to_string();
            out.push(TagEntry {
                name: name.to_string(),
                message,
                short_id: id[..7].to_string(),
                summary: commit.summary().unwrap_or("").to_string(),
                time: commit.time().seconds(),
            });
        }
        out.sort_by_key(|t| std::cmp::Reverse(t.time));
        Ok(out)
    }

    /// The merge, rebase or cherry-pick in progress, if any. Other states
    /// (revert, bisect, mailbox apply) are not integrations torii starts.
    pub fn integration(&self) -> Result<Option<Integration>> {
        let op = match self.repo.state() {
            RepositoryState::Merge => OpKind::Merge,
            RepositoryState::Rebase
            | RepositoryState::RebaseInteractive
            | RepositoryState::RebaseMerge
            | RepositoryState::ApplyMailboxOrRebase => OpKind::Rebase,
            RepositoryState::CherryPick | RepositoryState::CherryPickSequence => OpKind::CherryPick,
            _ => return Ok(None),
        };
        Ok(Some(Integration {
            op,
            conflicts: conflict::list_conflicts(&self.repo)?,
        }))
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
    fn tag_entries_carry_the_annotation_and_the_commit() {
        let (tmp, raw) = fresh();
        fs::write(tmp.path().join("a.txt"), "one\n").unwrap();
        commit_all(&raw, "first");
        let head = raw.head().unwrap().peel_to_commit().unwrap();
        let sig = git2::Signature::now("Test", "test@example.com").unwrap();
        raw.tag("v1", head.as_object(), &sig, "release one\n", false)
            .unwrap();
        raw.tag_lightweight("light", head.as_object(), false)
            .unwrap();

        let repo = GitRepo::open(tmp.path()).unwrap();
        let tags = repo.tag_entries().unwrap();
        let v1 = tags.iter().find(|t| t.name == "v1").unwrap();
        assert_eq!(v1.message.as_deref(), Some("release one"));
        assert_eq!(v1.summary, "first");
        let light = tags.iter().find(|t| t.name == "light").unwrap();
        assert!(light.message.is_none());
    }

    #[test]
    fn remote_rename_moves_the_alias() {
        let (tmp, raw) = fresh();
        raw.remote("origin", "https://example.invalid/r.git")
            .unwrap();
        let repo = GitRepo::open(tmp.path()).unwrap();
        assert!(repo.remote_rename("origin", "upstream").unwrap().is_empty());
        assert!(!repo.remote_exists("origin"));
        assert!(repo.remote_exists("upstream"));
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
    fn log_matching_filters_by_text_and_author_and_pages_over_matches() {
        let (tmp, raw) = fresh();
        for msg in ["fix: one", "feat: two", "fix: three"] {
            fs::write(tmp.path().join("a.txt"), msg).unwrap();
            commit_all(&raw, msg);
        }
        let repo = GitRepo::open(tmp.path()).unwrap();
        let text = |t: &str| LogFilter {
            text: Some(t.into()),
            ..LogFilter::default()
        };
        let fixes: Vec<_> = repo
            .log_matching(0, 10, &text("FIX"))
            .unwrap()
            .into_iter()
            .map(|c| c.summary)
            .collect();
        assert_eq!(fixes, ["fix: three", "fix: one"]);
        let second = repo.log_matching(1, 10, &text("fix")).unwrap();
        assert_eq!(second[0].summary, "fix: one");

        let head = repo.log_entries(0, 1).unwrap().remove(0);
        let by_hash = repo.log_matching(0, 10, &text(&head.id[..6])).unwrap();
        assert_eq!(by_hash[0].id, head.id);

        let who = |a: &str| LogFilter {
            author: Some(a.into()),
            ..LogFilter::default()
        };
        assert_eq!(repo.log_matching(0, 10, &who("example.com")).unwrap().len(), 3);
        assert!(repo.log_matching(0, 10, &who("nobody")).unwrap().is_empty());

        let older = LogFilter {
            from: Some(format!("{}~1", head.id)),
            ..LogFilter::default()
        };
        let from: Vec<_> = repo
            .log_matching(0, 10, &older)
            .unwrap()
            .into_iter()
            .map(|c| c.summary)
            .collect();
        assert_eq!(from, ["feat: two", "fix: one"]);
    }

    #[test]
    fn commit_detail_lists_each_file_and_its_lines() {
        let (tmp, raw) = fresh();
        fs::write(tmp.path().join("a.txt"), "one\n").unwrap();
        fs::write(tmp.path().join("gone.txt"), "bye\n").unwrap();
        commit_all(&raw, "first");
        fs::write(tmp.path().join("a.txt"), "one\ntwo\n").unwrap();
        fs::remove_file(tmp.path().join("gone.txt")).unwrap();
        fs::write(tmp.path().join("new.txt"), "hi\n").unwrap();
        let mut index = raw.index().unwrap();
        index.remove_path(Path::new("gone.txt")).unwrap();
        index.write().unwrap();
        commit_all(&raw, "second\n\nwith a body");

        let repo = GitRepo::open(tmp.path()).unwrap();
        let d = repo.commit_detail("HEAD").unwrap();
        assert_eq!(d.summary.summary, "second");
        assert_eq!(d.message, "second\n\nwith a body");
        assert_eq!(d.parent_ids.len(), 1);
        let change = |p: &str| d.files.iter().find(|f| f.diff.path == p).unwrap();
        assert_eq!(change("a.txt").change, FileChange::Modified);
        assert!(change("a.txt")
            .diff
            .lines
            .iter()
            .any(|l| l.origin == '+' && l.text == "two"));
        assert_eq!(change("gone.txt").change, FileChange::Deleted);
        assert_eq!(change("new.txt").change, FileChange::Added);

        let root = repo.commit_detail(&d.parent_ids[0]).unwrap();
        assert!(root.parent_ids.is_empty());
        assert!(root.files.iter().all(|f| f.change == FileChange::Added));
    }

    #[test]
    fn branch_entries_mark_the_current_one_and_its_upstream() {
        let (tmp, raw) = fresh();
        fs::write(tmp.path().join("a.txt"), "one\n").unwrap();
        commit_all(&raw, "first");
        let head = raw.head().unwrap().peel_to_commit().unwrap();
        raw.branch("side", &head, false).unwrap();
        raw.remote("origin", "https://example.invalid/r.git")
            .unwrap();
        raw.reference("refs/remotes/origin/main", head.id(), false, "test")
            .unwrap();
        let current = raw.head().unwrap().shorthand().unwrap().to_string();
        raw.find_branch(&current, BranchType::Local)
            .unwrap()
            .set_upstream(Some("origin/main"))
            .unwrap();

        let repo = GitRepo::open(tmp.path()).unwrap();
        let all = repo.branch_entries().unwrap();
        let cur = all.iter().find(|b| b.current).unwrap();
        assert_eq!(cur.name, current);
        assert_eq!(cur.upstream.as_deref(), Some("origin/main"));
        assert_eq!(cur.ahead_behind, Some((0, 0)));
        assert!(all.iter().any(|b| b.name == "side" && !b.current));
        let origin = all.iter().position(|b| b.name == "origin/main").unwrap();
        assert!(all[origin].remote);
        assert!(all[..origin].iter().all(|b| !b.remote));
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
