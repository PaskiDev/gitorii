// Extended Git operations for Torii
use crate::core::GitRepo;
use crate::error::Result;
use crate::vcs::conflict::{
    resolve_with, ConflictContext, ConflictResolver, IntegrateOutcome, ManualResolver, OpKind,
};
use chrono::NaiveDateTime;
use git2::BranchType;

/// How far a clone has got, as libgit2 reports it.
///
/// The two phases share one callback: objects come down first
/// (`received_objects` climbing to `total_objects`), then deltas are
/// resolved (`indexed_deltas` climbing to `total_deltas`). A caller
/// that wants to draw one bar reads [`CloneProgress::percent`]; one
/// that wants to name the phase reads the fields.
#[derive(Debug, Clone, Copy, Default)]
pub struct CloneProgress {
    pub received_objects: usize,
    pub total_objects: usize,
    pub indexed_objects: usize,
    pub indexed_deltas: usize,
    pub total_deltas: usize,
    pub received_bytes: usize,
}

impl CloneProgress {
    /// True once both phases have finished. `total_objects` is 0 until
    /// the remote has answered, so an untouched report is not "done".
    pub fn done(&self) -> bool {
        let receiving_done = self.total_objects > 0
            && self.received_objects == self.total_objects
            && self.indexed_objects == self.total_objects;
        let deltas_done = self.total_deltas == 0 || self.indexed_deltas == self.total_deltas;
        receiving_done && deltas_done
    }

    /// True while the second phase is the one advancing.
    pub fn resolving_deltas(&self) -> bool {
        self.total_deltas > 0 && self.received_objects == self.total_objects
    }

    /// Progress of whichever phase is advancing, 0-100.
    pub fn percent(&self) -> usize {
        if self.resolving_deltas() {
            (self.indexed_deltas * 100)
                .checked_div(self.total_deltas)
                .unwrap_or(100)
        } else {
            (self.received_objects * 100)
                .checked_div(self.total_objects)
                .unwrap_or(0)
        }
    }
}

impl GitRepo {
    /// Show commit history
    #[allow(clippy::too_many_arguments)]
    pub fn log(
        &self,
        count: Option<usize>,
        oneline: bool,
        graph: bool,
        author: Option<&str>,
        since: Option<&str>,
        until: Option<&str>,
        grep: Option<&str>,
        stat: bool,
        signatures: bool,
    ) -> Result<()> {
        if graph {
            return self.log_graph(count.unwrap_or(50), true);
        }
        let mut revwalk = self.repository().revwalk()?;
        revwalk.push_head()?;

        let max_count = count.unwrap_or(10);
        let mut shown = 0;

        // Parse date filters
        let since_ts: Option<i64> = since.and_then(|s| {
            NaiveDateTime::parse_from_str(&format!("{} 00:00:00", s), "%Y-%m-%d %H:%M:%S")
                .ok()
                .map(|dt| dt.and_utc().timestamp())
        });
        let until_ts: Option<i64> = until.and_then(|s| {
            NaiveDateTime::parse_from_str(&format!("{} 23:59:59", s), "%Y-%m-%d %H:%M:%S")
                .ok()
                .map(|dt| dt.and_utc().timestamp())
        });

        println!("📜 Commit History:");
        println!();

        for oid in revwalk {
            if shown >= max_count {
                break;
            }

            let oid = oid?;
            let commit = self.repository().find_commit(oid)?;
            let ts = commit.time().seconds();

            // Author filter
            if let Some(filter) = author {
                let name = commit.author().name().unwrap_or("").to_lowercase();
                let email = commit.author().email().unwrap_or("").to_lowercase();
                let f = filter.to_lowercase();
                if !name.contains(&f) && !email.contains(&f) {
                    continue;
                }
            }

            // Date filters
            if let Some(s) = since_ts {
                if ts < s {
                    continue;
                }
            }
            if let Some(u) = until_ts {
                if ts > u {
                    continue;
                }
            }

            // Grep filter
            if let Some(pattern) = grep {
                let msg = commit.message().unwrap_or("");
                if !msg.to_lowercase().contains(&pattern.to_lowercase()) {
                    continue;
                }
            }

            // 0.7.35: compute a single-letter signature status when
            // the caller asked for it (G=good, U=unknown, B=bad,
            // N=none). Pure presentation — we still iterate every
            // commit but only spawn `gpg --verify` when there's an
            // armor attached, so unsigned histories stay cheap.
            let sig_letter: Option<&'static str> = if signatures {
                Some(signature_letter(self.repository(), oid))
            } else {
                None
            };

            if oneline {
                let short_id = &oid.to_string()[..7];
                let message = commit
                    .message()
                    .unwrap_or("<no message>")
                    .lines()
                    .next()
                    .unwrap_or("");
                if let Some(l) = sig_letter {
                    println!("  {} {} {}", l, short_id, message);
                } else {
                    println!("  {} {}", short_id, message);
                }
            } else {
                if let Some(l) = sig_letter {
                    println!("  commit {} [{}]", oid, l);
                } else {
                    println!("  commit {}", oid);
                }
                if let Some(author_name) = commit.author().name() {
                    println!("  Author: {}", author_name);
                }
                println!(
                    "  Date:   {}",
                    chrono::DateTime::from_timestamp(ts, 0)
                        .map(|dt| dt.format("%Y-%m-%d %H:%M:%S").to_string())
                        .unwrap_or_else(|| "<unknown>".to_string())
                );
                println!();
                if let Some(msg) = commit.message() {
                    for line in msg.lines() {
                        println!("      {}", line);
                    }
                }
                println!();

                // Stat: show changed files count
                if stat {
                    if let Ok(parent) = commit.parent(0) {
                        let old_tree = parent.tree().ok();
                        let new_tree = commit.tree().ok();
                        if let (Some(old), Some(new)) = (old_tree, new_tree) {
                            let diff =
                                self.repository()
                                    .diff_tree_to_tree(Some(&old), Some(&new), None);
                            if let Ok(diff) = diff {
                                let stats = diff.stats()?;
                                println!(
                                    "  {} files changed, {} insertions(+), {} deletions(-)",
                                    stats.files_changed(),
                                    stats.insertions(),
                                    stats.deletions()
                                );
                                println!();
                            }
                        }
                    }
                }
            }

            shown += 1;
        }

        Ok(())
    }

    /// Render commit history as a graph (`torii log --graph`).
    /// Style picked from TORII_GRAPH_STYLE env var (ascii|curves|heavy);
    /// defaults to curves.
    fn log_graph(&self, limit: usize, include_all: bool) -> Result<()> {
        let style = std::env::var("TORII_GRAPH_STYLE")
            .ok()
            .and_then(|s| s.parse::<crate::graph::GraphStyle>().ok())
            .unwrap_or_default();
        let rendered = crate::graph::render_repo_with(self.repository(), limit, include_all, style)
            .map_err(crate::error::ToriiError::Git)?;
        let extra_pad = style.expanded_extra_lines();
        println!("📜 Commit Graph:");
        println!();
        for (commit, row) in &rendered {
            if !row.transition_line.is_empty() {
                println!("  {}", row.transition_line);
            }
            let refs_str = if commit.refs.is_empty() {
                String::new()
            } else {
                let badges: Vec<String> = commit
                    .refs
                    .iter()
                    .map(|r| crate::graph::format_ref_badge(r))
                    .collect();
                format!("{} ", badges.join(" "))
            };
            let summary = if commit.summary.chars().count() > 80 {
                let cut: String = commit.summary.chars().take(79).collect();
                format!("{}…", cut)
            } else {
                commit.summary.clone()
            };

            if extra_pad > 0 {
                // Expanded: commit row carries node + hash + badges; second
                // row indents the message under the lanes.
                println!(
                    "  {} {} {}",
                    row.commit_line,
                    commit.short_id,
                    refs_str.trim_end()
                );
                let pad_row = crate::graph::padding_row(&row.commit_line, style);
                println!("  {} {}", pad_row, summary);
                for _ in 1..extra_pad {
                    println!("  {}", pad_row);
                }
            } else {
                println!(
                    "  {} {} {}{}",
                    row.commit_line, commit.short_id, refs_str, summary
                );
            }
        }
        Ok(())
    }

    /// Show reflog (HEAD movement history)
    pub fn show_reflog(&self, count: usize) -> Result<()> {
        let reflog = self
            .repo
            .reflog("HEAD")
            .map_err(crate::error::ToriiError::Git)?;

        println!("📋 Reflog (HEAD movements):");
        println!();

        for (i, entry) in reflog.iter().enumerate() {
            if i >= count {
                break;
            }
            let oid_short = entry.id_new().to_string();
            let oid_short = &oid_short[..7.min(oid_short.len())];
            let message = entry.message().unwrap_or("");
            println!("  {} {}", oid_short, message);
        }

        println!();
        println!("💡 Restore a state: torii save --reset <commit-hash> --reset-mode soft");

        Ok(())
    }

    /// Rebase with a pre-written todo file (no editor required).
    /// Unix-only because it shells out to `git rebase -i` and needs a
    /// real shell to invoke the GIT_SEQUENCE_EDITOR helper script.
    #[cfg(unix)]
    pub fn rebase_with_todo(&self, base: &str, todo_file: &std::path::Path) -> Result<()> {
        // .git/ always has a parent (the work tree) for non-bare repos.
        // Surface a clear error rather than panicking if libgit2 ever surprises us.
        let repo_path = self
            .repo
            .path()
            .parent()
            .ok_or_else(|| {
                crate::error::ToriiError::RepoState(
                    "git directory has no parent (bare repo?)".to_string(),
                )
            })?
            .to_path_buf();
        let todo_abs = todo_file.canonicalize().map_err(|_| {
            crate::error::ToriiError::Usage(format!("Todo file not found: {}", todo_file.display()))
        })?;
        println!(
            "🔄 Rebasing from {} using todo file: {}",
            base,
            todo_abs.display()
        );
        let (todo_for_git, reword_map, has_interactive) = preprocess_reword_todo(&todo_abs)?;
        let editor = format!("cp {}", todo_for_git.display());
        let mut cmd = std::process::Command::new("git");
        cmd.args(["rebase", "-i", base])
            .env("GIT_SEQUENCE_EDITOR", &editor)
            .current_dir(&repo_path);
        install_message_editor(&mut cmd, &reword_map, has_interactive, &repo_path)?;
        let status = cmd.status()?;
        report_rebase_outcome(&repo_path, status);
        Ok(())
    }

    #[cfg(not(unix))]
    pub fn rebase_with_todo(&self, _base: &str, _todo_file: &std::path::Path) -> Result<()> {
        Err(crate::error::ToriiError::RepoState("Interactive rebase with todo file requires a Unix shell. Not supported on this platform.".to_string()))
    }

    /// Interactive rebase
    #[cfg(unix)]
    pub fn rebase_interactive(&self, base: &str) -> Result<()> {
        // .git/ always has a parent (the work tree) for non-bare repos.
        // Surface a clear error rather than panicking if libgit2 ever surprises us.
        let repo_path = self
            .repo
            .path()
            .parent()
            .ok_or_else(|| {
                crate::error::ToriiError::RepoState(
                    "git directory has no parent (bare repo?)".to_string(),
                )
            })?
            .to_path_buf();
        println!("🔄 Starting interactive rebase onto {}...", base);
        let status = std::process::Command::new("git")
            .args(["rebase", "-i", base])
            .current_dir(&repo_path)
            .status()?;
        report_rebase_outcome(&repo_path, status);
        Ok(())
    }

    #[cfg(not(unix))]
    pub fn rebase_interactive(&self, _base: &str) -> Result<()> {
        Err(crate::error::ToriiError::RepoState(
            "Interactive rebase requires a Unix terminal. Not supported on this platform."
                .to_string(),
        ))
    }

    /// Interactive rebase from the root commit (`git rebase -i --root`)
    #[cfg(unix)]
    pub fn rebase_root_interactive(&self) -> Result<()> {
        // .git/ always has a parent (the work tree) for non-bare repos.
        // Surface a clear error rather than panicking if libgit2 ever surprises us.
        let repo_path = self
            .repo
            .path()
            .parent()
            .ok_or_else(|| {
                crate::error::ToriiError::RepoState(
                    "git directory has no parent (bare repo?)".to_string(),
                )
            })?
            .to_path_buf();
        println!("🔄 Starting interactive rebase from root...");
        let status = std::process::Command::new("git")
            .args(["rebase", "-i", "--root"])
            .current_dir(&repo_path)
            .status()?;
        report_rebase_outcome(&repo_path, status);
        Ok(())
    }

    #[cfg(not(unix))]
    pub fn rebase_root_interactive(&self) -> Result<()> {
        Err(crate::error::ToriiError::RepoState(
            "Interactive rebase requires a Unix terminal. Not supported on this platform."
                .to_string(),
        ))
    }

    /// Rebase from the root commit using a pre-written todo file
    #[cfg(unix)]
    pub fn rebase_root_with_todo(&self, todo_file: &std::path::Path) -> Result<()> {
        // .git/ always has a parent (the work tree) for non-bare repos.
        // Surface a clear error rather than panicking if libgit2 ever surprises us.
        let repo_path = self
            .repo
            .path()
            .parent()
            .ok_or_else(|| {
                crate::error::ToriiError::RepoState(
                    "git directory has no parent (bare repo?)".to_string(),
                )
            })?
            .to_path_buf();
        let todo_abs = todo_file.canonicalize().map_err(|_| {
            crate::error::ToriiError::Usage(format!("Todo file not found: {}", todo_file.display()))
        })?;
        println!(
            "🔄 Rebasing from root using todo file: {}",
            todo_abs.display()
        );
        let (todo_for_git, reword_map, has_interactive) = preprocess_reword_todo(&todo_abs)?;
        let editor = format!("cp {}", todo_for_git.display());
        let mut cmd = std::process::Command::new("git");
        cmd.args(["rebase", "-i", "--root"])
            .env("GIT_SEQUENCE_EDITOR", &editor)
            .current_dir(&repo_path);
        install_message_editor(&mut cmd, &reword_map, has_interactive, &repo_path)?;
        let status = cmd.status()?;
        report_rebase_outcome(&repo_path, status);
        Ok(())
    }

    #[cfg(not(unix))]
    pub fn rebase_root_with_todo(&self, _todo_file: &std::path::Path) -> Result<()> {
        Err(crate::error::ToriiError::RepoState("Interactive rebase with todo file requires a Unix shell. Not supported on this platform.".to_string()))
    }

    /// Continue an in-progress rebase
    pub fn rebase_continue(&self) -> Result<()> {
        self.rebase_continue_with(&ManualResolver)?;
        Ok(())
    }

    /// Like [`rebase_continue`](Self::rebase_continue), but asks `r` at the
    /// current stop (if still conflicted) and at every later conflicted stop.
    pub fn rebase_continue_with(&self, r: &dyn ConflictResolver) -> Result<IntegrateOutcome> {
        // Two rebase formats coexist:
        //   - libgit2-initiated rebases → use Repository::open_rebase
        //   - `git rebase -i` (CLI, used for interactive/edit/reword) → not
        //     openable via libgit2; delegate to `git rebase --continue`
        // libgit2 also keeps its state in `rebase-merge/`, so only delegate
        // when it cannot open the rebase itself (or git marked it interactive).
        let git_dir = self.repo.path();
        let looks_cli = git_dir.join("rebase-apply").exists()
            || git_dir.join("rebase-merge/interactive").exists();
        let opened = if looks_cli {
            None
        } else {
            self.repo.open_rebase(None).ok()
        };
        let mut rebase = match opened {
            Some(rb) => rb,
            None if self.has_cli_rebase_in_progress() => {
                self.delegate_rebase_subcommand("--continue", "continued")?;
                return Ok(IntegrateOutcome::Done);
            }
            None => {
                return Err(crate::error::ToriiError::RepoState(
                    "No rebase in progress".to_string(),
                ))
            }
        };

        let sig = crate::core::resolve_signature(&self.repo)?;
        let remote_label = std::fs::read_to_string(self.repo.path().join("rebase-merge/onto_name"))
            .map(|s| s.trim().to_string())
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "upstream".to_string());

        // Current step: resolved by hand, or still conflicted.
        if let Some(cur) = rebase.operation_current() {
            if let Some(op_id) = rebase.nth(cur).map(|o| o.id()) {
                if let Some(out) =
                    self.rebase_commit_step(&mut rebase, op_id, &sig, &remote_label, r)?
                {
                    return Ok(out);
                }
            }
        }

        if let Some(out) = self.rebase_run_remaining(&mut rebase, &sig, &remote_label, r)? {
            return Ok(out);
        }

        rebase
            .finish(Some(&sig))
            .map_err(crate::error::ToriiError::Git)?;

        println!("✅ Rebase continued");
        Ok(IntegrateOutcome::Done)
    }

    /// Handle one rebase stop: ask `r` if the index is conflicted, then
    /// commit. `Some(Conflicts)` means stop; `None` means carry on.
    fn rebase_commit_step(
        &self,
        rebase: &mut git2::Rebase<'_>,
        op_id: git2::Oid,
        sig: &git2::Signature<'_>,
        remote_label: &str,
        r: &dyn ConflictResolver,
    ) -> Result<Option<IntegrateOutcome>> {
        let index = self.repo.index().map_err(crate::error::ToriiError::Git)?;
        if index.has_conflicts() {
            let label = self
                .repo
                .find_commit(op_id)
                .map(|c| {
                    let id = c.id().to_string();
                    format!("{} {}", &id[..7], c.summary().unwrap_or(""))
                })
                .unwrap_or_else(|_| op_id.to_string());
            let ctx = ConflictContext {
                op: OpKind::Rebase,
                local_label: label,
                remote_label: remote_label.to_string(),
            };
            let left = match resolve_with(&self.repo, &ctx, r) {
                Ok(n) => n,
                Err(e) => {
                    println!("⚠️  Rebase conflict. Resolve conflicts and run: torii history rebase --continue");
                    return Err(e.into());
                }
            };
            if left > 0 {
                println!("⚠️  Rebase conflict. Resolve conflicts and run: torii history rebase --continue");
                return Ok(Some(IntegrateOutcome::Conflicts(left)));
            }
        }
        // A replayed commit whose tree equals its parent (e.g. the remote
        // side won every conflict) is reported as Applied: drop it, as
        // git does, and go on.
        match rebase.commit(None, sig, None) {
            Ok(_) => {}
            Err(e) if e.code() == git2::ErrorCode::Applied => {}
            Err(e) => return Err(crate::error::ToriiError::Git(e)),
        }
        Ok(None)
    }

    /// Replay the remaining operations; stops early on unresolved conflicts.
    fn rebase_run_remaining(
        &self,
        rebase: &mut git2::Rebase<'_>,
        sig: &git2::Signature<'_>,
        remote_label: &str,
        r: &dyn ConflictResolver,
    ) -> Result<Option<IntegrateOutcome>> {
        while let Some(op) = rebase.next() {
            let op = op.map_err(crate::error::ToriiError::Git)?;
            if let Some(out) = self.rebase_commit_step(rebase, op.id(), sig, remote_label, r)? {
                return Ok(Some(out));
            }
        }
        Ok(None)
    }

    /// Abort the current rebase
    pub fn rebase_abort(&self) -> Result<()> {
        if self.has_cli_rebase_in_progress() {
            return self.delegate_rebase_subcommand("--abort", "aborted");
        }
        let mut rebase = self.repo.open_rebase(None).map_err(|_| {
            crate::error::ToriiError::RepoState("No rebase in progress".to_string())
        })?;

        rebase.abort().map_err(crate::error::ToriiError::Git)?;

        println!("✅ Rebase aborted");
        Ok(())
    }

    /// Skip current patch in rebase
    pub fn rebase_skip(&self) -> Result<()> {
        if self.has_cli_rebase_in_progress() {
            return self.delegate_rebase_subcommand("--skip", "skipped");
        }
        let mut rebase = self.repo.open_rebase(None).map_err(|_| {
            crate::error::ToriiError::RepoState("No rebase in progress".to_string())
        })?;

        let sig = crate::core::resolve_signature(&self.repo)?;

        // Advance past current step without committing
        rebase
            .next()
            .ok_or_else(|| {
                crate::error::ToriiError::RepoState("No current step to skip".to_string())
            })?
            .map_err(crate::error::ToriiError::Git)?;

        // Continue remaining steps
        while let Some(op) = rebase.next() {
            let _op = op.map_err(crate::error::ToriiError::Git)?;
            rebase
                .commit(None, &sig, None)
                .map_err(crate::error::ToriiError::Git)?;
        }

        rebase
            .finish(Some(&sig))
            .map_err(crate::error::ToriiError::Git)?;

        println!("✅ Patch skipped");
        Ok(())
    }

    /// True if a `git rebase -i` style rebase is paused on disk
    /// (libgit2's open_rebase does not see these — it only handles rebases
    /// created via the libgit2 API).
    fn has_cli_rebase_in_progress(&self) -> bool {
        let git_dir = self.repo.path();
        git_dir.join("rebase-merge").exists() || git_dir.join("rebase-apply").exists()
    }

    /// Run `git rebase <flag>` for CLI-managed rebases.
    fn delegate_rebase_subcommand(&self, flag: &str, verb: &str) -> Result<()> {
        // .git/ always has a parent (the work tree) for non-bare repos.
        // Surface a clear error rather than panicking if libgit2 ever surprises us.
        let repo_path = self
            .repo
            .path()
            .parent()
            .ok_or_else(|| {
                crate::error::ToriiError::RepoState(
                    "git directory has no parent (bare repo?)".to_string(),
                )
            })?
            .to_path_buf();
        let status = std::process::Command::new("git")
            .args(["rebase", flag])
            .current_dir(&repo_path)
            .status()
            .map_err(|e| crate::error::ToriiError::Subprocess {
                tool: "git".into(),
                message: format!("spawn git: {}", e),
            })?;
        report_rebase_outcome(&repo_path, status);
        // If the rebase finished cleanly (no in-progress dir), echo the verb.
        let still_active = repo_path.join(".git").join("rebase-merge").exists()
            || repo_path.join(".git").join("rebase-apply").exists();
        if !still_active && status.success() {
            println!("✅ Rebase {}", verb);
        }
        Ok(())
    }

    /// Show changes
    pub fn diff(&self, staged: bool, last: bool) -> Result<()> {
        if last {
            // Show diff of last commit
            let head = self.repository().head()?.peel_to_commit()?;
            let tree = head.tree()?;

            let parent_tree = if head.parent_count() > 0 {
                Some(head.parent(0)?.tree()?)
            } else {
                None
            };

            let diff =
                self.repository()
                    .diff_tree_to_tree(parent_tree.as_ref(), Some(&tree), None)?;

            self.print_diff(&diff)?;
        } else if staged {
            // Show staged changes. Before the first commit, HEAD is an
            // unborn branch with no tree to peel to — diff against an
            // empty tree instead of erroring, so everything staged shows
            // as added (matches `git diff --staged` on a fresh repo).
            let head_tree = match self.repository().head() {
                Ok(h) => Some(h.peel_to_tree()?),
                Err(e) if e.code() == git2::ErrorCode::UnbornBranch => None,
                Err(e) => return Err(e.into()),
            };
            let diff = self
                .repository()
                .diff_tree_to_index(head_tree.as_ref(), None, None)?;
            self.print_diff(&diff)?;
        } else {
            // Show unstaged changes
            let diff = self.repository().diff_index_to_workdir(None, None)?;
            self.print_diff(&diff)?;
        }

        Ok(())
    }

    fn print_diff(&self, diff: &git2::Diff) -> Result<()> {
        diff.print(git2::DiffFormat::Patch, |_delta, _hunk, line| {
            let origin = line.origin();
            let content = std::str::from_utf8(line.content()).unwrap_or("<binary>");

            match origin {
                '+' => print!("\x1b[32m+{}\x1b[0m", content),
                '-' => print!("\x1b[31m-{}\x1b[0m", content),
                _ => print!(" {}", content),
            }
            true
        })?;

        Ok(())
    }

    /// List local branches
    pub fn list_branches(&self) -> Result<Vec<String>> {
        let branches = self.repository().branches(Some(BranchType::Local))?;
        let mut branch_names = Vec::new();

        for branch in branches {
            let (branch, _) = branch?;
            if let Some(name) = branch.name()? {
                branch_names.push(name.to_string());
            }
        }

        Ok(branch_names)
    }

    /// List remote branches
    pub fn list_remote_branches(&self) -> Result<Vec<String>> {
        let branches = self.repository().branches(Some(BranchType::Remote))?;
        let mut branch_names = Vec::new();

        for branch in branches {
            let (branch, _) = branch?;
            if let Some(name) = branch.name()? {
                // Skip HEAD symrefs (e.g. origin/HEAD)
                if !name.ends_with("/HEAD") {
                    branch_names.push(name.to_string());
                }
            }
        }

        Ok(branch_names)
    }

    /// Create a new branch
    /// Create an orphan branch — sets HEAD to refs/heads/<name> without any parent.
    /// The next commit will be a new root. Index and working tree are left intact
    /// so the user can stage what they want before the first commit.
    pub fn create_orphan_branch(&self, name: &str) -> Result<()> {
        let refname = format!("refs/heads/{}", name);
        // Reject if branch already exists
        if self.repository().find_reference(&refname).is_ok() {
            return Err(crate::error::ToriiError::Usage(format!(
                "Branch '{}' already exists",
                name
            )));
        }
        // Point HEAD at the (yet-unborn) ref. libgit2 allows symbolic HEAD
        // pointing to a non-existent branch — the first commit will create it.
        self.repository()
            .set_head(&refname)
            .map_err(crate::error::ToriiError::Git)?;
        Ok(())
    }

    pub fn create_branch(&self, name: &str) -> Result<()> {
        let head = self.repository().head()?.peel_to_commit()?;
        self.repository().branch(name, &head, false)?;
        Ok(())
    }

    /// Create a branch at `rev` (any revision git understands) without
    /// switching to it.
    pub fn create_branch_at(&self, name: &str, rev: &str) -> Result<()> {
        let at = self.repository().revparse_single(rev)?.peel_to_commit()?;
        self.repository().branch(name, &at, false)?;
        Ok(())
    }

    /// Delete a branch
    pub fn delete_branch(&self, name: &str) -> Result<()> {
        let mut branch = self.repository().find_branch(name, BranchType::Local)?;
        branch.delete()?;
        Ok(())
    }

    /// Switch to a branch
    pub fn switch_branch(&self, name: &str) -> Result<()> {
        let obj = self
            .repository()
            .revparse_single(&format!("refs/heads/{}", name))?;
        let mut builder = git2::build::CheckoutBuilder::new();
        attach_checkout_progress(&mut builder);
        self.repository().checkout_tree(&obj, Some(&mut builder))?;
        self.repository()
            .set_head(&format!("refs/heads/{}", name))?;
        Ok(())
    }

    /// Checkout a remote branch — creates local tracking branch then switches to it
    pub fn checkout_remote_branch(&self, remote_name: &str) -> Result<()> {
        // remote_name is e.g. "origin/feature-x", local name is "feature-x"
        let local_name = remote_name
            .split_once('/')
            .map(|x| x.1)
            .unwrap_or(remote_name);
        let repo = self.repository();
        // Create local branch tracking the remote if it doesn't exist
        if repo.find_branch(local_name, BranchType::Local).is_err() {
            let obj = repo.revparse_single(&format!("refs/remotes/{}", remote_name))?;
            let commit = obj.peel_to_commit()?;
            let mut branch = repo.branch(local_name, &commit, false)?;
            // Set upstream tracking
            branch.set_upstream(Some(remote_name))?;
        }
        self.switch_branch(local_name)
    }

    /// Where a clone would land: the given directory, or the repository
    /// name derived from the URL.
    pub fn clone_target_dir(url: &str, directory: Option<&str>) -> String {
        match directory {
            Some(dir) => dir.to_string(),
            None => url
                .split('/')
                .next_back()
                .unwrap_or("repo")
                .trim_end_matches(".git")
                .to_string(),
        }
    }

    /// Clone a repository, reporting to the terminal.
    ///
    /// The work itself is [`clone_repo_with_progress`]; this is the sink
    /// the CLI wants — a line that rewrites itself. A caller that owns
    /// the screen (the TUI) passes its own sink instead of inheriting
    /// prints it cannot place.
    ///
    /// [`clone_repo_with_progress`]: GitRepo::clone_repo_with_progress
    pub fn clone_repo(url: &str, directory: Option<&str>) -> Result<()> {
        use std::io::Write;
        use std::time::Instant;

        let target = Self::clone_target_dir(url, directory);
        println!("🔄 Cloning {url} → {target}");

        // Same 100 ms floor the printing callback has always had: below
        // that the writes cost more than the information is worth.
        let mut last = Instant::now();
        let result = Self::clone_repo_with_progress(url, directory, &mut |p| {
            if !p.done() && last.elapsed().as_millis() < 100 {
                return true;
            }
            last = Instant::now();
            let mb = p.received_bytes as f64 / (1024.0 * 1024.0);
            // Two phases: receiving objects, then resolving deltas.
            // libgit2 reports both through the same callback, so emit
            // whichever is currently advancing.
            if p.total_deltas > 0 && p.received_objects == p.total_objects {
                let pct = (p.indexed_deltas * 100)
                    .checked_div(p.total_deltas)
                    .unwrap_or(100);
                print!(
                    "\r🧩 Resolving deltas {pct}%  {}/{}                       ",
                    p.indexed_deltas, p.total_deltas
                );
            } else {
                let pct = (p.received_objects * 100)
                    .checked_div(p.total_objects)
                    .unwrap_or(0);
                print!(
                    "\r📥 {pct}%  {}/{} objects  {} indexed  {mb:.1} MB       ",
                    p.received_objects, p.total_objects, p.indexed_objects
                );
            }
            let _ = std::io::stdout().flush();
            // Nothing here can ask for a stop: on the terminal that is
            // Ctrl-C's job, and it does not go through this callback.
            true
        });
        println!();
        result
    }

    /// Clone a repository, handing every progress report to `on_progress`.
    ///
    /// Nothing here writes to the terminal: this is the path a caller
    /// that owns the screen can take. Credentials, the shallow-clone
    /// env var and the empty-remote HEAD fixup are the same either way,
    /// because there is one implementation of them.
    ///
    /// **`on_progress` returns whether to carry on.** `false` stops the
    /// clone, and it comes back as an `Err` — a stopped clone is not a
    /// successful one, and the caller who asked for the stop is the one
    /// that knows the difference. Two things are worth knowing before
    /// relying on it:
    ///
    /// - The callback is the *transfer* callback, so a stop lands during
    ///   the fetch. Once every object is down and libgit2 has moved on to
    ///   writing the working tree, nothing asks again.
    /// - Nothing is left behind. libgit2 removes the tree it created on
    ///   any failed clone, and keeps the root directory only when that
    ///   directory already existed before the clone began.
    pub fn clone_repo_with_progress(
        url: &str,
        directory: Option<&str>,
        on_progress: &mut dyn FnMut(CloneProgress) -> bool,
    ) -> Result<()> {
        let target = Self::clone_target_dir(url, directory);

        // Token lookups inside the credentials closure use the unified
        // resolver in `crate::auth::resolve_token`; no global config
        // load needed here.
        let mut callbacks = git2::RemoteCallbacks::new();
        let url_owned = url.to_string();
        callbacks.credentials(move |_url, username_from_url, allowed_types| {
            if allowed_types.contains(git2::CredentialType::SSH_KEY) {
                let username = username_from_url.unwrap_or("git");
                let home = dirs::home_dir().unwrap_or_default();
                let ed25519 = home.join(".ssh").join("id_ed25519");
                let rsa = home.join(".ssh").join("id_rsa");
                if ed25519.exists() {
                    return git2::Cred::ssh_key(username, None, &ed25519, None);
                } else if rsa.exists() {
                    return git2::Cred::ssh_key(username, None, &rsa, None);
                } else {
                    return git2::Cred::ssh_key_from_agent(username);
                }
            }
            if allowed_types.contains(git2::CredentialType::USER_PASS_PLAINTEXT) {
                // Pick provider based on hostname, then route through the
                // unified token resolver (env > local > global).
                let provider = if url_owned.contains("github.com") {
                    "github"
                } else if url_owned.contains("gitlab.com") {
                    "gitlab"
                } else if url_owned.contains("codeberg.org") {
                    "codeberg"
                } else if url_owned.contains("bitbucket.org") {
                    "bitbucket"
                } else {
                    "gitea"
                };
                if let Some(token) = crate::auth::resolve_token(provider, ".").value {
                    return git2::Cred::userpass_plaintext("oauth2", &token);
                }
            }
            git2::Cred::default()
        });

        callbacks.transfer_progress(move |stats| {
            on_progress(CloneProgress {
                received_objects: stats.received_objects(),
                total_objects: stats.total_objects(),
                indexed_objects: stats.indexed_objects(),
                indexed_deltas: stats.indexed_deltas(),
                total_deltas: stats.total_deltas(),
                received_bytes: stats.received_bytes(),
            })
        });

        let mut fetch_opts = git2::FetchOptions::new();
        fetch_opts.remote_callbacks(callbacks);
        // Allow shallow clones via env var (no CLI flag yet, but unblocks
        // huge repos like servo/chromium today). 0 / unset = full history.
        if let Ok(d) = std::env::var("TORII_CLONE_DEPTH") {
            if let Ok(depth) = d.parse::<i32>() {
                if depth > 0 {
                    fetch_opts.depth(depth);
                }
            }
        }

        let cloned = git2::build::RepoBuilder::new()
            .fetch_options(fetch_opts)
            .clone(url, std::path::Path::new(&target))?;

        // If the remote was empty (no advertised refs), libgit2 falls back
        // to whatever `init.defaultBranch` is — historically "master" — even
        // when the GitLab/GitHub project page declares "main" as the default.
        // Override HEAD to the user-configured default (config: git.default_branch,
        // default "main") so a follow-up `torii sync --pull` doesn't chase a
        // ref that doesn't exist on the remote.
        if cloned.is_empty().unwrap_or(false) {
            let cfg = crate::config::ToriiConfig::load_global().unwrap_or_default();
            let default = cfg.git.default_branch.trim();
            let default = if default.is_empty() { "main" } else { default };
            let _ = cloned.set_head(&format!("refs/heads/{}", default));
        }

        Ok(())
    }

    /// Rename a branch
    pub fn rename_branch(&self, old_name: &str, new_name: &str) -> Result<()> {
        let mut branch = self
            .repo
            .find_branch(old_name, git2::BranchType::Local)
            .map_err(crate::error::ToriiError::Git)?;
        branch
            .rename(new_name, false)
            .map_err(crate::error::ToriiError::Git)?;
        Ok(())
    }

    /// Rewrite commit history with new dates
    pub fn rewrite_history(&self, start_date: &str, end_date: &str) -> Result<()> {
        println!("🔄 Rewriting commit history...");

        let start_ts = parse_rewrite_boundary(start_date, "start", false)?;
        let end_ts = parse_rewrite_boundary(end_date, "end", true)?;
        if end_ts < start_ts {
            return Err(crate::error::ToriiError::Usage(format!(
                "End date `{}` is before start date `{}` — the rewrite would \
                 walk history backwards.",
                end_date.trim(),
                start_date.trim()
            )));
        }

        let mut revwalk = self.repo.revwalk().map_err(crate::error::ToriiError::Git)?;
        revwalk.push_head().map_err(crate::error::ToriiError::Git)?;
        revwalk
            .set_sorting(git2::Sort::REVERSE | git2::Sort::TIME)
            .map_err(crate::error::ToriiError::Git)?;

        let oids: Vec<git2::Oid> = revwalk.filter_map(|r| r.ok()).collect();

        let total = oids.len();
        if total == 0 {
            return Ok(());
        }

        let interval = (end_ts - start_ts) / (total as i64 - 1).max(1);

        // Walk oldest→newest, rewrite each commit with new timestamp
        let mut old_to_new: std::collections::HashMap<git2::Oid, git2::Oid> =
            std::collections::HashMap::new();

        for (i, oid) in oids.iter().enumerate() {
            let commit = self
                .repo
                .find_commit(*oid)
                .map_err(crate::error::ToriiError::Git)?;

            let new_ts = start_ts + (i as i64 * interval);
            let new_time = git2::Time::new(new_ts, 0);

            let author = commit.author();
            let committer = commit.committer();
            let new_author = git2::Signature::new(
                author.name().unwrap_or(""),
                author.email().unwrap_or(""),
                &new_time,
            )
            .map_err(crate::error::ToriiError::Git)?;
            let new_committer = git2::Signature::new(
                committer.name().unwrap_or(""),
                committer.email().unwrap_or(""),
                &new_time,
            )
            .map_err(crate::error::ToriiError::Git)?;

            let tree = commit.tree().map_err(crate::error::ToriiError::Git)?;
            let parents: Vec<git2::Commit> = commit
                .parent_ids()
                .filter_map(|pid| {
                    old_to_new
                        .get(&pid)
                        .and_then(|new_pid| self.repo.find_commit(*new_pid).ok())
                        .or_else(|| self.repo.find_commit(pid).ok())
                })
                .collect();
            let parent_refs: Vec<&git2::Commit> = parents.iter().collect();

            let new_oid = crate::core::commit_inner_split(
                &self.repo,
                None,
                &new_author,
                &new_committer,
                commit.message().unwrap_or(""),
                &tree,
                &parent_refs,
            )?;

            old_to_new.insert(*oid, new_oid);
        }

        // Update HEAD to point to the new tip
        if let Some(new_tip) = oids.last().and_then(|oid| old_to_new.get(oid)) {
            let head = self.repo.head().map_err(crate::error::ToriiError::Git)?;
            if let Some(branch_name) = head.shorthand() {
                let refname = format!("refs/heads/{}", branch_name);
                self.repo
                    .reference(&refname, *new_tip, true, "history rewrite")
                    .map_err(crate::error::ToriiError::Git)?;
            }
        }

        println!("✅ Rewrote {} commits", total);
        println!("💡 Run 'torii sync --force' to update remote");
        Ok(())
    }

    /// Remove a file from the entire git history
    pub fn remove_file_from_history(&self, file_path: &str) -> Result<()> {
        println!("🗑️  Removing '{}' from entire history...", file_path);

        let mut revwalk = self.repo.revwalk().map_err(crate::error::ToriiError::Git)?;
        revwalk
            .push_glob("refs/heads/*")
            .map_err(crate::error::ToriiError::Git)?;
        revwalk
            .set_sorting(git2::Sort::REVERSE | git2::Sort::TOPOLOGICAL)
            .map_err(crate::error::ToriiError::Git)?;

        let oids: Vec<git2::Oid> = revwalk.filter_map(|r| r.ok()).collect();
        let mut old_to_new: std::collections::HashMap<git2::Oid, git2::Oid> =
            std::collections::HashMap::new();
        let mut modified = 0usize;

        for oid in &oids {
            let commit = self
                .repo
                .find_commit(*oid)
                .map_err(crate::error::ToriiError::Git)?;
            let tree = commit.tree().map_err(crate::error::ToriiError::Git)?;

            // Build new tree without the target file
            let new_tree_oid = remove_path_from_tree(&self.repo, &tree, file_path)?;

            let parents: Vec<git2::Commit> = commit
                .parent_ids()
                .filter_map(|pid| {
                    old_to_new
                        .get(&pid)
                        .and_then(|new_pid| self.repo.find_commit(*new_pid).ok())
                        .or_else(|| self.repo.find_commit(pid).ok())
                })
                .collect();
            let parent_refs: Vec<&git2::Commit> = parents.iter().collect();

            let new_tree = self
                .repo
                .find_tree(new_tree_oid)
                .map_err(crate::error::ToriiError::Git)?;

            if new_tree_oid != tree.id() {
                modified += 1;
            }

            let new_oid = crate::core::commit_inner_split(
                &self.repo,
                None,
                &commit.author(),
                &commit.committer(),
                commit.message().unwrap_or(""),
                &new_tree,
                &parent_refs,
            )?;

            old_to_new.insert(*oid, new_oid);
        }

        // Update all branch refs
        let branches: Vec<(String, git2::Oid)> = self
            .repo
            .branches(Some(git2::BranchType::Local))
            .map_err(crate::error::ToriiError::Git)?
            .filter_map(|b| b.ok())
            .filter_map(|(branch, _)| {
                let name = branch.name().ok()??.to_string();
                let oid = branch.get().target()?;
                Some((name, oid))
            })
            .collect();

        for (name, old_oid) in branches {
            if let Some(new_oid) = old_to_new.get(&old_oid) {
                let refname = format!("refs/heads/{}", name);
                let _ = self
                    .repo
                    .reference(&refname, *new_oid, true, "remove file from history");
            }
        }

        // Sync working tree + index with the new HEAD so subsequent operations
        // (notably `save --amend`) don't see the pre-rewrite state cached in the index.
        if let Ok(head) = self.repo.head() {
            if let Ok(commit) = head.peel_to_commit() {
                let mut checkout = git2::build::CheckoutBuilder::default();
                checkout.force();
                let _ = self
                    .repo
                    .checkout_tree(commit.as_object(), Some(&mut checkout));
                let mut index = self.repo.index().map_err(crate::error::ToriiError::Git)?;
                let _ = index.read_tree(&commit.tree().map_err(crate::error::ToriiError::Git)?);
                let _ = index.write();
            }
        }

        println!("✅ '{}' removed from {} commits", file_path, modified);
        println!("💡 Run 'torii history clean' then 'torii sync --force' to update remote");
        Ok(())
    }

    /// Clean up repository (expire reflogs, remove stale backup refs)
    pub fn clean_history(&self) -> Result<()> {
        println!("🧹 Cleaning repository...");

        // Remove filter-branch backup refs
        let orig_refs = self.repo.path().join("refs").join("original");
        if orig_refs.exists() {
            let _ = std::fs::remove_dir_all(&orig_refs);
        }

        // Expire reflogs by deleting reflog files (git2 has no expire API)
        let logs_dir = self.repo.path().join("logs");
        if logs_dir.exists() {
            let _ = remove_dir_contents(&logs_dir);
        }

        println!("✅ Repository cleaned");
        Ok(())
    }

    /// Verify remote repository status
    pub fn verify_remote(&self) -> Result<()> {
        println!("🔍 Verifying remote status...\n");

        let local_oid = self
            .repo
            .head()
            .map_err(crate::error::ToriiError::Git)?
            .target()
            .ok_or_else(|| crate::error::ToriiError::RepoState("No HEAD".to_string()))?;

        let local_hash = local_oid.to_string();

        // Query the live remote, not the local cached `refs/remotes/origin/*`
        // (which is stale until the next fetch and was producing false
        // "in sync" reports right after a silently-failed push).
        let branch = self.get_current_branch()?;
        let mut remote = self
            .repo
            .find_remote("origin")
            .map_err(crate::error::ToriiError::Git)?;
        let remote_url = remote.url().unwrap_or("").to_string();
        let callbacks = crate::core::GitRepo::auth_callbacks_for(&remote_url);
        remote
            .connect_auth(git2::Direction::Fetch, Some(callbacks), None)
            .map_err(crate::error::ToriiError::Git)?;

        let remote_ref = format!("refs/heads/{}", branch);
        let remote_hash_opt = remote
            .list()
            .map_err(crate::error::ToriiError::Git)?
            .iter()
            .find(|h| h.name() == remote_ref)
            .map(|h| h.oid().to_string());

        let _ = remote.disconnect();

        let remote_hash = remote_hash_opt
            .clone()
            .unwrap_or_else(|| "(no such ref on remote)".to_string());

        println!("Local HEAD:  {}", &local_hash[..7.min(local_hash.len())]);
        println!(
            "Remote HEAD: {}",
            if remote_hash_opt.is_some() {
                remote_hash[..7.min(remote_hash.len())].to_string()
            } else {
                remote_hash.clone()
            }
        );

        let verdict = match remote_hash_opt {
            None => RemoteVerdict::NoSuchRef { branch },
            Some(rh) if rh == local_hash => RemoteVerdict::InSync,
            Some(rh) => match git2::Oid::from_str(&rh)
                .ok()
                .filter(|oid| self.repo.find_commit(*oid).is_ok())
                .and_then(|oid| self.repo.graph_ahead_behind(local_oid, oid).ok())
            {
                Some((ahead, behind)) => RemoteVerdict::from_counts(ahead, behind),
                // The remote's commit is not in this object store, so the two
                // cannot be compared without fetching. Saying "diverged" here
                // is what used to send people to --force.
                None => RemoteVerdict::Unknown,
            },
        };
        println!();
        for line in verdict.lines() {
            println!("{line}");
        }

        Ok(())
    }

    /// Fetch from remote without merging
    pub fn fetch(&self) -> Result<()> {
        crate::util::output::note("🔄 Fetching from remote...");
        self.fetch_one("origin")?;
        Ok(())
    }

    /// Fetch from a specific named remote. Errors with a helpful hint
    /// listing configured remotes if the name is not in `.git/config`.
    pub fn fetch_named(&self, name: &str) -> Result<()> {
        // Validate the remote exists up-front so the error message names
        // the missing remote (libgit2's own error is generic).
        if self.repo.find_remote(name).is_err() {
            let configured: Vec<String> = self
                .repo
                .remotes()
                .map_err(crate::error::ToriiError::Git)?
                .iter()
                .flatten()
                .map(String::from)
                .collect();
            let list = if configured.is_empty() {
                "(none — add one with `torii remote link <name> --url <url>`)".to_string()
            } else {
                configured.join(", ")
            };
            return Err(crate::error::ToriiError::InvalidConfig(format!(
                "no remote '{}' configured. Configured remotes: {}",
                name, list
            )));
        }
        crate::util::output::note(format!("🔄 Fetching from '{}'...", name));
        self.fetch_one(name)?;
        crate::util::output::note(format!("✅ Fetched from '{}'", name));
        Ok(())
    }

    /// Fetch from every configured remote. Prints one line per remote
    /// with status, returns Err if any single remote failed (the others
    /// still get attempted before the error surfaces).
    pub fn fetch_all(&self) -> Result<()> {
        let names: Vec<String> = self
            .repo
            .remotes()
            .map_err(crate::error::ToriiError::Git)?
            .iter()
            .flatten()
            .map(String::from)
            .collect();
        if names.is_empty() {
            return Err(crate::error::ToriiError::InvalidConfig(
                "no remotes configured. Add one with `torii remote link <name> --url <url>`"
                    .to_string(),
            ));
        }
        crate::util::output::note(format!("🔄 Fetching from {} remote(s)...", names.len()));
        let mut failures: Vec<(String, String)> = Vec::new();
        for name in &names {
            match self.fetch_one(name) {
                Ok(()) => crate::util::output::note(format!("  ✅ {}", name)),
                Err(e) => {
                    crate::util::output::note(format!("  ❌ {}: {}", name, e));
                    failures.push((name.clone(), e.to_string()));
                }
            }
        }
        if failures.is_empty() {
            crate::util::output::note(format!("✅ Fetched from all {} remote(s)", names.len()));
            Ok(())
        } else {
            Err(crate::error::ToriiError::Network {
                provider: "remotes".into(),
                message: format!(
                    "{}/{} remote(s) failed to fetch: {}",
                    failures.len(),
                    names.len(),
                    failures
                        .iter()
                        .map(|(n, _)| n.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            })
        }
    }

    /// Shared fetch implementation: refspec defaults to whatever is in
    /// `.git/config` for this remote (libgit2 reads it when an empty
    /// slice is passed). Honors auth callbacks + progress display.
    fn fetch_one(&self, name: &str) -> Result<()> {
        let mut remote = self
            .repo
            .find_remote(name)
            .map_err(crate::error::ToriiError::Git)?;
        let remote_url = remote.url().unwrap_or("").to_string();
        let mut callbacks = GitRepo::auth_callbacks_for(&remote_url);
        GitRepo::attach_fetch_progress(&mut callbacks);
        let mut fetch_options = git2::FetchOptions::new();
        fetch_options.remote_callbacks(callbacks);
        remote
            .fetch(&[] as &[&str], Some(&mut fetch_options), None)
            .map_err(crate::error::ToriiError::Git)?;
        Ok(())
    }

    /// Revert a specific commit
    pub fn revert_commit(&self, commit_hash: &str) -> Result<()> {
        println!("🔄 Reverting commit {}...", commit_hash);

        let commit = self
            .repo
            .revparse_single(commit_hash)
            .map_err(crate::error::ToriiError::Git)?
            .peel_to_commit()
            .map_err(crate::error::ToriiError::Git)?;

        self.repo
            .revert(&commit, None)
            .map_err(crate::error::ToriiError::Git)?;

        // Commit the revert
        let sig = crate::core::resolve_signature(&self.repo)?;
        let mut index = self.repo.index().map_err(crate::error::ToriiError::Git)?;
        let tree_oid = index.write_tree().map_err(crate::error::ToriiError::Git)?;
        let tree = self
            .repo
            .find_tree(tree_oid)
            .map_err(crate::error::ToriiError::Git)?;
        let head = self
            .repo
            .head()
            .map_err(crate::error::ToriiError::Git)?
            .peel_to_commit()
            .map_err(crate::error::ToriiError::Git)?;
        let msg = format!("Revert \"{}\"", commit.summary().unwrap_or(commit_hash));
        crate::core::commit_inner(&self.repo, Some("HEAD"), &sig, &msg, &tree, &[&head])?;

        println!(
            "✅ Reverted commit {}",
            &commit_hash[..7.min(commit_hash.len())]
        );
        Ok(())
    }

    /// Reset to a specific commit
    pub fn reset_commit(&self, commit_hash: &str, mode: &str) -> Result<()> {
        println!("🔄 Resetting to commit {} (mode: {})...", commit_hash, mode);

        let obj = self
            .repo
            .revparse_single(commit_hash)
            .map_err(crate::error::ToriiError::Git)?;
        let commit = obj
            .peel_to_commit()
            .map_err(crate::error::ToriiError::Git)?;

        let reset_type = match mode {
            "soft" => git2::ResetType::Soft,
            "hard" => git2::ResetType::Hard,
            _ => git2::ResetType::Mixed,
        };

        self.repo
            .reset(commit.as_object(), reset_type, None)
            .map_err(crate::error::ToriiError::Git)?;

        let short = commit.id().to_string();
        println!("✅ Reset to {}", &short[..7]);
        Ok(())
    }

    /// Resolve a branch-ish name to a reference. Local branches win; then
    /// remote-tracking branches (so `torii sync origin/main --merge` integrates
    /// a diverged upstream — previously only `refs/heads/*` resolved and the
    /// diverged-pull error suggested a command that could not work); finally
    /// git's own short-name DWIM as a fallback.
    pub fn resolve_branchish(&self, name: &str) -> Result<git2::Reference<'_>> {
        if let Ok(r) = self.repo.find_reference(&format!("refs/heads/{}", name)) {
            return Ok(r);
        }
        if let Ok(r) = self.repo.find_reference(&format!("refs/remotes/{}", name)) {
            return Ok(r);
        }
        self.repo
            .resolve_reference_from_short_name(name)
            .map_err(crate::error::ToriiError::Git)
    }

    /// Merge a branch (local or remote-tracking, e.g. `origin/main`) into the
    /// current branch
    pub fn merge_branch(&self, branch_name: &str) -> Result<()> {
        self.merge_branch_with(branch_name, &ManualResolver)?;
        Ok(())
    }

    /// Like [`merge_branch`](Self::merge_branch), but asks `r` how to resolve
    /// conflicts and finishes the merge when none remain.
    pub fn merge_branch_with(
        &self,
        branch_name: &str,
        r: &dyn ConflictResolver,
    ) -> Result<IntegrateOutcome> {
        let resolved = self.resolve_branchish(branch_name)?;
        let annotated = self
            .repo
            .reference_to_annotated_commit(&resolved)
            .map_err(crate::error::ToriiError::Git)?;

        let (analysis, _) = self
            .repo
            .merge_analysis(&[&annotated])
            .map_err(crate::error::ToriiError::Git)?;

        if analysis.is_up_to_date() {
            println!("Already up to date.");
            return Ok(IntegrateOutcome::Done);
        }

        if analysis.is_fast_forward() {
            self.fast_forward_to(annotated.id(), "Fast-forward")?;
            println!("✅ Fast-forward merged {}", branch_name);
        } else {
            // Normal merge commit
            self.repo
                .merge(&[&annotated], None, None)
                .map_err(crate::error::ToriiError::Git)?;

            let mut index = self.repo.index().map_err(crate::error::ToriiError::Git)?;
            if index.has_conflicts() {
                let ctx = ConflictContext {
                    op: OpKind::Merge,
                    local_label: self
                        .get_current_branch()
                        .unwrap_or_else(|_| "HEAD".to_string()),
                    remote_label: branch_name.to_string(),
                };
                let left = match resolve_with(&self.repo, &ctx, r) {
                    Ok(n) => n,
                    Err(e) => {
                        println!(
                            "⚠️  Merge conflicts detected. Resolve them and run: torii save -m \"merge\""
                        );
                        return Err(e.into());
                    }
                };
                if left > 0 {
                    println!(
                        "⚠️  Merge conflicts detected. Resolve them and run: torii save -m \"merge\""
                    );
                    return Ok(IntegrateOutcome::Conflicts(left));
                }
                // resolve_files saved the index to disk; reload our handle.
                index = self.repo.index().map_err(crate::error::ToriiError::Git)?;
            }

            let tree_oid = index.write_tree().map_err(crate::error::ToriiError::Git)?;
            let tree = self
                .repo
                .find_tree(tree_oid)
                .map_err(crate::error::ToriiError::Git)?;
            let sig = crate::core::resolve_signature(&self.repo)?;
            let head = self
                .repo
                .head()
                .map_err(crate::error::ToriiError::Git)?
                .peel_to_commit()
                .map_err(crate::error::ToriiError::Git)?;
            // Second parent = the commit resolved above (NOT a fresh
            // refs/heads lookup, which would fail for remote-tracking names).
            let branch_commit = self
                .repo
                .find_commit(annotated.id())
                .map_err(crate::error::ToriiError::Git)?;
            let msg = format!("Merge branch '{}'", branch_name);
            crate::core::commit_inner(
                &self.repo,
                Some("HEAD"),
                &sig,
                &msg,
                &tree,
                &[&head, &branch_commit],
            )?;
            self.repo
                .cleanup_state()
                .map_err(crate::error::ToriiError::Git)?;

            println!("✅ Merged {}", branch_name);
        }

        Ok(IntegrateOutcome::Done)
    }

    /// Rebase current branch onto another branch (local or remote-tracking)
    pub fn rebase_branch(&self, branch_name: &str) -> Result<()> {
        self.rebase_branch_with(branch_name, &ManualResolver)?;
        Ok(())
    }

    /// Like [`rebase_branch`](Self::rebase_branch), but asks `r` at every
    /// conflicted stop and carries on when none remain.
    pub fn rebase_branch_with(
        &self,
        branch_name: &str,
        r: &dyn ConflictResolver,
    ) -> Result<IntegrateOutcome> {
        // git2's Rebase API is available — use it for non-interactive rebase
        let resolved = self.resolve_branchish(branch_name)?;
        let upstream = self
            .repo
            .reference_to_annotated_commit(&resolved)
            .map_err(crate::error::ToriiError::Git)?;

        let mut rebase = self
            .repo
            .rebase(None, Some(&upstream), None, None)
            .map_err(crate::error::ToriiError::Git)?;

        let sig = crate::core::resolve_signature(&self.repo)?;

        if let Some(out) = self.rebase_run_remaining(&mut rebase, &sig, branch_name, r)? {
            return Ok(out);
        }

        rebase
            .finish(Some(&sig))
            .map_err(crate::error::ToriiError::Git)?;

        println!("✅ Rebased onto {}", branch_name);
        Ok(IntegrateOutcome::Done)
    }

    /// List all tracked files in the index
    #[allow(dead_code)]
    pub fn ls(&self, path_filter: Option<&str>) -> Result<()> {
        let mut index = self.repo.index()?;
        index.read(true)?;

        let entries: Vec<_> = index
            .iter()
            .filter(|e| {
                let path = String::from_utf8_lossy(&e.path).to_string();
                match path_filter {
                    Some(filter) => path.starts_with(filter),
                    None => true,
                }
            })
            .collect();

        if entries.is_empty() {
            println!("No tracked files.");
            return Ok(());
        }

        for entry in &entries {
            let path = String::from_utf8_lossy(&entry.path);
            println!("{}", path);
        }

        println!();
        println!("{} tracked file(s)", entries.len());

        Ok(())
    }

    /// Show details of a commit, tag, or file at a given ref
    pub fn show(&self, object: Option<&str>) -> Result<()> {
        // Use the ref or default to HEAD
        let target = object.unwrap_or("HEAD");

        // Try to resolve as commit first
        let resolved = self.repo.revparse_single(target);

        match resolved {
            Ok(obj) => {
                match obj.kind() {
                    Some(git2::ObjectType::Commit) => {
                        let commit = obj.peel_to_commit()?;
                        let sig = commit.author();
                        let time = commit.time();
                        let timestamp =
                            chrono::DateTime::from_timestamp(time.seconds(), 0).unwrap_or_default();

                        println!("commit {}", commit.id());
                        println!(
                            "Author: {} <{}>",
                            sig.name().unwrap_or(""),
                            sig.email().unwrap_or("")
                        );
                        println!("Date:   {}", timestamp.format("%Y-%m-%d %H:%M:%S"));
                        println!();
                        println!("    {}", commit.message().unwrap_or("").trim());
                        println!();

                        // Show diff vs parent via git2
                        let commit_tree = commit.tree().ok();
                        let parent_tree = commit.parent(0).ok().and_then(|p| p.tree().ok());
                        if let Some(new_tree) = commit_tree {
                            let diff = self.repo.diff_tree_to_tree(
                                parent_tree.as_ref(),
                                Some(&new_tree),
                                None,
                            )?;
                            diff.print(git2::DiffFormat::Patch, |_delta, _hunk, line| {
                                let origin = line.origin();
                                let content = std::str::from_utf8(line.content()).unwrap_or("");
                                match origin {
                                    '+' => print!("\x1b[32m+{}\x1b[0m", content),
                                    '-' => print!("\x1b[31m-{}\x1b[0m", content),
                                    'H' | 'F' => print!("{}", content),
                                    _ => print!(" {}", content),
                                }
                                true
                            })?;
                        }
                    }
                    Some(git2::ObjectType::Tag) => {
                        let tag = obj.peel_to_tag()?;
                        println!("tag {}", tag.name().unwrap_or(""));
                        if let Some(tagger) = tag.tagger() {
                            println!(
                                "Tagger: {} <{}>",
                                tagger.name().unwrap_or(""),
                                tagger.email().unwrap_or("")
                            );
                        }
                        println!();
                        println!("{}", tag.message().unwrap_or("").trim());
                    }
                    Some(git2::ObjectType::Blob) => {
                        let blob = obj.peel_to_blob()?;
                        let content = std::str::from_utf8(blob.content()).unwrap_or("<binary>");
                        print!("{}", content);
                    }
                    _ => {
                        println!("{}", obj.id());
                    }
                }
            }
            Err(_) => {
                return Err(crate::error::ToriiError::Usage(format!(
                    "Unknown ref or object: '{}'",
                    target
                )));
            }
        }

        Ok(())
    }
}

/// Parse one end of the `torii history rewrite` range.
///
/// Both the CLI help and the TUI prompt advertise `YYYY-MM-DD HH:MM`,
/// and that was the one form the old code could not read: it appended a
/// time of its own before parsing, so a date that already carried an
/// hour became `2026-01-01 12:00 00:00` and was rejected as invalid.
/// The failure surfaced as `Invalid start date` in the CLI and as a
/// wordless no-op in the TUI, which is how it survived.
///
/// Both spellings are accepted now. A bare date keeps the boundaries the
/// range always had — the first minute of the day for the start, the
/// last one for the end — so existing invocations are unaffected.
fn parse_rewrite_boundary(input: &str, which: &str, end_of_day: bool) -> Result<i64> {
    let input = input.trim();
    if let Ok(dt) = NaiveDateTime::parse_from_str(input, "%Y-%m-%d %H:%M") {
        return Ok(dt.and_utc().timestamp());
    }
    let implied = if end_of_day { "23:59" } else { "00:00" };
    NaiveDateTime::parse_from_str(&format!("{} {}", input, implied), "%Y-%m-%d %H:%M")
        .map(|dt| dt.and_utc().timestamp())
        .map_err(|_| {
            crate::error::ToriiError::Usage(format!(
                "Invalid {} date `{}`. Expected YYYY-MM-DD or YYYY-MM-DD HH:MM.",
                which, input
            ))
        })
}

/// 0.7.35 — one-letter signature verdict for `log --signatures`.
/// libgit2's `commit_extract_signature` returns both the armor and the
/// raw signed payload; we hand them to `crate::gpg::verify` and bucket
/// the result. Verifies against the local keyring, so an unfamiliar
/// signer shows as `U` (unknown), not `B` (bad).
// Porcelain tier (see `core::commit_inner`): raw `git2` params for the TUI.
#[doc(hidden)]
pub fn signature_letter(repo: &git2::Repository, oid: git2::Oid) -> &'static str {
    let (sig_buf, payload_buf) = match repo.extract_signature(&oid, None) {
        Ok(pair) => pair,
        Err(_) => return "N",
    };
    let sig_bytes: &[u8] = &sig_buf;
    let payload: Vec<u8> = payload_buf.to_vec();
    let armor = match std::str::from_utf8(sig_bytes) {
        Ok(s) => s.to_string(),
        Err(_) => return "B",
    };

    let program = repo
        .workdir()
        .and_then(|wd| crate::config::ToriiConfig::load_local(wd).ok())
        .and_then(|c| c.git.gpg_program);

    match crate::gpg::verify(&armor, &payload, program.as_deref()) {
        Ok(crate::gpg::VerifyStatus::Good { .. }) => "G",
        Ok(crate::gpg::VerifyStatus::UnknownKey { .. }) => "U",
        Ok(crate::gpg::VerifyStatus::Bad) => "B",
        Ok(crate::gpg::VerifyStatus::Other(_)) | Err(_) => "?",
    }
}

fn remove_path_from_tree(
    repo: &git2::Repository,
    tree: &git2::Tree,
    path: &str,
) -> crate::error::Result<git2::Oid> {
    let mut builder = repo
        .treebuilder(Some(tree))
        .map_err(crate::error::ToriiError::Git)?;

    let parts: Vec<&str> = path.splitn(2, '/').collect();
    if parts.len() == 1 {
        // Leaf — just remove it
        let _ = builder.remove(parts[0]);
    } else {
        let dir = parts[0];
        let rest = parts[1];
        if let Ok(entry) = tree.get_name(dir).ok_or(git2::Error::from_str("not found")) {
            if let Ok(sub_tree) = repo.find_tree(entry.id()) {
                let new_sub_oid = remove_path_from_tree(repo, &sub_tree, rest)?;
                let new_sub = repo
                    .find_tree(new_sub_oid)
                    .map_err(crate::error::ToriiError::Git)?;
                if new_sub.is_empty() {
                    let _ = builder.remove(dir);
                } else {
                    builder
                        .insert(dir, new_sub_oid, 0o040000)
                        .map_err(crate::error::ToriiError::Git)?;
                }
            }
        }
    }

    builder.write().map_err(crate::error::ToriiError::Git)
}

fn remove_dir_contents(dir: &std::path::Path) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            remove_dir_contents(&path)?;
            let _ = std::fs::remove_dir(&path);
        } else {
            let _ = std::fs::remove_file(&path);
        }
    }
    Ok(())
}

// ============================================================================
// Rebase helpers — todo-file preprocessing + outcome detection
// ============================================================================

/// Read a torii todo file and emit two artefacts:
///   1. A new todo file safe to feed to `git rebase -i` (every `reword` line
///      becomes `pick`; we'll edit the message ourselves via GIT_EDITOR).
///   2. A map { full_sha → new_message } harvested from `reword <sha> <msg>`
///      entries. Lines without an inline message keep the original commit
///      subject so behaviour matches a no-op `pick`.
///
/// torii-only extension to git's todo grammar:
///   reword <sha> <new commit message on rest of line>
///
/// Standard git todo lines (`pick`, `edit`, `squash`, `fixup`, `drop`,
/// `exec ...`, etc.) pass through unchanged.
#[cfg(unix)]
fn preprocess_reword_todo(
    src: &std::path::Path,
) -> Result<(
    std::path::PathBuf,
    std::collections::HashMap<String, String>,
    bool,
)> {
    let raw = std::fs::read_to_string(src)
        .map_err(|e| crate::error::ToriiError::Fs(format!("read todo {}: {}", src.display(), e)))?;

    let mut out_lines: Vec<String> = Vec::with_capacity(raw.lines().count());
    let mut reword_map: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();
    // True when at least one `reword` has no inline message — those must open
    // the user's editor, so a message shim that chains to it is required.
    let mut has_interactive_reword = false;

    for line in raw.lines() {
        let trimmed = line.trim_start();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            out_lines.push(line.to_string());
            continue;
        }
        let mut parts = trimmed.splitn(3, ' ');
        let cmd = parts.next().unwrap_or("");
        if cmd != "reword" && cmd != "r" {
            out_lines.push(line.to_string());
            continue;
        }
        let sha = match parts.next() {
            Some(s) => s.to_string(),
            None => {
                out_lines.push(line.to_string());
                continue;
            }
        };
        let inline_msg = parts.next().unwrap_or("").trim().to_string();
        // Keep `reword` either way so git invokes the editor. With an inline
        // message our shim replaces the buffer; without one, the shim hands off
        // to the user's editor (GIT_EDITOR / core.editor / EDITOR).
        if !inline_msg.is_empty() {
            reword_map.insert(sha.clone(), inline_msg);
        } else {
            has_interactive_reword = true;
        }
        out_lines.push(format!("reword {}", sha));
    }

    let dest = std::env::temp_dir().join(format!("torii-rebase-todo-{}.txt", std::process::id()));
    std::fs::write(&dest, out_lines.join("\n") + "\n")
        .map_err(|e| crate::error::ToriiError::Fs(format!("write todo: {}", e)))?;

    Ok((dest, reword_map, has_interactive_reword))
}

/// Install a GIT_EDITOR shim so that `reword` lines from the torii todo file
/// take effect.
///
/// Strategy: write a tiny shell script that, given the COMMIT_EDITMSG file
/// path, reads the *original* subject line from the file (git puts the
/// pre-reword message there), looks it up in our `subject → new_msg` map,
/// and if matched replaces the file content. Otherwise leaves untouched.
///
/// Matching by subject (rather than SHA) is robust to rebase rewriting
/// parent SHAs as it goes — git's HEAD changes during the rebase, but the
/// subject of the message-being-edited is the original.
#[cfg(unix)]
fn install_message_editor(
    cmd: &mut std::process::Command,
    reword_map: &std::collections::HashMap<String, String>,
    has_interactive_reword: bool,
    repo_path: &std::path::Path,
) -> Result<()> {
    // Nothing to reword at all → leave the editor untouched so squash/fixup/etc.
    // still open the user's normal editor.
    if reword_map.is_empty() && !has_interactive_reword {
        return Ok(());
    }

    // The editor git would have used (honours GIT_EDITOR → core.editor →
    // VISUAL → EDITOR → built-in default). We resolve it now, before hijacking
    // GIT_EDITOR on the child, so bare `reword <sha>` lines can hand off to it.
    let user_editor = std::process::Command::new("git")
        .args(["var", "GIT_EDITOR"])
        .current_dir(repo_path)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "vi".to_string());

    // Resolve each todo-file sha to the original commit subject. The map is
    // (subject → new message). Tabs + newlines in the new message are encoded.
    let mut subject_map: Vec<(String, String)> = Vec::with_capacity(reword_map.len());
    for (sha, new_msg) in reword_map {
        let subj = std::process::Command::new("git")
            .args(["log", "-1", "--format=%s", sha])
            .current_dir(repo_path)
            .output();
        let subject = match subj {
            Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).trim().to_string(),
            _ => continue, // unknown sha → skip silently (rebase may still proceed)
        };
        if subject.is_empty() {
            continue;
        }
        subject_map.push((subject, new_msg.clone()));
    }
    // No inline rewrites resolved AND no bare rewords → nothing for the shim.
    if subject_map.is_empty() && !has_interactive_reword {
        return Ok(());
    }

    let map_path =
        std::env::temp_dir().join(format!("torii-rebase-rewords-{}.tsv", std::process::id()));
    let mut map_text = String::new();
    for (subj, msg) in &subject_map {
        let safe_subj = subj.replace('\\', "\\\\").replace('\t', " ");
        let safe_msg = msg
            .replace('\\', "\\\\")
            .replace('\n', "\\n")
            .replace('\t', "    ");
        map_text.push_str(&format!("{}\t{}\n", safe_subj, safe_msg));
    }
    std::fs::write(&map_path, &map_text)
        .map_err(|e| crate::error::ToriiError::Fs(format!("write reword map: {}", e)))?;

    let shim_path =
        std::env::temp_dir().join(format!("torii-rebase-editor-{}.sh", std::process::id()));
    // Escape single quotes so the editor command survives the single-quoted
    // shell assignment below.
    let editor_escaped = user_editor.replace('\'', "'\\''");
    let shim_body = format!(
        r#"#!/bin/sh
# torii-generated rebase message editor.
# Usage: GIT_EDITOR <commit-msg-file>
# Inline-mapped commits get their new message written directly; any other
# `reword` hands off to the user's own editor.
set -e
MSG_FILE="$1"
[ -z "$MSG_FILE" ] && exit 0
MAP="{map}"
USER_EDITOR='{editor}'
# Read the first non-comment line of the message — that's the subject.
SUBJ=$(awk '/^#/ {{ next }} /./ {{ print; exit }}' "$MSG_FILE")
if [ -n "$SUBJ" ] && [ -f "$MAP" ]; then
    while IFS=$(printf '\t') read -r KEY MSG; do
        if [ "$KEY" = "$SUBJ" ]; then
            printf '%b\n' "$(printf '%s' "$MSG" | sed 's/\\n/\n/g; s/\\\\/\\/g')" > "$MSG_FILE"
            exit 0
        fi
    done < "$MAP"
fi
# No inline mapping for this commit → open the user's editor.
eval "$USER_EDITOR \"$MSG_FILE\""
exit 0
"#,
        map = map_path.display(),
        editor = editor_escaped,
    );
    std::fs::write(&shim_path, shim_body)
        .map_err(|e| crate::error::ToriiError::Fs(format!("write shim: {}", e)))?;
    use std::os::unix::fs::PermissionsExt;
    let mut perms = std::fs::metadata(&shim_path)
        .map_err(|e| crate::error::ToriiError::Fs(format!("shim perms: {}", e)))?
        .permissions();
    perms.set_mode(0o755);
    let _ = std::fs::set_permissions(&shim_path, perms);

    cmd.env("GIT_EDITOR", &shim_path);
    Ok(())
}

/// Inspect the rebase state directory after `git rebase` returned. If a rebase
/// is still in progress (because of `edit`, conflicts, or `break`), surface a
/// clear next-step message instead of the misleading "Rebase complete".
fn report_rebase_outcome(repo_path: &std::path::Path, status: std::process::ExitStatus) {
    let merge_dir = repo_path.join(".git").join("rebase-merge");
    let apply_dir = repo_path.join(".git").join("rebase-apply");
    let in_progress = merge_dir.exists() || apply_dir.exists();

    if in_progress {
        let stopped_sha = std::fs::read_to_string(merge_dir.join("stopped-sha"))
            .or_else(|_| std::fs::read_to_string(apply_dir.join("stopped-sha")))
            .ok()
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        eprintln!();
        if stopped_sha.is_empty() {
            eprintln!("⏸️  Rebase paused.");
        } else {
            eprintln!(
                "⏸️  Rebase paused at {}.",
                &stopped_sha[..stopped_sha.len().min(7)]
            );
        }
        eprintln!("    Edit files / amend / cherry-pick as needed, then:");
        eprintln!("      torii history rebase --continue");
        eprintln!("    Or abort with:");
        eprintln!("      torii history rebase --abort");
        return;
    }

    if !status.success() {
        eprintln!("⚠️  Rebase ended with conflicts or was aborted.");
        return;
    }
    println!("✅ Rebase complete");
}

/// Live checkout progress (file count + path). Used by branch switches and
/// other working-tree updates. Throttled to ~10 fps.
/// What `torii sync --verify` found. Kept apart from the printing so the
/// wording of each case is testable without a network or a remote.
///
/// The distinction matters: "behind" and "ahead" are ordinary states with
/// ordinary fixes, and only a real fork of history is worth mentioning a
/// force push for. Calling all three "diverged" — as this did — pointed at
/// `--force` for a remote that was merely 22 commits behind, which would
/// have rewritten it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum RemoteVerdict {
    InSync,
    Ahead(usize),
    Behind(usize),
    Diverged {
        ahead: usize,
        behind: usize,
    },
    /// The remote's commit is not in the local object store.
    Unknown,
    NoSuchRef {
        branch: String,
    },
}

impl RemoteVerdict {
    pub(crate) fn from_counts(ahead: usize, behind: usize) -> Self {
        match (ahead, behind) {
            (0, 0) => Self::InSync,
            (a, 0) => Self::Ahead(a),
            (0, b) => Self::Behind(b),
            (a, b) => Self::Diverged {
                ahead: a,
                behind: b,
            },
        }
    }

    pub(crate) fn lines(&self) -> Vec<String> {
        match self {
            Self::InSync => vec!["✅ Local and remote are in sync".into()],
            Self::Ahead(n) => vec![
                format!("⬆️  Local is {n} commit(s) ahead of the remote"),
                "💡 Push with 'torii sync --push' (fast-forward, nothing is rewritten)".into(),
            ],
            Self::Behind(n) => vec![
                format!("⬇️  Local is {n} commit(s) behind the remote"),
                "💡 Pull with 'torii sync --pull'".into(),
            ],
            Self::Diverged { ahead, behind } => vec![
                format!("⚠️  Diverged: {ahead} commit(s) here the remote lacks, {behind} there you lack"),
                "💡 Integrate first: 'torii sync --pull' (merge/rebase), then push".into(),
                "⚠️  'torii sync --force' would DISCARD those {behind} remote commit(s)"
                    .replace("{behind}", &behind.to_string()),
            ],
            Self::Unknown => vec![
                "❔ The remote's commit is not in this repository's object store".into(),
                "💡 Fetch first: 'torii sync --fetch', then verify again".into(),
            ],
            Self::NoSuchRef { branch } => vec![format!(
                "❌ Remote `origin` has no `{branch}` ref. Either the remote is empty \
                 (push hasn't landed) or the branch lives under a different name."
            )],
        }
    }
}

fn attach_checkout_progress(builder: &mut git2::build::CheckoutBuilder) {
    use std::cell::RefCell;
    use std::io::Write;
    use std::time::Instant;

    // A front end that owns the screen gets no progress line at all: printing
    // into an alternate screen leaves text the TUI will never paint over.
    if crate::util::output::silent() {
        return;
    }

    let last_print = RefCell::new(Instant::now());
    builder.progress(move |path, completed, total| {
        let mut last = last_print.borrow_mut();
        let done = total > 0 && completed >= total;
        if !done && last.elapsed().as_millis() < 100 {
            return;
        }
        *last = Instant::now();

        let name = path
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if let Some(line) = checkout_progress_line(completed, total, &name) {
            print!("\r{line}");
            std::io::stdout().flush().ok();
            if done {
                println!();
            }
        }
    });
}

/// The progress line itself, so the decision to draw one is testable without
/// a repository and without a terminal.
fn checkout_progress_line(completed: usize, total: usize, name: &str) -> Option<String> {
    if crate::util::output::silent() {
        return None;
    }
    let pct = (completed * 100).checked_div(total).unwrap_or(0);
    Some(format!("🔀 {pct}%  {completed}/{total} files  {name:<40}"))
}

#[cfg(test)]
mod verify_tests {
    use super::*;

    /// The bug this pins: a remote merely behind was reported as "diverged"
    /// and the fix offered was `--force`, which on a real divergence throws
    /// the other side's commits away. Behind, ahead and diverged are three
    /// different states with three different fixes.
    #[test]
    fn only_a_real_fork_of_history_mentions_force() {
        let ahead = RemoteVerdict::from_counts(22, 0);
        assert_eq!(ahead, RemoteVerdict::Ahead(22));
        let text = ahead.lines().join(" ");
        assert!(text.contains("--push"), "{text}");
        assert!(!text.contains("--force"), "a fast-forward must not: {text}");

        let behind = RemoteVerdict::from_counts(0, 3);
        assert_eq!(behind, RemoteVerdict::Behind(3));
        let text = behind.lines().join(" ");
        assert!(text.contains("--pull"), "{text}");
        assert!(!text.contains("--force"), "{text}");

        let forked = RemoteVerdict::from_counts(2, 5);
        let text = forked.lines().join(" ");
        assert!(text.contains("--pull"), "integrate first: {text}");
        assert!(
            text.contains("--force") && text.contains("DISCARD") && text.contains("5"),
            "force must be named with what it costs: {text}"
        );
    }

    #[test]
    fn equal_counts_are_in_sync() {
        assert_eq!(RemoteVerdict::from_counts(0, 0), RemoteVerdict::InSync);
        assert_eq!(
            RemoteVerdict::InSync.lines(),
            vec!["✅ Local and remote are in sync".to_string()]
        );
    }

    /// Without the remote's commit locally there is nothing to compare, and
    /// guessing is how the old wording went wrong.
    #[test]
    fn an_uncomparable_remote_asks_for_a_fetch() {
        let text = RemoteVerdict::Unknown.lines().join(" ");
        assert!(text.contains("--fetch"), "{text}");
        assert!(!text.contains("--force"), "{text}");
    }
}

#[cfg(test)]
mod checkout_progress_tests {
    use super::*;

    /// The TUI shares these functions with the CLI, and there stdout is the
    /// alternate screen: a progress line printed behind ratatui's back sticks
    /// to the screen until a full redraw. Silence means no line at all.
    #[test]
    fn no_progress_line_while_a_front_end_owns_the_screen() {
        crate::util::output::set_silent(false);
        let line = checkout_progress_line(22, 22, "ui.rs").expect("a line for the CLI");
        assert!(line.contains("100%"), "{line}");
        assert!(line.contains("22/22 files"), "{line}");

        crate::util::output::set_silent(true);
        assert_eq!(checkout_progress_line(22, 22, "ui.rs"), None);
        crate::util::output::set_silent(false);
    }

    /// A checkout of nothing must not divide by zero on its way to the line.
    #[test]
    fn an_empty_checkout_reports_zero_percent() {
        crate::util::output::set_silent(false);
        let line = checkout_progress_line(0, 0, "").expect("a line");
        assert!(line.contains("0%"), "{line}");
    }
}

#[cfg(test)]
mod fetch_tests {
    use super::*;
    use std::path::Path;
    use tempfile::TempDir;

    fn make_source_repo(dir: &Path) -> git2::Repository {
        let repo = git2::Repository::init_bare(dir).unwrap();
        {
            let sig = git2::Signature::now("Test", "t@x").unwrap();
            let mut idx = repo.index().unwrap();
            let tree_oid = idx.write_tree().unwrap();
            let tree = repo.find_tree(tree_oid).unwrap();
            repo.commit(Some("HEAD"), &sig, &sig, "init", &tree, &[])
                .unwrap();
        }
        repo
    }

    fn make_consumer_repo(dir: &Path) -> GitRepo {
        git2::Repository::init(dir).unwrap();
        GitRepo::open(dir).unwrap()
    }

    #[test]
    fn fetch_named_pulls_refs_into_remotes_namespace() {
        let tmp = TempDir::new().unwrap();
        let src = tmp.path().join("src.git");
        let _ = make_source_repo(&src);
        let consumer = tmp.path().join("consumer");
        let gitorii = make_consumer_repo(&consumer);
        gitorii
            .repo
            .remote("upstream", &format!("file://{}", src.display()))
            .unwrap();

        gitorii.fetch_named("upstream").unwrap();

        // refs/remotes/upstream/HEAD or refs/remotes/upstream/master should exist
        let mut found = false;
        for r in gitorii.repo.references().unwrap().flatten() {
            if r.name().unwrap_or("").starts_with("refs/remotes/upstream/") {
                found = true;
                break;
            }
        }
        assert!(found, "expected refs/remotes/upstream/* after fetch_named");
    }

    #[test]
    fn fetch_named_missing_remote_errors_with_hint() {
        let tmp = TempDir::new().unwrap();
        let consumer = tmp.path().join("consumer");
        let gitorii = make_consumer_repo(&consumer);
        gitorii.repo.remote("origin", "file:///nowhere").unwrap();

        let err = gitorii.fetch_named("upstream").unwrap_err().to_string();
        assert!(
            err.contains("upstream"),
            "error should name the missing remote: {}",
            err
        );
        assert!(
            err.contains("origin"),
            "error should list configured remotes: {}",
            err
        );
    }

    #[test]
    fn fetch_all_iterates_every_remote() {
        let tmp = TempDir::new().unwrap();
        let src_a = tmp.path().join("a.git");
        let src_b = tmp.path().join("b.git");
        let _ = make_source_repo(&src_a);
        let _ = make_source_repo(&src_b);
        let consumer = tmp.path().join("consumer");
        let gitorii = make_consumer_repo(&consumer);
        gitorii
            .repo
            .remote("a", &format!("file://{}", src_a.display()))
            .unwrap();
        gitorii
            .repo
            .remote("b", &format!("file://{}", src_b.display()))
            .unwrap();

        gitorii.fetch_all().unwrap();

        let mut a_seen = false;
        let mut b_seen = false;
        for r in gitorii.repo.references().unwrap().flatten() {
            let n = r.name().unwrap_or("");
            if n.starts_with("refs/remotes/a/") {
                a_seen = true;
            }
            if n.starts_with("refs/remotes/b/") {
                b_seen = true;
            }
        }
        assert!(a_seen && b_seen, "fetch_all should populate both remotes");
    }

    #[test]
    fn fetch_all_with_no_remotes_errors() {
        let tmp = TempDir::new().unwrap();
        let consumer = tmp.path().join("consumer");
        let gitorii = make_consumer_repo(&consumer);

        let err = gitorii.fetch_all().unwrap_err().to_string();
        assert!(
            err.contains("no remotes"),
            "error should mention missing remotes: {}",
            err
        );
    }
}

#[cfg(test)]
mod branchish_tests {
    use super::*;
    use tempfile::TempDir;

    /// A temp repo with one commit on the default branch and a remote-tracking
    /// ref `refs/remotes/origin/main` one commit ahead — the diverged-upstream
    /// shape that `torii sync origin/main --merge` must resolve.
    fn repo_with_remote_ref() -> (TempDir, GitRepo) {
        let dir = TempDir::new().unwrap();
        let repo = git2::Repository::init(dir.path()).unwrap();
        {
            let sig = git2::Signature::now("t", "t@example.com").unwrap();
            let tree_oid = repo.index().unwrap().write_tree().unwrap();
            let tree = repo.find_tree(tree_oid).unwrap();
            let base = repo
                .commit(Some("HEAD"), &sig, &sig, "base", &tree, &[])
                .unwrap();
            let base_commit = repo.find_commit(base).unwrap();
            let upstream = repo
                .commit(None, &sig, &sig, "upstream", &tree, &[&base_commit])
                .unwrap();
            repo.reference("refs/remotes/origin/main", upstream, true, "test")
                .unwrap();
        }
        drop(repo);
        let gr = GitRepo::open(dir.path()).unwrap();
        (dir, gr)
    }

    #[test]
    fn resolve_branchish_finds_local_remote_and_dwim() {
        let (_dir, gr) = repo_with_remote_ref();
        // Local branch resolves via refs/heads (whatever the default name is).
        let local = gr
            .resolve_branchish("main")
            .or_else(|_| gr.resolve_branchish("master"));
        assert!(local.is_ok(), "local branch must resolve");
        // Remote-tracking name resolves (the bug: this returned NotFound).
        let remote = gr.resolve_branchish("origin/main").unwrap();
        assert_eq!(remote.name(), Some("refs/remotes/origin/main"));
        // Unknown names still error.
        assert!(gr.resolve_branchish("nope/nothing").is_err());
    }

    #[test]
    fn merge_branch_accepts_remote_tracking_names() {
        let (_dir, gr) = repo_with_remote_ref();
        // HEAD is one commit behind refs/remotes/origin/main ⇒ fast-forward.
        gr.merge_branch("origin/main").unwrap();
        let head = gr.repo.head().unwrap().peel_to_commit().unwrap();
        assert_eq!(
            head.message(),
            Some("upstream"),
            "HEAD must advance to the remote-tracking commit"
        );
    }

    /// Fast-forward of a branch that does not touch a dirty file must
    /// leave that edit in the working tree. `.force()` on checkout_head
    /// used to discard it with no warning (issue #1).
    #[test]
    fn merge_fast_forward_preserves_unrelated_dirty_file() {
        let dir = TempDir::new().unwrap();
        let repo = git2::Repository::init(dir.path()).unwrap();
        let sig = git2::Signature::now("t", "t@example.com").unwrap();
        let write = |name: &str, content: &str| {
            std::fs::write(dir.path().join(name), content).unwrap();
        };
        let commit_all = |repo: &git2::Repository, msg: &str| {
            let mut idx = repo.index().unwrap();
            idx.add_all(["*"], git2::IndexAddOption::DEFAULT, None)
                .unwrap();
            idx.write().unwrap();
            let tree = repo.find_tree(idx.write_tree().unwrap()).unwrap();
            let parent = repo.head().ok().and_then(|h| h.peel_to_commit().ok());
            let parents: Vec<git2::Commit> = parent.into_iter().collect();
            let prefs: Vec<&git2::Commit> = parents.iter().collect();
            repo.commit(Some("HEAD"), &sig, &sig, msg, &tree, &prefs)
                .unwrap()
        };
        write("a.txt", "one\n");
        write("untouched.txt", "keep\n");
        commit_all(&repo, "init");
        {
            let head = repo.head().unwrap().peel_to_commit().unwrap();
            repo.branch("feature", &head, false).unwrap();
        }
        repo.set_head("refs/heads/feature").unwrap();
        repo.checkout_head(Some(git2::build::CheckoutBuilder::new().force()))
            .unwrap();
        write("b.txt", "x\n");
        commit_all(&repo, "feat: b");
        let default_branch = repo
            .find_reference("refs/heads/main")
            .map(|_| "main")
            .unwrap_or("master");
        repo.set_head(&format!("refs/heads/{}", default_branch))
            .unwrap();
        repo.checkout_head(Some(git2::build::CheckoutBuilder::new().force()))
            .unwrap();
        write("untouched.txt", "keep\nDIRTY EDIT\n");
        drop(repo);

        let gr = GitRepo::open(dir.path()).unwrap();
        gr.merge_branch("feature").unwrap();
        let body = std::fs::read_to_string(dir.path().join("untouched.txt")).unwrap();
        assert!(
            body.contains("DIRTY EDIT"),
            "unrelated dirty file must survive a fast-forward, got: {body:?}"
        );
        assert!(
            dir.path().join("b.txt").exists(),
            "the incoming file from feature must still land"
        );
    }

    /// Fast-forward that would overwrite a dirty file must refuse, and
    /// the dirty content must still be on disk.
    #[test]
    fn merge_fast_forward_refuses_to_clobber_dirty_file() {
        let dir = TempDir::new().unwrap();
        let repo = git2::Repository::init(dir.path()).unwrap();
        let sig = git2::Signature::now("t", "t@example.com").unwrap();
        let write = |name: &str, content: &str| {
            std::fs::write(dir.path().join(name), content).unwrap();
        };
        let commit_all = |repo: &git2::Repository, msg: &str| {
            let mut idx = repo.index().unwrap();
            idx.add_all(["*"], git2::IndexAddOption::DEFAULT, None)
                .unwrap();
            idx.write().unwrap();
            let tree = repo.find_tree(idx.write_tree().unwrap()).unwrap();
            let parent = repo.head().ok().and_then(|h| h.peel_to_commit().ok());
            let parents: Vec<git2::Commit> = parent.into_iter().collect();
            let prefs: Vec<&git2::Commit> = parents.iter().collect();
            repo.commit(Some("HEAD"), &sig, &sig, msg, &tree, &prefs)
                .unwrap()
        };
        write("f.txt", "base\n");
        commit_all(&repo, "init");
        {
            let head = repo.head().unwrap().peel_to_commit().unwrap();
            repo.branch("feature", &head, false).unwrap();
        }
        repo.set_head("refs/heads/feature").unwrap();
        repo.checkout_head(Some(git2::build::CheckoutBuilder::new().force()))
            .unwrap();
        write("f.txt", "theirs\n");
        commit_all(&repo, "theirs");
        let default_branch = repo
            .find_reference("refs/heads/main")
            .map(|_| "main")
            .unwrap_or("master");
        repo.set_head(&format!("refs/heads/{}", default_branch))
            .unwrap();
        repo.checkout_head(Some(git2::build::CheckoutBuilder::new().force()))
            .unwrap();
        write("f.txt", "DIRTY\n");
        drop(repo);

        let gr = GitRepo::open(dir.path()).unwrap();
        let err = gr.merge_branch("feature").unwrap_err().to_string();
        assert!(
            err.contains("uncommitted"),
            "error should mention uncommitted changes: {err}"
        );
        let body = std::fs::read_to_string(dir.path().join("f.txt")).unwrap();
        assert_eq!(body, "DIRTY\n", "dirty content must still be on disk");
    }

    /// With auto-snapshot enabled, a dirty fast-forward takes a snapshot
    /// before moving HEAD (issue #2). The dirty edit also survives (#1).
    #[test]
    fn merge_fast_forward_auto_snapshots_when_enabled() {
        let dir = TempDir::new().unwrap();
        let repo = git2::Repository::init(dir.path()).unwrap();
        let sig = git2::Signature::now("t", "t@example.com").unwrap();
        let write = |name: &str, content: &str| {
            std::fs::write(dir.path().join(name), content).unwrap();
        };
        let commit_all = |repo: &git2::Repository, msg: &str| {
            let mut idx = repo.index().unwrap();
            idx.add_all(["*"], git2::IndexAddOption::DEFAULT, None)
                .unwrap();
            idx.write().unwrap();
            let tree = repo.find_tree(idx.write_tree().unwrap()).unwrap();
            let parent = repo.head().ok().and_then(|h| h.peel_to_commit().ok());
            let parents: Vec<git2::Commit> = parent.into_iter().collect();
            let prefs: Vec<&git2::Commit> = parents.iter().collect();
            repo.commit(Some("HEAD"), &sig, &sig, msg, &tree, &prefs)
                .unwrap()
        };
        write("a.txt", "one\n");
        write("untouched.txt", "keep\n");
        commit_all(&repo, "init");
        {
            let head = repo.head().unwrap().peel_to_commit().unwrap();
            repo.branch("feature", &head, false).unwrap();
        }
        repo.set_head("refs/heads/feature").unwrap();
        repo.checkout_head(Some(git2::build::CheckoutBuilder::new().force()))
            .unwrap();
        write("b.txt", "x\n");
        commit_all(&repo, "feat: b");
        let default_branch = repo
            .find_reference("refs/heads/main")
            .map(|_| "main")
            .unwrap_or("master");
        repo.set_head(&format!("refs/heads/{}", default_branch))
            .unwrap();
        repo.checkout_head(Some(git2::build::CheckoutBuilder::new().force()))
            .unwrap();
        drop(repo);

        let mgr = crate::snapshot::SnapshotManager::new(dir.path()).unwrap();
        mgr.configure_auto_snapshot(true, Some(30)).unwrap();
        std::fs::write(dir.path().join("untouched.txt"), "keep\nDIRTY EDIT\n").unwrap();

        let gr = GitRepo::open(dir.path()).unwrap();
        gr.merge_branch("feature").unwrap();
        let snaps: Vec<_> = std::fs::read_dir(dir.path().join(".git/torii/snapshots"))
            .unwrap()
            .flatten()
            .collect();
        assert!(
            !snaps.is_empty(),
            "auto-snapshot must fire before the fast-forward"
        );
        let body = std::fs::read_to_string(dir.path().join("untouched.txt")).unwrap();
        assert!(body.contains("DIRTY EDIT"));
    }
}

#[cfg(test)]
mod merge_commit_tests {
    use super::*;
    use tempfile::TempDir;

    /// Resolving a conflicted merge with `commit` (the flow `torii save -m`
    /// uses) must produce a TWO-parent merge commit and clear the merge state
    /// — a single-parent commit does not contain the upstream history and
    /// every subsequent push is rejected as non-fast-forward.
    #[test]
    fn commit_during_merge_records_both_parents() {
        let dir = TempDir::new().unwrap();
        let repo = git2::Repository::init(dir.path()).unwrap();
        let sig = git2::Signature::now("t", "t@example.com").unwrap();
        let write = |name: &str, content: &str| {
            std::fs::write(dir.path().join(name), content).unwrap();
        };
        let commit_all = |repo: &git2::Repository, msg: &str, parents: &[git2::Oid]| {
            let mut idx = repo.index().unwrap();
            idx.add_all(["*"], git2::IndexAddOption::DEFAULT, None)
                .unwrap();
            idx.write().unwrap();
            let tree = repo.find_tree(idx.write_tree().unwrap()).unwrap();
            let pcs: Vec<git2::Commit> = parents
                .iter()
                .map(|&o| repo.find_commit(o).unwrap())
                .collect();
            let prefs: Vec<&git2::Commit> = pcs.iter().collect();
            repo.commit(Some("HEAD"), &sig, &sig, msg, &tree, &prefs)
                .unwrap()
        };
        write("f.txt", "base\n");
        let base = commit_all(&repo, "base", &[]);
        // Rama divergente con conflicto en f.txt, expuesta como remote-tracking.
        write("f.txt", "theirs\n");
        let theirs = commit_all(&repo, "theirs", &[base]);
        repo.reference("refs/remotes/origin/main", theirs, true, "test")
            .unwrap();
        // HEAD vuelve a base y diverge con su propio cambio.
        repo.reset(
            repo.find_commit(base).unwrap().as_object(),
            git2::ResetType::Hard,
            None,
        )
        .unwrap();
        write("f.txt", "ours\n");
        let _ours = commit_all(&repo, "ours", &[base]);
        drop(repo);

        let gr = GitRepo::open(dir.path()).unwrap();
        gr.merge_branch("origin/main").unwrap(); // deja conflicto en el índice
        assert_eq!(gr.repo.state(), git2::RepositoryState::Merge);
        // Resolución manual + el flujo de `torii save`.
        write("f.txt", "resolved\n");
        {
            let mut idx = gr.repo.index().unwrap();
            idx.add_path(std::path::Path::new("f.txt")).unwrap();
            idx.write().unwrap();
        }
        gr.commit("merge").unwrap();

        let head = gr.repo.head().unwrap().peel_to_commit().unwrap();
        assert_eq!(head.parent_count(), 2, "el commit debe tener DOS padres");
        assert_eq!(head.parent(1).unwrap().id(), theirs);
        assert_eq!(gr.repo.state(), git2::RepositoryState::Clean);
    }
}

#[cfg(test)]
mod diff_unborn_head_tests {
    use super::*;
    use tempfile::TempDir;

    /// `torii save --stage` can leave content staged before any commit
    /// exists (`create_orphan_branch` already documents this as a
    /// supported state: "Index and working tree are left intact so the
    /// user can stage what they want before the first commit"). `torii
    /// diff --staged` must be able to show that content instead of
    /// erroring out because HEAD has nothing to peel to yet.
    #[test]
    fn diff_staged_on_unborn_head_does_not_error() {
        let dir = TempDir::new().unwrap();
        let _ = git2::Repository::init(dir.path()).unwrap();
        let gr = GitRepo::open(dir.path()).unwrap();
        std::fs::write(dir.path().join("new.txt"), "hello\n").unwrap();
        gr.add(&["new.txt"]).unwrap();

        gr.diff(true, false)
            .expect("diff --staged should work with no commits yet");
    }
}

#[cfg(test)]
mod rewrite_boundary_tests {
    use super::*;

    const HOUR: i64 = 3600;

    /// The bug this pins: `torii history rewrite --help` and the TUI's
    /// date prompt both ask for `YYYY-MM-DD HH:MM`, and that was the one
    /// spelling the parser rejected — it appended `00:00` to whatever it
    /// was given, so a time supplied by the user produced a string with
    /// two of them.
    #[test]
    fn the_documented_form_with_an_hour_is_accepted() {
        let with_hour = parse_rewrite_boundary("2026-01-01 12:00", "start", false)
            .expect("the form the help text documents must parse");
        let bare = parse_rewrite_boundary("2026-01-01", "start", false).unwrap();
        assert_eq!(with_hour, bare + 12 * HOUR);
    }

    #[test]
    fn a_bare_date_keeps_the_boundaries_it_always_had() {
        // Start of the day for the start, last minute of it for the end:
        // unchanged from before, so existing invocations still land on
        // the same two timestamps.
        let start = parse_rewrite_boundary("2026-01-01", "start", false).unwrap();
        let end = parse_rewrite_boundary("2026-01-01", "end", true).unwrap();
        assert_eq!(end - start, 23 * HOUR + 59 * 60);
    }

    #[test]
    fn surrounding_whitespace_is_not_an_error() {
        // The TUI hands over whatever was typed at the prompt.
        assert_eq!(
            parse_rewrite_boundary("  2026-01-01  ", "start", false).unwrap(),
            parse_rewrite_boundary("2026-01-01", "start", false).unwrap()
        );
    }

    #[test]
    fn a_rejected_date_names_both_accepted_forms() {
        let err = parse_rewrite_boundary("01/01/2026", "start", false).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("YYYY-MM-DD"), "got: {msg}");
        assert!(msg.contains("HH:MM"), "got: {msg}");
        assert!(
            msg.contains("01/01/2026"),
            "the rejected value belongs in the message: {msg}"
        );
    }
}

#[cfg(test)]
mod conflict_resolver_tests {
    use super::*;
    use crate::vcs::conflict::{FixedResolver, IntegrateOutcome, ManualResolver, Side};
    use tempfile::TempDir;

    fn sig() -> git2::Signature<'static> {
        git2::Signature::now("t", "t@example.com").unwrap()
    }

    fn commit_all(
        dir: &TempDir,
        repo: &git2::Repository,
        files: &[(&str, &str)],
        msg: &str,
        parents: &[git2::Oid],
    ) -> git2::Oid {
        for (n, c) in files {
            std::fs::write(dir.path().join(n), c).unwrap();
        }
        let mut idx = repo.index().unwrap();
        idx.add_all(["*"], git2::IndexAddOption::DEFAULT, None)
            .unwrap();
        idx.write().unwrap();
        let tree = repo.find_tree(idx.write_tree().unwrap()).unwrap();
        let pcs: Vec<git2::Commit> = parents
            .iter()
            .map(|&o| repo.find_commit(o).unwrap())
            .collect();
        let prefs: Vec<&git2::Commit> = pcs.iter().collect();
        let s = sig();
        repo.commit(Some("HEAD"), &s, &s, msg, &tree, &prefs)
            .unwrap()
    }

    fn reset_hard(repo: &git2::Repository, to: git2::Oid) {
        repo.reset(
            repo.find_commit(to).unwrap().as_object(),
            git2::ResetType::Hard,
            None,
        )
        .unwrap();
    }

    fn read(dir: &TempDir, name: &str) -> String {
        std::fs::read_to_string(dir.path().join(name)).unwrap()
    }

    /// HEAD says "ours\n" in f.txt, refs/remotes/origin/main says "theirs\n".
    fn merge_conflict_repo() -> (TempDir, GitRepo) {
        let dir = TempDir::new().unwrap();
        let repo = git2::Repository::init(dir.path()).unwrap();
        let base = commit_all(&dir, &repo, &[("f.txt", "base\n")], "base", &[]);
        let theirs = commit_all(&dir, &repo, &[("f.txt", "theirs\n")], "theirs", &[base]);
        repo.reference("refs/remotes/origin/main", theirs, true, "test")
            .unwrap();
        reset_hard(&repo, base);
        commit_all(&dir, &repo, &[("f.txt", "ours\n")], "ours", &[base]);
        drop(repo);
        let gr = GitRepo::open(dir.path()).unwrap();
        (dir, gr)
    }

    #[test]
    fn merge_with_remote_resolver_commits_merge() {
        let (dir, gr) = merge_conflict_repo();
        let out = gr
            .merge_branch_with("origin/main", &FixedResolver(Side::Remote))
            .unwrap();
        assert_eq!(out, IntegrateOutcome::Done);
        let head = gr.repo.head().unwrap().peel_to_commit().unwrap();
        assert_eq!(head.parent_count(), 2);
        assert_eq!(read(&dir, "f.txt"), "theirs\n");
        assert_eq!(gr.repo.state(), git2::RepositoryState::Clean);
    }

    #[test]
    fn merge_with_manual_resolver_reports_conflicts() {
        let (_dir, gr) = merge_conflict_repo();
        let out = gr
            .merge_branch_with("origin/main", &ManualResolver)
            .unwrap();
        assert_eq!(out, IntegrateOutcome::Conflicts(1));
        assert_eq!(gr.repo.state(), git2::RepositoryState::Merge);
    }

    #[test]
    fn rebase_with_local_resolver_keeps_own_content_across_stops() {
        let dir = TempDir::new().unwrap();
        let repo = git2::Repository::init(dir.path()).unwrap();
        let base = commit_all(
            &dir,
            &repo,
            &[("a.txt", "base\n"), ("b.txt", "base\n")],
            "base",
            &[],
        );
        let up = commit_all(
            &dir,
            &repo,
            &[("a.txt", "up-a\n"), ("b.txt", "up-b\n")],
            "upstream",
            &[base],
        );
        repo.branch("upstream", &repo.find_commit(up).unwrap(), true)
            .unwrap();
        reset_hard(&repo, base);
        let m1 = commit_all(&dir, &repo, &[("a.txt", "mine-a\n")], "mine 1", &[base]);
        commit_all(&dir, &repo, &[("b.txt", "mine-b\n")], "mine 2", &[m1]);
        drop(repo);

        let gr = GitRepo::open(dir.path()).unwrap();
        let out = gr
            .rebase_branch_with("upstream", &FixedResolver(Side::Local))
            .unwrap();
        assert_eq!(out, IntegrateOutcome::Done);
        assert_eq!(read(&dir, "a.txt"), "mine-a\n");
        assert_eq!(read(&dir, "b.txt"), "mine-b\n");
        assert_eq!(gr.repo.state(), git2::RepositoryState::Clean);
        let head = gr.repo.head().unwrap().peel_to_commit().unwrap();
        assert_eq!(head.message(), Some("mine 2"));
        assert_eq!(head.parent(0).unwrap().message(), Some("mine 1"));
        assert_eq!(head.parent(0).unwrap().parent(0).unwrap().id(), up);
    }

    struct Recording(std::cell::RefCell<Vec<(OpKind, String, String)>>, Side);

    impl ConflictResolver for Recording {
        fn choose(
            &self,
            ctx: &ConflictContext,
            _: &[crate::vcs::conflict::ConflictFile],
        ) -> anyhow::Result<crate::vcs::conflict::Resolution> {
            self.0
                .borrow_mut()
                .push((ctx.op, ctx.local_label.clone(), ctx.remote_label.clone()));
            Ok(crate::vcs::conflict::Resolution::All(self.1))
        }
    }

    /// upstream and own branch (2 commits) clash in a.txt and b.txt respectively.
    fn rebase_repo() -> (TempDir, git2::Oid, git2::Oid, git2::Oid) {
        let dir = TempDir::new().unwrap();
        let repo = git2::Repository::init(dir.path()).unwrap();
        let base = commit_all(
            &dir,
            &repo,
            &[("a.txt", "base\n"), ("b.txt", "base\n")],
            "base",
            &[],
        );
        let up = commit_all(
            &dir,
            &repo,
            &[("a.txt", "up-a\n"), ("b.txt", "up-b\n")],
            "upstream",
            &[base],
        );
        repo.branch("upstream", &repo.find_commit(up).unwrap(), true)
            .unwrap();
        reset_hard(&repo, base);
        let m1 = commit_all(&dir, &repo, &[("a.txt", "mine-a\n")], "mine 1", &[base]);
        let m2 = commit_all(&dir, &repo, &[("b.txt", "mine-b\n")], "mine 2", &[m1]);
        (dir, up, m1, m2)
    }

    #[test]
    fn rebase_resolver_is_asked_at_each_stop_with_own_context() {
        let (dir, _up, m1, m2) = rebase_repo();
        let gr = GitRepo::open(dir.path()).unwrap();
        let rec = Recording(Default::default(), Side::Local);
        assert_eq!(
            gr.rebase_branch_with("upstream", &rec).unwrap(),
            IntegrateOutcome::Done
        );
        let calls = rec.0.borrow();
        assert_eq!(calls.len(), 2);
        for (call, id) in calls.iter().zip([m1, m2]) {
            assert_eq!(call.0, OpKind::Rebase);
            assert!(call.1.starts_with(&id.to_string()[..7]), "{}", call.1);
            assert_eq!(call.2, "upstream");
        }
    }

    #[test]
    fn rebase_with_remote_resolver_drops_emptied_commits() {
        let (dir, up, _m1, _m2) = rebase_repo();
        let gr = GitRepo::open(dir.path()).unwrap();
        let out = gr
            .rebase_branch_with("upstream", &FixedResolver(Side::Remote))
            .unwrap();
        assert_eq!(out, IntegrateOutcome::Done);
        assert_eq!(gr.repo.state(), git2::RepositoryState::Clean);
        assert_eq!(gr.repo.head().unwrap().peel_to_commit().unwrap().id(), up);
        assert_eq!(read(&dir, "a.txt"), "up-a\n");
        assert_eq!(read(&dir, "b.txt"), "up-b\n");
    }

    fn resolve_by_hand(dir: &TempDir, gr: &GitRepo, name: &str, content: &str) {
        std::fs::write(dir.path().join(name), content).unwrap();
        let mut idx = gr.repo.index().unwrap();
        idx.add_path(std::path::Path::new(name)).unwrap();
        idx.write().unwrap();
    }

    #[test]
    fn rebase_continue_with_asks_at_later_stops() {
        let (dir, up, _m1, _m2) = rebase_repo();
        let gr = GitRepo::open(dir.path()).unwrap();
        assert_eq!(
            gr.rebase_branch_with("upstream", &ManualResolver).unwrap(),
            IntegrateOutcome::Conflicts(1)
        );
        resolve_by_hand(&dir, &gr, "a.txt", "mine-a\n");
        let out = gr
            .rebase_continue_with(&FixedResolver(Side::Local))
            .unwrap();
        assert_eq!(out, IntegrateOutcome::Done);
        assert_eq!(gr.repo.state(), git2::RepositoryState::Clean);
        assert_eq!(read(&dir, "a.txt"), "mine-a\n");
        assert_eq!(read(&dir, "b.txt"), "mine-b\n");
        let head = gr.repo.head().unwrap().peel_to_commit().unwrap();
        assert_eq!(head.message(), Some("mine 2"));
        assert_eq!(head.parent(0).unwrap().message(), Some("mine 1"));
        assert_eq!(head.parent(0).unwrap().parent(0).unwrap().id(), up);
    }

    #[test]
    fn rebase_continue_with_manual_stops_at_later_conflict() {
        let (dir, _up, _m1, _m2) = rebase_repo();
        let gr = GitRepo::open(dir.path()).unwrap();
        gr.rebase_branch_with("upstream", &ManualResolver).unwrap();
        resolve_by_hand(&dir, &gr, "a.txt", "mine-a\n");
        assert_eq!(
            gr.rebase_continue_with(&ManualResolver).unwrap(),
            IntegrateOutcome::Conflicts(1)
        );
        assert_ne!(gr.repo.state(), git2::RepositoryState::Clean);
    }

    #[test]
    fn rebase_continue_drops_commit_that_became_empty() {
        let (dir, up, _m1, _m2) = rebase_repo();
        let gr = GitRepo::open(dir.path()).unwrap();
        gr.rebase_branch_with("upstream", &ManualResolver).unwrap();
        // Resolve to upstream's content: the commit turns empty.
        resolve_by_hand(&dir, &gr, "a.txt", "up-a\n");
        let out = gr
            .rebase_continue_with(&FixedResolver(Side::Remote))
            .unwrap();
        assert_eq!(out, IntegrateOutcome::Done);
        assert_eq!(gr.repo.state(), git2::RepositoryState::Clean);
        assert_eq!(gr.repo.head().unwrap().peel_to_commit().unwrap().id(), up);
    }
}
