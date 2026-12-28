use crate::error::{Result, ToriiError};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Serialize, Deserialize, Clone, Default)]
pub struct WorkspaceConfig {
    #[serde(default)]
    pub workspace: HashMap<String, WorkspaceEntry>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct WorkspaceEntry {
    pub repos: Vec<String>,
}

impl WorkspaceConfig {
    fn path() -> Result<PathBuf> {
        let dir = dirs::config_dir()
            .ok_or_else(|| {
                ToriiError::InvalidConfig("Could not determine config directory".to_string())
            })?
            .join("torii");
        fs::create_dir_all(&dir)?;
        Ok(dir.join("workspaces.toml"))
    }

    pub fn load() -> Result<Self> {
        let mut path = Self::path()?;
        if !path.exists() {
            // Installs that pre-date the move to the config dir.
            match dirs::home_dir().map(|h| h.join(".torii/workspaces.toml")) {
                Some(old) if old.exists() => path = old,
                _ => return Ok(Self::default()),
            }
        }
        Self::parse(&fs::read_to_string(&path)?)
    }

    /// Parse `workspaces.toml`. Besides `[workspace.<name>]` tables, accept the
    /// `[<name>]` sections older TUI versions wrote, with one `path = "…"` line
    /// per repo. Repeated keys are not valid TOML, so those are read by hand;
    /// the next `save` rewrites them in the current format.
    fn parse(s: &str) -> Result<Self> {
        let bad = |e| ToriiError::Workspace(format!("Failed to parse workspaces.toml: {}", e));
        let mut current = String::new();
        let mut old: Vec<(String, Vec<String>, String)> = vec![];
        let mut in_old = false;
        for line in s.lines() {
            let t = line.trim();
            if let Some(name) = t.strip_prefix('[').and_then(|t| t.strip_suffix(']')) {
                in_old = name != "workspace" && !name.starts_with("workspace.");
                if in_old {
                    old.push((name.to_string(), vec![], String::new()));
                    continue;
                }
            }
            match old.last_mut() {
                Some((_, paths, rest)) if in_old => match t.split_once('=') {
                    Some((k, v)) if k.trim() == "path" => {
                        paths.push(v.trim().trim_matches('"').to_string());
                    }
                    _ => {
                        rest.push_str(line);
                        rest.push('\n');
                    }
                },
                _ => {
                    current.push_str(line);
                    current.push('\n');
                }
            }
        }

        let mut cfg: Self = toml::from_str(&current).map_err(bad)?;
        for (name, mut paths, rest) in old {
            // Renaming from the TUI used to leave `[<name>]` over a `repos` list.
            #[derive(Deserialize)]
            struct Rest {
                #[serde(default)]
                repos: Vec<String>,
            }
            paths.extend(toml::from_str::<Rest>(&rest).map_err(bad)?.repos);
            let entry = cfg
                .workspace
                .entry(name)
                .or_insert(WorkspaceEntry { repos: vec![] });
            for p in paths {
                if !entry.repos.contains(&p) {
                    entry.repos.push(p);
                }
            }
        }
        Ok(cfg)
    }

    pub fn save(&self) -> Result<()> {
        let path = Self::path()?;
        let s = toml::to_string_pretty(self)
            .map_err(|e| ToriiError::Workspace(format!("Failed to serialize workspaces: {}", e)))?;
        fs::write(&path, s)?;
        Ok(())
    }

    pub fn add_repo(&mut self, workspace: &str, repo_path: &str) -> Result<()> {
        let expanded = expand_path(repo_path)?;
        let entry = self
            .workspace
            .entry(workspace.to_string())
            .or_insert(WorkspaceEntry { repos: vec![] });
        let canonical = expanded.to_string_lossy().to_string();
        if !entry.repos.contains(&canonical) {
            entry.repos.push(canonical);
        }
        Ok(())
    }

    pub fn remove_repo(&mut self, workspace: &str, repo_path: &str) -> Result<()> {
        let expanded = expand_path(repo_path)?;
        let canonical = expanded.to_string_lossy().to_string();
        if let Some(entry) = self.workspace.get_mut(workspace) {
            entry.repos.retain(|r| r != &canonical);
        }
        Ok(())
    }

    fn rename(&mut self, old: &str, new: &str) -> Result<()> {
        if new.is_empty() {
            return Err(ToriiError::Usage("Workspace name is empty".to_string()));
        }
        if old != new && self.workspace.contains_key(new) {
            return Err(ToriiError::Workspace(format!(
                "Workspace '{}' already exists",
                new
            )));
        }
        let entry = self
            .workspace
            .remove(old)
            .ok_or_else(|| ToriiError::Workspace(format!("Workspace '{}' not found", old)))?;
        self.workspace.insert(new.to_string(), entry);
        Ok(())
    }

    pub fn get(&self, workspace: &str) -> Option<&WorkspaceEntry> {
        self.workspace.get(workspace)
    }
}

fn expand_path(path: &str) -> Result<PathBuf> {
    if let Some(rest) = path.strip_prefix("~/") {
        let home = dirs::home_dir().ok_or_else(|| {
            ToriiError::InvalidConfig("Could not determine home directory".to_string())
        })?;
        Ok(home.join(rest))
    } else {
        Ok(PathBuf::from(path))
    }
}

pub struct WorkspaceManager;

/// Per-repo status inside a workspace sweep. When the repo couldn't be
/// inspected, `error` is set and the numeric fields are zeroed.
#[derive(Debug, Serialize)]
pub struct WorkspaceRepoStatus {
    pub path: String,
    pub name: String,
    pub branch: String,
    pub ahead: usize,
    pub behind: usize,
    pub staged: usize,
    pub unstaged: usize,
    pub untracked: usize,
    pub error: Option<String>,
}

/// Outcome of saving one repo in a workspace sweep.
#[derive(Debug, Serialize)]
pub enum SaveOutcome {
    Saved,
    NoChanges,
    Failed(String),
}

#[derive(Debug, Serialize)]
pub struct WorkspaceSaveResult {
    pub name: String,
    pub outcome: SaveOutcome,
}

/// Outcome of syncing one repo in a workspace sweep — `error` is `None`
/// on success.
#[derive(Debug, Serialize)]
pub struct WorkspaceSyncResult {
    pub name: String,
    pub error: Option<String>,
}

/// One workspace with the existence state of each member repo.
#[derive(Debug, Serialize)]
pub struct WorkspaceListEntry {
    pub name: String,
    pub repos: Vec<WorkspaceRepoEntry>,
}

#[derive(Debug, Serialize)]
pub struct WorkspaceRepoEntry {
    pub path: String,
    pub exists: bool,
}

fn repo_display_name(repo_path: &str) -> String {
    Path::new(repo_path)
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| repo_path.to_string())
}

impl WorkspaceManager {
    /// Status of every repo in the workspace. Per-repo failures land in
    /// the entry's `error` field instead of aborting the sweep.
    pub fn status(workspace_name: &str) -> Result<Vec<WorkspaceRepoStatus>> {
        let cfg = WorkspaceConfig::load()?;
        let entry = cfg.get(workspace_name).ok_or_else(|| {
            ToriiError::Workspace(format!("Workspace '{}' not found", workspace_name))
        })?;

        Ok(entry
            .repos
            .iter()
            .map(|repo_path| match Self::repo_status(repo_path) {
                Ok(s) => s,
                Err(e) => WorkspaceRepoStatus {
                    path: repo_path.clone(),
                    name: repo_display_name(repo_path),
                    branch: String::new(),
                    ahead: 0,
                    behind: 0,
                    staged: 0,
                    unstaged: 0,
                    untracked: 0,
                    error: Some(e.to_string()),
                },
            })
            .collect())
    }

    /// Commit pending changes in every repo of the workspace. `on_repo`
    /// fires as each repo finishes so callers can stream progress (CLI
    /// prints a line, the IDE emits an event).
    pub fn save(
        workspace_name: &str,
        message: &str,
        all: bool,
        mut on_repo: impl FnMut(&WorkspaceSaveResult),
    ) -> Result<Vec<WorkspaceSaveResult>> {
        let cfg = WorkspaceConfig::load()?;
        let entry = cfg.get(workspace_name).ok_or_else(|| {
            ToriiError::Workspace(format!("Workspace '{}' not found", workspace_name))
        })?;

        Ok(entry
            .repos
            .iter()
            .map(|repo_path| {
                let result = WorkspaceSaveResult {
                    name: repo_display_name(repo_path),
                    outcome: match Self::repo_save(repo_path, message, all) {
                        Ok(true) => SaveOutcome::Saved,
                        Ok(false) => SaveOutcome::NoChanges,
                        Err(e) => SaveOutcome::Failed(e.to_string()),
                    },
                };
                on_repo(&result);
                result
            })
            .collect())
    }

    /// Pull + push every repo of the workspace. `on_repo` fires as each
    /// repo finishes so callers can stream progress.
    pub fn sync(
        workspace_name: &str,
        force: bool,
        mut on_repo: impl FnMut(&WorkspaceSyncResult),
    ) -> Result<Vec<WorkspaceSyncResult>> {
        let cfg = WorkspaceConfig::load()?;
        let entry = cfg.get(workspace_name).ok_or_else(|| {
            ToriiError::Workspace(format!("Workspace '{}' not found", workspace_name))
        })?;

        Ok(entry
            .repos
            .iter()
            .map(|repo_path| {
                let result = WorkspaceSyncResult {
                    name: repo_display_name(repo_path),
                    error: Self::repo_sync(repo_path, force)
                        .err()
                        .map(|e| e.to_string()),
                };
                on_repo(&result);
                result
            })
            .collect())
    }

    /// Every configured workspace with the on-disk existence of its repos.
    pub fn list() -> Result<Vec<WorkspaceListEntry>> {
        let cfg = WorkspaceConfig::load()?;
        let mut list: Vec<WorkspaceListEntry> = cfg
            .workspace
            .iter()
            .map(|(name, entry)| WorkspaceListEntry {
                name: name.clone(),
                repos: entry
                    .repos
                    .iter()
                    .map(|repo| WorkspaceRepoEntry {
                        path: repo.clone(),
                        exists: Path::new(repo).exists(),
                    })
                    .collect(),
            })
            .collect();
        list.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(list)
    }

    /// Rename a workspace, keeping its repos. Refuses to overwrite another one.
    pub fn rename(old: &str, new: &str) -> Result<()> {
        let mut cfg = WorkspaceConfig::load()?;
        cfg.rename(old, new)?;
        cfg.save()
    }

    /// Register a repo in a workspace. Returns the expanded path.
    pub fn add(workspace: &str, repo_path: &str) -> Result<PathBuf> {
        let mut cfg = WorkspaceConfig::load()?;
        let expanded = expand_path(repo_path)?;

        if !expanded.exists() {
            return Err(ToriiError::Usage(format!(
                "Path does not exist: {}",
                expanded.display()
            )));
        }

        cfg.add_repo(workspace, repo_path)?;
        cfg.save()?;
        Ok(expanded)
    }

    pub fn remove(workspace: &str, repo_path: &str) -> Result<()> {
        let mut cfg = WorkspaceConfig::load()?;
        cfg.remove_repo(workspace, repo_path)?;
        cfg.save()?;
        Ok(())
    }

    pub fn delete(workspace: &str) -> Result<()> {
        let mut cfg = WorkspaceConfig::load()?;
        if cfg.workspace.remove(workspace).is_none() {
            return Err(ToriiError::Workspace(format!(
                "Workspace '{}' not found",
                workspace
            )));
        }
        cfg.save()?;
        Ok(())
    }

    fn repo_status(repo_path: &str) -> Result<WorkspaceRepoStatus> {
        let name = repo_display_name(repo_path);

        let repo = git2::Repository::discover(repo_path)
            .map_err(|_| ToriiError::Usage(format!("Not a git repo: {}", repo_path)))?;

        let branch = repo
            .head()
            .ok()
            .and_then(|h| h.shorthand().map(|s| s.to_string()))
            .unwrap_or_else(|| "detached".to_string());

        let mut opts = git2::StatusOptions::new();
        opts.include_untracked(true);
        let statuses = repo.statuses(Some(&mut opts)).map_err(ToriiError::Git)?;

        let mut staged = 0usize;
        let mut unstaged = 0usize;
        let mut untracked = 0usize;

        for entry in statuses.iter() {
            let s = entry.status();
            if s.intersects(
                git2::Status::INDEX_NEW
                    | git2::Status::INDEX_MODIFIED
                    | git2::Status::INDEX_DELETED
                    | git2::Status::INDEX_RENAMED,
            ) {
                staged += 1;
            }
            if s.intersects(
                git2::Status::WT_MODIFIED | git2::Status::WT_DELETED | git2::Status::WT_RENAMED,
            ) {
                unstaged += 1;
            }
            if s.contains(git2::Status::WT_NEW) {
                untracked += 1;
            }
        }

        // Ahead/behind vs origin
        let (ahead, behind) = Self::ahead_behind(&repo, &branch).unwrap_or((0, 0));

        Ok(WorkspaceRepoStatus {
            path: repo_path.to_string(),
            name,
            branch,
            ahead,
            behind,
            staged,
            unstaged,
            untracked,
            error: None,
        })
    }

    fn ahead_behind(repo: &git2::Repository, branch: &str) -> Option<(usize, usize)> {
        let local_ref = format!("refs/heads/{}", branch);
        let remote_ref = format!("refs/remotes/origin/{}", branch);
        let local = repo.find_reference(&local_ref).ok()?.target()?;
        let remote = repo.find_reference(&remote_ref).ok()?.target()?;
        repo.graph_ahead_behind(local, remote).ok()
    }

    fn repo_save(repo_path: &str, message: &str, all: bool) -> Result<bool> {
        let repo = crate::core::GitRepo::open(repo_path)?;

        // Check for changes
        let mut opts = git2::StatusOptions::new();
        opts.include_untracked(false);
        let statuses = repo
            .repository()
            .statuses(Some(&mut opts))
            .map_err(ToriiError::Git)?;

        if statuses.is_empty() {
            return Ok(false);
        }

        if all {
            repo.add_all()?;
        }

        // Re-check after staging
        let mut index = repo.repository().index().map_err(ToriiError::Git)?;
        index.read(true).map_err(ToriiError::Git)?;
        let tree_oid = index.write_tree().map_err(ToriiError::Git)?;

        // Check if there's actually something staged
        let head_tree = repo
            .repository()
            .head()
            .ok()
            .and_then(|h| h.peel_to_tree().ok());
        if let Some(head) = head_tree {
            if head.id() == tree_oid {
                return Ok(false);
            }
        }

        repo.commit(message)?;
        Ok(true)
    }

    fn repo_sync(repo_path: &str, force: bool) -> Result<()> {
        let repo = crate::core::GitRepo::open(repo_path)?;
        repo.pull()?;
        repo.push(force)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_reads_current_and_old_tui_sections() {
        let cfg = WorkspaceConfig::parse(
            r#"
[workspace.gate]
repos = [
    "/r/a",
    "/r/b",
]

[repos-2026-05-01]
path = "/r/c"
path = "/r/d"

[renamed]
repos = ["/r/e"]
"#,
        )
        .unwrap();
        assert_eq!(cfg.get("gate").unwrap().repos, ["/r/a", "/r/b"]);
        assert_eq!(cfg.get("repos-2026-05-01").unwrap().repos, ["/r/c", "/r/d"]);
        assert_eq!(cfg.get("renamed").unwrap().repos, ["/r/e"]);

        // What `save` writes reads back the same.
        let again = WorkspaceConfig::parse(&toml::to_string_pretty(&cfg).unwrap()).unwrap();
        assert_eq!(again.workspace.len(), 3);
        assert_eq!(
            again.get("repos-2026-05-01").unwrap().repos,
            ["/r/c", "/r/d"]
        );
    }

    #[test]
    fn parse_rejects_broken_toml() {
        assert!(WorkspaceConfig::parse("[workspace.x]\nrepos = [").is_err());
    }

    #[test]
    fn rename_keeps_repos_and_never_overwrites() {
        let mut cfg = WorkspaceConfig::default();
        cfg.add_repo("a", "/r/a").unwrap();
        cfg.add_repo("b", "/r/b").unwrap();
        assert!(cfg.rename("a", "b").is_err());
        assert!(cfg.rename("a", "").is_err());
        cfg.rename("a", "c").unwrap();
        assert!(cfg.get("a").is_none());
        assert_eq!(cfg.get("c").unwrap().repos, ["/r/a"]);
    }
}
