use crate::error::{Result, ToriiError};
use git2::{IndexAddOption, Repository, Signature, StatusOptions};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

pub struct GitRepo {
    pub(crate) repo: Repository,
}

/// Push `refspecs` and fail unless the server accepted every one of them.
///
/// libgit2's `Remote::push` returns Ok in three failure modes:
///   1. Server-side rejection (protected branch, pre-receive hook): only
///      reported through `push_update_reference`.
///   2. Connection dropped mid-pack on huge pushes: the callback never fires.
///   3. SSH transport silently no-ops on auth fail: same, callback skipped.
///
/// An accepted push always fires the callback once per refspec, so "never
/// fired" counts as a failure too. Every push in the crate goes through here.
pub(crate) fn push_checked(
    remote: &mut git2::Remote<'_>,
    refspecs: &[&str],
    mut callbacks: git2::RemoteCallbacks<'_>,
) -> Result<()> {
    let acknowledged = Rc::new(Cell::new(false));
    let rejected = Rc::new(RefCell::new(Vec::new()));
    let (acknowledged_cb, rejected_cb) = (acknowledged.clone(), rejected.clone());
    callbacks.push_update_reference(move |refname, status| {
        acknowledged_cb.set(true);
        if let Some(msg) = status {
            rejected_cb.borrow_mut().push(format!("{refname} → {msg}"));
        }
        Ok(())
    });
    let mut push_options = git2::PushOptions::new();
    push_options.remote_callbacks(callbacks);
    remote.push(refspecs, Some(&mut push_options))?;

    let rejected = rejected.take();
    if !rejected.is_empty() {
        return Err(ToriiError::Git(git2::Error::from_str(&format!(
            "push rejected by remote: {}",
            rejected.join("; ")
        ))));
    }
    // Caught in the wild pushing 3GB to GitLab over SSH where libgit2
    // returned Ok with zero refs ever acknowledged by the server.
    if !acknowledged.get() {
        return Err(ToriiError::Git(git2::Error::from_str(
            "push completed without server acknowledging any refs — \
             transport may have failed silently. Check network / auth and retry. \
             (Common with very large pushes over SSH; try HTTPS with a token.)",
        )));
    }
    Ok(())
}

/// The repository behind a remote that is a path or `file://` on this machine.
fn open_local_remote(url: &str) -> Option<Repository> {
    Repository::open(url.strip_prefix("file://").unwrap_or(url)).ok()
}

/// The refs a connected remote advertises.
///
/// Use this instead of `Remote::list`: for a local remote without refs,
/// libgit2 returns a null list and git2 builds a slice from it, which is
/// undefined behaviour and aborts debug builds.
pub fn remote_refs(remote: &git2::Remote<'_>) -> Result<Vec<(String, git2::Oid)>> {
    if let Some(there) = open_local_remote(remote.url().unwrap_or("")) {
        if there.head().is_err() && there.references()?.next().is_none() {
            return Ok(Vec::new());
        }
    }
    Ok(remote
        .list()?
        .iter()
        .map(|h| (h.name().to_string(), h.oid()))
        .collect())
}

/// Push the local tags that `remote_name` lacks; `only` limits it to one tag.
///
/// Tags already in sync are left alone, because GitLab starts a pipeline for
/// every tag ref in a push event. A tag the remote has at another object is
/// replaced only with `force`. Otherwise the new tags still go up and the
/// call fails naming the ones left out: libgit2 would run its fast-forward
/// check on them and abort the whole push with "object is no commit object".
pub(crate) fn push_changed_tags<'a>(
    repo: &Repository,
    remote_name: &str,
    only: Option<&str>,
    force: bool,
    callbacks: impl Fn() -> git2::RemoteCallbacks<'a>,
) -> Result<()> {
    let mut local = std::collections::BTreeMap::new();
    if let Some(name) = only {
        let oid = repo.refname_to_id(&format!("refs/tags/{name}"))?;
        local.insert(name.to_string(), oid);
    } else {
        for name in repo.tag_names(None)?.iter().flatten() {
            if let Ok(oid) = repo.refname_to_id(&format!("refs/tags/{name}")) {
                local.insert(name.to_string(), oid);
            }
        }
    }
    if local.is_empty() {
        return Ok(());
    }

    let mut remote = repo.find_remote(remote_name)?;
    remote.connect_auth(git2::Direction::Fetch, Some(callbacks()), None)?;
    // Peeled `^{}` entries never match a local tag name, so they drop out.
    let on_remote: std::collections::HashMap<String, git2::Oid> = remote_refs(&remote)?
        .into_iter()
        .filter_map(|(name, oid)| Some((name.strip_prefix("refs/tags/")?.to_string(), oid)))
        .collect();
    remote.disconnect()?;

    let mut refspecs = Vec::new();
    let mut differing = Vec::new();
    for (name, oid) in &local {
        match on_remote.get(name) {
            Some(there) if there == oid => {}
            Some(_) if !force => differing.push(name.as_str()),
            _ => {
                let plus = if force { "+" } else { "" };
                refspecs.push(format!("{plus}refs/tags/{name}:refs/tags/{name}"));
            }
        }
    }

    if !refspecs.is_empty() {
        let refs: Vec<&str> = refspecs.iter().map(String::as_str).collect();
        push_checked(&mut remote, &refs, callbacks())?;
    }
    if !differing.is_empty() {
        return Err(ToriiError::RepoState(format!(
            "'{remote_name}' already has these tags pointing elsewhere, so they were not pushed: {}. \
             To replace one on origin: torii tag push <name> --force",
            differing.join(", ")
        )));
    }
    Ok(())
}

impl GitRepo {
    /// Initialize a new git repository.
    ///
    /// Sets the initial branch from `git.default_branch` in the global torii
    /// config (default `main`) instead of libgit2's hard-coded `master`.
    pub fn init<P: AsRef<Path>>(path: P) -> Result<Self> {
        let initial = crate::config::ToriiConfig::load_global()
            .map(|c| c.git.default_branch)
            .unwrap_or_else(|_| "main".to_string());
        let mut opts = git2::RepositoryInitOptions::new();
        opts.initial_head(&initial);
        let repo = Repository::init_opts(path, &opts)?;
        Ok(Self { repo })
    }

    /// Open an existing repository
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self> {
        let path_ref = path.as_ref();
        let repo = Repository::discover(path_ref)
            .map_err(|_| ToriiError::RepositoryNotFound(path_ref.display().to_string()))?;
        let git_repo = Self { repo };
        // Sync .toriignore on every open so all git operations respect it
        git_repo.sync_toriignore()?;
        Ok(git_repo)
    }

    /// Sync .toriignore (+ .toriignore.local) → .git/info/exclude so git
    /// itself respects the patterns. Always force-excludes `.toriignore.local`
    /// itself — local rules are machine-private and must never be committed.
    /// Called automatically on open and before staging.
    pub fn sync_toriignore(&self) -> Result<()> {
        // .git/ always has a parent (the work tree) for non-bare repos.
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
        let public_path = repo_path.join(".toriignore");
        let local_path = repo_path.join(".toriignore.local");
        let exclude_path = self.repo.path().join("info").join("exclude");

        let mut buf = String::from(
            "# Synced from .toriignore by torii — do not edit manually\n\
             # Local-only rules — never commit\n\
             .toriignore.local\n",
        );

        if public_path.exists() {
            if let Ok(content) = std::fs::read_to_string(&public_path) {
                buf.push_str(&content);
                if !buf.ends_with('\n') {
                    buf.push('\n');
                }
            }
        }

        if local_path.exists() {
            if let Ok(content) = std::fs::read_to_string(&local_path) {
                buf.push_str("# ─── from .toriignore.local ───\n");
                buf.push_str(&content);
            }
        }

        std::fs::write(&exclude_path, buf)
            .map_err(|e| ToriiError::Fs(format!("write {}: {}", exclude_path.display(), e)))?;
        Ok(())
    }

    /// Paths of blobs (and gitlinks) in HEAD, sorted. An unborn HEAD
    /// is an empty list rather than an error: there is nothing to show.
    pub fn list_head_paths(&self) -> Result<Vec<String>> {
        let head = match self.repo.head() {
            Ok(h) => h,
            Err(_) => return Ok(Vec::new()),
        };
        let tree = match head.peel_to_tree() {
            Ok(t) => t,
            Err(_) => return Ok(Vec::new()),
        };
        let mut paths = Vec::new();
        tree.walk(git2::TreeWalkMode::PreOrder, |dir, entry| {
            match entry.kind() {
                Some(git2::ObjectType::Blob) | Some(git2::ObjectType::Commit) => {
                    if let Some(name) = entry.name() {
                        paths.push(format!("{dir}{name}"));
                    }
                }
                _ => {}
            }
            0
        })?;
        paths.sort();
        Ok(paths)
    }

    /// Add all changes to staging, respecting .toriignore.
    ///
    /// 0.7.7: `.torii/` is treated as reserved internal state and is
    /// never staged by `-a`, the same way `git add .` skips `.git/`.
    /// Before 0.7.7 snapshots lived in `.torii/snapshots/` inside the
    /// working tree, and a follow-up `torii save -am` silently
    /// absorbed the entire snapshot (one case in the wild was 681 MB
    /// pushed to origin before the receiving end aborted with a zlib
    /// stream error). Fix #1 in 0.7.7 moved snapshots out of the
    /// working tree; this skip is the defense-in-depth so anything
    /// else under `.torii/` (config.json, mirrors.json) is also kept
    /// out of `-a`. To stage a path under `.torii/` deliberately,
    /// pass it explicitly: `torii save .torii/config.json -m "..."`.
    pub fn add_all(&self) -> Result<()> {
        self.sync_toriignore()?;

        let mut index = self.repo.index()?;
        let mut skipped_torii = false;
        let cb = &mut |path: &Path, _matched: &[u8]| -> i32 {
            let s = path.to_string_lossy();
            if s == ".torii" || s.starts_with(".torii/") || s.starts_with(".torii\\") {
                skipped_torii = true;
                1 // skip
            } else {
                0 // add
            }
        };
        index.add_all(
            ["*"].iter(),
            IndexAddOption::DEFAULT,
            Some(cb as &mut git2::IndexMatchedPath<'_>),
        )?;
        index.write()?;
        if skipped_torii {
            eprintln!(
                "ℹ Skipped `.torii/` from staging (reserved for torii internal state). \
                       Pass paths explicitly if you really want to stage something inside it."
            );
        }
        Ok(())
    }

    /// Add specific files to staging.
    ///
    /// Accepts file paths (force-staged via `add_path`, matching the explicit
    /// `git add <file>` intent) and **directory pathspecs** (with or without a
    /// trailing slash). `git2::Index::add_path` rejects directories with
    /// `invalid path; class=Index (10)`, so directory args are expanded via
    /// `add_all`, which recurses and honours `.gitignore` the way
    /// `git add <dir>` does.
    pub fn add<P: AsRef<Path>>(&self, paths: &[P]) -> Result<()> {
        let mut index = self.repo.index()?;
        for path in paths {
            let raw = path.as_ref();
            // A trailing slash is a directory hint and trips up add_path even
            // when the rest of the path is a valid file pathspec.
            let as_str = raw.to_string_lossy();
            let trimmed = as_str.trim_end_matches('/');
            let trimmed_path = Path::new(trimmed);

            // Resolve against the work tree so relative args are tested correctly.
            let is_dir = self
                .repo
                .workdir()
                .map(|wd| wd.join(trimmed_path).is_dir())
                .unwrap_or_else(|| trimmed_path.is_dir());

            // Tracked but gone from the work tree: stage the removal, as
            // `git add <deleted>` does. `add_path` needs the file on disk.
            // `symlink_metadata` so a dangling symlink still counts as present.
            let gone = self
                .repo
                .workdir()
                .is_some_and(|wd| wd.join(trimmed_path).symlink_metadata().is_err());

            if is_dir || as_str.ends_with('/') {
                index.add_all([trimmed].iter(), git2::IndexAddOption::DEFAULT, None)?;
            } else if gone && index.get_path(trimmed_path, 0).is_some() {
                index.remove_path(trimmed_path)?;
            } else {
                index.add_path(trimmed_path)?;
            }
        }
        index.write()?;
        Ok(())
    }

    /// Unstage paths — equivalent to `git reset HEAD -- <paths>` (or `git rm --cached`
    /// for files that were never committed). Keeps files on disk.
    pub fn unstage<P: AsRef<Path>>(&self, paths: &[P]) -> Result<()> {
        match self.repo.head() {
            Ok(head) => {
                let head_obj = head.peel(git2::ObjectType::Commit)?;
                let path_refs: Vec<&Path> = paths.iter().map(|p| p.as_ref()).collect();
                self.repo.reset_default(Some(&head_obj), path_refs.iter())?;
            }
            Err(_) => {
                // No HEAD yet (root commit not made) — drop entries from index directly
                let mut index = self.repo.index()?;
                for path in paths {
                    let _ = index.remove_path(path.as_ref());
                }
                index.write()?;
            }
        }
        Ok(())
    }

    /// Unstage all paths currently in the index.
    pub fn unstage_all(&self) -> Result<()> {
        let index = self.repo.index()?;
        let paths: Vec<PathBuf> = index
            .iter()
            .filter_map(|e| std::str::from_utf8(&e.path).ok().map(PathBuf::from))
            .collect();
        if paths.is_empty() {
            return Ok(());
        }
        self.unstage(&paths)
    }

    /// Commit changes.
    pub fn commit(&self, message: &str) -> Result<()> {
        self.commit_opts(message, None)
    }

    /// Commit changes, optionally pinning the author date.
    ///
    /// Date precedence for the author: `author_date` → `GIT_AUTHOR_DATE` →
    /// "now". The committer date follows `GIT_COMMITTER_DATE` → "now". This
    /// honours the standard git env vars so the timeline can be driven
    /// non-interactively.
    pub fn commit_opts(&self, message: &str, author_date: Option<&str>) -> Result<()> {
        let base = self.get_signature()?;
        let mut index = self.repo.index()?;
        let tree_id = index.write_tree()?;
        let tree = self.repo.find_tree(tree_id)?;

        // Root commit (empty repo) has no parent
        let parent_commit = match self.repo.head() {
            Ok(head) => Some(head.peel_to_commit()?),
            Err(_) => None,
        };

        // Mid-merge (MERGE_HEAD present — e.g. resolving the conflicts that
        // `torii sync <branch> --merge` left behind): the commit must record
        // the merged-in heads as extra parents and clear the merge state.
        // Without this, resolving with `torii save` produced a SINGLE-parent
        // commit that did not contain the upstream history, so a subsequent
        // push kept being rejected as non-fast-forward.
        let in_merge = self.repo.state() == git2::RepositoryState::Merge;
        let mut merge_parents: Vec<git2::Commit> = Vec::new();
        if in_merge {
            // git2 (esta versión) no expone merge_head_foreach: MERGE_HEAD es
            // un archivo con un OID por línea (varios en un octopus merge).
            let contents =
                std::fs::read_to_string(self.repo.path().join("MERGE_HEAD")).unwrap_or_default();
            for line in contents.lines() {
                let Ok(oid) = git2::Oid::from_str(line.trim()) else {
                    continue;
                };
                // No duplicar si MERGE_HEAD coincidiera con HEAD.
                if parent_commit.as_ref().map(|p| p.id()) != Some(oid) {
                    merge_parents.push(self.repo.find_commit(oid)?);
                }
            }
        }

        let parents: Vec<&git2::Commit> =
            parent_commit.iter().chain(merge_parents.iter()).collect();

        let author_when = author_date
            .and_then(parse_git_date)
            .or_else(|| env_date("GIT_AUTHOR_DATE"))
            .unwrap_or_else(|| base.when());
        let committer_when = env_date("GIT_COMMITTER_DATE").unwrap_or_else(|| base.when());

        let author = sig_with_when(&base, author_when)?;
        let committer = sig_with_when(&base, committer_when)?;

        commit_inner_split(
            &self.repo,
            Some("HEAD"),
            &author,
            &committer,
            message,
            &tree,
            &parents,
        )?;

        if in_merge {
            self.repo.cleanup_state()?;
        }

        Ok(())
    }

    /// Amend the previous commit, preserving the original timeline by default.
    pub fn commit_amend(&self, message: &str) -> Result<()> {
        self.commit_amend_opts(message, &AmendOpts::default())
    }

    /// Amend the previous commit's message (and staged content) **without
    /// rewriting the author date** by default — matching `git commit --amend`.
    ///
    /// Date resolution:
    /// - **author**: `opts.date` → `GIT_AUTHOR_DATE` → the original commit's
    ///   author date. The author identity (name/email) is preserved from the
    ///   original commit unless `opts.reset_author` is set.
    /// - **committer**: `GIT_COMMITTER_DATE` → "now" (or the author date when
    ///   `opts.keep_date` is set). The committer identity is the current
    ///   configured identity, as git does.
    ///
    /// Pre-0.10.x this collapsed both dates to "now" and ignored the env vars,
    /// which made it unusable for history-preserving message edits.
    pub fn commit_amend_opts(&self, message: &str, opts: &AmendOpts) -> Result<()> {
        let base = self.get_signature()?;
        let mut index = self.repo.index()?;
        let tree_id = index.write_tree()?;
        let tree = self.repo.find_tree(tree_id)?;

        // Resolve HEAD via the branch ref directly to dodge stale internal state
        // after operations like history rewrite.
        let head_ref = self.repo.head()?;
        let head_oid = head_ref
            .target()
            .ok_or_else(|| ToriiError::RepoState("HEAD has no target".to_string()))?;
        let head_commit = self.repo.find_commit(head_oid)?;
        let orig_author = head_commit.author();

        let committer_when = env_date("GIT_COMMITTER_DATE").unwrap_or_else(|| base.when());

        // Author identity + date.
        let (author_name, author_email, author_when) = if opts.reset_author {
            (
                base.name().unwrap_or("").to_string(),
                base.email().unwrap_or("").to_string(),
                committer_when,
            )
        } else {
            let when = opts
                .date
                .as_deref()
                .and_then(parse_git_date)
                .or_else(|| env_date("GIT_AUTHOR_DATE"))
                .unwrap_or_else(|| orig_author.when());
            (
                orig_author.name().unwrap_or("").to_string(),
                orig_author.email().unwrap_or("").to_string(),
                when,
            )
        };

        let committer_when = if opts.keep_date {
            author_when
        } else {
            committer_when
        };

        let author = git2::Signature::new(&author_name, &author_email, &author_when)?;
        let committer = sig_with_when(&base, committer_when)?;

        let parents: Vec<_> = head_commit.parents().collect();
        let parent_refs: Vec<_> = parents.iter().collect();

        let new_oid = commit_inner_split(
            &self.repo,
            None,
            &author,
            &committer,
            message,
            &tree,
            &parent_refs,
        )?;

        // Move HEAD (or the underlying branch ref) to the new commit explicitly,
        // bypassing libgit2's "first parent" check that fails when HEAD was
        // rewritten just before this call.
        if head_ref.is_branch() {
            if let Some(refname) = head_ref.name() {
                self.repo.reference(refname, new_oid, true, "amend")?;
            }
        } else {
            self.repo.set_head_detached(new_oid)?;
        }

        Ok(())
    }

    /// Build auth callbacks for SSH and HTTPS token auth.
    /// Pass the remote URL so the correct token is selected per host.
    pub(crate) fn auth_callbacks_for<'a>(url: &str) -> git2::RemoteCallbacks<'a> {
        // Token lookups inside the credentials callback now go through
        // crate::auth::resolve_token; no global config load needed here.
        let url_owned = url.to_string();
        let mut callbacks = git2::RemoteCallbacks::new();
        callbacks.credentials(move |cb_url, username_from_url, allowed_types| {
            let effective_url = if url_owned.is_empty() {
                cb_url
            } else {
                &url_owned
            };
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
                // Route through the unified token resolver so local
                // overrides and env vars are honoured here too.
                let provider = if effective_url.contains("github.com") {
                    "github"
                } else if effective_url.contains("gitlab.com") {
                    "gitlab"
                } else if effective_url.contains("codeberg.org") {
                    "codeberg"
                } else {
                    "gitea"
                };
                if let Some(token) = crate::auth::resolve_token(provider, ".").value {
                    return git2::Cred::userpass_plaintext("oauth2", &token);
                }
            }
            git2::Cred::default()
        });
        callbacks
    }

    /// Attach progress reporters to an existing `RemoteCallbacks`. Covers:
    ///   - transfer_progress: pack receive + indexing + delta resolution
    ///   - sideband_progress: server messages like "Counting objects: …"
    ///     Reused by clone / fetch / pull so every long-running op gives the
    ///     same visual feedback. Throttled to ~10 fps.
    pub(crate) fn attach_fetch_progress<'a>(callbacks: &mut git2::RemoteCallbacks<'a>) {
        use std::cell::RefCell;
        use std::io::Write;
        use std::time::Instant;

        let last_print = RefCell::new(Instant::now());
        callbacks.transfer_progress(move |stats| {
            let mut last = last_print.borrow_mut();
            let total = stats.total_objects();
            let recv = stats.received_objects();
            let idx = stats.indexed_objects();
            let total_deltas = stats.total_deltas();
            let idx_deltas = stats.indexed_deltas();
            let receiving_done = total > 0 && recv == total && idx == total;
            let deltas_done = total_deltas == 0 || idx_deltas == total_deltas;
            let done = receiving_done && deltas_done;

            if !done && last.elapsed().as_millis() < 100 {
                return true;
            }
            *last = Instant::now();

            let mb = stats.received_bytes() as f64 / (1024.0 * 1024.0);
            // Two phases: receiving objects, then resolving deltas.
            // libgit2 reports both via the same callback, so emit whichever
            // is currently advancing.
            if total_deltas > 0 && recv == total {
                let pct = (idx_deltas * 100).checked_div(total_deltas).unwrap_or(100);
                print!(
                    "\r🧩 Resolving deltas {pct}%  {idx_deltas}/{total_deltas}                       "
                );
            } else {
                let pct = (recv * 100).checked_div(total).unwrap_or(0);
                print!(
                    "\r📥 {pct}%  {recv}/{total} objects  {idx} indexed  {mb:.1} MB       ",
                );
            }
            std::io::stdout().flush().ok();
            if done {
                println!();
            }
            true
        });
        callbacks.sideband_progress(|line| {
            std::io::stderr().write_all(line).ok();
            true
        });
    }

    /// Attach progress reporters for push (different libgit2 callback set).
    ///   - push_transfer_progress: pack upload
    ///   - sideband_progress: server messages
    ///     Throttled to ~10 fps.
    ///
    /// The size is left out for local remotes, where libgit2 reports an
    /// uninitialised byte count.
    pub(crate) fn attach_push_progress<'a>(callbacks: &mut git2::RemoteCallbacks<'a>, url: &str) {
        use std::cell::RefCell;
        use std::io::Write;
        use std::time::Instant;

        let last_print = RefCell::new(Instant::now());
        let has_size = open_local_remote(url).is_none();
        callbacks.push_transfer_progress(move |current, total, bytes| {
            let mut last = last_print.borrow_mut();
            let done = total > 0 && current == total;
            if !done && last.elapsed().as_millis() < 100 {
                return;
            }
            *last = Instant::now();

            let pct = (current * 100).checked_div(total).unwrap_or(0);
            let size = if has_size {
                format!("  {:.1} MB", bytes as f64 / (1024.0 * 1024.0))
            } else {
                String::new()
            };
            print!("\r📤 {pct}%  {current}/{total} objects{size}       ");
            std::io::stdout().flush().ok();
            if done {
                println!();
            }
        });
        callbacks.sideband_progress(|line| {
            std::io::stderr().write_all(line).ok();
            true
        });
    }

    /// Fast-forward the current branch to `oid` without clobbering local
    /// modifications.
    ///
    /// libgit2's default checkout is SAFE: a file the incoming tree would
    /// change that has uncommitted edits aborts the operation instead of
    /// being overwritten. Dirty files the incoming tree does not touch
    /// stay. `.force()` used to discard both, silently.
    ///
    /// When `snapshot.auto_enabled` is on and the working tree is dirty,
    /// a snapshot is taken first so a later refusal is still recoverable.
    pub fn fast_forward_to(&self, oid: git2::Oid, log_msg: &str) -> Result<()> {
        crate::snapshot::maybe_auto_snapshot_here(&self.repo, "pre-fast-forward");

        let commit = self.repo.find_commit(oid)?;
        let tree = commit.tree()?;
        let mut checkout = git2::build::CheckoutBuilder::new();
        self.repo
            .checkout_tree(tree.as_object(), Some(&mut checkout))
            .map_err(|e| {
                ToriiError::RepoState(format!(
                    "Fast-forward would overwrite uncommitted changes. Commit, stash, or snapshot first. ({e})"
                ))
            })?;

        let branch = self.get_current_branch()?;
        let refname = format!("refs/heads/{}", branch);
        let mut reference = self.repo.find_reference(&refname)?;
        reference.set_target(oid, log_msg)?;
        self.repo.set_head(&refname)?;
        Ok(())
    }

    /// Pull from remote (fetch + fast-forward merge of current branch)
    pub fn pull(&self) -> Result<()> {
        let branch = self.get_current_branch()?;
        let mut remote = self.repo.find_remote("origin")?;

        let remote_url = remote.url().unwrap_or("").to_string();
        let mut callbacks = Self::auth_callbacks_for(&remote_url);
        Self::attach_fetch_progress(&mut callbacks);

        let mut fetch_options = git2::FetchOptions::new();
        fetch_options.remote_callbacks(callbacks);

        remote.fetch(&[&branch], Some(&mut fetch_options), None)?;

        // Empty / freshly-created remotes leave FETCH_HEAD as a 0-byte file
        // and libgit2 then refuses to parse it as a reference. Treat that
        // as "nothing to pull" — same outcome as up-to-date.
        let fetch_head_path = self.repo.path().join("FETCH_HEAD");
        if fetch_head_path
            .metadata()
            .map(|m| m.len() == 0)
            .unwrap_or(true)
        {
            return Ok(());
        }
        let fetch_head = self.repo.find_reference("FETCH_HEAD")?;
        let fetch_commit = self.repo.reference_to_annotated_commit(&fetch_head)?;

        let analysis = self.repo.merge_analysis(&[&fetch_commit])?;

        if analysis.0.is_up_to_date() {
            return Ok(());
        }
        if analysis.0.is_fast_forward() {
            self.fast_forward_to(fetch_commit.id(), "Fast-forward")?;
            return Ok(());
        }

        Err(ToriiError::RepoState(format!(
            "Pull not fast-forward on '{}'. Local and remote diverged. Use 'torii sync origin/{} --merge' or 'torii sync origin/{} --rebase' to integrate the remote branch.",
            branch, branch, branch
        )))
    }

    /// Push the current branch and the changed tags to `origin`.
    pub fn push(&self, force: bool) -> Result<()> {
        self.push_branch(force)?;
        self.push_all_tags("origin", force)
    }

    /// Push the current branch to `origin`, without tags.
    pub fn push_branch(&self, force: bool) -> Result<()> {
        let mut remote = self.repo.find_remote("origin")?;
        let branch = self.get_current_branch()?;

        let refspec = if force {
            format!("+refs/heads/{}:refs/heads/{}", branch, branch)
        } else {
            format!("refs/heads/{}:refs/heads/{}", branch, branch)
        };

        let remote_url = remote.url().unwrap_or("").to_string();
        let mut callbacks = Self::auth_callbacks_for(&remote_url);

        // Live pack-upload progress + server sideband. Same look as fetch.
        Self::attach_push_progress(&mut callbacks, &remote_url);

        // Push branch
        push_checked(&mut remote, &[&refspec], callbacks)
    }

    /// Push the local tags a remote lacks. Without `force`, a tag the remote
    /// has at another object is left alone and reported as an error, after
    /// the rest went up.
    pub fn push_all_tags(&self, remote_name: &str, force: bool) -> Result<()> {
        self.push_tags_to(remote_name, None, force)
    }

    pub(crate) fn push_tags_to(
        &self,
        remote_name: &str,
        only: Option<&str>,
        force: bool,
    ) -> Result<()> {
        let remote = self.repo.find_remote(remote_name)?;
        let url = remote.url().unwrap_or("").to_string();
        push_changed_tags(&self.repo, remote_name, only, force, || {
            Self::auth_callbacks_for(&url)
        })
    }

    /// Get current branch name
    pub fn get_current_branch(&self) -> Result<String> {
        match self.repo.head() {
            Ok(head) => {
                let branch_name = head.shorthand().ok_or_else(|| {
                    ToriiError::Git(git2::Error::from_str("Could not get branch name"))
                })?;
                Ok(branch_name.to_string())
            }
            // No commit yet — HEAD is a symbolic ref pointing at a branch
            // that doesn't exist as a real ref (`refs/heads/main`) until
            // the first commit lands. `repo.head()` refuses to resolve
            // that, so read the symbolic target directly instead of
            // treating "no commits yet" as an error.
            Err(e) if e.code() == git2::ErrorCode::UnbornBranch => {
                let head_ref = self.repo.find_reference("HEAD")?;
                let target = head_ref.symbolic_target().ok_or_else(|| {
                    ToriiError::Git(git2::Error::from_str("HEAD is not a symbolic reference"))
                })?;
                Ok(target
                    .strip_prefix("refs/heads/")
                    .unwrap_or(target)
                    .to_string())
            }
            Err(e) => Err(ToriiError::Git(e)),
        }
    }

    /// Get the underlying libgit2 repository handle. Crate-internal on
    /// purpose: the public API must not leak `git2` types (the future
    /// `VcsEngine` trait depends on that boundary).
    pub(crate) fn repository(&self) -> &Repository {
        &self.repo
    }

    /// Absolute path of the work tree, when the repository isn't bare.
    pub fn workdir(&self) -> Option<&Path> {
        self.repo.workdir()
    }

    /// Remote aliases configured in the repo, in config order, with their
    /// fetch URLs (`None` when a remote has no URL).
    pub fn remotes(&self) -> Result<Vec<(String, Option<String>)>> {
        let names = self.repo.remotes()?;
        let mut out = Vec::new();
        for name in names.iter().flatten() {
            let url = self
                .repo
                .find_remote(name)
                .ok()
                .and_then(|r| r.url().map(String::from));
            out.push((name.to_string(), url));
        }
        Ok(out)
    }

    /// Whether a remote alias with this name exists.
    pub fn remote_exists(&self, name: &str) -> bool {
        self.repo.find_remote(name).is_ok()
    }

    /// Fetch URL of a remote, when configured. Errors if the remote
    /// doesn't exist.
    pub fn remote_url(&self, name: &str) -> Result<Option<String>> {
        let remote = self.repo.find_remote(name)?;
        Ok(remote.url().map(String::from))
    }

    /// Register a new remote alias.
    pub fn remote_add(&self, name: &str, url: &str) -> Result<()> {
        self.repo.remote(name, url)?;
        Ok(())
    }

    /// Overwrite the URL of an existing remote alias.
    pub fn remote_set_url(&self, name: &str, url: &str) -> Result<()> {
        self.repo.remote_set_url(name, url)?;
        Ok(())
    }

    /// Rename a remote alias, its remote-tracking branches with it. Returns
    /// the fetch refspecs git could not rewrite (non-default ones), which the
    /// caller should show: they still name the old alias.
    pub fn remote_rename(&self, name: &str, new_name: &str) -> Result<Vec<String>> {
        let problems = self.repo.remote_rename(name, new_name)?;
        Ok(problems.iter().flatten().map(String::from).collect())
    }

    /// Drop a remote alias (does not touch the platform side).
    pub fn remote_delete(&self, name: &str) -> Result<()> {
        self.repo.remote_delete(name)?;
        Ok(())
    }

    /// Collect repository status — branch, HEAD summary, remote tracking
    /// and per-file changes. Pure data: rendering lives with the callers
    /// (CLI, TUI, IDE).
    pub fn status(&self) -> Result<RepoStatus> {
        let mut opts = StatusOptions::new();
        opts.include_untracked(true);
        let statuses = self.repo.statuses(Some(&mut opts))?;

        let branch = self.get_current_branch()?;

        let head = self
            .repo
            .head()
            .ok()
            .and_then(|h| h.peel_to_commit().ok())
            .map(|commit| HeadCommitInfo {
                short_id: format!("{:.7}", commit.id()),
                summary: commit
                    .message()
                    .unwrap_or("")
                    .lines()
                    .next()
                    .unwrap_or("")
                    .to_string(),
                seconds_since_epoch: commit.time().seconds(),
            });

        let remote = self.repo.find_remote("origin").ok().and_then(|remote| {
            let url = remote.url()?;
            let name = url
                .split('/')
                .next_back()
                .unwrap_or("origin")
                .trim_end_matches(".git")
                .to_string();
            let ahead_behind =
                self.repo
                    .head()
                    .ok()
                    .and_then(|h| h.target())
                    .and_then(|local_oid| {
                        let remote_ref = self
                            .repo
                            .find_reference(&format!("refs/remotes/origin/{}", branch))
                            .ok()?;
                        let remote_oid = remote_ref.target()?;
                        self.repo.graph_ahead_behind(local_oid, remote_oid).ok()
                    });
            Some(RemoteStatusInfo { name, ahead_behind })
        });

        let mut staged = Vec::new();
        let mut unstaged = Vec::new();
        let mut untracked = Vec::new();

        for entry in statuses.iter() {
            let status = entry.status();
            let path = entry.path().unwrap_or("unknown").to_string();

            if status.is_index_new() || status.is_index_modified() || status.is_index_deleted() {
                let kind = if status.is_index_new() {
                    ChangeKind::Added
                } else if status.is_index_modified() {
                    ChangeKind::Modified
                } else {
                    ChangeKind::Deleted
                };
                staged.push(StatusEntry {
                    kind,
                    path: path.clone(),
                });
            }

            if status.is_wt_modified() || status.is_wt_deleted() {
                let kind = if status.is_wt_modified() {
                    ChangeKind::Modified
                } else {
                    ChangeKind::Deleted
                };
                unstaged.push(StatusEntry {
                    kind,
                    path: path.clone(),
                });
            }

            if status.is_wt_new() {
                untracked.push(path);
            }
        }

        Ok(RepoStatus {
            branch,
            head,
            remote,
            staged,
            unstaged,
            untracked,
        })
    }

    /// Get git signature using the unified resolver.
    fn get_signature(&self) -> Result<Signature<'static>> {
        resolve_signature(&self.repo)
    }
}

/// Options for [`GitRepo::commit_amend_opts`].
#[derive(Debug, Default, Clone)]
pub struct AmendOpts {
    /// Pin the committer date to the (preserved/overridden) author date, so the
    /// whole timeline is preserved without setting both env vars.
    pub keep_date: bool,
    /// Reset the author to the current configured identity and the committer
    /// date (matches `git commit --amend --reset-author`).
    pub reset_author: bool,
    /// Explicit author date in any git date format; takes precedence over
    /// `GIT_AUTHOR_DATE`.
    pub date: Option<String>,
}

/// Clone `base`'s identity (name/email) but stamp it with `when`.
fn sig_with_when(base: &Signature, when: git2::Time) -> Result<Signature<'static>> {
    Ok(Signature::new(
        base.name().unwrap_or(""),
        base.email().unwrap_or(""),
        &when,
    )?)
}

/// Read a git date env var (`GIT_AUTHOR_DATE` / `GIT_COMMITTER_DATE`) and parse
/// it; returns `None` when unset or unparseable.
fn env_date(var: &str) -> Option<git2::Time> {
    std::env::var(var).ok().and_then(|s| parse_git_date(&s))
}

/// Parse the common git date formats into a [`git2::Time`].
///
/// Supports: git internal `@<unix> [<+-HHMM>]`, RFC 2822, RFC 3339 / ISO 8601
/// with offset, `YYYY-MM-DD HH:MM:SS <+-HHMM>`, and bare `YYYY-MM-DD HH:MM:SS`
/// (interpreted in the local timezone, as git does).
pub(crate) fn parse_git_date(s: &str) -> Option<git2::Time> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }

    // git internal: @<unix> [<+-HHMM>]
    if let Some(rest) = s.strip_prefix('@') {
        let mut it = rest.split_whitespace();
        let secs: i64 = it.next()?.parse().ok()?;
        let offset_min = it.next().and_then(parse_tz_offset_minutes).unwrap_or(0);
        return Some(git2::Time::new(secs, offset_min));
    }

    let from_fixed = |dt: chrono::DateTime<chrono::FixedOffset>| {
        git2::Time::new(dt.timestamp(), dt.offset().local_minus_utc() / 60)
    };

    if let Ok(dt) = chrono::DateTime::parse_from_rfc2822(s) {
        return Some(from_fixed(dt));
    }
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(s) {
        return Some(from_fixed(dt));
    }
    if let Ok(dt) = chrono::DateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S %z") {
        return Some(from_fixed(dt));
    }

    // Bare local-time form, e.g. "2026-06-09 17:06:31".
    if let Ok(naive) = chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S") {
        use chrono::TimeZone;
        if let chrono::LocalResult::Single(dt) = chrono::Local.from_local_datetime(&naive) {
            return Some(git2::Time::new(
                dt.timestamp(),
                dt.offset().local_minus_utc() / 60,
            ));
        }
    }

    None
}

/// Parse a `+HHMM` / `-HHMM` timezone offset into minutes east of UTC.
fn parse_tz_offset_minutes(s: &str) -> Option<i32> {
    let s = s.trim();
    let mut chars = s.chars();
    let sign = match chars.next()? {
        '+' => 1,
        '-' => -1,
        _ => return None,
    };
    let rest = chars.as_str();
    if rest.len() != 4 || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let h: i32 = rest[..2].parse().ok()?;
    let m: i32 = rest[2..].parse().ok()?;
    Some(sign * (h * 60 + m))
}

/// What kind of change a status entry represents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum ChangeKind {
    Added,
    Modified,
    Deleted,
}

/// A single staged or unstaged path in the status report.
#[derive(Debug, Clone, serde::Serialize)]
pub struct StatusEntry {
    pub kind: ChangeKind,
    pub path: String,
}

/// HEAD commit summary for the status report.
#[derive(Debug, Clone, serde::Serialize)]
pub struct HeadCommitInfo {
    pub short_id: String,
    /// First line of the commit message.
    pub summary: String,
    /// Commit time as seconds since the Unix epoch.
    pub seconds_since_epoch: i64,
}

/// Tracking state against `origin/<branch>`.
#[derive(Debug, Clone, serde::Serialize)]
pub struct RemoteStatusInfo {
    /// Remote repo name derived from the URL (without `.git`).
    pub name: String,
    /// `(ahead, behind)` vs the upstream branch, when it exists.
    pub ahead_behind: Option<(usize, usize)>,
}

/// Repository state decoupled from presentation — built by
/// [`GitRepo::status`], rendered by the CLI / TUI / IDE layers.
#[derive(Debug, Clone, serde::Serialize)]
pub struct RepoStatus {
    pub branch: String,
    pub head: Option<HeadCommitInfo>,
    pub remote: Option<RemoteStatusInfo>,
    pub staged: Vec<StatusEntry>,
    pub unstaged: Vec<StatusEntry>,
    pub untracked: Vec<String>,
}

impl RepoStatus {
    pub fn is_clean(&self) -> bool {
        self.staged.is_empty() && self.unstaged.is_empty() && self.untracked.is_empty()
    }
}

/// Resolve a commit signature for the current user, in this order:
///
///   1. Torii **local** config (`.torii/config.toml [user]` under the
///      repo's work tree) — set via `torii config set user.name X --local`.
///      Per-repo identity wins so users can keep a personal global and a
///      work-tree-specific override (e.g. `paski@paski.dev` globally,
///      `paski@employer.com` for the work repo).
///   2. Torii **global** config (`~/.config/torii/config.toml [user]`)
///      — set via `torii config set user.name X` without `--local`.
///   3. Git's own config chain (`.git/config` → `~/.gitconfig` →
///      `/etc/gitconfig`). Kept so users who already had a working
///      `git config` setup don't have to duplicate it.
///   4. Hard error. **No more silent fallback to "Torii User"** — that
///      placeholder was the root cause of an earlier author-fallback
///      bug. Bogus commits are worse than a clear error that prompts
///      the user to fix it.
///
/// Returns the signature ready to pass to `repo.commit(..)`.
///
/// Returns `Signature<'static>` deliberately: callers often need to
/// hold the signature past a subsequent `&mut repo` operation
/// (`stash_save2`, `commit` after another index op), and the
/// `'static` lifetime decouples it from the borrow used here. Possible
/// because `Signature::now` produces an owned signature.
// Porcelain tier (see `commit_inner`): takes a raw `git2::Repository` for
// the TUI's sake. Domain callers should go through `GitRepo` methods.
#[doc(hidden)]
pub fn resolve_signature(repo: &git2::Repository) -> Result<Signature<'static>> {
    // `load_local(repo)` already merges global underneath local — the
    // `--local` override naturally wins. Fall back to global-only if
    // the repo is bare (no workdir to host a `.torii/config.toml`).
    //
    // Pre-0.7.14: only `load_global()` was consulted here, so `--local`
    // edits to user.name/user.email were silently ignored. That's the
    // bug fixed by switching to `load_local()`.
    let tc = repo
        .workdir()
        .and_then(|wd| crate::config::ToriiConfig::load_local(wd).ok())
        .unwrap_or_else(|| crate::config::ToriiConfig::load_global().unwrap_or_default());

    // Filter out empty strings at every level. `torii config set user.name ""`
    // counts as "not configured" — the previous behaviour passed the empty
    // string straight to libgit2, which then rejected the commit with a
    // generic "Signature cannot have an empty name or email" instead of our
    // torii-flavoured fix-it hint.
    let name = tc
        .user
        .name
        .clone()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            repo.config()
                .ok()
                .and_then(|c| c.get_string("user.name").ok())
                .filter(|s| !s.trim().is_empty())
        })
        .ok_or_else(|| {
            crate::error::ToriiError::InvalidConfig(
                "user.name not configured. Set it with:\n  \
                 torii config set user.name \"Your Name\""
                    .to_string(),
            )
        })?;

    let email = tc
        .user
        .email
        .clone()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            repo.config()
                .ok()
                .and_then(|c| c.get_string("user.email").ok())
                .filter(|s| !s.trim().is_empty())
        })
        .ok_or_else(|| {
            crate::error::ToriiError::InvalidConfig(
                "user.email not configured. Set it with:\n  \
                 torii config set user.email \"you@example.com\""
                    .to_string(),
            )
        })?;

    Ok(Signature::now(&name, &email)?)
}

/// Create a commit, signing it with GPG when the active torii config
/// has `git.sign_commits = true`. Returns the new commit's OID.
///
/// When signing is off this is a thin wrapper around
/// [`git2::Repository::commit`] — same behaviour, same ref update.
/// When signing is on it uses libgit2's `commit_create_buffer` +
/// `commit_signed` pair and manually updates the named ref (libgit2
/// doesn't do ref-bookkeeping for signed commits, see
/// <https://libgit2.org/libgit2/#HEAD/group/commit/git_commit_signed>).
///
/// This is the **fix for the GPG-sign no-op bug** in 0.7.13 and
/// earlier: those versions accepted `git.sign_commits = true` in the
/// config layer but never honoured it at commit time. From 0.7.14
/// onwards the flag actually drives this branch.
// Porcelain tier: still consumed by the TUI in the `gitorii` crate, which
// predates the lib/bin split and works on raw `git2` handles. Hidden from
// the documented domain API — slated for migration behind `GitRepo`.
#[doc(hidden)]
pub fn commit_inner(
    repo: &git2::Repository,
    update_ref: Option<&str>,
    sig: &Signature,
    message: &str,
    tree: &git2::Tree,
    parents: &[&git2::Commit],
) -> Result<git2::Oid> {
    // Convenience wrapper for the common case where author == committer.
    commit_inner_split(repo, update_ref, sig, sig, message, tree, parents)
}

/// Like [`commit_inner`] but takes the author and committer separately.
/// Used by history-rewriting ops (reauthor, rewrite, remove-file) that
/// preserve the original author while changing the committer.
pub(crate) fn commit_inner_split(
    repo: &git2::Repository,
    update_ref: Option<&str>,
    author: &Signature,
    committer: &Signature,
    message: &str,
    tree: &git2::Tree,
    parents: &[&git2::Commit],
) -> Result<git2::Oid> {
    // Cheap config read — load_local already merges global underneath
    // local, so a per-repo override of `git.sign_commits` works as
    // expected.
    let tc = repo
        .workdir()
        .and_then(|wd| crate::config::ToriiConfig::load_local(wd).ok())
        .unwrap_or_else(|| crate::config::ToriiConfig::load_global().unwrap_or_default());

    // 0.7.35 — per-invocation override set by `torii save -S` /
    // `--no-sign`. The CLI handler sets this env var around the
    // commit call so we don't have to thread a `force_sign: Option<bool>`
    // through every commit path (initial commit, amend, history
    // rewrite, the TUI's save action, …). Returned to its prior
    // state by the CLI guard after the commit.
    let should_sign = match std::env::var("TORII_SIGN_OVERRIDE").ok().as_deref() {
        Some("true") => true,
        Some("false") => false,
        _ => tc.git.sign_commits,
    };

    if !should_sign {
        return Ok(repo.commit(update_ref, author, committer, message, tree, parents)?);
    }

    // Signing path: need a key id.
    let key = tc
        .git
        .gpg_key
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| {
            ToriiError::InvalidConfig(
                "git.sign_commits = true but git.gpg_key is not set. Configure with:\n  \
             torii config set git.gpg_key <YOUR-KEY-ID>"
                    .to_string(),
            )
        })?;

    // Build the commit object as bytes, sign it, then write the signed
    // commit object out.
    let buffer = repo.commit_create_buffer(author, committer, message, tree, parents)?;
    let buffer_str = std::str::from_utf8(&buffer).map_err(|e| {
        ToriiError::RepoState(format!(
            "commit buffer not valid UTF-8 (cannot GPG-sign): {}",
            e
        ))
    })?;
    // 0.7.35 — honour `git.gpg_program` so users on systems where gpg
    // is shipped as gpg2 (or under a custom path) can point at it.
    let signature = crate::gpg::sign_blob(&buffer, key, tc.git.gpg_program.as_deref())?;
    let new_oid = repo.commit_signed(buffer_str, &signature, Some("gpgsig"))?;

    // libgit2's commit_signed leaves ref updates to the caller. Move
    // the requested ref (typically HEAD, which resolves through the
    // symbolic chain to the current branch).
    if let Some(name) = update_ref {
        // Resolve "HEAD" to the underlying branch ref so we update the
        // branch, not the symbolic HEAD itself. For non-HEAD names we
        // assume the caller passed a direct ref path.
        let target_ref = if name == "HEAD" {
            match repo.head() {
                Ok(h) => h
                    .name()
                    .map(String::from)
                    .unwrap_or_else(|| "refs/heads/main".to_string()),
                // Unborn HEAD: first commit. Use the default branch
                // name from torii config so this matches `torii init`.
                Err(_) => format!("refs/heads/{}", tc.git.default_branch),
            }
        } else {
            name.to_string()
        };
        repo.reference(&target_ref, new_oid, true, "torii signed commit")?;
    }

    Ok(new_oid)
}

#[cfg(test)]
mod add_all_tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn add_all_skips_dot_torii_directory() {
        let tmp = TempDir::new().unwrap();
        let repo_path = tmp.path();
        // Bare-minimum init: a regular non-bare repo with no initial
        // commit (add_all only writes the index, doesn't require HEAD).
        let _ = git2::Repository::init(repo_path).unwrap();
        let gitorii = GitRepo::open(repo_path).unwrap();

        // Real change that SHOULD be staged.
        fs::write(repo_path.join("README.md"), "hello").unwrap();
        // Bogus .torii/ content that must NEVER be staged by -a.
        fs::create_dir_all(repo_path.join(".torii/snapshots/x")).unwrap();
        fs::write(
            repo_path.join(".torii/snapshots/x/big.bin"),
            vec![0u8; 1024],
        )
        .unwrap();
        fs::write(repo_path.join(".torii/config.json"), "{}").unwrap();

        gitorii.add_all().unwrap();

        let index = gitorii.repo.index().unwrap();
        let staged: Vec<String> = index
            .iter()
            .map(|e| String::from_utf8_lossy(&e.path).into_owned())
            .collect();

        assert!(
            staged.iter().any(|p| p == "README.md"),
            "README.md should be staged, got: {:?}",
            staged
        );
        assert!(
            !staged.iter().any(|p| p.starts_with(".torii")),
            ".torii/* must not be staged by add_all, got: {:?}",
            staged
        );
    }
}

#[cfg(test)]
mod add_deleted_tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    /// Repo with `a.txt` committed, then deleted from the work tree.
    fn repo_with_deleted_file() -> (TempDir, GitRepo) {
        let tmp = TempDir::new().unwrap();
        let raw = git2::Repository::init(tmp.path()).unwrap();
        fs::write(tmp.path().join("a.txt"), "one\n").unwrap();
        let mut index = raw.index().unwrap();
        index.add_path(Path::new("a.txt")).unwrap();
        index.write().unwrap();
        let tree = raw.find_tree(index.write_tree().unwrap()).unwrap();
        let sig = Signature::now("Test", "test@example.com").unwrap();
        raw.commit(Some("HEAD"), &sig, &sig, "first", &tree, &[])
            .unwrap();
        fs::remove_file(tmp.path().join("a.txt")).unwrap();
        let gitorii = GitRepo::open(tmp.path()).unwrap();
        (tmp, gitorii)
    }

    #[test]
    fn add_stages_a_deleted_tracked_file_as_removal() {
        let (_tmp, gitorii) = repo_with_deleted_file();
        gitorii.add(&["a.txt"]).unwrap();
        let status = gitorii.status().unwrap();
        assert_eq!(status.staged.len(), 1);
        assert_eq!(status.staged[0].kind, ChangeKind::Deleted);
        assert!(status.unstaged.is_empty());
    }

    #[test]
    fn add_of_a_path_that_never_existed_still_fails() {
        let (_tmp, gitorii) = repo_with_deleted_file();
        assert!(gitorii.add(&["missing.txt"]).is_err());
    }
}

#[cfg(test)]
mod unborn_head_tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    /// Repos with no commit yet have an "unborn" HEAD — a symbolic ref
    /// pointing at a branch that doesn't exist as a real ref. `torii save
    /// --stage` makes it possible to stage content in this state (there is
    /// no commit to fall back to), so `status`/`diff --staged` must not
    /// assume HEAD resolves to a commit.
    fn fresh_repo_with_staged_file() -> (TempDir, GitRepo) {
        let tmp = TempDir::new().unwrap();
        let repo_path = tmp.path();
        let _ = git2::Repository::init(repo_path).unwrap();
        let gitorii = GitRepo::open(repo_path).unwrap();
        fs::write(repo_path.join("new.txt"), "hello\n").unwrap();
        gitorii.add(&["new.txt"]).unwrap();
        (tmp, gitorii)
    }

    #[test]
    fn get_current_branch_on_unborn_head_returns_branch_name_not_error() {
        let (_tmp, gitorii) = fresh_repo_with_staged_file();
        let branch = gitorii
            .get_current_branch()
            .expect("branch name should be readable even with no commits yet");
        assert!(!branch.is_empty());
    }

    #[test]
    fn status_on_unborn_head_lists_staged_file_instead_of_erroring() {
        let (_tmp, gitorii) = fresh_repo_with_staged_file();
        let status = gitorii
            .status()
            .expect("status should work before the first commit");
        assert!(
            status.staged.iter().any(|e| e.path == "new.txt"),
            "expected new.txt in staged entries, got: {:?}",
            status.staged.iter().map(|e| &e.path).collect::<Vec<_>>()
        );
    }

    #[test]
    fn list_head_paths_on_unborn_head_is_empty() {
        let (_tmp, gitorii) = fresh_repo_with_staged_file();
        assert!(gitorii.list_head_paths().unwrap().is_empty());
    }
}

#[cfg(test)]
mod list_head_paths_tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn list_head_paths_is_the_tree_sorted() {
        let tmp = TempDir::new().unwrap();
        let repo = git2::Repository::init(tmp.path()).unwrap();
        fs::create_dir_all(tmp.path().join("src")).unwrap();
        fs::write(tmp.path().join("README.md"), "hi\n").unwrap();
        fs::write(tmp.path().join("src/lib.rs"), "fn x() {}\n").unwrap();
        let mut index = repo.index().unwrap();
        index.add_path(std::path::Path::new("README.md")).unwrap();
        index.add_path(std::path::Path::new("src/lib.rs")).unwrap();
        index.write().unwrap();
        let tree_id = index.write_tree().unwrap();
        let tree = repo.find_tree(tree_id).unwrap();
        let sig = git2::Signature::now("t", "t@t").unwrap();
        repo.commit(Some("HEAD"), &sig, &sig, "init", &tree, &[])
            .unwrap();

        let gitorii = GitRepo::open(tmp.path()).unwrap();
        assert_eq!(
            gitorii.list_head_paths().unwrap(),
            ["README.md", "src/lib.rs"]
        );
    }
}

#[cfg(test)]
mod push_tags_tests {
    use super::*;
    use tempfile::TempDir;

    /// A repo whose bare `origin` has `v1`, which was then recreated locally
    /// on a newer commit, plus a `v2` that origin lacks.
    fn repo_with_moved_tag(annotated: bool) -> (TempDir, TempDir, GitRepo) {
        let (tmp, bare) = (TempDir::new().unwrap(), TempDir::new().unwrap());
        git2::Repository::init_bare(bare.path()).unwrap();
        let raw = git2::Repository::init(tmp.path()).unwrap();
        raw.set_head("refs/heads/main").unwrap();
        raw.remote("origin", bare.path().to_str().unwrap()).unwrap();
        let sig = Signature::now("t", "t@example.com").unwrap();
        let tree = raw
            .find_tree(raw.index().unwrap().write_tree().unwrap())
            .unwrap();
        let tag = |name: &str, oid: git2::Oid| {
            let target = raw.find_object(oid, None).unwrap();
            if annotated {
                raw.tag(name, &target, &sig, name, true).unwrap();
            } else {
                raw.tag_lightweight(name, &target, true).unwrap();
            }
        };

        let first = raw
            .commit(Some("HEAD"), &sig, &sig, "first", &tree, &[])
            .unwrap();
        tag("v1", first);
        let repo = GitRepo::open(tmp.path()).unwrap();
        repo.push(false).unwrap();

        let parent = raw.find_commit(first).unwrap();
        let second = raw
            .commit(Some("HEAD"), &sig, &sig, "second", &tree, &[&parent])
            .unwrap();
        tag("v1", second);
        tag("v2", second);
        (tmp, bare, repo)
    }

    fn oid(path: &Path, refname: &str) -> Option<git2::Oid> {
        git2::Repository::open(path)
            .unwrap()
            .refname_to_id(refname)
            .ok()
    }

    #[test]
    fn push_leaves_a_differing_tag_alone_and_sends_the_rest() {
        for annotated in [true, false] {
            let (tmp, bare, repo) = repo_with_moved_tag(annotated);
            let before = oid(bare.path(), "refs/tags/v1");

            let err = repo.push(false).unwrap_err().to_string();

            assert!(err.contains("not pushed: v1."), "{err}");
            assert_eq!(oid(bare.path(), "refs/tags/v1"), before);
            for name in ["refs/heads/main", "refs/tags/v2"] {
                assert!(oid(tmp.path(), name).is_some());
                assert_eq!(oid(bare.path(), name), oid(tmp.path(), name), "{name}");
            }
        }
    }

    #[test]
    fn force_replaces_a_differing_tag() {
        let (tmp, bare, repo) = repo_with_moved_tag(true);
        assert!(repo.push_tags(Some("v1"), false).is_err());
        repo.push_tags(Some("v1"), true).unwrap();
        let v1 = "refs/tags/v1";
        assert_eq!(oid(bare.path(), v1), oid(tmp.path(), v1));
        assert_eq!(oid(bare.path(), "refs/tags/v2"), None);
    }

    #[test]
    fn a_tag_can_be_pushed_to_an_empty_remote() {
        let (tmp, _bare, repo) = repo_with_moved_tag(true);
        for scheme in ["", "file://"] {
            let empty = TempDir::new().unwrap();
            git2::Repository::init_bare(empty.path()).unwrap();
            let url = format!("{scheme}{}", empty.path().display());
            repo.repo.remote_set_url("origin", &url).unwrap();
            repo.push_tags(Some("v1"), false).unwrap();
            let v1 = "refs/tags/v1";
            assert_eq!(oid(empty.path(), v1), oid(tmp.path(), v1));
        }
    }

    #[test]
    fn pushing_an_unknown_tag_fails() {
        let (_tmp, _bare, repo) = repo_with_moved_tag(true);
        assert!(repo.push_tags(Some("nope"), false).is_err());
    }
}
