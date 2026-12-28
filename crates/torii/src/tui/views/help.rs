//! The help view: every key, by view.

use ratatui::{
    layout::Rect,
    style::Style,
    text::{Line, Span},
    widgets::{Block, Padding, Paragraph},
    Frame,
};

use crate::tui::app::App;
use crate::tui::theme;

const SECTIONS: &[(&str, &[(&str, &str)])] = &[
    (
        "navigation",
        &[
            ("Tab", "focus sidebar / cycle panels"),
            ("j / ↓", "next item in sidebar"),
            ("k / ↑", "previous item in sidebar"),
            ("Enter", "open selected view"),
            ("Esc", "back / cancel"),
            ("?", "this help screen"),
            ("q / Ctrl+c", "quit"),
        ],
    ),
    (
        "files view",
        &[
            ("Tab / Shift+Tab", "move between panels"),
            ("j / ↓", "move down"),
            ("k / ↑", "move up"),
            ("space", "stage / unstage file"),
            ("d", "open diff for file"),
            ("t", "tree of HEAD — same key, or Esc, comes back"),
            (
                "Enter / space / h l / - +",
                "open or fold a folder in the tree",
            ),
            ("click", "select a row — second click opens a folder"),
            ("r", "refresh"),
        ],
    ),
    (
        "log view",
        &[
            ("j / ↓", "move down"),
            ("k / ↑", "move up"),
            ("o", "ops menu (diff / copy hash / search)"),
            ("space", "pick commits for an op"),
            ("/", "search commits — author:<who> narrows to one"),
            ("A", "authors menu — pick one to filter the log by"),
            ("Esc", "back to files"),
        ],
    ),
    (
        "diff view",
        &[
            ("j / ↓", "scroll down"),
            ("k / ↑", "scroll up"),
            ("PgUp / PgDn", "a page at a time"),
            ("Esc / q", "back"),
        ],
    ),
    (
        "commit view",
        &[
            ("type", "write commit message"),
            ("← →", "move cursor"),
            ("Enter", "confirm commit"),
            ("Esc", "cancel"),
        ],
    ),
    (
        "clone view",
        &[
            ("j / ↓ k / ↑", "move through the repositories"),
            ("p", "host menu — which account to list"),
            ("/", "filter by name or description"),
            ("u", "type or paste a URL instead"),
            ("d", "edit where the clone lands"),
            ("t", "ssh / https"),
            ("r", "ask the host again"),
            ("Enter", "clone it, then open it"),
            ("Esc", "stop a clone that is running"),
        ],
    ),
    (
        "sync view",
        &[
            ("j / ↓", "select operation"),
            ("k / ↑", "select operation"),
            ("Enter", "run selected operation"),
            ("Esc", "cancel"),
        ],
    ),
    (
        "issues view",
        &[
            ("j / ↓ k / ↑", "move through the issues"),
            ("p", "switch which forge the list is from"),
            ("o", "ops — create, comment, browser, close"),
            ("^r", "reload"),
        ],
    ),
];

pub fn render(f: &mut Frame, app: &App, area: Rect) {
    let [heading, body] = theme::heading_and_body(area);
    let block = Block::default().padding(Padding::new(1, 1, 0, 0));
    let height = block.inner(body).height as usize;

    // The key column is as wide as the longest key, so none runs into its
    // description.
    let key_width = SECTIONS
        .iter()
        .flat_map(|(_, binds)| binds.iter())
        .map(|(key, _)| key.chars().count())
        .max()
        .unwrap_or(0);

    let mut lines: Vec<Line> = Vec::new();
    for (section, binds) in SECTIONS {
        if !lines.is_empty() {
            lines.push(Line::from(""));
        }
        lines.push(Line::from(Span::styled(
            *section,
            Style::default().fg(theme::INK_FAINT),
        )));
        for (key, desc) in *binds {
            lines.push(Line::from(vec![
                Span::styled(
                    format!("  {key:<key_width$}  "),
                    Style::default().fg(theme::INK),
                ),
                Span::styled(*desc, Style::default().fg(theme::INK_DIM)),
            ]));
        }
    }

    // Only the frame knows how much fits, so it is the one to stop the scroll
    // at the last page.
    let last = lines.len().saturating_sub(height);
    let scroll = app.help_scroll.get().min(last);
    app.help_scroll.set(scroll);

    let mut title = vec![Span::raw(" ")];
    title.extend(theme::panel_title("keys", None, !app.sidebar_focused));
    if scroll < last {
        title.push(Span::styled(
            "  ↓ more",
            Style::default().fg(theme::INK_FAINT),
        ));
    }
    f.render_widget(Paragraph::new(Line::from(title)), heading);
    let visible: Vec<Line> = lines.into_iter().skip(scroll).take(height).collect();
    f.render_widget(Paragraph::new(visible).block(block), body);
}
