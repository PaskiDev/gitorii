//! Finishing an integration in progress — the merge, rebase or cherry-pick
//! [`GitRepo::integration`] reports — without a terminal: resolve its
//! conflicts, then continue or abort it. The CLI's `--continue` / `--abort`
//! flags and the TUI's conflict view end up in the same calls.

use crate::core::GitRepo;
use crate::error::{Result, ToriiError};
use crate::vcs::conflict::{self, IntegrateOutcome, ManualResolver, OpKind, Resolution};

impl GitRepo {
    fn integration_op(&self) -> Result<OpKind> {
        self.integration()?.map(|i| i.op).ok_or_else(|| {
            ToriiError::RepoState("no merge, rebase or cherry-pick in progress".into())
        })
    }

    /// Applies `res` to the conflicts of the integration in progress and
    /// returns how many files are still conflicted.
    pub fn resolve_conflicts(&self, res: &Resolution) -> Result<usize> {
        let op = self.integration_op()?;
        Ok(conflict::resolve_files(&self.repo, op, res)?)
    }

    /// Finishes the step that stopped: a merge is committed with the message
    /// libgit2 prepared, a rebase moves on (and may stop again at a later
    /// commit), a cherry-pick is committed.
    pub fn integration_continue(&self) -> Result<IntegrateOutcome> {
        let op = self.integration_op()?;
        if op != OpKind::Rebase && self.repo.index()?.has_conflicts() {
            return Err(ToriiError::RepoState(
                "resolve every conflicted file before continuing".into(),
            ));
        }
        match op {
            OpKind::Merge => {
                self.commit(&self.merge_message())?;
                Ok(IntegrateOutcome::Done)
            }
            OpKind::Rebase => Ok(self.rebase_continue_with(&ManualResolver)?),
            OpKind::CherryPick => {
                self.cherry_pick_continue()?;
                Ok(IntegrateOutcome::Done)
            }
        }
    }

    /// Puts HEAD, the index and the work tree back where they were before
    /// the integration started.
    pub fn integration_abort(&self) -> Result<()> {
        match self.integration_op()? {
            OpKind::Merge => {
                let head = self.repo.head()?.peel_to_commit()?;
                self.repo
                    .reset(head.as_object(), git2::ResetType::Hard, None)?;
                self.repo.cleanup_state()?;
                Ok(())
            }
            OpKind::Rebase => self.rebase_abort(),
            OpKind::CherryPick => {
                self.cherry_pick_abort()?;
                self.repo.cleanup_state()?;
                Ok(())
            }
        }
    }

    /// `MERGE_MSG` without git's `#` comment lines, or a plain fallback when
    /// the merge left none.
    fn merge_message(&self) -> String {
        let raw = std::fs::read_to_string(self.repo.path().join("MERGE_MSG")).unwrap_or_default();
        let msg: Vec<&str> = raw.lines().filter(|l| !l.starts_with('#')).collect();
        let msg = msg.join("\n").trim().to_string();
        if msg.is_empty() {
            "Merge".to_string()
        } else {
            msg
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::core::GitRepo;
    use crate::vcs::conflict::{IntegrateOutcome, ManualResolver, OpKind, Resolution, Side};
    use std::fs;
    use tempfile::TempDir;

    fn commit_all(raw: &git2::Repository, msg: &str) -> git2::Oid {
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
            .unwrap()
    }

    /// `main` and `other` both change `a.txt`; merging `other` stops.
    fn merge_in_conflict() -> (TempDir, GitRepo) {
        let tmp = TempDir::new().unwrap();
        let raw = git2::Repository::init(tmp.path()).unwrap();
        let mut cfg = raw.config().unwrap();
        cfg.set_str("user.name", "Test").unwrap();
        cfg.set_str("user.email", "test@example.com").unwrap();
        fs::write(tmp.path().join("a.txt"), "base\n").unwrap();
        let base = commit_all(&raw, "base");
        let base = raw.find_commit(base).unwrap();
        raw.branch("other", &base, false).unwrap();
        fs::write(tmp.path().join("a.txt"), "ours\n").unwrap();
        let ours = commit_all(&raw, "ours");

        raw.set_head("refs/heads/other").unwrap();
        raw.checkout_head(Some(git2::build::CheckoutBuilder::new().force()))
            .unwrap();
        fs::write(tmp.path().join("a.txt"), "theirs\n").unwrap();
        commit_all(&raw, "theirs");
        let main = raw.find_branch("master", git2::BranchType::Local);
        let main = main.or_else(|_| raw.find_branch("main", git2::BranchType::Local));
        let main_ref = main.unwrap().into_reference().name().unwrap().to_string();
        raw.set_head(&main_ref).unwrap();
        raw.checkout_head(Some(git2::build::CheckoutBuilder::new().force()))
            .unwrap();
        assert_eq!(raw.head().unwrap().target(), Some(ours));

        let repo = GitRepo::open(tmp.path()).unwrap();
        let out = repo.merge_branch_with("other", &ManualResolver).unwrap();
        assert_eq!(out, IntegrateOutcome::Conflicts(1));
        (tmp, repo)
    }

    #[test]
    fn a_stopped_merge_is_reported_with_its_conflicts() {
        let (_tmp, repo) = merge_in_conflict();
        let i = repo.integration().unwrap().unwrap();
        assert_eq!(i.op, OpKind::Merge);
        assert_eq!(i.conflicts.len(), 1);
        assert_eq!(i.conflicts[0].path, "a.txt");
    }

    #[test]
    fn continuing_with_conflicts_left_is_refused() {
        let (_tmp, repo) = merge_in_conflict();
        assert!(repo.integration_continue().is_err());
        assert!(repo.integration().unwrap().is_some());
    }

    #[test]
    fn resolve_then_continue_commits_the_merge() {
        let (tmp, repo) = merge_in_conflict();
        let left = repo
            .resolve_conflicts(&Resolution::PerFile(vec![("a.txt".into(), Side::Remote)]))
            .unwrap();
        assert_eq!(left, 0);
        assert_eq!(repo.integration_continue().unwrap(), IntegrateOutcome::Done);
        assert!(repo.integration().unwrap().is_none());
        assert_eq!(
            fs::read_to_string(tmp.path().join("a.txt")).unwrap(),
            "theirs\n"
        );
        let head = repo.log_entries(0, 1).unwrap();
        assert_eq!(head[0].parents, 2);
    }

    #[test]
    fn abort_puts_the_merge_back() {
        let (tmp, repo) = merge_in_conflict();
        repo.integration_abort().unwrap();
        assert!(repo.integration().unwrap().is_none());
        assert_eq!(
            fs::read_to_string(tmp.path().join("a.txt")).unwrap(),
            "ours\n"
        );
    }

    #[test]
    fn nothing_in_progress_is_an_error_not_a_no_op() {
        let tmp = TempDir::new().unwrap();
        git2::Repository::init(tmp.path()).unwrap();
        let repo = GitRepo::open(tmp.path()).unwrap();
        assert!(repo.integration().unwrap().is_none());
        assert!(repo.integration_abort().is_err());
        assert!(repo.integration_continue().is_err());
    }
}
