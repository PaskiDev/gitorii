//! The diff view: a patch to read, or the tree of files a snapshot differs in.
//!
//! One pane under the window's own chrome. The key line at the foot is drawn
//! by `render_hint`, like every other view's.

use ratatui::{
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, List, ListItem, ListState, Padding, Paragraph},
    Frame,
};

use crate::snapshot::SnapshotDiffKind;
use crate::tui::app::{App, DiffLine, DiffLineKind, DiffMode};
use crate::tui::theme;

const BG_ADDED: Color = Color::Rgb(20, 50, 20);
const BG_REMOVED: Color = Color::Rgb(50, 15, 15);
const BG_ADDED_HL: Color = Color::Rgb(30, 90, 30);
const BG_REMOVED_HL: Color = Color::Rgb(90, 25, 25);

/// Columns taken by the line number and the space after it.
const GUTTER: usize = 5;

// ── LCS-based character diff ──────────────────────────────────────────────────

fn lcs(a: &[char], b: &[char]) -> Vec<Vec<usize>> {
    let (m, n) = (a.len(), b.len());
    let mut dp = vec![vec![0usize; n + 1]; m + 1];
    for i in 1..=m {
        for j in 1..=n {
            dp[i][j] = if a[i - 1] == b[j - 1] {
                dp[i - 1][j - 1] + 1
            } else {
                dp[i - 1][j].max(dp[i][j - 1])
            };
        }
    }
    dp
}

// Returns (removed_highlights, added_highlights) — bool vecs marking changed chars
fn char_diff(removed: &str, added: &str) -> (Vec<bool>, Vec<bool>) {
    let a: Vec<char> = removed.chars().collect();
    let b: Vec<char> = added.chars().collect();
    let dp = lcs(&a, &b);

    let mut hl_a = vec![true; a.len()];
    let mut hl_b = vec![true; b.len()];

    let mut i = a.len();
    let mut j = b.len();
    while i > 0 && j > 0 {
        if a[i - 1] == b[j - 1] {
            hl_a[i - 1] = false;
            hl_b[j - 1] = false;
            i -= 1;
            j -= 1;
        } else if dp[i - 1][j] >= dp[i][j - 1] {
            i -= 1;
        } else {
            j -= 1;
        }
    }
    (hl_a, hl_b)
}

// ── Render helpers ────────────────────────────────────────────────────────────

/// Tabs become spaces and other control characters go: a terminal cell cannot
/// hold either, and the wrap below has to know how wide the text really is.
fn printable(text: &str) -> String {
    text.replace('\t', "    ")
        .chars()
        .filter(|c| !c.is_control())
        .collect()
}

fn char_width(c: char) -> usize {
    if c.is_ascii() {
        1
    } else {
        Span::raw(c.to_string()).width()
    }
}

/// The changed characters of line `i`, when it is half of a -/+ pair.
fn highlights(lines: &[DiffLine], i: usize) -> Option<Vec<bool>> {
    let kind_at = |j: usize| lines.get(j).map(|l| l.kind);
    match lines[i].kind {
        DiffLineKind::Removed if kind_at(i + 1) == Some(DiffLineKind::Added) => Some(
            char_diff(
                &printable(&lines[i].content),
                &printable(&lines[i + 1].content),
            )
            .0,
        ),
        DiffLineKind::Added if i > 0 && kind_at(i - 1) == Some(DiffLineKind::Removed) => Some(
            char_diff(
                &printable(&lines[i - 1].content),
                &printable(&lines[i].content),
            )
            .1,
        ),
        _ => None,
    }
}

/// One line of the patch as the rows it takes on screen, `max_rows` at most.
///
/// A line wider than the pane carries over under its own text instead of being
/// clipped: the sidebar takes columns the code used to have.
fn rows_of(lines: &[DiffLine], i: usize, width: usize, max_rows: usize) -> Vec<Line<'static>> {
    let line = &lines[i];
    let bold = Modifier::BOLD;
    let (mark, style, hl_bg) = match line.kind {
        DiffLineKind::Header => ("", Style::default().fg(theme::INK).add_modifier(bold), None),
        DiffLineKind::HunkHeader => ("", Style::default().fg(theme::WARN), None),
        DiffLineKind::Added => (
            "+ ",
            Style::default().fg(theme::OK).bg(BG_ADDED),
            Some(BG_ADDED_HL),
        ),
        DiffLineKind::Removed => (
            "- ",
            Style::default().fg(theme::BAD).bg(BG_REMOVED),
            Some(BG_REMOVED_HL),
        ),
        DiffLineKind::Context => ("  ", Style::default().fg(theme::INK_DIM), None),
    };
    let number = match (line.kind, line.line_no) {
        (DiffLineKind::Header | DiffLineKind::HunkHeader, _) | (_, None) => String::new(),
        (_, Some(n)) => n.to_string(),
    };
    let room = width.saturating_sub(GUTTER + mark.len()).max(1);
    let marks = highlights(lines, i).unwrap_or_default();

    let mut rows = Vec::new();
    let mut chars = printable(&line.content)
        .chars()
        .collect::<Vec<_>>()
        .into_iter()
        .enumerate()
        .peekable();
    while rows.len() < max_rows {
        let first = rows.is_empty();
        let mut spans = vec![
            Span::styled(
                format!("{:>4} ", if first { number.as_str() } else { "" }),
                Style::default().fg(theme::INK_FAINT),
            ),
            Span::styled(if first || mark.is_empty() { mark } else { "  " }, style),
        ];
        let mut used = 0;
        let mut chunk = String::new();
        let mut chunk_hl = false;
        let paint = |hl: bool| match hl_bg {
            Some(bg) if hl => style.bg(bg),
            _ => style,
        };
        while let Some((at, c)) = chars.peek().copied() {
            let w = char_width(c);
            if used > 0 && used + w > room {
                break;
            }
            let hl = marks.get(at).copied().unwrap_or(false);
            if hl != chunk_hl && !chunk.is_empty() {
                spans.push(Span::styled(std::mem::take(&mut chunk), paint(chunk_hl)));
            }
            chunk_hl = hl;
            chunk.push(c);
            used += w;
            chars.next();
        }
        spans.push(Span::styled(chunk, paint(chunk_hl)));
        // The wash runs to the edge of the pane, as a selected row's does.
        if hl_bg.is_some() {
            spans.push(Span::styled(" ".repeat(room.saturating_sub(used)), style));
        }
        rows.push(Line::from(spans));
        if chars.peek().is_none() {
            break;
        }
    }
    rows
}

/// The heading row: the panel's name, what is being compared, and `tail` hung
/// off the right edge.
fn render_heading(f: &mut Frame, app: &App, area: Rect, count: Option<usize>, tail: Vec<Span>) {
    let mut spans = vec![Span::raw(" ")];
    spans.extend(theme::panel_title("diff", count, !app.sidebar_focused));
    spans.push(Span::raw("  "));

    let width = |spans: &[Span]| spans.iter().map(|s| s.width()).sum::<usize>();
    let room = (area.width as usize).saturating_sub(width(&spans) + width(&tail) + 3);
    let full = printable(&app.diff.title);
    let mut title = String::new();
    let mut used = 0;
    for c in full.chars() {
        used += char_width(c);
        if used > room {
            title.pop();
            title.push('…');
            break;
        }
        title.push(c);
    }
    spans.push(Span::styled(title, Style::default().fg(theme::INK_DIM)));
    let pad = (area.width as usize).saturating_sub(width(&spans) + width(&tail) + 1);
    spans.push(Span::raw(" ".repeat(pad)));
    spans.extend(tail);
    f.render_widget(Paragraph::new(Line::from(spans)), area);
}

// ── Main render ───────────────────────────────────────────────────────────────

pub fn render(f: &mut Frame, app: &App, area: Rect) {
    let [heading, body] = theme::heading_and_body(area);
    if app.diff.mode == DiffMode::SnapshotTree {
        render_snapshot_tree(f, app, heading, body);
        return;
    }

    let lines = &app.diff.lines;
    let count = |kind| lines.iter().filter(|l| l.kind == kind).count();
    let position = if lines.is_empty() {
        String::new()
    } else {
        format!("  {}/{}", app.diff.scroll + 1, lines.len())
    };
    render_heading(
        f,
        app,
        heading,
        None,
        vec![
            Span::styled(
                format!("+{}", count(DiffLineKind::Added)),
                Style::default().fg(theme::OK),
            ),
            Span::styled(
                format!(" -{}", count(DiffLineKind::Removed)),
                Style::default().fg(theme::BAD),
            ),
            Span::styled(position, Style::default().fg(theme::INK_FAINT)),
        ],
    );

    if lines.is_empty() {
        f.render_widget(
            Paragraph::new(Span::styled(
                " nothing to show",
                Style::default().fg(theme::INK_FAINT),
            )),
            body,
        );
        return;
    }

    // Only what fits is built: a commit can carry thousands of lines.
    let block = Block::default().padding(Padding::new(1, 1, 0, 0));
    let inner = block.inner(body);
    let height = inner.height as usize;
    let mut rows: Vec<Line> = Vec::with_capacity(height);
    for i in app.diff.scroll..lines.len() {
        if rows.len() >= height {
            break;
        }
        rows.extend(rows_of(lines, i, inner.width as usize, height - rows.len()));
    }
    f.render_widget(Paragraph::new(rows).block(block), body);
}

fn render_snapshot_tree(f: &mut Frame, app: &App, heading: Rect, body: Rect) {
    let added = app
        .diff
        .snapshot_files
        .iter()
        .filter(|f| f.kind == SnapshotDiffKind::Added)
        .count();
    let removed = app
        .diff
        .snapshot_files
        .iter()
        .filter(|f| f.kind == SnapshotDiffKind::Removed)
        .count();
    let changed = app
        .diff
        .snapshot_files
        .iter()
        .filter(|f| f.kind == SnapshotDiffKind::Changed || f.kind == SnapshotDiffKind::Binary)
        .count();

    let items: Vec<ListItem> = if app.diff.snapshot_files.is_empty() {
        vec![ListItem::new(Span::styled(
            "no differences from the current worktree",
            Style::default().fg(theme::INK_FAINT),
        ))]
    } else {
        app.diff
            .tree_rows
            .iter()
            .enumerate()
            .map(|(i, row)| {
                let is_sel = i == app.diff.tree_idx;
                let collapsed = app.diff.tree_collapsed.contains(&row.path);
                let kind = app.diff_file_kind(&row.path);
                let mark = if row.is_dir {
                    " "
                } else {
                    kind.map(|k| k.mark()).unwrap_or(" ")
                };
                let mark_color = match kind {
                    Some(SnapshotDiffKind::Added) => theme::OK,
                    Some(SnapshotDiffKind::Removed) => theme::BAD,
                    Some(SnapshotDiffKind::Changed) => theme::WARN,
                    Some(SnapshotDiffKind::Binary) => theme::INK_DIM,
                    None => theme::INK_FAINT,
                };
                let icon = if row.is_dir {
                    if collapsed {
                        "📁"
                    } else {
                        "📂"
                    }
                } else {
                    "📄"
                };
                let mut label = row.name.clone();
                if row.is_dir {
                    let prefix = format!("{}/", row.path);
                    let n = app
                        .diff
                        .snapshot_files
                        .iter()
                        .filter(|f| f.path.starts_with(&prefix) || f.path == row.path)
                        .count();
                    label = format!("{label}/  {n}");
                }
                ListItem::new(Line::from(vec![
                    theme::caret(app, is_sel),
                    Span::styled(
                        format!("{mark} "),
                        Style::default().fg(mark_color).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(row.prefix(), Style::default().fg(theme::INK_FAINT)),
                    Span::styled(format!("{icon} "), Style::default().fg(theme::INK_DIM)),
                    Span::styled(
                        label,
                        Style::default().fg(if is_sel { theme::INK } else { theme::INK_DIM }),
                    ),
                ]))
                .style(if is_sel {
                    Style::default()
                        .bg(theme::selection(app))
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default()
                })
            })
            .collect()
    };

    render_heading(
        f,
        app,
        heading,
        Some(app.diff.snapshot_files.len()),
        vec![
            Span::styled(format!("+{added}"), Style::default().fg(theme::OK)),
            Span::styled(format!(" ~{changed}"), Style::default().fg(theme::WARN)),
            Span::styled(format!(" -{removed}"), Style::default().fg(theme::BAD)),
        ],
    );

    let mut state = ListState::default();
    if !app.diff.tree_rows.is_empty() {
        state.select(Some(app.diff.tree_idx));
    }
    let block = Block::default().padding(Padding::new(1, 1, 0, 0));
    let inner = block.inner(body);
    f.render_stateful_widget(List::new(items).block(block), body, &mut state);
    let first = state.offset();
    app.hits.borrow_mut().rows(
        inner,
        "diff.tree",
        first,
        app.diff.tree_rows.len().saturating_sub(first),
    );
}
