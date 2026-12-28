//! `torii tui` — launch the dashboard (with repo picker fallback).

use anyhow::Result;

pub(crate) fn run() -> Result<()> {
    let current = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    if git2::Repository::discover(&current).is_ok() {
        // Estamos dentro de un repo — abre directamente
        crate::tui::run()?;
    } else {
        // No hay repo — lanza el picker
        use crate::tui::picker::{run_picker, save_workspace, PickerResult};
        match run_picker(&current)? {
            PickerResult::Cancelled => {}
            PickerResult::SingleRepo(path) => {
                std::env::set_current_dir(&path)?;
                crate::tui::run()?;
            }
            PickerResult::Workspace { name, repos } => {
                save_workspace(&name, &repos)?;
                if let Some(first) = repos.first() {
                    std::env::set_current_dir(first)?;
                }
                crate::tui::run_with_workspace(name)?;
            }
            PickerResult::OpenWorkspace(name) => {
                let cfg = crate::workspace::workspace::WorkspaceConfig::load()?;
                if let Some(first) = cfg.get(&name).and_then(|ws| ws.repos.first()) {
                    std::env::set_current_dir(first)?;
                }
                crate::tui::run_with_workspace(name)?;
            }
        }
    }
    Ok(())
}
