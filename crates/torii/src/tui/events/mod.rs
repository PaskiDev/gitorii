use super::app::{
    App, BranchConfirm, CloneFocus, CommitFocus, HistoryConfirm, IssueConfirm, Panel, PrConfirm,
    RemoteConfirm, SnapshotFocus, TagConfirm, View, WorkspaceConfirm, WorkspaceFocus,
};
use crate::error::Result;
use crossterm::event::{self, Event, KeyCode, KeyModifiers};
use std::time::Duration;

mod auth;
mod bisect;
mod branch;
mod clone;
mod commit;
mod config;
mod conflict;
mod history;
mod issue;
mod log;
mod platform;
mod pr;
mod remote;
mod safety;
mod snapshot;
mod stats;
mod submodule;
mod tag;
mod workspace;
mod worktree;
use auth::*;
use bisect::*;
use branch::*;
use clone::*;
pub use commit::COMMIT_TYPES;
use commit::*;
use config::*;
use conflict::*;
use history::*;
use issue::*;
use log::*;
use platform::*;
use pr::*;
use remote::*;
use safety::*;
use snapshot::*;
use stats::*;
use submodule::*;
use tag::*;
use workspace::*;
use worktree::*;

#[allow(dead_code)]
pub enum Action {
    /// Turn the pointer capture on or off; only the loop that owns the
    /// terminal can do it.
    MouseCapture(bool),
    Quit,
    Refresh,
    SidebarUp,
    SidebarDown,
    SidebarEnter,
    StageFile,
    UnstageFile,
    CommitConfirm,
    BranchCheckout,
    BranchDelete,
    BranchCreate,
    BranchPush,
    BranchMerge,
    BranchRebase,
    SnapshotRestore,
    SnapshotCreate,
    SnapshotDelete,
    SnapshotSaveInterval,
    SnapshotDiff,
    OpenDiffFromLog,
    LogCopyHash,
    SyncRun,
    TagPush,
    TagDelete,
    TagCreate,
    HistoryCherryPick,
    HistoryRebase,
    HistoryScan,
    HistoryClean,
    HistoryRemoveFile,
    HistoryRewrite,
    HistoryReauthor,
    HistoryBlame,
    RemoteInfo,
    RemoteFetch,
    RemoteAdd,
    RemoteRemove,
    RemoteRename,
    RemoteEditUrl,
    RemoteOpenBrowser,
    MirrorSync,
    MirrorSyncOne,
    MirrorSyncForce,
    MirrorRemove,
    MirrorRename,
    MirrorAdd,
    MirrorSetPrimary,
    WorkspaceSync,
    WorkspaceSyncOne,
    WorkspaceOpenRepo,
    WorkspaceDelete,
    WorkspaceSave,
    WorkspaceAddRepo,
    WorkspaceRemoveRepo,
    WorkspaceRename,
    PrMerge,
    PrClose,
    PrCreate,
    PrCheckout,
    PrOpenBrowser,
    PrRefresh,
    PrUpdate,
    PrSwitchPlatform,
    PrCreateMulti,
    IssueClose,
    IssueCreate,
    IssueComment,
    IssueOpenBrowser,
    IssueRefresh,
    IssueSwitchPlatform,
    ConfigEdit,
    ConfigSave,
    ConfigToggleScope,
    SettingsToggle,
    SettingsSave,
    /// 0.7.24 — open the currently focused job log in `$PAGER` (or `less`).
    /// Handled in the main loop because the pager replaces the TUI.
    OpenJobLogInPager,
}

pub struct EventHandler;

impl EventHandler {
    pub fn new() -> Self {
        Self
    }

    pub fn next(&mut self, app: &mut App) -> Result<Option<Action>> {
        if !event::poll(Duration::from_millis(200))? {
            return Ok(None);
        }

        // A pointer gesture becomes the keypress it stands for, and then goes
        // through the same handlers, guards and confirmations as the keyboard.
        // Nothing is reachable by click that is not reachable by key.
        let key = match event::read()? {
            Event::Key(key) => key,
            Event::Mouse(mouse) => match mouse_as_key(mouse, app) {
                Some(key) => key,
                None => return Ok(None),
            },
            _ => return Ok(None),
        };

        match Event::Key(key) {
            Event::Key(key) => {
                // The palette owns the keyboard while it is open.
                if app.palette.open {
                    handle_palette(key, app);
                    return Ok(None);
                }
                // So does a conflict prompt: the operation is waiting on it.
                if app.conflict.is_some() {
                    handle_conflict(key, app);
                    return Ok(None);
                }
                // So does the config screen while it is recording a binding —
                // otherwise the key being recorded would also run.
                if app.config_view.capturing.is_some() {
                    handle_capture(key, app);
                    return Ok(None);
                }
                // User-defined keys come before everything else, but the
                // resolver refuses bare letters while a field has focus, so a
                // commit message stays a commit message.
                if app.keymap_consume(crate::tui::keys::Chord::from_event(key)) {
                    return Ok(None);
                }
                // Clear event log when panel is open
                if app.show_event_log
                    && key.code == KeyCode::Char('c')
                    && key.modifiers == KeyModifiers::NONE
                {
                    app.event_log.clear();
                    return Ok(None);
                }
                // Tab cycles focus: sidebar → view panels → sidebar
                if key.code == KeyCode::Tab && key.modifiers == KeyModifiers::NONE {
                    app.tab_cycle();
                    return Ok(None);
                }
                // Repo picker — global, except when typing
                if key.code == KeyCode::Char('W') && key.modifiers == KeyModifiers::SHIFT {
                    if app.repo_picker_open {
                        app.repo_picker_open = false;
                    } else {
                        app.open_repo_picker();
                    }
                    return Ok(None);
                }

                // Repo picker navigation when open
                if app.repo_picker_open {
                    match (key.modifiers, key.code) {
                        (_, KeyCode::Esc) => {
                            app.repo_picker_open = false;
                        }
                        (_, KeyCode::Up) | (_, KeyCode::Char('k')) if app.repo_picker_idx > 0 => {
                            app.repo_picker_idx -= 1;
                        }
                        (_, KeyCode::Down) | (_, KeyCode::Char('j')) => {
                            let max = app.workspace_repo_paths().len().saturating_sub(1);
                            if app.repo_picker_idx < max {
                                app.repo_picker_idx += 1;
                            }
                        }
                        (_, KeyCode::Enter) => {
                            let ws_name = app.active_workspace.clone();
                            let paths = app.workspace_repo_paths();
                            if let Some(path) = paths.get(app.repo_picker_idx) {
                                app.repo_path = path.clone();
                                app.active_workspace = ws_name; // mantener el workspace activo
                                app.repo_picker_open = false;
                                app.refresh().ok();
                                app.go_to(View::Dashboard);
                            }
                        }
                        (KeyModifiers::CONTROL, KeyCode::Char('c')) => {
                            return Ok(Some(Action::Quit))
                        }
                        _ => {}
                    }
                    return Ok(None);
                }

                // e toggles event log from anywhere — except when typing in a text input
                let typing = match app.view {
                    View::Commit => app.commit_view.focus == CommitFocus::Input,
                    View::Snapshot => {
                        matches!(
                            app.snapshot_view.focus,
                            SnapshotFocus::Create | SnapshotFocus::AutoCustom
                        ) || app.snapshot_view.search_mode
                    }
                    View::Log => app.log.search_mode,
                    View::Branch => {
                        app.branch_view.confirm == BranchConfirm::NewBranch
                            || app.branch_view.search_mode
                    }
                    View::Tag => {
                        matches!(
                            app.tag_view.confirm,
                            TagConfirm::CreateName | TagConfirm::CreateMessage
                        ) || app.tag_view.search_mode
                    }
                    View::History => matches!(
                        app.history_view.confirm,
                        HistoryConfirm::Rebase
                            | HistoryConfirm::RemoveFile
                            | HistoryConfirm::RewriteStart
                            | HistoryConfirm::RewriteEnd
                            | HistoryConfirm::ReauthorOld
                            | HistoryConfirm::ReauthorNew
                            | HistoryConfirm::Blame
                    ),
                    View::Remote => matches!(
                        app.remote_view.confirm,
                        RemoteConfirm::AddName
                            | RemoteConfirm::AddUrl
                            | RemoteConfirm::Rename
                            | RemoteConfirm::EditUrl
                            | RemoteConfirm::MirrorRename
                            | RemoteConfirm::MirrorAddPlatform
                            | RemoteConfirm::MirrorAddAccount
                            | RemoteConfirm::MirrorAddRepo
                    ),
                    View::Workspace => matches!(
                        app.workspace_view.confirm,
                        WorkspaceConfirm::SaveMessage | WorkspaceConfirm::AddRepoPath
                    ),
                    View::Pr => matches!(
                        app.pr_view.confirm,
                        PrConfirm::CreateTitle
                            | PrConfirm::CreateDesc
                            | PrConfirm::EditTitle
                            | PrConfirm::EditDesc
                    ),
                    View::Issue => matches!(
                        app.issue_view.confirm,
                        IssueConfirm::CreateTitle
                            | IssueConfirm::CreateDesc
                            | IssueConfirm::Comment
                    ),
                    View::Config => app.config_view.editing,
                    // 0.16.0 — the clone view's three text fields.
                    View::Clone => matches!(
                        app.clone_view.focus,
                        CloneFocus::Filter | CloneFocus::Url | CloneFocus::Dest
                    ),
                    _ => false,
                };
                if key.code == KeyCode::Char('e') && key.modifiers == KeyModifiers::NONE && !typing
                {
                    app.show_event_log = !app.show_event_log;
                    return Ok(None);
                }
                // Sidebar navigation takes priority when focused
                // but pass Enter and action keys to the current view too
                if app.sidebar_focused {
                    let is_nav = matches!(
                        key.code,
                        KeyCode::Up | KeyCode::Down | KeyCode::Char('j') | KeyCode::Char('k')
                    ) && key.modifiers == KeyModifiers::NONE;
                    let is_enter =
                        key.code == KeyCode::Enter && key.modifiers == KeyModifiers::NONE;
                    let is_quit = matches!(key.code, KeyCode::Char('q'))
                        || (key.modifiers == KeyModifiers::CONTROL
                            && key.code == KeyCode::Char('c'));
                    // when typing in an overlay, block sidebar nav entirely
                    if typing {
                        // 0.7.35 bugfix — Commit/Snapshot/Log/Config
                        // were missing from this delegation. Their text
                        // inputs absorbed Char events through the
                        // sidebar-focused path below, but Esc / Enter /
                        // Backspace / arrows fell through to None and
                        // the user was stuck inside the field with no
                        // way to confirm or cancel. Now every view
                        // whose `typing` predicate above can return
                        // true is delegated here too.
                        return Ok(match app.view {
                            View::Commit => handle_commit(key, app),
                            View::Pr => handle_pr(key, app),
                            View::Issue => handle_issue(key, app),
                            View::Branch => handle_branch(key, app),
                            View::Tag => handle_tag(key, app),
                            View::Snapshot => handle_snapshot(key, app),
                            View::Log => handle_log(key, app),
                            View::History => handle_history(key, app),
                            View::Remote | View::Mirror => handle_remote(key, app),
                            View::Workspace => handle_workspace(key, app),
                            View::Config => handle_config(key, app),
                            View::Clone => handle_clone(key, app),
                            _ => None,
                        });
                    }
                    if is_nav || is_enter || is_quit {
                        return Ok(handle_sidebar(key, app));
                    }
                    // Diff and help are left with the same key wherever the
                    // focus is; the sidebar has no use for either.
                    let leaves = match app.view {
                        View::Diff => key.code == KeyCode::Esc,
                        View::Help => matches!(key.code, KeyCode::Esc | KeyCode::Char('?')),
                        _ => false,
                    };
                    if leaves {
                        app.go_back();
                        return Ok(None);
                    }
                    // For action keys, delegate to view handler
                    let view_result = match app.view {
                        View::Log => handle_log(key, app),
                        View::Branch => handle_branch(key, app),
                        View::Tag => handle_tag(key, app),
                        View::History => handle_history(key, app),
                        View::Remote => handle_remote(key, app),
                        View::Mirror => handle_mirror(key, app),
                        View::Snapshot => handle_snapshot(key, app),
                        View::Workspace => handle_workspace(key, app),
                        View::Pr => handle_pr(key, app),
                        View::Issue => handle_issue(key, app),
                        View::Clone => handle_clone(key, app),
                        _ => None,
                    };
                    if view_result.is_some() {
                        return Ok(view_result);
                    }
                    return Ok(handle_sidebar(key, app));
                }
                // Esc always returns focus to sidebar unless the view handles it specially
                if key.code == KeyCode::Esc
                    && key.modifiers == KeyModifiers::NONE
                    && app.repo_picker_open
                {
                    app.repo_picker_open = false;
                    return Ok(None);
                }
                if key.code == KeyCode::Esc && key.modifiers == KeyModifiers::NONE {
                    let handled_by_view = match app.view {
                        View::Dashboard if app.dashboard.browse => {
                            app.leave_files_browse();
                            true
                        }
                        View::Diff => {
                            if app.diff.mode == crate::tui::app::DiffMode::SnapshotFile {
                                app.leave_snapshot_file();
                            } else {
                                app.go_back();
                            }
                            true
                        }
                        View::Help => {
                            app.go_back();
                            true
                        }
                        View::Commit => app.commit_view.focus == CommitFocus::Input,
                        View::Config => app.config_view.editing,
                        View::Settings => false,
                        View::Log => {
                            // Innermost first: the author dropdown sits
                            // over the ops menu's slot and takes the key
                            // before anything under it. Esc reaches this
                            // chain and never `handle_log`, so an overlay
                            // missing from here stays open while the
                            // sidebar takes the focus back.
                            if app.log.authors_mode {
                                app.log.authors_mode = false;
                                true
                            } else if app.log.ops_mode {
                                app.log.ops_mode = false;
                                true
                            } else if app.log.search_mode {
                                app.log.search_mode = false;
                                app.log.search_query.clear();
                                app.log.filtered.clear();
                                true
                            } else if !app.log.selected.is_empty() {
                                // Same order as the rest: Esc undoes the
                                // innermost thing that is open before it
                                // gives the sidebar its focus back.
                                app.log_clear_selection();
                                true
                            } else {
                                false
                            }
                        }
                        View::Branch => {
                            if app.branch_view.search_mode {
                                app.branch_view.search_mode = false;
                                app.branch_view.search_query.clear();
                                app.branch_view.filtered.clear();
                                true
                            } else if app.branch_view.ops_mode {
                                app.branch_view.ops_mode = false;
                                true
                            } else if app.branch_view.confirm != BranchConfirm::None {
                                app.branch_view.confirm = BranchConfirm::None;
                                app.branch_view.new_name.clear();
                                true
                            } else {
                                false
                            }
                        }
                        View::Tag => {
                            if app.tag_view.search_mode {
                                app.tag_view.search_mode = false;
                                app.tag_view.search_query.clear();
                                app.tag_view.filtered.clear();
                                true
                            } else if app.tag_view.ops_mode {
                                app.tag_view.ops_mode = false;
                                true
                            } else if app.tag_view.confirm != TagConfirm::None {
                                app.tag_view.confirm = TagConfirm::None;
                                app.tag_view.new_name.clear();
                                app.tag_view.new_message.clear();
                                true
                            } else {
                                false
                            }
                        }
                        View::History => {
                            if app.history_view.ops_mode {
                                app.history_view.ops_mode = false;
                                true
                            } else if app.history_view.confirm != HistoryConfirm::None {
                                app.history_view.confirm = HistoryConfirm::None;
                                app.history_view.input.clear();
                                app.history_view.input2.clear();
                                // The view is only ever entered to hold a
                                // prompt for the log's ops menu, so
                                // cancelling the prompt goes back to the
                                // log rather than leaving the user on a
                                // status bar missing its search hint.
                                app.view = View::Log;
                                true
                            } else {
                                false
                            }
                        }
                        View::Snapshot => {
                            if app.snapshot_view.ops_mode {
                                app.snapshot_view.ops_mode = false;
                                true
                            } else if app.snapshot_view.search_mode {
                                app.snapshot_view.search_mode = false;
                                app.snapshot_view.search_query.clear();
                                app.snapshot_view.filtered.clear();
                                app.snapshot_view.idx = 0;
                                true
                            } else if app.snapshot_view.focus == SnapshotFocus::AutoCustom {
                                app.snapshot_view.auto_custom_input.clear();
                                app.snapshot_view.auto_custom_error = None;
                                app.snapshot_view.focus = SnapshotFocus::AutoConfig;
                                true
                            } else if app.snapshot_view.focus == SnapshotFocus::AutoConfig {
                                app.snapshot_view.focus = SnapshotFocus::List;
                                true
                            } else {
                                false
                            }
                        }
                        View::Mirror if app.mirror_view.ops_mode => {
                            app.mirror_view.ops_mode = false;
                            true
                        }
                        View::Pr => {
                            if app.pr_view.ops_mode {
                                app.pr_view.ops_mode = false;
                                true
                            } else if app.pr_view.confirm != PrConfirm::None {
                                app.pr_view.confirm = PrConfirm::None;
                                app.pr_view.create_input.clear();
                                true
                            } else {
                                false
                            }
                        }
                        View::Issue => {
                            if app.issue_view.ops_mode {
                                app.issue_view.ops_mode = false;
                                true
                            } else if app.issue_view.confirm != IssueConfirm::None {
                                app.issue_view.confirm = IssueConfirm::None;
                                app.issue_view.create_input.clear();
                                app.issue_view.comment_input.clear();
                                true
                            } else {
                                false
                            }
                        }
                        View::Workspace => {
                            if app.workspace_view.ops_mode {
                                app.workspace_view.ops_mode = false;
                                true
                            } else if app.workspace_view.confirm != WorkspaceConfirm::None {
                                app.workspace_view.confirm = WorkspaceConfirm::None;
                                app.workspace_view.input.clear();
                                true
                            } else if app.workspace_view.focus == WorkspaceFocus::Repos {
                                app.workspace_view.focus = WorkspaceFocus::Workspaces;
                                true
                            } else {
                                false
                            }
                        }
                        View::Remote => {
                            if app.remote_view.ops_mode {
                                app.remote_view.ops_mode = false;
                                true
                            } else if app.remote_view.confirm != RemoteConfirm::None {
                                app.remote_view.confirm = RemoteConfirm::None;
                                app.remote_view.new_name.clear();
                                app.remote_view.new_url.clear();
                                app.remote_view.new_mirror_platform.clear();
                                app.remote_view.new_mirror_account.clear();
                                app.remote_view.new_mirror_repo.clear();
                                app.remote_view.new_mirror_type = 0;
                                true
                            } else {
                                false
                            }
                        }

                        // 0.7.12 — Platform: Esc walks back through the
                        // drill-down (popup → JobLog → JobsOfPipeline →
                        // List, then defers to the global handler which
                        // returns focus to the sidebar).
                        // 0.7.40 — Submodule overlays close on Esc.
                        View::Submodule => {
                            use crate::tui::app::SubmoduleFocus;
                            if app.submodule_view.focus != SubmoduleFocus::List {
                                app.submodule_view.focus = SubmoduleFocus::List;
                                true
                            } else {
                                false
                            }
                        }

                        // 0.7.39 — Worktree overlays close on Esc.
                        View::Worktree => {
                            use crate::tui::app::WorktreeFocus;
                            if app.worktree_view.focus != WorktreeFocus::List {
                                app.worktree_view.focus = WorktreeFocus::List;
                                true
                            } else {
                                false
                            }
                        }

                        // 0.7.33 — Bisect overlays close on Esc; back to list.
                        View::Bisect => {
                            use crate::tui::app::BisectFocus;
                            if app.bisect_view.focus != BisectFocus::List {
                                app.bisect_view.focus = BisectFocus::List;
                                true
                            } else {
                                false
                            }
                        }

                        // 0.7.30 — Auth overlays close on Esc; back to list.
                        // 0.7.32 — also clears the in-flight OAuth modal so
                        // the user can bail out of a polling worker.
                        View::Auth => {
                            use crate::tui::app::AuthFocus;
                            if app.auth_view.focus == AuthFocus::OauthFlow {
                                app.auth_view.oauth_flow = None;
                                app.auth_oauth_rx = None;
                                app.auth_view.focus = AuthFocus::List;
                                true
                            } else if app.auth_view.focus != AuthFocus::List {
                                app.auth_view.focus = AuthFocus::List;
                                true
                            } else {
                                false
                            }
                        }

                        // 0.16.0 — Clone: innermost first, the same way
                        // the log's chain walks its overlays. Over a
                        // running clone Esc asks it to stop rather than
                        // hiding the only thing reporting it; the modal
                        // stays up until the worker answers.
                        View::Clone => {
                            if app.clone_cancel() {
                                true
                            } else if app.clone_view.run.is_some() {
                                app.clone_view.run = None;
                                true
                            } else {
                                match app.clone_view.focus {
                                    CloneFocus::Platforms | CloneFocus::Url => {
                                        app.clone_view.focus = CloneFocus::List;
                                        true
                                    }
                                    CloneFocus::Filter => {
                                        app.clone_view.filter.clear();
                                        app.clone_refilter();
                                        app.clone_view.focus = CloneFocus::List;
                                        true
                                    }
                                    CloneFocus::Dest => {
                                        // Give the field back to the
                                        // deriver: that is what it held
                                        // before the edit started.
                                        app.clone_view.dest_edited = false;
                                        app.clone_sync_dest();
                                        app.clone_view.focus = CloneFocus::List;
                                        true
                                    }
                                    CloneFocus::List => false,
                                }
                            }
                        }

                        View::Platform => {
                            use crate::tui::app::PlatformFocus;
                            match app.platform_view.focus {
                                PlatformFocus::RemotePopup
                                | PlatformFocus::OpsDropdown
                                | PlatformFocus::FilterDropdown => {
                                    app.platform_view.focus = PlatformFocus::List;
                                    true
                                }
                                PlatformFocus::JobLog => {
                                    app.platform_view.focus = PlatformFocus::JobsOfPipeline;
                                    app.platform_view.job_log = None;
                                    true
                                }
                                PlatformFocus::JobsOfPipeline => {
                                    use crate::tui::app::PlatformSubTab;
                                    app.platform_view.focus = PlatformFocus::List;
                                    app.platform_view.active_pipeline_id = None;
                                    app.platform_view.jobs.clear();
                                    app.platform_view.sub_tab = PlatformSubTab::Pipelines;
                                    true
                                }
                                PlatformFocus::List => false,
                            }
                        }

                        _ => false,
                    };
                    if !handled_by_view {
                        app.sidebar_focused = true;
                    }
                    return Ok(None);
                }
                return Ok(match app.view {
                    View::Dashboard => handle_dashboard(key, app),
                    View::Diff => handle_diff(key, app),
                    View::Log => handle_log(key, app),
                    View::Branch => handle_branch(key, app),
                    View::Commit => handle_commit(key, app),
                    View::Snapshot => handle_snapshot(key, app),
                    View::Sync => handle_sync(key, app),
                    View::Tag => handle_tag(key, app),
                    View::History => handle_log(key, app), // fused into Log
                    View::Remote => handle_remote(key, app),
                    View::Mirror => handle_remote(key, app), // fused into Remote
                    View::Workspace => handle_workspace(key, app),
                    View::Pr => handle_pr(key, app),
                    View::Issue => handle_issue(key, app),
                    // 0.7.2: no custom keybinds yet for the four new views;
                    // they're informative and refresh on entry. ↑/↓ etc. are
                    // handled in the generic list navigation block above.
                    View::Worktree => handle_worktree(key, app),
                    View::Submodule => handle_submodule(key, app),
                    View::Bisect => handle_bisect(key, app),
                    View::Safety => handle_safety(key, app),
                    View::Stats => handle_stats(key, app),
                    View::Auth => handle_auth(key, app),
                    // 0.7.12 — unified Platform view.
                    View::Platform => handle_platform(key, app),
                    // 0.16.0 — browse and clone.
                    View::Clone => handle_clone(key, app),
                    View::Config => handle_config(key, app),
                    View::Settings => handle_config(key, app), // fused into Config
                    View::Help => handle_help(key, app),
                });
            }
            Event::Resize(_, _) => {}
            _ => {}
        }

        Ok(None)
    }
}

fn handle_dashboard(key: event::KeyEvent, app: &mut App) -> Option<Action> {
    // Global nav first
    if let Some(a) = handle_global_nav(key, app) {
        return Some(a);
    }

    if app.dashboard.browse {
        match crate::tui::bindings::files_tree().action(key) {
            Some("leave") => app.leave_files_browse(),
            Some("up") => app.files_browse_move_up(),
            Some("down") => app.files_browse_move_down(),
            Some("toggle-fold") => app.files_browse_toggle_fold(),
            Some("fold") => app.files_browse_fold(),
            Some("unfold") => app.files_browse_unfold(),
            Some("refresh") => app.enter_files_browse(),
            _ => {}
        }
        return None;
    }

    match crate::tui::bindings::files().action(key) {
        Some("tree") => app.enter_files_browse(),
        Some("prev-panel") => app.prev_panel(),
        Some("up") => app.move_up(),
        Some("down") => app.move_down(),
        Some("refresh") => return Some(Action::Refresh),
        Some("stage") => match app.dashboard.selected_panel {
            Panel::Unstaged | Panel::Untracked => return Some(Action::StageFile),
            Panel::Staged => return Some(Action::UnstageFile),
            Panel::Log => {}
        },
        Some("diff") => app.go_to(View::Diff),
        _ => {}
    }
    None
}

/// Universal shortcuts available from any view. View-switching is intentionally
/// NOT here — it lives in the sidebar (Tab to focus, j/k navigate, Enter open),
/// freeing every letter for view-local keybindings (e.g. 'g' toggles graph in
/// Log view without jumping to Config).
fn handle_global_nav(key: event::KeyEvent, app: &mut App) -> Option<Action> {
    match (key.modifiers, key.code) {
        (_, KeyCode::Char('q')) | (KeyModifiers::CONTROL, KeyCode::Char('c')) => {
            return Some(Action::Quit)
        }
        (_, KeyCode::Char('?')) => app.go_to(View::Help),
        _ => return None,
    }
    None
}

fn handle_diff(key: event::KeyEvent, app: &mut App) -> Option<Action> {
    use crate::tui::app::DiffMode;
    // The sidebar offers `?` here too, now that it stays on screen.
    if key.code == KeyCode::Char('?') {
        app.go_to(View::Help);
        return None;
    }
    if app.diff.mode == DiffMode::SnapshotTree {
        match (key.modifiers, key.code) {
            (_, KeyCode::Esc) | (_, KeyCode::Char('q')) => app.go_back(),
            (_, KeyCode::Up) | (_, KeyCode::Char('k')) => app.diff_tree_move_up(),
            (_, KeyCode::Down) | (_, KeyCode::Char('j')) => app.diff_tree_move_down(),
            (_, KeyCode::Enter) | (_, KeyCode::Char(' ')) => app.diff_tree_toggle_fold(),
            (_, KeyCode::Left) | (_, KeyCode::Char('h')) | (_, KeyCode::Char('-')) => {
                app.diff_tree_fold()
            }
            (_, KeyCode::Right)
            | (_, KeyCode::Char('l'))
            | (_, KeyCode::Char('+'))
            | (_, KeyCode::Char('=')) => app.diff_tree_unfold(),
            (KeyModifiers::CONTROL, KeyCode::Char('c')) => return Some(Action::Quit),
            _ => {}
        }
        return None;
    }
    if app.diff.mode == DiffMode::SnapshotFile {
        match (key.modifiers, key.code) {
            (_, KeyCode::Esc) | (_, KeyCode::Char('q')) => app.leave_snapshot_file(),
            (_, KeyCode::Up) | (_, KeyCode::Char('k')) => app.diff_scroll_up(),
            (_, KeyCode::Down) | (_, KeyCode::Char('j')) => app.diff_scroll_down(),
            (_, KeyCode::PageUp) => app.diff_page_up(),
            (_, KeyCode::PageDown) => app.diff_page_down(),
            (KeyModifiers::CONTROL, KeyCode::Char('c')) => return Some(Action::Quit),
            _ => {}
        }
        return None;
    }
    match (key.modifiers, key.code) {
        (_, KeyCode::Esc) | (_, KeyCode::Char('q')) => app.go_back(),
        (_, KeyCode::Up) | (_, KeyCode::Char('k')) => app.diff_scroll_up(),
        (_, KeyCode::Down) | (_, KeyCode::Char('j')) => app.diff_scroll_down(),
        (_, KeyCode::PageUp) => app.diff_page_up(),
        (_, KeyCode::PageDown) => app.diff_page_down(),
        (KeyModifiers::CONTROL, KeyCode::Char('c')) => return Some(Action::Quit),
        _ => {}
    }
    None
}

fn handle_sync(key: event::KeyEvent, app: &mut App) -> Option<Action> {
    if let Some(a) = handle_global_nav(key, app) {
        return Some(a);
    }
    match (key.modifiers, key.code) {
        (_, KeyCode::Up) | (_, KeyCode::Char('k')) => app.sync_op_prev(),
        (_, KeyCode::Down) | (_, KeyCode::Char('j')) => app.sync_op_next(),
        (_, KeyCode::Enter) => return Some(Action::SyncRun),
        _ => {}
    }
    None
}

fn handle_sidebar(key: event::KeyEvent, app: &mut App) -> Option<Action> {
    match (key.modifiers, key.code) {
        (_, KeyCode::Up) | (_, KeyCode::Char('k')) => return Some(Action::SidebarUp),
        (_, KeyCode::Down) | (_, KeyCode::Char('j')) => return Some(Action::SidebarDown),
        (_, KeyCode::Enter) => return Some(Action::SidebarEnter),
        (_, KeyCode::Char('?')) => {
            app.go_to(View::Help);
        }
        (_, KeyCode::Char('q')) | (KeyModifiers::CONTROL, KeyCode::Char('c')) => {
            return Some(Action::Quit)
        }
        _ => {}
    }
    None
}

fn handle_help(key: event::KeyEvent, app: &mut App) -> Option<Action> {
    let at = app.help_scroll.get();
    let scroll = |by: isize| app.help_scroll.set(at.saturating_add_signed(by));
    match (key.modifiers, key.code) {
        (_, KeyCode::Esc) | (_, KeyCode::Char('?')) | (_, KeyCode::Char('q')) => app.go_back(),
        (KeyModifiers::CONTROL, KeyCode::Char('c')) => return Some(Action::Quit),
        (_, KeyCode::Up) | (_, KeyCode::Char('k')) => scroll(-1),
        (_, KeyCode::Down) | (_, KeyCode::Char('j')) => scroll(1),
        (_, KeyCode::PageUp) => scroll(-20),
        (_, KeyCode::PageDown) => scroll(20),
        _ => {}
    }
    None
}

/// Keys while the action palette is open. Typing filters; Enter runs.
fn handle_palette(key: event::KeyEvent, app: &mut App) {
    match key.code {
        KeyCode::Esc => app.palette_close(),
        KeyCode::Enter => app.palette_accept(),
        KeyCode::Up => app.palette_move(-1),
        KeyCode::Down => app.palette_move(1),
        KeyCode::Backspace => {
            app.palette.query.pop();
            app.palette.idx = 0;
        }
        KeyCode::Char(c) => {
            app.palette.query.push(c);
            app.palette.idx = 0;
        }
        _ => {}
    }
}

/// Keys while the config screen is recording a binding.
///
/// Every key belongs to the recording, including the ones that normally mean
/// something: that is the only way to put an action on `Tab` or on `q`. Esc is
/// the exception, because a recording with no way out is a trap.
fn handle_capture(key: event::KeyEvent, app: &mut App) {
    use crate::tui::keys::{Binding, Chord};

    if key.code == KeyCode::Esc {
        app.config_view.capturing = None;
        app.config_view.captured.clear();
        return;
    }
    if key.code == KeyCode::Enter && !app.config_view.captured.is_empty() {
        let action = app.config_view.capturing.take().unwrap_or_default();
        let binding = Binding(std::mem::take(&mut app.config_view.captured));
        let displaced = app.keymap.action_for(&binding).map(str::to_string);
        app.keymap.bind(binding.clone(), &action);
        match app.keymap.save() {
            Ok(()) => {
                let mut msg = format!("{} → {binding}", crate::tui::keys::action_label(&action));
                if let Some(old) = displaced.filter(|o| o != &action) {
                    // Say what was taken away: a silent steal is how a user
                    // loses a key they were relying on.
                    msg.push_str(&format!(
                        " (taken from {})",
                        crate::tui::keys::action_label(&old)
                    ));
                }
                app.config_view.status = Some(msg.clone());
                app.log_event(format!("keys: {msg}"), crate::tui::app::EventKind::Success);
            }
            Err(e) => {
                app.config_view.status = Some(format!("could not write keys.toml: {e}"));
                app.log_event(format!("keys: {e}"), crate::tui::app::EventKind::Error);
            }
        }
        return;
    }
    if app.config_view.captured.len() < 3 {
        app.config_view.captured.push(Chord::from_event(key));
    }
}

/// Turn a pointer gesture into the keypress it stands for.
///
/// Everything the pointer can do, the keyboard can already do — so the
/// translation happens here and the rest of the program never learns there is
/// a mouse. A gesture that means nothing where it landed returns `None`
/// rather than a key that would do something else.
fn mouse_as_key(mouse: event::MouseEvent, app: &mut App) -> Option<event::KeyEvent> {
    use crate::tui::hit::Zone;
    use event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEventKind};

    let plain = |code| Some(KeyEvent::new(code, KeyModifiers::NONE));

    match mouse.kind {
        // The wheel drives the list that has focus, whichever that is.
        MouseEventKind::ScrollUp => return plain(KeyCode::Up),
        MouseEventKind::ScrollDown => return plain(KeyCode::Down),
        MouseEventKind::Down(MouseButton::Left) => {}
        _ => return None,
    }

    let zone = app.hits.borrow().at(mouse.column, mouse.row).cloned();
    match zone? {
        Zone::Sidebar(index) => {
            app.sidebar_idx = index;
            app.sidebar_focused = true;
            plain(KeyCode::Enter)
        }
        Zone::Key(key) => key_named(&key),
        Zone::Tab { strip, index } => {
            // A tab strip is numbered on screen, so the click is the digit
            // the user would have typed.
            let digit = char::from_digit(index as u32 + 1, 10)?;
            let _ = strip;
            plain(KeyCode::Char(digit))
        }
        Zone::Row { list, index } => {
            // The first click selects; a second one on the row already
            // selected is the Enter that opens it. That way a stray click
            // never checks out a branch or opens a delete dialog.
            let already = app.selected_row(&list) == Some(index);
            if already {
                plain(KeyCode::Enter)
            } else {
                app.select_row(&list, index);
                None
            }
        }
    }
}

/// The key a hint-line label stands for. Unknown labels do nothing: the foot
/// also prints things like `↑↓/jk`, which is a description, not a button.
fn key_named(label: &str) -> Option<event::KeyEvent> {
    use event::{KeyCode, KeyEvent, KeyModifiers};

    let (code, mods) = match label {
        "Enter" => (KeyCode::Enter, KeyModifiers::NONE),
        "Esc" => (KeyCode::Esc, KeyModifiers::NONE),
        "Tab" => (KeyCode::Tab, KeyModifiers::NONE),
        "Space" | "space" => (KeyCode::Char(' '), KeyModifiers::NONE),
        "↑" => (KeyCode::Up, KeyModifiers::NONE),
        "↓" => (KeyCode::Down, KeyModifiers::NONE),
        "←" => (KeyCode::Left, KeyModifiers::NONE),
        "→" => (KeyCode::Right, KeyModifiers::NONE),
        other => {
            let mut chars = other.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) => (KeyCode::Char(c), KeyModifiers::NONE),
                // `^S` and friends, as the hint line writes them.
                (Some('^'), Some(c)) if other.chars().count() == 2 => {
                    (KeyCode::Char(c.to_ascii_lowercase()), KeyModifiers::CONTROL)
                }
                _ => return None,
            }
        }
    };
    Some(KeyEvent::new(code, mods))
}
