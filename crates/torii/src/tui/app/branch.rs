//! Branch view state + ops.

use super::*;
use git2::Repository;

pub struct BranchEntry {
    pub name: String,
    pub is_current: bool,
    pub is_remote: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum BranchConfirm {
    None,
    Delete,
    NewBranch,
}

pub struct BranchState {
    pub branches: Vec<BranchEntry>,
    pub idx: usize,
    pub confirm: BranchConfirm,
    pub new_name: String,
    pub status: Option<String>,
    pub current_has_upstream: bool,
    pub ops_mode: bool,
    pub ops_idx: usize,
    pub search_mode: bool,
    pub search_query: String,
    pub filtered: Vec<usize>,
}

impl Default for BranchState {
    fn default() -> Self {
        Self {
            branches: vec![],
            idx: 0,
            confirm: BranchConfirm::None,
            new_name: String::new(),
            status: None,
            current_has_upstream: false,
            ops_mode: false,
            ops_idx: 0,
            search_mode: false,
            search_query: String::new(),
            filtered: vec![],
        }
    }
}

// ── Commit state ─────────────────────────────────────────────────────────────

impl App {
    pub(crate) fn load_branches(&mut self) {
        let Ok(repo) = Repository::discover(&self.repo_path) else {
            return;
        };
        let Ok(branches) = repo.branches(None) else {
            return;
        };

        self.branch_view.branches.clear();
        for branch in branches.flatten() {
            let (b, btype) = branch;
            let Ok(name) = b.name() else { continue };
            let Some(name) = name else { continue };
            let is_current = b.is_head();
            let is_remote = btype == git2::BranchType::Remote;
            self.branch_view.branches.push(BranchEntry {
                name: name.to_string(),
                is_current,
                is_remote,
            });
        }
        // libgit2 mixes the two kinds (loose refs before packed ones); the
        // view draws locals then remotes, and j/k walk this vector, so it
        // must be in that same order.
        self.branch_view.branches.sort_by_key(|b| b.is_remote);
        self.branch_view.idx = self
            .branch_view
            .branches
            .iter()
            .position(|b| b.is_current)
            .unwrap_or(0);

        self.branch_view.current_has_upstream = repo
            .branches(Some(git2::BranchType::Local))
            .ok()
            .map(|branches| {
                branches
                    .flatten()
                    .any(|(b, _)| b.is_head() && b.upstream().is_ok())
            })
            .unwrap_or(false);
    }

    pub fn branch_move_up(&mut self) {
        if self.branch_view.idx > 0 {
            self.branch_view.idx -= 1;
        }
    }

    pub fn branch_move_down(&mut self) {
        if self.branch_view.idx + 1 < self.branch_view.branches.len() {
            self.branch_view.idx += 1;
        }
    }

    // ── Commit helpers ───────────────────────────────────────────────────────

    pub fn branch_update_filter(&mut self) {
        let q = self.branch_view.search_query.to_lowercase();
        self.branch_view.filtered = self
            .branch_view
            .branches
            .iter()
            .enumerate()
            .filter(|(_, b)| b.name.to_lowercase().contains(&q))
            .map(|(i, _)| i)
            .collect();
        self.branch_view.idx = self.branch_view.filtered.first().copied().unwrap_or(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// libgit2 lists loose refs before packed ones: a packed local branch
    /// comes after a loose remote one unless the view sorts them.
    #[test]
    fn locals_come_before_remotes_whatever_git_lists_first() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = Repository::init(tmp.path()).unwrap();
        let sig = git2::Signature::now("T", "t@example.com").unwrap();
        let tree = repo
            .find_tree(repo.index().unwrap().write_tree().unwrap())
            .unwrap();
        let oid = repo
            .commit(Some("refs/heads/main"), &sig, &sig, "init", &tree, &[])
            .unwrap();
        repo.reference("refs/remotes/origin/main", oid, true, "test")
            .unwrap();

        // Pack the local branch by hand, as `git pack-refs` would.
        let git = repo.path();
        std::fs::write(git.join("packed-refs"), format!("{oid} refs/heads/main\n")).unwrap();
        std::fs::remove_file(git.join("refs/heads/main")).unwrap();
        let listed: Vec<bool> = repo
            .branches(None)
            .unwrap()
            .flatten()
            .map(|(_, t)| t == git2::BranchType::Remote)
            .collect();
        assert_eq!(listed, [true, false], "the fixture lists the remote first");

        let mut app = App::test_blank();
        app.repo_path = tmp.path().to_string_lossy().into_owned();
        app.load_branches();
        let names: Vec<&str> = app
            .branch_view
            .branches
            .iter()
            .map(|b| b.name.as_str())
            .collect();
        assert_eq!(names, ["main", "origin/main"]);
        assert_eq!(app.branch_view.idx, 0, "the current branch stays selected");
    }
}
