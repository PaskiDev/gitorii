use crate::error::Result;
use git2::Repository;

mod auth;
mod bisect;
mod branch;
mod clone;
mod commit;
mod config;
mod conflict;
mod dashboard;
mod diff;
mod history;
mod issue;
mod keymap;
mod log;
mod platform;
mod pr;
mod remote;
mod safety;
mod settings;
mod shared;
mod snapshot;
mod stats;
mod submodule;
mod sync;
mod tag;
mod workspace;
mod worktree;
pub use auth::*;
pub use bisect::*;
pub use branch::*;
pub use clone::*;
pub use commit::*;
pub use config::*;
pub use conflict::*;
pub use dashboard::*;
pub use diff::*;
pub use history::*;
pub use issue::*;
pub use keymap::*;
pub use log::*;
pub use platform::*;
pub use pr::*;
pub use remote::*;
pub use safety::*;
pub use settings::*;
pub use shared::*;
pub use snapshot::*;
pub use stats::*;
pub use submodule::*;
pub use sync::*;
pub use tag::*;
pub use workspace::*;
pub use worktree::*;

#[derive(Debug, Clone, PartialEq)]
pub enum View {
    Dashboard,
    Diff,
    Log,
    Branch,
    Commit,
    Snapshot,
    Sync,
    Tag,
    /// Deprecated in 0.7.2 — merged into `Log`. Kept for back-compat with
    /// any code that still references it; the dispatcher redirects to Log.
    #[allow(dead_code)]
    History,
    Remote,
    /// Deprecated in 0.7.2 — merged into `Remote` as a panel. Dispatcher
    /// redirects to `Remote`.
    #[allow(dead_code)]
    Mirror,
    Workspace,
    Pr,
    Issue,
    /// New in 0.7.2 — per-repo and global worktrees.
    Worktree,
    /// New in 0.7.2 — submodule management.
    Submodule,
    /// New in 0.7.2 — `git bisect` state machine.
    Bisect,
    /// New in 0.7.2 — credentials (cloud key + platform tokens).
    Auth,
    /// New in 0.7.12 — unified CI/CD surface: pipelines, jobs, releases,
    /// packages across the active remote (and `--remote all` aggregations).
    Platform,
    Config,
    /// New in 0.14.1 — what keeps secrets out of the repo: the `.toriignore`
    /// pair, and the scanner that reads it.
    Safety,
    /// New in 0.14.1 — what the repo, or the whole workspace, looks like.
    Stats,
    /// New in 0.16.0 — browse an account's repositories and clone one.
    Clone,
    /// Deprecated in 0.7.2 — merged into `Config` as the "TUI" tab.
    #[allow(dead_code)]
    Settings,
    Help,
}

#[derive(Clone, PartialEq)]
pub enum EventKind {
    Error,
    Success,
    Info,
}

#[derive(Clone)]
pub struct EventEntry {
    pub timestamp: String,
    pub message: String,
    pub kind: EventKind,
}

// ── Main App ─────────────────────────────────────────────────────────────────

pub struct App {
    pub should_quit: bool,
    pub view: View,
    pub sidebar_idx: usize,
    pub sidebar_focused: bool,
    pub prev_view: Option<View>,
    /// Where help was opened from, and whether the sidebar had the focus.
    pub help_from: Option<(View, bool)>,
    /// First help line on screen. A `Cell` because the frame clamps it.
    pub help_scroll: std::cell::Cell<usize>,
    pub status_msg: Option<String>,
    pub tick: usize,

    // Repo state (shared across views)
    pub repo_path: String,
    pub branch: String,
    pub ahead: usize,
    pub behind: usize,

    // File lists (shared)
    pub staged: Vec<FileEntry>,
    pub unstaged: Vec<FileEntry>,
    pub untracked: Vec<FileEntry>,
    pub commits: Vec<CommitEntry>,

    // Per-view state
    pub dashboard: DashboardState,
    pub diff: DiffState,
    pub log: LogState,
    pub branch_view: BranchState,
    pub commit_view: CommitState,
    pub snapshot_view: SnapshotState,
    pub sync_view: SyncState,
    pub tag_view: TagState,
    pub history_view: HistoryState,
    pub remote_view: RemoteState,
    pub mirror_view: MirrorState,
    pub workspace_view: WorkspaceState,
    pub pr_view: PrState,
    pub issue_view: IssueState,
    pub config_view: ConfigState,
    pub ignore_view: IgnoreState,
    pub stats_view: StatsState,
    /// Where things were drawn last frame, so a click can find them.
    pub hits: std::cell::RefCell<crate::tui::hit::HitMap>,
    /// User-defined keys, what is half-pressed of a sequence, and the palette.
    pub keymap: crate::tui::keys::Keymap,
    pub pending_chords: Vec<crate::tui::keys::Chord>,
    pub palette: PaletteState,
    pub settings_view: SettingsState,
    pub settings: TuiSettings,

    // 0.7.2: views added on the TUI side
    pub worktree_view: WorktreeState,
    pub submodule_view: SubmoduleState,
    pub bisect_view: BisectState,
    pub auth_view: AuthState,

    /// 0.7.12 — unified Platform view (pipelines/jobs/releases/packages).
    pub platform_view: PlatformState,

    /// 0.16.0 — the clone browser.
    pub clone_view: CloneState,

    pub event_log: Vec<EventEntry>,
    pub show_event_log: bool,
    /// Conflicts waiting for a side; owns the keyboard while open.
    pub conflict: Option<ConflictPrompt>,
    pub sync_rx: Option<std::sync::mpsc::Receiver<Result<String>>>,
    pub pr_rx: Option<std::sync::mpsc::Receiver<Result<Vec<PrEntry>>>>,
    pub issue_rx: Option<std::sync::mpsc::Receiver<Result<Vec<IssueEntry>>>>,

    /// 0.7.12 — background loaders for the Platform view.
    pub platform_pipelines_rx:
        Option<std::sync::mpsc::Receiver<Result<Vec<crate::pipeline::Pipeline>>>>,
    pub platform_jobs_rx: Option<std::sync::mpsc::Receiver<Result<Vec<crate::pipeline::Job>>>>,
    pub platform_releases_rx:
        Option<std::sync::mpsc::Receiver<Result<Vec<crate::release::Release>>>>,
    pub platform_packages_rx:
        Option<std::sync::mpsc::Receiver<Result<Vec<crate::package::Package>>>>,
    pub platform_runners_rx: Option<std::sync::mpsc::Receiver<Result<Vec<crate::runner::Runner>>>>,
    pub platform_job_log_rx: Option<std::sync::mpsc::Receiver<Result<String>>>,
    /// 0.7.24 — contextual actions (cancel/retry/artifacts). Sends a single
    /// `Result<message, error>` from the worker thread. The main loop pumps
    /// it into `platform_view.action_msg` and triggers a list reload.
    pub platform_action_rx: Option<std::sync::mpsc::Receiver<std::result::Result<String, String>>>,

    /// 0.7.32 — OAuth worker progress. Each tick the worker may emit
    /// a new `OauthStatus`; the main loop pumps the receiver into
    /// `auth_view.oauth_flow.status`.
    pub auth_oauth_rx: Option<std::sync::mpsc::Receiver<crate::tui::app::OauthStatus>>,

    /// 0.16.0 — the clone view's two workers. `clone_repos_rx` carries
    /// one answer (the account's repositories, or why not); the clone
    /// itself reports repeatedly over `clone_run_rx` until it ends in
    /// `Done`, `Cancelled` or `Error`.
    pub clone_repos_rx: Option<
        std::sync::mpsc::Receiver<std::result::Result<Vec<crate::remote::RemoteRepo>, String>>,
    >,
    pub clone_run_rx: Option<std::sync::mpsc::Receiver<crate::tui::app::CloneStatus>>,

    /// 0.7.36 — armor overlay worker. The handler kicks one off when
    /// the user presses `S` over a signed commit; the worker extracts
    /// the gpgsig + verifies it; the main loop pumps the result into
    /// `log.signature_overlay`.
    pub log_signature_rx: Option<std::sync::mpsc::Receiver<crate::tui::app::SignatureOverlay>>,

    pub repo_picker_open: bool,
    pub repo_picker_idx: usize,
    pub active_workspace: Option<String>, // nombre del workspace activo, None si llegó por picker/carpeta

    /// New version available on crates.io (set asynchronously after launch)
    pub update_available: Option<String>,
    pub update_rx: Option<std::sync::mpsc::Receiver<String>>,
}

impl App {
    pub fn new() -> Result<Self> {
        let mut app = Self {
            should_quit: false,
            view: View::Dashboard,
            // files, not clone: clone leads the sidebar, but the TUI
            // opens inside a repository and lands on its working tree.
            sidebar_idx: 1,
            sidebar_focused: true,
            prev_view: None,
            help_from: None,
            help_scroll: Default::default(),
            status_msg: None,
            tick: 0,
            repo_path: ".".to_string(),
            branch: String::new(),
            ahead: 0,
            behind: 0,
            staged: vec![],
            unstaged: vec![],
            untracked: vec![],
            commits: vec![],
            dashboard: DashboardState::default(),
            diff: DiffState::default(),
            log: LogState::default(),
            branch_view: BranchState::default(),
            commit_view: CommitState::default(),
            snapshot_view: SnapshotState::default(),
            sync_view: SyncState::default(),
            tag_view: TagState::default(),
            history_view: HistoryState::default(),
            remote_view: RemoteState::default(),
            mirror_view: MirrorState::default(),
            workspace_view: WorkspaceState::default(),
            pr_view: PrState::default(),
            issue_view: IssueState::default(),
            config_view: ConfigState::default(),
            ignore_view: IgnoreState::default(),
            stats_view: StatsState::default(),
            hits: Default::default(),
            keymap: crate::tui::keys::Keymap::load(),
            pending_chords: Vec::new(),
            palette: PaletteState::default(),
            settings_view: SettingsState::default(),
            settings: TuiSettings::load(),
            worktree_view: WorktreeState::default(),
            submodule_view: SubmoduleState::default(),
            bisect_view: BisectState::default(),
            auth_view: AuthState::default(),
            platform_view: PlatformState::default(),
            clone_view: CloneState::default(),
            event_log: vec![],
            show_event_log: false,
            conflict: None,
            sync_rx: None,
            pr_rx: None,
            issue_rx: None,
            platform_pipelines_rx: None,
            platform_jobs_rx: None,
            platform_releases_rx: None,
            platform_packages_rx: None,
            platform_runners_rx: None,
            platform_job_log_rx: None,
            platform_action_rx: None,
            auth_oauth_rx: None,
            clone_repos_rx: None,
            clone_run_rx: None,
            log_signature_rx: None,
            repo_picker_open: false,
            repo_picker_idx: 0,
            active_workspace: None,
            update_available: None,
            update_rx: None,
        };
        app.refresh()?;
        app.load_workspaces();
        app.spawn_update_check();
        Ok(app)
    }

    /// Blank App for unit tests — same field defaults as `new()` but
    /// without touching the repo, workspaces file, or update check.
    #[cfg(test)]
    pub(crate) fn test_blank() -> Self {
        Self {
            should_quit: false,
            view: View::Dashboard,
            sidebar_idx: 1,
            sidebar_focused: true,
            prev_view: None,
            help_from: None,
            help_scroll: Default::default(),
            status_msg: None,
            tick: 0,
            repo_path: ".".to_string(),
            branch: String::new(),
            ahead: 0,
            behind: 0,
            staged: vec![],
            unstaged: vec![],
            untracked: vec![],
            commits: vec![],
            dashboard: DashboardState::default(),
            diff: DiffState::default(),
            log: LogState::default(),
            branch_view: BranchState::default(),
            commit_view: CommitState::default(),
            snapshot_view: SnapshotState::default(),
            sync_view: SyncState::default(),
            tag_view: TagState::default(),
            history_view: HistoryState::default(),
            remote_view: RemoteState::default(),
            mirror_view: MirrorState::default(),
            workspace_view: WorkspaceState::default(),
            pr_view: PrState::default(),
            issue_view: IssueState::default(),
            config_view: ConfigState::default(),
            ignore_view: IgnoreState::default(),
            stats_view: StatsState::default(),
            hits: Default::default(),
            keymap: crate::tui::keys::Keymap::load(),
            pending_chords: Vec::new(),
            palette: PaletteState::default(),
            settings_view: SettingsState::default(),
            settings: TuiSettings::default(),
            worktree_view: WorktreeState::default(),
            submodule_view: SubmoduleState::default(),
            bisect_view: BisectState::default(),
            auth_view: AuthState::default(),
            platform_view: PlatformState::default(),
            clone_view: CloneState::default(),
            event_log: vec![],
            show_event_log: false,
            conflict: None,
            sync_rx: None,
            pr_rx: None,
            issue_rx: None,
            platform_pipelines_rx: None,
            platform_jobs_rx: None,
            platform_releases_rx: None,
            platform_packages_rx: None,
            platform_runners_rx: None,
            platform_job_log_rx: None,
            platform_action_rx: None,
            auth_oauth_rx: None,
            clone_repos_rx: None,
            clone_run_rx: None,
            log_signature_rx: None,
            repo_picker_open: false,
            repo_picker_idx: 0,
            active_workspace: None,
            update_available: None,
            update_rx: None,
        }
    }

    /// Run the update check on a background thread so it never blocks the TUI.
    /// Result (if any) is delivered via `update_rx` and polled in the main loop.
    fn spawn_update_check(&mut self) {
        let (tx, rx) = std::sync::mpsc::channel();
        self.update_rx = Some(rx);
        std::thread::spawn(move || {
            if let Some(v) = crate::updater::check() {
                let _ = tx.send(v);
            }
        });
    }

    /// Sidebar order. Reorganised in 0.7.26 by user flow:
    ///   - entry:          clone, files
    ///   - local action:   save, sync, snapshot
    ///   - navigation:     safety, log, branch, tags
    ///   - broadcast:      pr/mr, issues, platform
    ///   - multi-platform: remote, workspace, worktrees, submodules
    ///   - admin:          stats, bisect, auth, config
    ///
    /// Must stay in sync with TABS in src/tui/ui.rs and the sidebar_idx
    /// assignments in `go_to` / `go_back`.
    fn view_for_idx(idx: usize) -> View {
        match idx {
            0 => View::Clone,
            1 => View::Dashboard,
            2 => View::Commit,
            3 => View::Sync,
            4 => View::Snapshot,
            5 => View::Safety,
            6 => View::Log,
            7 => View::Branch,
            8 => View::Tag,
            9 => View::Pr,
            10 => View::Issue,
            11 => View::Platform,
            12 => View::Remote,
            13 => View::Workspace,
            14 => View::Worktree,
            15 => View::Submodule,
            16 => View::Stats,
            17 => View::Bisect,
            18 => View::Auth,
            19 => View::Config,
            _ => View::Dashboard,
        }
    }

    /// Total entries in the sidebar — keep in sync with `view_for_idx`
    /// and TABS in ui.rs.
    const SIDEBAR_LEN: usize = 20;

    pub fn sidebar_up(&mut self) {
        if self.sidebar_idx > 0 {
            self.sidebar_idx -= 1;
            let view = Self::view_for_idx(self.sidebar_idx);
            self.go_to(view);
            self.sidebar_focused = true;
        }
    }

    pub fn sidebar_down(&mut self) {
        if self.sidebar_idx + 1 < Self::SIDEBAR_LEN {
            self.sidebar_idx += 1;
            let view = Self::view_for_idx(self.sidebar_idx);
            self.go_to(view);
            self.sidebar_focused = true;
        }
    }

    pub fn sidebar_enter(&mut self) {
        let view = Self::view_for_idx(self.sidebar_idx);
        self.go_to(view);
    }

    pub fn go_to(&mut self, view: View) {
        match &view {
            View::Diff => {
                self.prev_view = Some(self.view.clone());
                self.load_diff();
            }
            View::Help => {
                if self.view != View::Help {
                    self.help_from = Some((self.view.clone(), self.sidebar_focused));
                }
                self.help_scroll.set(0);
                self.sidebar_focused = false;
            }
            View::Branch => self.load_branches(),
            View::Snapshot => self.load_snapshots(),
            View::Sync => {
                self.sync_view.status = SyncStatus::Idle;
                self.sync_view.selected_op = SyncOp::PullPush;
            }
            View::Log | View::History => {
                self.log.idx = self.dashboard.log_idx;
                self.log.scroll = 0;
                self.log.last_files_idx = None;
                self.log_load_commit_files();
            }
            View::Tag => self.load_tags(),
            View::Remote | View::Mirror => self.load_remotes(),
            View::Workspace => self.load_workspaces(),
            View::Pr => self.load_prs(),
            View::Issue => self.load_issues(),
            View::Config | View::Settings => self.load_config(),
            View::Safety => self.load_safety(),
            View::Stats => self.load_stats(),
            // 0.7.2: refresh the four new informative views on entry.
            View::Worktree => crate::tui::views::worktree::refresh(self),
            View::Submodule => crate::tui::views::submodule::refresh(self),
            View::Bisect => crate::tui::views::bisect::refresh(self),
            View::Auth => crate::tui::views::auth::refresh(self),
            // 0.7.12 — unified Platform view: discover remotes + load the
            // current sub-tab in the background.
            View::Platform => self.load_platform_enter(),
            // 0.16.0 — the clone browser asks its platform on entry.
            View::Clone => self.load_clone_enter(),
            _ => {}
        }
        // History / Mirror / Settings have no sidebar entry; we map them
        // to their fused destination so `go_to` from old call sites still
        // highlights something sensible.
        self.sidebar_idx = match &view {
            View::Clone => 0,
            View::Dashboard => 1,
            View::Commit => 2,
            View::Sync => 3,
            View::Snapshot => 4,
            View::Safety => 5,
            View::Log => 6,
            View::History => 6, // fused into Log
            View::Branch => 7,
            View::Tag => 8,
            View::Pr => 9,
            View::Issue => 10,
            View::Platform => 11,
            View::Remote => 12,
            View::Mirror => 12, // fused into Remote
            View::Workspace => 13,
            View::Worktree => 14,
            View::Submodule => 15,
            View::Stats => 16,
            View::Bisect => 17,
            View::Auth => 18,
            View::Config => 19,
            View::Settings => 19, // fused into Config
            _ => self.sidebar_idx,
        };
        self.view = view;
        self.status_msg = None;
    }

    pub fn go_back(&mut self) {
        // Help is a detour: it hands back the screen exactly as it was, and
        // leaves `prev_view` to the diff it may have been opened over.
        if self.view == View::Help {
            if let Some((view, sidebar_focused)) = self.help_from.take() {
                self.view = view;
                self.sidebar_focused = sidebar_focused;
                self.status_msg = None;
                return;
            }
        }
        if let Some(prev) = self.prev_view.take() {
            // Mapping must mirror `view_for_idx` + `go_to`'s sidebar_idx
            // assignments. Keep them aligned when re-ordering the sidebar.
            let idx = match &prev {
                View::Clone => 0,
                View::Dashboard => 1,
                View::Commit => 2,
                View::Sync => 3,
                View::Snapshot => 4,
                View::Safety => 5,
                View::Log => 6,
                View::History => 6, // fused into Log
                View::Branch => 7,
                View::Tag => 8,
                View::Pr => 9,
                View::Issue => 10,
                View::Platform => 11,
                View::Remote => 12,
                View::Mirror => 12, // fused into Remote
                View::Workspace => 13,
                View::Worktree => 14,
                View::Submodule => 15,
                View::Stats => 16,
                View::Bisect => 17,
                View::Auth => 18,
                View::Config => 19,
                View::Settings => 19, // fused into Config
                _ => 1,
            };
            // If returning to a view with its own content, keep focus in the view
            self.sidebar_focused = matches!(prev, View::Dashboard);
            self.view = prev;
            self.sidebar_idx = idx;
        } else {
            self.view = View::Dashboard;
            self.sidebar_idx = 1;
            self.sidebar_focused = true;
        }
        self.status_msg = None;
    }

    pub fn border_type(&self) -> ratatui::widgets::BorderType {
        if self.settings.border_style == BorderStyle::Rounded {
            ratatui::widgets::BorderType::Rounded
        } else {
            ratatui::widgets::BorderType::Plain
        }
    }

    pub fn brand_color(&self) -> ratatui::style::Color {
        let (r, g, b) = self.settings.brand_color;
        ratatui::style::Color::Rgb(r, g, b)
    }

    pub fn set_status(&mut self, msg: impl Into<String>) {
        self.status_msg = Some(msg.into());
    }

    /// Run the secret scanner and put what it found in the event log.
    ///
    /// `full` scans the whole history instead of the staged files. Findings
    /// are the reason the scan was asked for, so a non-empty result also
    /// raises the event log — otherwise the answer sits behind a keypress
    /// the user has no reason to think of.
    pub fn run_secret_scan(&mut self, full: bool) {
        let path = std::path::PathBuf::from(&self.repo_path);
        let scope = if full { "history" } else { "staged files" };

        let result = if full {
            crate::scanner::scan_history(&path).map(|per_commit| {
                per_commit
                    .into_iter()
                    .flat_map(|(commit, findings)| {
                        let short = commit.chars().take(7).collect::<String>();
                        // Which commit it came from matters as much as the
                        // file when the scan covers history.
                        findings.into_iter().map(move |mut f| {
                            f.file = format!("{} {}", short, f.file);
                            f
                        })
                    })
                    .collect::<Vec<_>>()
            })
        } else {
            crate::scanner::scan_staged_all(&path)
        };

        match result {
            Ok(findings) if findings.is_empty() => {
                self.log_event(format!("scan: no secrets in {scope}"), EventKind::Success);
            }
            Ok(findings) => {
                let total = findings.len();
                // Oldest first, so the summary lands on top of the list.
                for line in Self::scan_event_lines(&findings, 10).into_iter().rev() {
                    self.log_event(line, EventKind::Error);
                }
                self.log_event(
                    format!("scan: {total} finding(s) in {scope}"),
                    EventKind::Error,
                );
                self.show_event_log = true;
            }
            Err(e) => self.log_event(format!("scan failed: {e}"), EventKind::Error),
        }
    }

    /// One line per finding, capped, with a tally for the rest.
    ///
    /// The event log holds `event_log_max` entries and drops the oldest, so
    /// a scan of a repo full of secrets would otherwise push every other
    /// event out of the window on its way past.
    pub fn scan_event_lines(findings: &[crate::scanner::Finding], limit: usize) -> Vec<String> {
        let mut lines: Vec<String> = findings
            .iter()
            .take(limit)
            .map(|f| format!("{}:{} — {}  {}", f.file, f.line, f.pattern_name, f.preview))
            .collect();
        if findings.len() > limit {
            lines.push(format!(
                "…and {} more — run `torii scan` for the full report",
                findings.len() - limit
            ));
        }
        lines
    }

    pub fn log_event(&mut self, msg: impl Into<String>, kind: EventKind) {
        use std::time::{SystemTime, UNIX_EPOCH};
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let hh = (secs % 86400) / 3600;
        let mm = (secs % 3600) / 60;
        let ss = secs % 60;
        self.event_log.insert(
            0,
            EventEntry {
                timestamp: format!("{:02}:{:02}:{:02}", hh, mm, ss),
                message: msg.into(),
                kind,
            },
        );
        let max = self.settings.event_log_max;
        if self.event_log.len() > max {
            self.event_log.truncate(max);
        }
    }

    pub fn refresh(&mut self) -> Result<()> {
        let repo = Repository::discover(&self.repo_path).map_err(crate::error::ToriiError::Git)?;

        self.branch = repo
            .head()
            .ok()
            .and_then(|h| h.shorthand().map(|s| s.to_string()))
            .unwrap_or_else(|| "detached".to_string());

        let (ahead, behind) = ahead_behind(&repo, &self.branch).unwrap_or((0, 0));
        self.ahead = ahead;
        self.behind = behind;

        let mut opts = git2::StatusOptions::new();
        opts.include_untracked(true);
        let statuses = repo
            .statuses(Some(&mut opts))
            .map_err(crate::error::ToriiError::Git)?;

        self.staged.clear();
        self.unstaged.clear();
        self.untracked.clear();

        for entry in statuses.iter() {
            let path = entry.path().unwrap_or("").to_string();
            let s = entry.status();

            if s.intersects(
                git2::Status::INDEX_NEW
                    | git2::Status::INDEX_MODIFIED
                    | git2::Status::INDEX_DELETED
                    | git2::Status::INDEX_RENAMED,
            ) {
                self.staged.push(FileEntry {
                    path: path.clone(),
                    status: FileStatus::Staged,
                });
            }
            if s.intersects(
                git2::Status::WT_MODIFIED | git2::Status::WT_DELETED | git2::Status::WT_RENAMED,
            ) {
                self.unstaged.push(FileEntry {
                    path: path.clone(),
                    status: FileStatus::Unstaged,
                });
            }
            if s.contains(git2::Status::WT_NEW) {
                self.untracked.push(FileEntry {
                    path,
                    status: FileStatus::Untracked,
                });
            }
        }

        self.commits.clear();
        let mut revwalk = repo.revwalk().map_err(crate::error::ToriiError::Git)?;
        let _ = revwalk.push_head();
        let limit = self.log.page_size + 1;
        let mut count = 0;
        for oid in revwalk.take(limit) {
            let oid = match oid {
                Ok(o) => o,
                Err(_) => continue,
            };
            count += 1;
            if count > self.log.page_size {
                break;
            }
            let commit = match repo.find_commit(oid) {
                Ok(c) => c,
                Err(_) => continue,
            };
            let full_hash = oid.to_string();
            let hash = full_hash[..7].to_string();
            let message = commit.summary().unwrap_or("").to_string();
            let author = commit.author().name().unwrap_or("").to_string();
            let author_email = commit.author().email().unwrap_or("").to_string();
            let time = format_age(commit.time().seconds());
            self.commits.push(CommitEntry {
                hash,
                full_hash,
                message,
                author,
                author_email,
                time,
            });
        }
        self.log.all_loaded = count <= self.log.page_size;

        // Graph is always-on in Log view — recompute every reload.
        self.recompute_graph_rows();
        self.resync_log_to_commits();

        Ok(())
    }

    /// Everything the log view remembers about the commit list is an index or
    /// a key into it, and `refresh` has just replaced that list — a checkout
    /// is the usual reason. Re-derive all of it, or a shorter branch leaves
    /// the renderer holding an index past the end.
    fn resync_log_to_commits(&mut self) {
        // A live search is re-run against the new commits rather than
        // dropped: the user typed it, and it still means something here.
        self.log_update_filter();

        let last = self.commits.len().saturating_sub(1);
        self.log.idx = self.log.idx.min(last);
        if !self.log.filtered.is_empty() && !self.log.filtered.contains(&self.log.idx) {
            self.log.idx = self.log.filtered[0];
        }
        self.dashboard.log_idx = self.dashboard.log_idx.min(last);
        self.sync_log_scroll();

        // The files pane and the signature column are caches keyed by the row
        // and by the commit; both belong to the list that just went away.
        self.log.last_files_idx = None;
        self.log.commit_files.clear();
        self.log.signature_cache.clear();
    }

    // Tab cycle: sidebar → view panels → sidebar
    // Returns true if we wrapped back to sidebar
    pub fn tab_cycle(&mut self) -> bool {
        if self.sidebar_focused {
            self.sidebar_focused = false;
            // Enter first panel of current view
            match self.view {
                View::Dashboard => self.dashboard.selected_panel = Panel::Unstaged,
                View::Workspace => self.workspace_view.focus = WorkspaceFocus::Workspaces,
                View::Commit => self.commit_view.focus = CommitFocus::List,
                _ => {}
            }
            return false;
        }
        // Cycle within view, wrap to sidebar when exhausted
        match self.view {
            View::Dashboard if self.dashboard.browse => {
                self.sidebar_focused = true;
                return true;
            }
            View::Dashboard => {
                self.dashboard.selected_panel = match self.dashboard.selected_panel {
                    Panel::Unstaged => Panel::Untracked,
                    Panel::Untracked => Panel::Staged,
                    Panel::Staged => Panel::Log,
                    Panel::Log => {
                        self.sidebar_focused = true;
                        return true;
                    }
                };
            }
            View::Workspace => match self.workspace_view.focus {
                WorkspaceFocus::Workspaces => self.workspace_view.focus = WorkspaceFocus::Repos,
                WorkspaceFocus::Repos => {
                    self.sidebar_focused = true;
                    return true;
                }
            },
            View::Commit => match self.commit_view.focus {
                CommitFocus::List => self.commit_view.focus = CommitFocus::TypeSelector,
                CommitFocus::TypeSelector => self.commit_view.focus = CommitFocus::Input,
                CommitFocus::Input => {
                    self.sidebar_focused = true;
                    return true;
                }
            },
            _ => {
                self.sidebar_focused = true;
                return true;
            }
        }
        false
    }

    #[allow(dead_code)]
    pub fn next_panel(&mut self) {
        self.dashboard.selected_panel = match self.dashboard.selected_panel {
            Panel::Staged => Panel::Unstaged,
            Panel::Unstaged => Panel::Untracked,
            Panel::Untracked => Panel::Log,
            Panel::Log => Panel::Staged,
        };
    }

    pub fn prev_panel(&mut self) {
        self.dashboard.selected_panel = match self.dashboard.selected_panel {
            Panel::Staged => Panel::Log,
            Panel::Unstaged => Panel::Staged,
            Panel::Untracked => Panel::Unstaged,
            Panel::Log => Panel::Untracked,
        };
    }

    pub fn move_up(&mut self) {
        let d = &mut self.dashboard;
        match d.selected_panel {
            Panel::Staged => {
                if d.staged_idx > 0 {
                    d.staged_idx -= 1;
                }
            }
            Panel::Unstaged => {
                if d.unstaged_idx > 0 {
                    d.unstaged_idx -= 1;
                }
            }
            Panel::Untracked => {
                if d.untracked_idx > 0 {
                    d.untracked_idx -= 1;
                }
            }
            Panel::Log => {
                if d.log_idx > 0 {
                    d.log_idx -= 1;
                }
            }
        }
    }

    pub fn move_down(&mut self) {
        let staged_len = self.staged.len();
        let unstaged_len = self.unstaged.len();
        let untracked_len = self.untracked.len();
        let commits_len = self.commits.len();
        let d = &mut self.dashboard;
        match d.selected_panel {
            Panel::Staged => {
                if d.staged_idx + 1 < staged_len {
                    d.staged_idx += 1;
                }
            }
            Panel::Unstaged => {
                if d.unstaged_idx + 1 < unstaged_len {
                    d.unstaged_idx += 1;
                }
            }
            Panel::Untracked => {
                if d.untracked_idx + 1 < untracked_len {
                    d.untracked_idx += 1;
                }
            }
            Panel::Log => {
                if d.log_idx + 1 < commits_len {
                    d.log_idx += 1;
                }
            }
        }
    }

    // ── Diff helpers ─────────────────────────────────────────────────────────

    fn char_to_byte_idx(s: &str, char_idx: usize) -> usize {
        s.char_indices()
            .nth(char_idx)
            .map(|(b, _)| b)
            .unwrap_or(s.len())
    }
}

/// List all remote names declared in the repo at `repo_path`. Empty if
/// the repo isn't discoverable. Order is whatever libgit2 returns.
fn discover_remotes(repo_path: &str) -> Vec<String> {
    let Ok(repo) = git2::Repository::discover(repo_path) else {
        return vec![];
    };
    let Ok(names) = repo.remotes() else {
        return vec![];
    };
    names.iter().flatten().map(|s| s.to_string()).collect()
}

// ── Git helpers ───────────────────────────────────────────────────────────────

fn ahead_behind(repo: &Repository, branch: &str) -> Option<(usize, usize)> {
    let local = repo
        .find_reference(&format!("refs/heads/{}", branch))
        .ok()?
        .target()?;
    let remote = repo
        .find_reference(&format!("refs/remotes/origin/{}", branch))
        .ok()?
        .target()?;
    repo.graph_ahead_behind(local, remote).ok()
}

fn read_file_diff(repo_path: &str, file_path: &str, staged: bool) -> Vec<DiffLine> {
    let Ok(repo) = Repository::discover(repo_path) else {
        return vec![];
    };
    let mut opts = git2::DiffOptions::new();
    opts.pathspec(file_path);

    let diff = if staged {
        let head = repo.head().ok().and_then(|h| h.peel_to_commit().ok());
        let tree = head.as_ref().and_then(|c| c.tree().ok());
        let index = repo.index().ok();
        match (tree, index) {
            (Some(t), Some(i)) => repo.diff_tree_to_index(Some(&t), Some(&i), Some(&mut opts)),
            (None, Some(i)) => repo.diff_tree_to_index(None, Some(&i), Some(&mut opts)),
            _ => return vec![],
        }
    } else {
        repo.diff_index_to_workdir(None, Some(&mut opts))
    };

    let Ok(diff) = diff else { return vec![] };
    diff_to_lines(&diff)
}

fn read_commit_diff(repo_path: &str, hash: &str) -> Vec<DiffLine> {
    let Ok(repo) = Repository::discover(repo_path) else {
        return vec![];
    };
    let Ok(oid) = git2::Oid::from_str(hash) else {
        return vec![];
    };
    let Ok(commit) = repo.find_commit(oid) else {
        return vec![];
    };
    let Ok(tree) = commit.tree() else {
        return vec![];
    };
    let parent_tree = commit.parent(0).ok().and_then(|p| p.tree().ok());
    let Ok(diff) = repo.diff_tree_to_tree(parent_tree.as_ref(), Some(&tree), None) else {
        return vec![];
    };
    diff_to_lines(&diff)
}

pub(crate) fn parse_unified_diff(patch: &str) -> Vec<DiffLine> {
    let mut lines = Vec::new();
    for line in patch.lines() {
        let (kind, content) = if line.starts_with("diff ")
            || line.starts_with("index ")
            || line.starts_with("--- ")
            || line.starts_with("+++ ")
            || line.starts_with("new file")
            || line.starts_with("deleted file")
            || line.starts_with("Binary files")
        {
            (DiffLineKind::Header, line.to_string())
        } else if line.starts_with("@@") {
            (DiffLineKind::HunkHeader, line.to_string())
        } else if let Some(rest) = line.strip_prefix('+') {
            (DiffLineKind::Added, rest.to_string())
        } else if let Some(rest) = line.strip_prefix('-') {
            (DiffLineKind::Removed, rest.to_string())
        } else if let Some(rest) = line.strip_prefix(' ') {
            (DiffLineKind::Context, rest.to_string())
        } else {
            (DiffLineKind::Header, line.to_string())
        };
        lines.push(DiffLine {
            kind,
            content,
            line_no: None,
        });
    }
    lines
}

fn diff_to_lines(diff: &git2::Diff) -> Vec<DiffLine> {
    let mut lines = vec![];
    let _ = diff.print(git2::DiffFormat::Patch, |_delta, _hunk, line| {
        let content = String::from_utf8_lossy(line.content())
            .trim_end_matches('\n')
            .to_string();
        let (kind, line_no) = match line.origin() {
            '+' => (DiffLineKind::Added, line.new_lineno()),
            '-' => (DiffLineKind::Removed, line.old_lineno()),
            'F' => (DiffLineKind::Header, None),
            'H' => (DiffLineKind::HunkHeader, line.new_lineno()),
            _ => (DiffLineKind::Context, line.new_lineno()),
        };
        // libgit2 hands over the whole file header (diff, index, ---, +++) as
        // one multi-line entry; each of its lines needs a row of its own.
        if kind == DiffLineKind::Header {
            lines.extend(content.lines().map(|l| DiffLine {
                kind: DiffLineKind::Header,
                content: l.to_string(),
                line_no: None,
            }));
            return true;
        }
        lines.push(DiffLine {
            kind,
            content,
            line_no,
        });
        true
    });
    lines
}

fn format_age(ts: i64) -> String {
    let now = chrono::Utc::now().timestamp();
    let diff = now - ts;
    if diff < 60 {
        format!("{}s ago", diff)
    } else if diff < 3600 {
        format!("{}m ago", diff / 60)
    } else if diff < 86400 {
        format!("{}h ago", diff / 3600)
    } else {
        format!("{}d ago", diff / 86400)
    }
}

fn shorten_remote_name(name: &str, platform: &str) -> String {
    match platform {
        "GitHub" if name.starts_with("github") => "gh".to_string(),
        "GitLab" if name.starts_with("gitlab") => "gl".to_string(),
        _ => name.to_string(),
    }
}

fn detect_platform(url: &str) -> String {
    if url.contains("github.com") {
        "GitHub".into()
    } else if url.contains("gitlab.com") {
        "GitLab".into()
    } else if url.contains("bitbucket.org") {
        "Bitbucket".into()
    } else if url.contains("codeberg.org") {
        "Codeberg".into()
    } else {
        "git".into()
    }
}

/// 0.8.1 — query `docker ps -a --filter name=torii-runner-` and
/// return one synthetic `Runner` per container. Synthetic ids use
/// the container *name* so the TUI's Detail/Ops paths (which key on
/// `id`) can map back to a `docker` command. Returns an empty vec
/// when the docker binary isn't installed or the daemon isn't up —
/// the runners list silently degrades to "platform only" instead of
/// failing the whole load.
fn list_local_runner_containers() -> Vec<crate::runner::Runner> {
    let out = std::process::Command::new("docker")
        .args([
            "ps",
            "-a",
            "--filter",
            "name=torii-runner-",
            "--format",
            "{{.Names}}\t{{.State}}\t{{.Image}}",
        ])
        .output();
    let Ok(out) = out else { return Vec::new() };
    if !out.status.success() {
        return Vec::new();
    }

    let body = String::from_utf8_lossy(&out.stdout);
    body.lines()
        .filter(|l| !l.is_empty())
        .map(|line| {
            let cols: Vec<&str> = line.split('\t').collect();
            let name = cols.first().copied().unwrap_or("").to_string();
            let state = cols.get(1).copied().unwrap_or("").to_string();
            let image = cols.get(2).copied().unwrap_or("").to_string();
            // Bucket the docker state into the same labels the
            // platform reports so the existing colour table just
            // works. "running" stays running, "exited" maps onto
            // "offline" so it dims, "paused" onto our paused.
            let status = match state.as_str() {
                "running" => "online",
                "exited" => "offline",
                "paused" => "paused",
                "restarting" => "running",
                _ => "offline",
            }
            .to_string();
            crate::runner::Runner {
                id: name.clone(),
                description: name,
                status,
                paused: state == "paused",
                ip_address: String::new(),
                os: String::new(),
                tags: Vec::new(),
                version: image,
                runner_type: "local-docker".to_string(),
                web_url: String::new(),
            }
        })
        .collect()
}

fn repo_quick_status(path: &str) -> (String, usize, usize, bool) {
    let Ok(repo) = Repository::discover(path) else {
        return ("?".into(), 0, 0, false);
    };
    let branch = repo
        .head()
        .ok()
        .and_then(|h| h.shorthand().map(|s| s.to_string()))
        .unwrap_or_else(|| "detached".to_string());
    let (ahead, behind) = ahead_behind(&repo, &branch).unwrap_or((0, 0));
    let dirty = repo.statuses(None).map(|s| !s.is_empty()).unwrap_or(false);
    (branch, ahead, behind, dirty)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commit(hash: &str, message: &str, author: &str) -> CommitEntry {
        CommitEntry {
            hash: hash.into(),
            full_hash: format!("{hash}000000000000000000000000000000000"),
            message: message.into(),
            author: author.into(),
            author_email: format!("{}@example.test", author.to_lowercase().replace(' ', ".")),
            time: "now".into(),
        }
    }

    /// A checkout replaces the commit list, and everything the log view keeps
    /// about it — the search results, the selection, the files cache, the
    /// signature cache — is an index or a key into the list that just died.
    /// A branch with fewer commits than the one left behind then hands the
    /// renderer an index past the end.
    #[test]
    fn refresh_drops_state_pointing_at_the_old_commit_list() {
        let mut app = App::new().expect("a repository to look at");
        app.refresh().expect("a first load");
        let stale = app.commits.len() + 500;

        app.log.search_query = "feat".to_string();
        app.log.filtered = vec![stale];
        app.log.idx = stale;
        app.log.last_files_idx = Some(stale);
        app.log
            .signature_cache
            .insert("0000000000000000000000000000000000000000".into(), 'G');

        app.refresh().expect("a reload, as a checkout does");

        assert!(
            app.log.filtered.iter().all(|&i| i < app.commits.len()),
            "filtered still indexes the old list: {:?} into {} commits",
            app.log.filtered,
            app.commits.len()
        );
        assert!(
            app.log.idx < app.commits.len().max(1),
            "selection {} is past the end of {} commits",
            app.log.idx,
            app.commits.len()
        );
        assert_eq!(app.log.last_files_idx, None, "files cache kept its old row");
        assert!(
            app.log.signature_cache.is_empty(),
            "signature cache outlived the reload it documents as clearing it"
        );
    }

    /// libgit2 reports the file header as a single multi-line entry; drawn as
    /// one row, its lines ran together.
    #[test]
    fn diff_header_gets_one_row_per_line() {
        let mut patch = git2::Patch::from_buffers(
            b"one\n",
            Some(std::path::Path::new("a.txt")),
            b"two\n",
            Some(std::path::Path::new("a.txt")),
            None,
        )
        .unwrap();
        let text = String::from_utf8(patch.to_buf().unwrap().to_vec()).unwrap();
        let diff = git2::Diff::from_buffer(text.as_bytes()).unwrap();
        let lines = diff_to_lines(&diff);

        assert!(lines.iter().all(|l| !l.content.contains('\n')));
        let headers: Vec<&str> = lines
            .iter()
            .filter(|l| l.kind == DiffLineKind::Header)
            .map(|l| l.content.as_str())
            .collect();
        assert!(headers.contains(&"--- a/a.txt"), "{headers:?}");
        assert!(headers.contains(&"+++ b/a.txt"), "{headers:?}");
    }

    /// The pipelines tab answers late, after the user moved on: its error must
    /// not cover the tab now on screen.
    #[test]
    fn leaving_a_platform_tab_drops_its_pending_answer() {
        let mut app = App::new().expect("a repository to look at");
        let (tx, rx) = std::sync::mpsc::channel();
        app.platform_pipelines_rx = Some(rx);
        app.platform_view.error = Some("old".to_string());
        app.platform_view.loading = true;

        app.cancel_platform_loads();

        assert!(tx.send(Ok(vec![])).is_err(), "receiver still alive");
        assert!(app.platform_view.error.is_none());
        assert!(!app.platform_view.loading);
    }

    /// End to end over a real repo: a staged secret has to come out the other
    /// side as readable events, and the log has to open itself — the whole
    /// point of the old "check event log" message that pointed at nothing.
    ///
    /// The fixture is a staged `.env`, which the scanner flags by name. A
    /// literal key here would be caught by our own pre-commit scan, and
    /// weakening that to make a test pass is the wrong trade.
    #[test]
    fn a_staged_secret_lands_in_the_event_log_and_opens_it() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = git2::Repository::init(tmp.path()).unwrap();
        // Assembled at runtime so this line is not itself a finding.
        let planted = format!("token={}{}", "z".repeat(8), "9f3a1c");
        std::fs::write(tmp.path().join(".env"), format!("{planted}\n")).unwrap();
        let mut index = repo.index().unwrap();
        index.add_path(std::path::Path::new(".env")).unwrap();
        index.write().unwrap();

        let mut app = App::test_blank();
        app.repo_path = tmp.path().to_string_lossy().into_owned();
        assert!(!app.show_event_log);

        app.run_secret_scan(false);

        assert!(app.show_event_log, "findings must raise the log");
        let messages: Vec<&str> = app.event_log.iter().map(|e| e.message.as_str()).collect();
        assert!(
            messages.first().is_some_and(
                |m| m.starts_with("scan: ") && m.contains("finding(s) in staged files")
            ),
            "a summary on top: {messages:?}"
        );
        assert!(
            messages.iter().any(|m| m.contains(".env")),
            "the offending path belongs in the log: {messages:?}"
        );
        assert!(
            messages.iter().all(|m| !m.contains(&planted)),
            "the file's contents must never reach the log: {messages:?}"
        );
    }

    /// A clean repo says so once, and does not steal the screen.
    #[test]
    fn a_clean_scan_does_not_open_the_event_log() {
        let tmp = tempfile::tempdir().unwrap();
        git2::Repository::init(tmp.path()).unwrap();

        let mut app = App::test_blank();
        app.repo_path = tmp.path().to_string_lossy().into_owned();
        app.run_secret_scan(false);

        assert!(!app.show_event_log);
        assert_eq!(app.event_log.len(), 1);
        assert!(app.event_log[0].message.contains("no secrets"));
    }

    /// The view exists to make the difference between the two files visible,
    /// so provenance is what the state must carry — a rule that forgot which
    /// file it came from could be neither labelled nor removed.
    #[test]
    fn the_ignore_view_loads_both_files_and_keeps_them_apart() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join(".toriignore"),
            "build/
",
        )
        .unwrap();
        std::fs::write(
            tmp.path().join(".toriignore.local"),
            "internal/
",
        )
        .unwrap();

        let mut app = App::test_blank();
        app.repo_path = tmp.path().to_string_lossy().into_owned();
        app.load_ignore_rules();

        assert_eq!(app.ignore_view.rules.len(), 2);
        assert_eq!(
            app.ignore_view.rules[0].origin,
            crate::ignore_rules::Origin::Public
        );
        assert_eq!(
            app.ignore_view.rules[1].origin,
            crate::ignore_rules::Origin::Local
        );
    }

    /// Choosing "secret" also moves the target to the private file: a pattern
    /// describing your credentials is recon material in a public repo. It can
    /// still be sent public deliberately.
    #[test]
    fn a_secret_rule_aims_at_the_private_file_by_default() {
        let mut app = App::test_blank();
        assert_eq!(
            app.ignore_view.new_origin,
            crate::ignore_rules::Origin::Public
        );

        app.ignore_toggle_kind();
        assert_eq!(app.ignore_view.new_kind, crate::ignore_rules::Kind::Secret);
        assert_eq!(
            app.ignore_view.new_origin,
            crate::ignore_rules::Origin::Local
        );

        app.ignore_toggle_origin();
        assert_eq!(
            app.ignore_view.new_origin,
            crate::ignore_rules::Origin::Public,
            "the deliberate override stays available"
        );
    }

    #[test]
    fn adding_a_rule_writes_it_and_selects_it() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = App::test_blank();
        app.repo_path = tmp.path().to_string_lossy().into_owned();
        app.load_ignore_rules();

        app.ignore_view.input = "coverage/".to_string();
        app.ignore_commit_input();

        let written = std::fs::read_to_string(tmp.path().join(".toriignore")).unwrap();
        assert!(written.contains("coverage/"), "{written}");
        assert_eq!(
            app.ignore_selected().map(|r| r.pattern.as_str()),
            Some("coverage/")
        );
        assert_eq!(
            app.ignore_view.focus,
            IgnoreFocus::List,
            "the overlay closes"
        );
        assert!(app.ignore_view.input.is_empty());
    }

    /// A rejected rule must not close the overlay: what was typed is the only
    /// copy, and it is one character away from being right.
    #[test]
    fn a_bad_regex_keeps_the_text_and_says_why() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = App::test_blank();
        app.repo_path = tmp.path().to_string_lossy().into_owned();
        app.ignore_toggle_kind(); // secret
        app.ignore_view.focus = IgnoreFocus::Input;
        app.ignore_view.input = "AKIA[0-9".to_string();

        app.ignore_commit_input();

        assert_eq!(app.ignore_view.focus, IgnoreFocus::Input);
        assert_eq!(app.ignore_view.input, "AKIA[0-9");
        assert!(
            app.ignore_view
                .status
                .as_deref()
                .is_some_and(|s| s.contains("invalid regex")),
            "{:?}",
            app.ignore_view.status
        );
        assert!(!tmp.path().join(".toriignore.local").exists());
    }

    #[test]
    fn deleting_a_rule_takes_it_out_of_its_own_file() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join(".toriignore"),
            "build/
target/
",
        )
        .unwrap();
        let mut app = App::test_blank();
        app.repo_path = tmp.path().to_string_lossy().into_owned();
        app.load_ignore_rules();
        app.ignore_view.idx = 1; // target/

        app.ignore_delete_selected();

        let text = std::fs::read_to_string(tmp.path().join(".toriignore")).unwrap();
        assert_eq!(
            text,
            "build/
"
        );
        assert_eq!(app.ignore_view.rules.len(), 1);
        assert_eq!(app.ignore_view.idx, 0, "the selection stays in range");
        assert_eq!(app.ignore_view.focus, IgnoreFocus::List);
    }

    /// The rule the whole feature hangs on: a letter typed into a field is a
    /// letter, whatever it is bound to — otherwise writing "gs" in a commit
    /// message would jump to the sync view mid-sentence.
    #[test]
    fn a_bound_letter_does_not_fire_inside_a_text_field() {
        use crate::tui::keys::{parse_binding, Chord};
        use crossterm::event::{KeyCode, KeyModifiers};

        let mut app = App::test_blank();
        app.keymap.bind(parse_binding("g s").unwrap(), "goto:sync");
        app.keymap
            .bind(parse_binding("ctrl+g").unwrap(), "goto:log");

        // In the commit message field…
        app.view = View::Commit;
        app.commit_view.focus = CommitFocus::Input;
        assert!(app.is_typing());

        let g = Chord::new(KeyCode::Char('g'), KeyModifiers::empty());
        assert!(!app.keymap_consume(g), "the letter belongs to the message");
        assert_eq!(app.view, View::Commit);

        // …while a modified chord still works, because nothing types it.
        let ctrl_g = Chord::new(KeyCode::Char('g'), KeyModifiers::CONTROL);
        assert!(app.keymap_consume(ctrl_g));
        assert_eq!(app.view, View::Log);
    }

    #[test]
    fn a_sequence_fires_outside_a_text_field() {
        use crate::tui::keys::{parse_binding, Chord};
        use crossterm::event::{KeyCode, KeyModifiers};

        let mut app = App::test_blank();
        app.keymap.bind(parse_binding("g s").unwrap(), "goto:sync");
        app.view = View::Dashboard;
        assert!(!app.is_typing());

        let g = Chord::new(KeyCode::Char('g'), KeyModifiers::empty());
        let s = Chord::new(KeyCode::Char('s'), KeyModifiers::empty());
        assert!(app.keymap_consume(g), "the first chord is held");
        assert_eq!(app.pending_chords.len(), 1);
        assert!(app.keymap_consume(s));
        assert_eq!(app.view, View::Sync);
        assert!(app.pending_chords.is_empty());
    }

    /// The palette is the way out of a bad binding, so its key works even
    /// where every other bound key is refused.
    #[test]
    fn the_palette_opens_even_while_typing() {
        use crate::tui::keys::Chord;
        use crossterm::event::{KeyCode, KeyModifiers};

        let mut app = App::test_blank();
        app.view = View::Commit;
        app.commit_view.focus = CommitFocus::Input;

        let leader = Chord::new(KeyCode::Char('k'), KeyModifiers::CONTROL);
        assert!(app.keymap_consume(leader));
        assert!(app.palette.open);
    }

    #[test]
    fn the_palette_runs_what_it_selects() {
        let mut app = App::test_blank();
        app.palette.open = true;
        app.palette.query = "Sync".into();
        app.palette.idx = 0;

        app.palette_accept();

        assert_eq!(app.view, View::Sync);
        assert!(!app.palette.open);
    }

    /// An action id that no longer exists — a hand-edited file, or one written
    /// by an older version — must say so instead of looking like a dead key.
    #[test]
    fn an_unknown_action_is_reported() {
        let mut app = App::test_blank();
        app.run_action("goto:nowhere");
        assert!(
            app.event_log
                .first()
                .is_some_and(|e| e.message.contains("no such action")),
            "{:?}",
            app.event_log.first().map(|e| e.message.clone())
        );
    }

    /// The point of the whole thing: switch branch from wherever you are,
    /// without walking to the branch view and back.
    #[test]
    fn the_branch_switcher_checks_out_from_any_view() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = git2::Repository::init(tmp.path()).unwrap();
        let sig = git2::Signature::now("T", "t@x").unwrap();
        let tree = {
            let mut index = repo.index().unwrap();
            std::fs::write(tmp.path().join("a.txt"), "one\n").unwrap();
            index.add_path(std::path::Path::new("a.txt")).unwrap();
            index.write().unwrap();
            let oid = index.write_tree().unwrap();
            repo.find_tree(oid).unwrap()
        };
        let head = repo
            .commit(Some("HEAD"), &sig, &sig, "one", &tree, &[])
            .unwrap();
        repo.branch("feature", &repo.find_commit(head).unwrap(), false)
            .unwrap();

        let mut app = App::test_blank();
        app.repo_path = tmp.path().to_string_lossy().into_owned();
        // Somewhere that has nothing to do with branches.
        app.view = View::Platform;

        app.open_switcher(PaletteMode::Branches);
        assert!(app.palette.open);
        assert_eq!(app.palette_title(), " switch branch ");

        app.palette.query = "feature".into();
        app.palette.idx = 0;
        app.palette_accept();

        assert_eq!(app.branch, "feature", "HEAD moved");
        assert!(!app.palette.open);
        assert_eq!(app.view, View::Platform, "the view you were on stays put");
    }

    /// A failed checkout — a dirty tree, usually — says so instead of leaving
    /// the user thinking the branch changed.
    #[test]
    fn a_refused_checkout_is_reported() {
        let tmp = tempfile::tempdir().unwrap();
        git2::Repository::init(tmp.path()).unwrap();
        let mut app = App::test_blank();
        app.repo_path = tmp.path().to_string_lossy().into_owned();

        app.switch_to_branch("nope");

        assert!(
            app.event_log
                .first()
                .is_some_and(|e| e.message.contains("checkout failed")),
            "{:?}",
            app.event_log.first().map(|e| e.message.clone())
        );
    }

    /// With no workspace there is nothing to switch between, and the overlay
    /// says so rather than opening empty.
    #[test]
    fn the_repo_switcher_needs_a_workspace() {
        let mut app = App::test_blank();
        app.open_switcher(PaletteMode::Repos);

        assert!(!app.palette.open);
        assert!(
            app.event_log
                .first()
                .is_some_and(|e| e.message.contains("no workspace")),
            "{:?}",
            app.event_log.first().map(|e| e.message.clone())
        );
    }

    /// Both switchers are bound to modified chords, so they are exactly the
    /// keys that still work with a commit message half-typed.
    #[test]
    fn the_switchers_work_while_typing() {
        use crate::tui::keys::Chord;
        use crossterm::event::{KeyCode, KeyModifiers};

        let mut app = App::test_blank();
        app.view = View::Commit;
        app.commit_view.focus = CommitFocus::Input;
        assert!(app.is_typing());

        let ctrl_b = Chord::new(KeyCode::Char('b'), KeyModifiers::CONTROL);
        assert!(
            app.keymap_consume(ctrl_b),
            "ctrl+b must not reach the field"
        );
    }

    /// The scanner's own settings are editable from the screen that shows
    /// them: a size gate nobody can set is a gate nobody uses.
    #[test]
    fn a_size_limit_can_be_set_from_the_scanner_tab() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = App::test_blank();
        app.repo_path = tmp.path().to_string_lossy().into_owned();
        app.load_safety();

        let idx = app
            .ignore_view
            .settings
            .iter()
            .position(|s| s.key == "max")
            .expect("a row for the hard limit");
        app.ignore_view.scanner_idx = idx;
        app.safety_start_setting_edit();
        assert_eq!(app.ignore_view.focus, IgnoreFocus::SettingInput);

        app.ignore_view.input = "10MB".into();
        app.safety_commit_setting();

        let text = std::fs::read_to_string(tmp.path().join(".toriignore")).unwrap();
        assert!(
            text.contains("[size]") && text.contains("max: 10MB"),
            "{text}"
        );
        // And the screen now knows about it, without a manual reload.
        assert_eq!(app.ignore_view.size.max_bytes, Some(10 * 1024 * 1024));
        assert_eq!(app.ignore_view.focus, IgnoreFocus::List);
    }

    /// A size the scanner cannot parse would turn the gate off without
    /// saying so, so it never reaches the file.
    #[test]
    fn a_size_the_scanner_cannot_read_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = App::test_blank();
        app.repo_path = tmp.path().to_string_lossy().into_owned();
        app.load_safety();
        app.ignore_view.scanner_idx = app
            .ignore_view
            .settings
            .iter()
            .position(|s| s.key == "max")
            .unwrap();
        app.safety_start_setting_edit();

        app.ignore_view.input = "ten megabytes".into();
        app.safety_commit_setting();

        assert_eq!(
            app.ignore_view.focus,
            IgnoreFocus::SettingInput,
            "still editing"
        );
        assert!(
            app.ignore_view
                .status
                .as_deref()
                .is_some_and(|s| s.contains("10MB")),
            "the message shows the shape it wants: {:?}",
            app.ignore_view.status
        );
        assert!(!tmp.path().join(".toriignore").exists());
    }

    /// Hooks are a list: a second one is another line, not a replacement.
    #[test]
    fn hooks_stack_instead_of_replacing_each_other() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = App::test_blank();
        app.repo_path = tmp.path().to_string_lossy().into_owned();
        app.load_safety();

        for command in ["cargo fmt --check", "cargo test"] {
            app.ignore_view.scanner_idx = app
                .ignore_view
                .settings
                .iter()
                .position(|s| s.key == "pre-save" && s.value.is_none())
                .or_else(|| {
                    app.ignore_view
                        .settings
                        .iter()
                        .position(|s| s.key == "pre-save")
                })
                .unwrap();
            app.safety_start_setting_edit();
            app.ignore_view.input = command.into();
            app.safety_commit_setting();
        }

        assert_eq!(
            app.ignore_view.hooks.pre_save.len(),
            2,
            "{:?}",
            app.ignore_view.hooks.pre_save
        );
    }

    /// Unsetting takes the line out of the file it was written to.
    #[test]
    fn a_setting_can_be_taken_back_out() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join(".toriignore"),
            "[size]\nmax: 10MB\nwarn: 1MB\n",
        )
        .unwrap();
        let mut app = App::test_blank();
        app.repo_path = tmp.path().to_string_lossy().into_owned();
        app.load_safety();

        app.ignore_view.scanner_idx = app
            .ignore_view
            .settings
            .iter()
            .position(|s| s.key == "max")
            .unwrap();
        app.safety_unset_selected();

        assert_eq!(app.ignore_view.size.max_bytes, None);
        assert_eq!(
            app.ignore_view.size.warn_bytes,
            Some(1024 * 1024),
            "the other one stays"
        );
    }

    /// The scanner used to run as a subprocess with its output sent to
    /// /dev/null, so the TUI could say "scan found issues — check event log"
    /// while the event log held nothing but that sentence. The findings are
    /// the point, and the event log is where they go.
    #[test]
    fn a_scan_reports_each_finding_and_says_how_many_it_hid() {
        let findings: Vec<_> = (0..14)
            .map(|i| crate::scanner::Finding {
                file: format!("src/f{i}.rs"),
                line: i + 1,
                pattern_name: "AWS access key".into(),
                preview: "AKIA****".into(),
            })
            .collect();

        let lines = App::scan_event_lines(&findings, 10);
        assert_eq!(lines.len(), 11, "ten findings and one tally: {lines:?}");
        assert_eq!(lines[0], "src/f0.rs:1 — AWS access key  AKIA****");
        assert!(
            lines[10].contains("4 more"),
            "the hidden ones must be counted: {}",
            lines[10]
        );
    }

    /// The preview is masked by the scanner; the event log must pass it
    /// through rather than reconstruct anything.
    #[test]
    fn a_finding_carries_the_masked_preview_and_nothing_more() {
        let finding = crate::scanner::Finding {
            file: "config.env".into(),
            line: 3,
            pattern_name: "Generic API key".into(),
            preview: "sk-1****************".into(),
        };
        let lines = App::scan_event_lines(std::slice::from_ref(&finding), 10);
        assert_eq!(
            lines,
            vec!["config.env:3 — Generic API key  sk-1****************"]
        );
    }

    #[test]
    fn a_clean_scan_produces_no_finding_lines() {
        assert!(App::scan_event_lines(&[], 10).is_empty());
    }

    #[test]
    fn move_up_down_never_panics_on_empty_state() {
        // Every list view must tolerate up/down with zero rows.
        let views = [
            View::Dashboard,
            View::Diff,
            View::Log,
            View::Branch,
            View::Commit,
            View::Snapshot,
            View::Sync,
            View::Tag,
            View::History,
            View::Remote,
            View::Mirror,
            View::Workspace,
            View::Pr,
            View::Issue,
            View::Config,
            View::Settings,
            View::Worktree,
            View::Submodule,
            View::Bisect,
            View::Auth,
            View::Platform,
            View::Help,
        ];
        for v in views {
            let mut app = App::test_blank();
            app.view = v.clone();
            app.move_down();
            app.move_up();
            app.move_down();
        }
    }

    #[test]
    fn files_browse_toggles_off_the_status_columns() {
        let mut app = App::test_blank();
        app.enter_files_browse();
        assert!(app.dashboard.browse);
        app.toggle_files_browse();
        assert!(!app.dashboard.browse);
        app.toggle_files_browse();
        assert!(app.dashboard.browse);
    }

    #[test]
    fn files_browse_move_stays_in_range() {
        let mut app = App::test_blank();
        app.dashboard.browse = true;
        app.files_browse_move_down();
        app.files_browse_move_up();
        app.dashboard.browse_paths = vec!["a".into(), "b".into()];
        app.rebuild_browse_rows();
        app.files_browse_move_down();
        assert_eq!(app.dashboard.browse_idx, 1);
        app.files_browse_move_down();
        assert_eq!(app.dashboard.browse_idx, 1);
        app.files_browse_move_up();
        assert_eq!(app.dashboard.browse_idx, 0);
    }

    #[test]
    fn files_browse_fold_hides_children() {
        let mut app = App::test_blank();
        app.dashboard.browse = true;
        app.dashboard.browse_paths = vec!["src/a.rs".into(), "src/b.rs".into()];
        app.rebuild_browse_rows();
        assert_eq!(app.dashboard.browse_rows.len(), 3);
        app.files_browse_toggle_fold();
        assert_eq!(app.dashboard.browse_rows.len(), 1);
        assert!(app.dashboard.browse_rows[0].is_dir);
        app.files_browse_toggle_fold();
        assert_eq!(app.dashboard.browse_rows.len(), 3);
    }

    #[test]
    fn files_browse_click_selects_a_row() {
        let mut app = App::test_blank();
        app.dashboard.browse = true;
        app.dashboard.browse_paths = vec!["src/a.rs".into(), "z.md".into()];
        app.rebuild_browse_rows();
        assert_eq!(app.selected_row("files.tree"), Some(0));
        app.select_row("files.tree", 2);
        assert_eq!(app.dashboard.browse_idx, 2);
        assert!(!app.sidebar_focused);
        app.select_row("files.tree", 99);
        assert_eq!(app.dashboard.browse_idx, 2);
    }

    #[test]
    fn log_filter_matches_message_author_and_hash() {
        let mut app = App::test_blank();
        app.commits = vec![
            commit("abc1234", "feat: add login", "Alice"),
            commit("def5678", "fix: null check", "Bob"),
            commit("0099aab", "chore: bump deps", "alice"),
        ];
        app.log.search_query = "alice".into();
        app.log_update_filter();
        assert_eq!(app.log.filtered, vec![0, 2]);

        app.log.search_query = "def5678".into();
        app.log_update_filter();
        assert_eq!(app.log.filtered, vec![1]);
        // selection snapped to the first match
        assert_eq!(app.log.idx, 1);

        app.log.search_query.clear();
        app.log_update_filter();
        assert!(app.log.filtered.is_empty());
    }

    #[test]
    fn go_to_and_go_back_restore_previous_view() {
        let mut app = App::test_blank();
        app.view = View::Log;
        app.go_to(View::Diff);
        assert_eq!(app.view, View::Diff);
        app.go_back();
        assert_eq!(app.view, View::Log);
    }

    #[test]
    fn help_hands_back_the_screen_it_was_opened_from() {
        let mut app = App::test_blank();
        app.view = View::Log;
        app.sidebar_focused = true;
        app.go_to(View::Help);
        assert!(!app.sidebar_focused, "help takes the keys");
        app.go_back();
        assert_eq!(app.view, View::Log);
        assert!(app.sidebar_focused);

        // Over a diff, the diff still knows its own way back.
        app.go_to(View::Diff);
        app.sidebar_focused = false;
        app.go_to(View::Help);
        app.go_back();
        assert_eq!(app.view, View::Diff);
        app.go_back();
        assert_eq!(app.view, View::Log);
    }

    #[test]
    fn sidebar_navigation_stays_in_bounds() {
        let mut app = App::test_blank();
        for _ in 0..200 {
            app.sidebar_down();
        }
        let after_down = app.sidebar_idx;
        for _ in 0..200 {
            app.sidebar_up();
        }
        // No panic and indices stayed inside the sidebar size.
        assert!(after_down < 64);
        assert!(app.sidebar_idx < 64);
    }

    #[test]
    fn char_to_byte_idx_handles_multibyte() {
        assert_eq!(App::char_to_byte_idx("ñoño", 0), 0);
        assert_eq!(App::char_to_byte_idx("ñoño", 1), 2); // ñ = 2 bytes
        assert_eq!(App::char_to_byte_idx("ñoño", 3), 5);
        assert_eq!(App::char_to_byte_idx("ñoño", 4), 6); // end
        assert_eq!(App::char_to_byte_idx("abc", 99), 3); // clamped to len
    }

    #[test]
    fn commit_editor_handles_multibyte_input() {
        let mut app = App::test_blank();
        // "ñ" then "a" — must not panic on a non-char-boundary insert.
        app.commit_type_char('ñ');
        app.commit_type_char('a');
        assert_eq!(app.commit_view.message, "ña");
        app.commit_backspace();
        assert_eq!(app.commit_view.message, "ñ");
        app.commit_cursor_left();
        app.commit_cursor_right();
        app.commit_backspace();
        assert_eq!(app.commit_view.message, "");
    }

    /// Entering a view must not re-enter the process. `load_config` used to
    /// run our own binary to read the values, which under `cargo test` is the
    /// test binary — so the suite forked itself once per call until the
    /// machine ran out of memory. Walking every sidebar entry is the cheapest
    /// way to catch that coming back.
    #[test]
    fn entering_every_view_stays_in_this_process() {
        let mut app = App::test_blank();
        let start = std::time::Instant::now();
        for idx in 0..App::SIDEBAR_LEN {
            app.go_to(App::view_for_idx(idx));
        }
        // The whole walk is milliseconds of git reads. Spawning anything per
        // view puts it orders of magnitude above this.
        assert!(
            start.elapsed() < std::time::Duration::from_secs(10),
            "walking the sidebar took {:?} — a view is spawning a process",
            start.elapsed()
        );
    }

    /// A window too small for a modal must not take the TUI down.
    ///
    /// `Clear` walks its area through the buffer's `Index`, which panics with
    /// "index outside of buffer" on the first cell that is not there. So an
    /// overlay asking for more columns than the window has did not draw badly,
    /// it killed the process. Every view is drawn at sizes no modal fits in,
    /// with the two overlays that can appear over any of them turned on.
    #[test]
    fn a_tiny_window_does_not_take_the_tui_down() {
        use ratatui::{backend::TestBackend, Terminal};

        for (w, h) in [(20u16, 8u16), (12, 5), (40, 10), (60, 20)] {
            for idx in 0..App::SIDEBAR_LEN {
                let mut app = App::test_blank();
                app.go_to(App::view_for_idx(idx));
                app.show_event_log = true;
                app.palette.open = true;
                app.log.authors_mode = true;
                // The clone view's two overlays: the host menu, and the
                // modal a running clone reports through. Both are
                // `Clear`ed rects placed from the view's own geometry,
                // which is exactly the shape this test exists to catch.
                app.clone_view.focus = CloneFocus::Platforms;
                app.dashboard.browse = true;
                app.dashboard.browse_paths = vec!["README.md".into(), "src/lib.rs".into()];
                app.rebuild_browse_rows();
                app.clone_view.run = Some(CloneRun {
                    url: "https://example.invalid/o/r.git".into(),
                    dest: "/tmp/r".into(),
                    status: CloneStatus::Starting,
                    cancel: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
                });

                let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
                terminal
                    .draw(|f| crate::tui::ui::render(f, &app))
                    .unwrap_or_else(|e| panic!("{:?} at {w}x{h}: {e}", App::view_for_idx(idx)));
            }
        }
    }
}
