use crate::app::{App, AppScreen, BrowseView, Modal, ToastKind, VisibleRow};
use crate::delete::DeleteMode;
use crate::scanner::ScanProgress;
use crate::tree::{format_count, format_size, NodeKind};
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::Frame;
use std::time::Duration;

const SPINNER: [&str; 8] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧"];
const STALL_THRESHOLD: Duration = Duration::from_secs(3);

/// Renders the entire application frame.
pub fn render(frame: &mut Frame<'_>, app: &App) {
    let area = frame.area();
    match &app.screen {
        AppScreen::Scanning {
            progress,
            started_at,
            ..
        } => {
            render_scanning(
                frame,
                area,
                app,
                progress,
                started_at.elapsed().as_secs_f64(),
            );
        }
        AppScreen::Browsing => {
            render_browsing(frame, area, app);
            if let Some(modal) = &app.modal {
                render_modal(frame, area, app, modal);
            }
        }
    }
}

fn stall_tip_text() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        "  Tip: check desktop permission prompts (or grant Full Disk Access), or press q and use --exclude."
    }
    #[cfg(not(target_os = "macos"))]
    {
        "  Tip: an unresponsive mount or protected folder may be blocking. Press q to cancel or use --exclude."
    }
}

fn render_scanning(
    frame: &mut Frame<'_>,
    area: Rect,
    app: &App,
    progress: &ScanProgress,
    elapsed_secs: f64,
) {
    let (files, dirs, bytes, errors, current_path) = progress.snapshot();
    let idle = progress.idle_duration();
    let stalled = progress.stalled_dirs(STALL_THRESHOLD);
    let is_stalled = idle >= STALL_THRESHOLD || !stalled.is_empty();

    let spinner = SPINNER[(app.tick_count as usize) % SPINNER.len()];
    let box_height = if is_stalled { 64 } else { 46 };
    let box_area = centered_rect(76, box_height, area);
    frame.render_widget(Clear, box_area);

    let display_path = if current_path.is_empty() {
        app.root_path.to_string_lossy().into_owned()
    } else {
        current_path
    };
    let max_path = box_area.width.saturating_sub(14) as usize;
    let truncated_path = left_truncate(&display_path, max_path.max(12));

    let header_line = if is_stalled {
        Line::from(vec![
            Span::styled(
                " ⚠ ",
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("Scan stalled (no progress for {}s)", idle.as_secs()),
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            ),
        ])
    } else {
        Line::from(vec![
            Span::styled(
                format!(" {spinner} "),
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                "Scanning filesystem...",
                Style::default().add_modifier(Modifier::BOLD),
            ),
        ])
    };

    let mut lines = vec![
        Line::from(""),
        header_line,
        Line::from(""),
        Line::from(vec![
            Span::styled("  Target: ", Style::default().fg(Color::DarkGray)),
            Span::raw(left_truncate(
                &app.root_path.to_string_lossy(),
                max_path.max(12),
            )),
        ]),
        Line::from(vec![
            Span::styled("  Files:  ", Style::default().fg(Color::DarkGray)),
            Span::styled(format_count(files), Style::default().fg(Color::Cyan)),
            Span::styled("    Dirs: ", Style::default().fg(Color::DarkGray)),
            Span::styled(format_count(dirs), Style::default().fg(Color::Cyan)),
        ]),
        Line::from(vec![
            Span::styled("  Size:   ", Style::default().fg(Color::DarkGray)),
            Span::styled(
                format_size(bytes, app.unit_mode),
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("    Elapsed: {elapsed_secs:.1}s"),
                Style::default().fg(Color::DarkGray),
            ),
        ]),
        Line::from(vec![
            Span::styled("  Errors: ", Style::default().fg(Color::DarkGray)),
            Span::styled(
                format_count(errors),
                Style::default().fg(if errors > 0 {
                    Color::Red
                } else {
                    Color::DarkGray
                }),
            ),
        ]),
        Line::from(vec![
            Span::styled("  Path:   ", Style::default().fg(Color::DarkGray)),
            Span::raw(truncated_path),
        ]),
    ];

    if is_stalled {
        lines.push(Line::from(""));
        for (blocked_path, age) in stalled.iter().take(3) {
            let label = format!("  Blocked ({}s): ", age.as_secs());
            let budget = (box_area.width as usize)
                .saturating_sub(label.len() + 3)
                .max(12);
            lines.push(Line::from(vec![
                Span::styled(label, Style::default().fg(Color::Yellow)),
                Span::raw(left_truncate(blocked_path, budget)),
            ]));
        }
        lines.push(Line::from(Span::styled(
            stall_tip_text(),
            Style::default().fg(Color::Yellow),
        )));
    }

    lines.extend([
        Line::from(""),
        Line::from(Span::styled(
            "  Press q or Esc to cancel",
            Style::default().fg(Color::DarkGray),
        )),
    ]);

    let border_color = if is_stalled {
        Color::Yellow
    } else {
        Color::Cyan
    };

    let widget = Paragraph::new(lines)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(" tdu — Turbo Disk Usage ")
                .border_style(Style::default().fg(border_color)),
        )
        .wrap(Wrap { trim: false });
    frame.render_widget(widget, box_area);
}

fn render_browsing(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let (header_h, footer_h) = if area.height >= 8 { (3, 3) } else { (1, 1) };
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(header_h),
            Constraint::Min(1),
            Constraint::Length(footer_h),
        ])
        .split(area);

    render_header(frame, chunks[0], app);
    render_list(frame, chunks[1], app);
    render_footer(frame, chunks[2], app);
}

fn render_header(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let Some(dir) = app.current_dir() else {
        return;
    };

    let current_path = app.current_path().to_string_lossy().into_owned();
    let total_size = format_size(dir.size(app.size_mode), app.unit_mode);
    let total_items = format_count(dir.total_items());
    let view_prefix = match app.view {
        BrowseView::Dir => "",
        BrowseView::TopFiles => "Top Files | ",
        BrowseView::CleanableCaches => "Caches | ",
    };
    let mode_tag = format!(
        "[{view_prefix}{} | {} | {}]",
        app.size_mode.label(),
        app.sort_order.label(),
        app.unit_mode.label()
    );

    let reserved = mode_tag.len() + 12;
    let max_path_width = (area.width as usize).saturating_sub(reserved).max(12);
    let short_path = left_truncate(&current_path, max_path_width);

    let top_line = Line::from(vec![
        Span::styled(
            " tdu ",
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled("│ ", Style::default().fg(Color::DarkGray)),
        Span::styled(short_path, Style::default().add_modifier(Modifier::BOLD)),
        Span::styled("  ", Style::default()),
        Span::styled(mode_tag, Style::default().fg(Color::DarkGray)),
    ]);

    let mut summary_spans = match app.view {
        BrowseView::Dir => vec![
            Span::styled(" Total: ", Style::default().fg(Color::DarkGray)),
            Span::styled(
                total_size,
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("  Items: ", Style::default().fg(Color::DarkGray)),
            Span::raw(total_items),
        ],
        BrowseView::TopFiles => {
            let rows = app.visible_rows();
            let shown_bytes: u64 = rows
                .iter()
                .filter_map(|r| match r {
                    VisibleRow::Flat { flat_index, .. } => app
                        .flat_entries
                        .get(*flat_index)
                        .map(|e| e.size(app.size_mode)),
                    _ => None,
                })
                .sum();
            vec![
                Span::styled(" Top Files: ", Style::default().fg(Color::Cyan)),
                Span::styled(
                    format!(
                        "{} ({})",
                        rows.len(),
                        format_size(shown_bytes, app.unit_mode)
                    ),
                    Style::default()
                        .fg(Color::Yellow)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled("  Scope: ", Style::default().fg(Color::DarkGray)),
                Span::raw(total_size),
            ]
        }
        BrowseView::CleanableCaches => {
            let rows = app.visible_rows();
            let reclaimable_bytes: u64 = rows
                .iter()
                .filter_map(|r| match r {
                    VisibleRow::Flat { flat_index, .. } => app
                        .flat_entries
                        .get(*flat_index)
                        .map(|e| e.size(app.size_mode)),
                    _ => None,
                })
                .sum();
            vec![
                Span::styled(" Cleanable Caches: ", Style::default().fg(Color::Cyan)),
                Span::styled(
                    format!(
                        "{} ({})",
                        rows.len(),
                        format_size(reclaimable_bytes, app.unit_mode)
                    ),
                    Style::default()
                        .fg(Color::Yellow)
                        .add_modifier(Modifier::BOLD),
                ),
            ]
        }
    };

    if !app.selected.is_empty() {
        summary_spans.push(Span::styled(
            "  Selected: ",
            Style::default().fg(Color::DarkGray),
        ));
        summary_spans.push(Span::styled(
            app.selected.len().to_string(),
            Style::default()
                .fg(Color::Magenta)
                .add_modifier(Modifier::BOLD),
        ));
    }

    if app.filter_editing || app.filter.is_some() {
        let query = app.filter.as_deref().unwrap_or("");
        summary_spans.push(Span::styled(
            "  Filter: /",
            Style::default().fg(Color::Cyan),
        ));
        summary_spans.push(Span::styled(
            query,
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ));
        if app.filter_editing {
            summary_spans.push(Span::styled("_", Style::default().fg(Color::Cyan)));
        }
    }

    let bottom_line = Line::from(summary_spans);
    let header = if area.height >= 3 {
        Paragraph::new(vec![top_line, bottom_line]).block(
            Block::default()
                .borders(Borders::BOTTOM)
                .border_style(Style::default().fg(Color::DarkGray)),
        )
    } else {
        Paragraph::new(vec![top_line])
    };
    frame.render_widget(header, area);
}

fn render_list(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let Some(dir) = app.current_dir() else {
        return;
    };

    let rows = app.visible_rows();
    if rows.is_empty() {
        let empty_msg = if app.filter.is_some() {
            "No entries match the current filter. Press Esc to clear."
        } else {
            match app.view {
                BrowseView::Dir => "(empty directory)",
                BrowseView::TopFiles => {
                    "(no files found under this directory — press Esc to return)"
                }
                BrowseView::CleanableCaches => {
                    "(no cleanable build or dependency caches found — press Esc to return)"
                }
            }
        };
        let empty = Paragraph::new(Line::from(Span::styled(
            empty_msg,
            Style::default().fg(Color::DarkGray),
        )))
        .alignment(Alignment::Center);
        frame.render_widget(empty, area);
        return;
    }

    let dir_size = dir.size(app.size_mode);
    let max_entry_size = match app.view {
        BrowseView::Dir => dir
            .children
            .iter()
            .map(|c| c.size(app.size_mode))
            .max()
            .unwrap_or(0),
        BrowseView::TopFiles | BrowseView::CleanableCaches => rows
            .iter()
            .filter_map(|r| match r {
                VisibleRow::Flat { flat_index, .. } => app
                    .flat_entries
                    .get(*flat_index)
                    .map(|e| e.size(app.size_mode)),
                _ => None,
            })
            .max()
            .unwrap_or(0),
    };

    let width = area.width as usize;
    let bar_width: usize = if width >= 95 {
        12
    } else if width >= 65 {
        10
    } else {
        0
    };
    let show_pct = width >= 48;
    let show_items_col = app.show_items && width >= 95;

    let items: Vec<ListItem<'_>> = rows
        .iter()
        .map(|row| match row {
            VisibleRow::ParentDir => {
                let line = Line::from(vec![
                    Span::raw("  "),
                    Span::styled("         ", Style::default()),
                    Span::styled(
                        "../",
                        Style::default()
                            .fg(Color::Cyan)
                            .add_modifier(Modifier::BOLD),
                    ),
                ]);
                ListItem::new(line)
            }
            VisibleRow::Child {
                child_index,
                marked,
            } => {
                let child = &dir.children[*child_index];
                let child_size = child.size(app.size_mode);
                let items_suffix = if show_items_col {
                    format!(" ({})", format_count(child.total_items()))
                } else {
                    String::new()
                };
                let raw_name = child.display_name();
                let display_name = match child.kind {
                    NodeKind::Dir => format!("{raw_name}/"),
                    NodeKind::Symlink => format!("{raw_name}@"),
                    _ => raw_name.into_owned(),
                };
                build_entry_list_item(
                    *marked,
                    child_size,
                    max_entry_size,
                    dir_size,
                    app.unit_mode,
                    child.flags,
                    child.kind,
                    &display_name,
                    false,
                    &items_suffix,
                    width,
                    bar_width,
                    show_pct,
                )
            }
            VisibleRow::Flat { flat_index, marked } => {
                let entry = &app.flat_entries[*flat_index];
                let entry_size = entry.size(app.size_mode);
                let suffix = if width >= 95 {
                    if let Some(cat) = entry.category {
                        if app.show_items {
                            format!(" [{cat}, {}]", format_count(entry.total_items))
                        } else {
                            format!(" [{cat}]")
                        }
                    } else {
                        String::new()
                    }
                } else {
                    String::new()
                };
                build_entry_list_item(
                    *marked,
                    entry_size,
                    max_entry_size,
                    dir_size,
                    app.unit_mode,
                    entry.flags,
                    entry.kind,
                    &entry.rel_path,
                    true,
                    &suffix,
                    width,
                    bar_width,
                    show_pct,
                )
            }
        })
        .collect();

    let mut state = ListState::default();
    state.select(Some(
        app.current_cursor().min(items.len().saturating_sub(1)),
    ));

    let list = List::new(items).highlight_style(Style::default().add_modifier(Modifier::REVERSED));
    frame.render_stateful_widget(list, area, &mut state);
}

#[allow(clippy::too_many_arguments)]
fn build_entry_list_item<'a>(
    marked: bool,
    entry_size: u64,
    max_entry_size: u64,
    dir_size: u64,
    unit_mode: crate::tree::UnitMode,
    flags: crate::tree::NodeFlags,
    kind: NodeKind,
    display_name: &str,
    truncate_left: bool,
    suffix: &str,
    width: usize,
    bar_width: usize,
    show_pct: bool,
) -> ListItem<'a> {
    let size_str = format_size(entry_size, unit_mode);
    let mark = if marked { "*" } else { " " };
    let mark_style = if marked {
        Style::default()
            .fg(Color::Magenta)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::DarkGray)
    };

    let flag = flags.badge();
    let flag_style = if flags.read_error {
        Style::default().fg(Color::Red).add_modifier(Modifier::BOLD)
    } else if flags.partial_error {
        Style::default().fg(Color::Yellow)
    } else if flags.dataless {
        Style::default().fg(Color::Blue)
    } else if flags.hardlink_dedup {
        Style::default().fg(Color::Magenta)
    } else {
        Style::default()
    };

    let mut spans = vec![
        Span::styled(format!("{mark} "), mark_style),
        Span::styled(
            format!("{size_str:>9} "),
            Style::default().fg(Color::Yellow),
        ),
    ];

    if bar_width > 0 {
        let ratio = if max_entry_size == 0 {
            0.0
        } else {
            (entry_size as f64 / max_entry_size as f64).clamp(0.0, 1.0)
        };
        let filled = (ratio * bar_width as f64).round() as usize;
        let empty = bar_width.saturating_sub(filled);
        let bar = format!("[{}{}] ", "#".repeat(filled), ".".repeat(empty));
        spans.push(Span::styled(bar, Style::default().fg(Color::Cyan)));
    }

    if show_pct {
        let pct = if dir_size == 0 {
            0.0
        } else {
            (entry_size as f64 / dir_size as f64) * 100.0
        };
        spans.push(Span::styled(
            format!("{pct:5.1}% "),
            Style::default().fg(Color::DarkGray),
        ));
    }

    spans.push(Span::styled(format!("{flag} "), flag_style));

    let fixed_used = 2
        + 10
        + if bar_width > 0 { bar_width + 3 } else { 0 }
        + if show_pct { 7 } else { 0 }
        + 2
        + suffix.chars().count();
    let name_budget = width.saturating_sub(fixed_used).max(8);

    let clipped_name = if truncate_left {
        left_truncate(display_name, name_budget)
    } else {
        right_truncate(display_name, name_budget)
    };

    let name_style = match kind {
        NodeKind::Dir => Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD),
        NodeKind::Symlink => Style::default().fg(Color::Magenta),
        _ => Style::default(),
    };

    spans.push(Span::styled(clipped_name, name_style));
    if !suffix.is_empty() {
        spans.push(Span::styled(
            suffix.to_string(),
            Style::default().fg(Color::DarkGray),
        ));
    }

    ListItem::new(Line::from(spans))
}

fn render_footer(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let width = area.width as usize;
    let top_line = if let Some((msg, kind)) = app.active_toast() {
        let (prefix, color) = match kind {
            ToastKind::Success => (" ✓ ", Color::Green),
            ToastKind::Warning => (" ⚠ ", Color::Yellow),
        };
        let budget = width.saturating_sub(4).max(8);
        let clipped = truncate_toast(msg, budget);
        Line::from(vec![
            Span::styled(prefix, Style::default().fg(color)),
            Span::styled(clipped, Style::default().fg(color)),
        ])
    } else if app.filter_editing {
        Line::from(Span::styled(
            right_truncate(
                " Type to filter  |  Enter: apply  |  Esc: clear",
                width.max(8),
            ),
            Style::default().fg(Color::Cyan),
        ))
    } else {
        let mut session_parts = Vec::new();
        if app.session_trashed_bytes > 0 {
            session_parts.push(format!(
                "Trashed: {}",
                format_size(app.session_trashed_bytes, app.unit_mode)
            ));
        }
        if app.session_deleted_bytes > 0 {
            session_parts.push(format!(
                "Deleted: {}",
                format_size(app.session_deleted_bytes, app.unit_mode)
            ));
        }
        let session_text = if !session_parts.is_empty() {
            session_parts.join("  |  ")
        } else {
            match app.view {
                BrowseView::Dir => "Ready — y/Y copies abs/rel path, d moves to Trash".to_string(),
                BrowseView::TopFiles => {
                    "Top Files — Enter locates, y/Y copies path, d moves to Trash".to_string()
                }
                BrowseView::CleanableCaches => {
                    "Cleanable Caches — Enter locates folder, Space marks, d moves to Trash"
                        .to_string()
                }
            }
        };
        Line::from(Span::styled(
            right_truncate(&format!(" {session_text}"), width.max(8)),
            Style::default().fg(Color::DarkGray),
        ))
    };

    let keys_line = build_shortcut_line(app, width);

    let footer = if area.height >= 3 {
        Paragraph::new(vec![top_line, keys_line]).block(
            Block::default()
                .borders(Borders::TOP)
                .border_style(Style::default().fg(Color::DarkGray)),
        )
    } else {
        Paragraph::new(vec![keys_line])
    };
    frame.render_widget(footer, area);
}

fn build_shortcut_line(app: &App, width: usize) -> Line<'static> {
    if app.filter_editing {
        const FILTER_TIERS: &[&[(&str, &str)]] = &[
            &[("Enter", "Apply"), ("Esc", "Clear"), ("Bksp", "Edit")],
            &[("Enter", "Apply"), ("Esc", "Clear")],
        ];
        return select_shortcut_tier(FILTER_TIERS, width);
    }

    match app.view {
        BrowseView::Dir => {
            const DIR_TIERS: &[&[(&str, &str)]] = &[
                &[
                    ("↑↓/jk", "Move"),
                    ("Enter", "Open"),
                    ("Space", "Mark"),
                    ("y", "Copy"),
                    ("d", "Trash"),
                    ("/", "Filter"),
                    ("f", "TopFiles"),
                    ("C", "Caches"),
                    ("s", "Sort"),
                    ("r", "Rescan"),
                    ("?", "Help"),
                    ("q", "Quit"),
                ],
                &[
                    ("jk", "Move"),
                    ("Enter", "Open"),
                    ("y", "Copy"),
                    ("d", "Trash"),
                    ("/", "Filter"),
                    ("f", "TopFiles"),
                    ("C", "Caches"),
                    ("?", "Help"),
                    ("q", "Quit"),
                ],
                &[
                    ("jk", "Move"),
                    ("y", "Copy"),
                    ("d", "Trash"),
                    ("/", "Filter"),
                    ("f", "Files"),
                    ("C", "Caches"),
                    ("?", "Help"),
                    ("q", "Quit"),
                ],
                &[
                    ("y", "Copy"),
                    ("d", "Trash"),
                    ("f", "Files"),
                    ("C", "Caches"),
                    ("?", "Help"),
                    ("q", "Quit"),
                ],
                &[("y", "Copy"), ("d", "Trash"), ("?", "Help"), ("q", "Quit")],
            ];
            select_shortcut_tier(DIR_TIERS, width)
        }
        BrowseView::TopFiles | BrowseView::CleanableCaches => {
            const FLAT_TIERS: &[&[(&str, &str)]] = &[
                &[
                    ("↑↓/jk", "Move"),
                    ("Enter", "Locate"),
                    ("Space", "Mark"),
                    ("y", "Copy"),
                    ("d", "Trash"),
                    ("/", "Filter"),
                    ("f", "TopFiles"),
                    ("C", "Caches"),
                    ("Esc", "Back"),
                    ("?", "Help"),
                    ("q", "Quit"),
                ],
                &[
                    ("jk", "Move"),
                    ("Enter", "Locate"),
                    ("y", "Copy"),
                    ("d", "Trash"),
                    ("/", "Filter"),
                    ("Esc", "Back"),
                    ("?", "Help"),
                    ("q", "Quit"),
                ],
                &[
                    ("y", "Copy"),
                    ("d", "Trash"),
                    ("Esc", "Back"),
                    ("?", "Help"),
                    ("q", "Quit"),
                ],
                &[("y", "Copy"), ("Esc", "Back"), ("?", "Help"), ("q", "")],
            ];
            select_shortcut_tier(FLAT_TIERS, width)
        }
    }
}

fn select_shortcut_tier(tiers: &[&[(&'static str, &'static str)]], width: usize) -> Line<'static> {
    let chosen = tiers
        .iter()
        .find(|tier| shortcut_tier_width(tier) <= width)
        .or_else(|| tiers.last())
        .copied()
        .unwrap_or(&[]);

    let key_style = Style::default()
        .fg(Color::Cyan)
        .add_modifier(Modifier::BOLD);
    let label_style = Style::default().fg(Color::DarkGray);

    let mut spans = vec![Span::raw(" ")];
    for (idx, &(key, desc)) in chosen.iter().enumerate() {
        if idx > 0 {
            spans.push(Span::raw("  "));
        }
        spans.push(Span::styled(key, key_style));
        if !desc.is_empty() {
            spans.push(Span::styled(format!(" {desc}"), label_style));
        }
    }
    Line::from(spans)
}

fn shortcut_tier_width(tier: &[(&str, &str)]) -> usize {
    let mut total = 1; // leading space
    for (idx, &(key, desc)) in tier.iter().enumerate() {
        if idx > 0 {
            total += 2;
        }
        total += key.chars().count();
        if !desc.is_empty() {
            total += 1 + desc.chars().count();
        }
    }
    total
}

fn truncate_toast(msg: &str, max_chars: usize) -> String {
    if msg.chars().count() <= max_chars || max_chars <= 2 {
        return msg.to_string();
    }
    if let Some((prefix, rest)) = msg.split_once(": ") {
        let prefix_len = prefix.chars().count() + 2;
        if prefix_len + 6 <= max_chars {
            let tail_budget = max_chars - prefix_len;
            return format!("{prefix}: {}", left_truncate(rest, tail_budget));
        }
    }
    right_truncate(msg, max_chars)
}

fn render_modal(frame: &mut Frame<'_>, area: Rect, app: &App, modal: &Modal) {
    match modal {
        Modal::ConfirmTrash { targets } => {
            let total_bytes: u64 = targets
                .iter()
                .map(|t| match app.size_mode {
                    crate::tree::SizeMode::Disk => t.disk_size,
                    crate::tree::SizeMode::Apparent => t.apparent_size,
                })
                .sum();

            let mut lines = vec![
                Line::from(""),
                Line::from(Span::styled(
                    format!(
                        " Move {} item(s) ({}) to Trash?",
                        targets.len(),
                        format_size(total_bytes, app.unit_mode)
                    ),
                    Style::default()
                        .fg(Color::Yellow)
                        .add_modifier(Modifier::BOLD),
                )),
                Line::from(""),
            ];
            for target in targets.iter().take(5) {
                lines.push(Line::from(format!("  • {}", target.name.to_string_lossy())));
            }
            if targets.len() > 5 {
                lines.push(Line::from(format!("  ...and {} more", targets.len() - 5)));
            }
            lines.extend([
                Line::from(""),
                Line::from(Span::styled(
                    " Items can be restored from your system Trash.",
                    Style::default().fg(Color::Green),
                )),
                Line::from(Span::styled(
                    " Free disk space is reclaimed after emptying Trash.",
                    Style::default().fg(Color::DarkGray),
                )),
                Line::from(""),
                Line::from(Span::styled(
                    " [y / Enter] Move to Trash    [n / Esc] Cancel",
                    Style::default().add_modifier(Modifier::BOLD),
                )),
            ]);

            let box_area = centered_modal(64, 52, lines.len() as u16 + 1, area);
            frame.render_widget(Clear, box_area);
            let widget = Paragraph::new(lines)
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .title(" Confirm Move to Trash ")
                        .border_style(Style::default().fg(Color::Yellow)),
                )
                .wrap(Wrap { trim: false });
            frame.render_widget(widget, box_area);
        }
        Modal::ConfirmPermanent { targets, input } => {
            let total_bytes: u64 = targets
                .iter()
                .map(|t| match app.size_mode {
                    crate::tree::SizeMode::Disk => t.disk_size,
                    crate::tree::SizeMode::Apparent => t.apparent_size,
                })
                .sum();

            let mut lines = vec![
                Line::from(""),
                Line::from(Span::styled(
                    format!(
                        " PERMANENTLY DELETE {} item(s) ({})?",
                        targets.len(),
                        format_size(total_bytes, app.unit_mode)
                    ),
                    Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
                )),
                Line::from(Span::styled(
                    " THIS CANNOT BE UNDONE. Items bypass system Trash.",
                    Style::default().fg(Color::Red),
                )),
                Line::from(""),
            ];
            for target in targets.iter().take(4) {
                lines.push(Line::from(format!("  • {}", target.name.to_string_lossy())));
            }
            if targets.len() > 4 {
                lines.push(Line::from(format!("  ...and {} more", targets.len() - 4)));
            }
            lines.extend([
                Line::from(""),
                Line::from(vec![
                    Span::raw(" Type "),
                    Span::styled(
                        "yes",
                        Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
                    ),
                    Span::raw(" and press Enter to confirm (Esc to cancel): "),
                    Span::styled(
                        format!("{input}_"),
                        Style::default()
                            .fg(Color::Yellow)
                            .add_modifier(Modifier::BOLD),
                    ),
                ]),
            ]);

            let box_area = centered_modal(66, 56, lines.len() as u16 + 1, area);
            frame.render_widget(Clear, box_area);
            let widget = Paragraph::new(lines)
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .title(" WARNING: Permanent Delete ")
                        .border_style(Style::default().fg(Color::Red)),
                )
                .wrap(Wrap { trim: false });
            frame.render_widget(widget, box_area);
        }
        Modal::Deleting {
            mode,
            completed,
            total,
            current_name,
            ..
        } => {
            let box_area = centered_rect(56, 28, area);
            frame.render_widget(Clear, box_area);
            let spinner = SPINNER[(app.tick_count as usize) % SPINNER.len()];
            let verb = match mode {
                DeleteMode::Trash => "Moving to Trash",
                DeleteMode::Permanent => "Deleting permanently",
            };
            let lines = vec![
                Line::from(""),
                Line::from(format!(" {spinner} {verb} ({completed}/{total})...")),
                Line::from(""),
                Line::from(Span::styled(
                    format!("   {current_name}"),
                    Style::default().fg(Color::DarkGray),
                )),
            ];
            let widget = Paragraph::new(lines)
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .title(" Working ")
                        .border_style(Style::default().fg(Color::Yellow)),
                )
                .wrap(Wrap { trim: false });
            frame.render_widget(widget, box_area);
        }
        Modal::Rescanning {
            progress,
            started_at,
            ..
        } => {
            let (files, dirs, bytes, _, _) = progress.snapshot();
            let idle = progress.idle_duration();
            let stalled = progress.stalled_dirs(STALL_THRESHOLD);
            let is_stalled = idle >= STALL_THRESHOLD || !stalled.is_empty();

            let box_height = if is_stalled { 50 } else { 30 };
            let box_area = centered_rect(72, box_height, area);
            frame.render_widget(Clear, box_area);
            let spinner = SPINNER[(app.tick_count as usize) % SPINNER.len()];
            let title_line = if is_stalled {
                Line::from(Span::styled(
                    format!(" ⚠ Rescan stalled (no progress for {}s)...", idle.as_secs()),
                    Style::default()
                        .fg(Color::Yellow)
                        .add_modifier(Modifier::BOLD),
                ))
            } else {
                Line::from(format!(
                    " {spinner} Rescanning current directory ({:.1}s)...",
                    started_at.elapsed().as_secs_f64()
                ))
            };
            let mut lines = vec![
                Line::from(""),
                title_line,
                Line::from(""),
                Line::from(format!(
                    "   Files: {}   Dirs: {}   Size: {}",
                    format_count(files),
                    format_count(dirs),
                    format_size(bytes, app.unit_mode)
                )),
            ];
            if is_stalled {
                lines.push(Line::from(""));
                for (blocked_path, age) in stalled.iter().take(2) {
                    let label = format!("   Blocked ({}s): ", age.as_secs());
                    let budget = (box_area.width as usize)
                        .saturating_sub(label.len() + 3)
                        .max(12);
                    lines.push(Line::from(vec![
                        Span::styled(label, Style::default().fg(Color::Yellow)),
                        Span::raw(left_truncate(blocked_path, budget)),
                    ]));
                }
                lines.push(Line::from(Span::styled(
                    stall_tip_text(),
                    Style::default().fg(Color::Yellow),
                )));
            }
            lines.extend([
                Line::from(""),
                Line::from(Span::styled(
                    "   Press Esc to cancel",
                    Style::default().fg(Color::DarkGray),
                )),
            ]);
            let border_color = if is_stalled {
                Color::Yellow
            } else {
                Color::Cyan
            };
            let widget = Paragraph::new(lines)
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .title(" Rescanning ")
                        .border_style(Style::default().fg(border_color)),
                )
                .wrap(Wrap { trim: false });
            frame.render_widget(widget, box_area);
        }
        Modal::Error {
            title,
            detail,
            suggest_permanent,
        } => {
            let mut lines = vec![Line::from("")];
            for line in detail.lines() {
                lines.push(Line::from(format!(" {line}")));
            }
            lines.push(Line::from(""));
            if *suggest_permanent {
                lines.push(Line::from(Span::styled(
                    " Tip: Press D to permanently delete if Trash is unsupported here.",
                    Style::default().fg(Color::Yellow),
                )));
            }
            lines.push(Line::from(Span::styled(
                " Press Enter or Esc to close",
                Style::default().fg(Color::DarkGray),
            )));

            let box_area = centered_modal(68, 52, lines.len() as u16 + 1, area);
            frame.render_widget(Clear, box_area);
            let widget = Paragraph::new(lines)
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .title(format!(" {title} "))
                        .border_style(Style::default().fg(Color::Red)),
                )
                .wrap(Wrap { trim: false });
            frame.render_widget(widget, box_area);
        }
        Modal::Info {
            lines: info_lines, ..
        } => {
            let mut lines = vec![Line::from("")];
            for (k, v) in info_lines {
                lines.push(Line::from(vec![
                    Span::styled(format!(" {k:<14}: "), Style::default().fg(Color::DarkGray)),
                    Span::raw(v),
                ]));
            }
            lines.push(Line::from(""));
            lines.push(Line::from(vec![
                Span::styled(
                    " [y]",
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(" Copy abs  ", Style::default().fg(Color::DarkGray)),
                Span::styled(
                    "[Y]",
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(" Copy rel  ", Style::default().fg(Color::DarkGray)),
                Span::styled(
                    "[Enter / i / Esc]",
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(" Close", Style::default().fg(Color::DarkGray)),
            ]));

            let box_area = centered_modal(74, 56, lines.len() as u16 + 1, area);
            frame.render_widget(Clear, box_area);
            let widget = Paragraph::new(lines)
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .title(" Item Details ")
                        .border_style(Style::default().fg(Color::Cyan)),
                )
                .wrap(Wrap { trim: false });
            frame.render_widget(widget, box_area);
        }
        Modal::Help => {
            let lines = vec![
                Line::from(Span::styled(
                    " Navigation",
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                )),
                Line::from("   ↑↓ / j k          Move cursor          g / G       Top / bottom"),
                Line::from("   Enter / → / l     Open dir (or locate item in flat views)"),
                Line::from("   Bksp / ← / h      Parent dir / exit flat view   PgUp/PgDn Page"),
                Line::from(""),
                Line::from(Span::styled(
                    " Actions & Discovery",
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                )),
                Line::from("   Space             Toggle multi-select mark (*)"),
                Line::from("   y / Y             Copy absolute / relative path(s) (local + SSH)"),
                Line::from("   d / D             Move to Trash / Permanent delete ('yes')"),
                Line::from("   f                 Toggle Top Files view across subdirs"),
                Line::from("   C                 Toggle Cleanable Caches view (build/deps)"),
                Line::from("   /                 Live filter (Esc clears filter / exits view)"),
                Line::from("   i                 Item details & modified time (y/Y copies path)"),
                Line::from("   r                 Rescan current directory"),
                Line::from(""),
                Line::from(Span::styled(
                    " Display",
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                )),
                Line::from("   s Sort  a Disk/Apparent  u IEC/SI  c Counts  ? Help  q Quit"),
                Line::from(""),
                Line::from(Span::styled(
                    " Flags: ! unreadable  . child error  C cloud/dataless  H hardlink",
                    Style::default().fg(Color::DarkGray),
                )),
            ];

            let box_area = centered_modal(78, 70, lines.len() as u16, area);
            frame.render_widget(Clear, box_area);
            let widget = Paragraph::new(lines)
                .block(
                    Block::default()
                        .borders(Borders::ALL)
                        .title(" tdu Help ")
                        .border_style(Style::default().fg(Color::Cyan)),
                )
                .wrap(Wrap { trim: false });
            frame.render_widget(widget, box_area);
        }
    }
}

fn centered_rect(percent_x: u16, percent_y: u16, area: Rect) -> Rect {
    let vertical = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - percent_y) / 2),
            Constraint::Percentage(percent_y),
            Constraint::Percentage((100 - percent_y) / 2),
        ])
        .split(area);

    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - percent_x) / 2),
            Constraint::Percentage(percent_x),
            Constraint::Percentage((100 - percent_x) / 2),
        ])
        .split(vertical[1])[1]
}

fn centered_modal(percent_x: u16, min_width: u16, content_lines: u16, area: Rect) -> Rect {
    let height = content_lines.saturating_add(2).min(area.height);
    let pct_w = ((area.width as u32 * percent_x as u32) / 100) as u16;
    let width = pct_w.max(min_width).min(area.width);
    let x = area.x + area.width.saturating_sub(width) / 2;
    let y = area.y + area.height.saturating_sub(height) / 2;
    Rect::new(x, y, width, height)
}

fn left_truncate(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars || max_chars <= 2 {
        return text.to_string();
    }
    let tail: String = text.chars().skip(count - (max_chars - 1)).collect();
    format!("…{tail}")
}

fn right_truncate(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars || max_chars <= 2 {
        return text.to_string();
    }
    let head: String = text.chars().take(max_chars - 1).collect();
    format!("{head}…")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::{Node, NodeFlags, SizeMode, UnitMode};
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;
    use std::ffi::OsString;
    use std::path::PathBuf;

    fn sample_app() -> App {
        let child = Node::new(
            OsString::from("sample.bin"),
            4096,
            4096,
            0,
            NodeKind::File,
            NodeFlags::default(),
            Vec::new(),
        );
        let root = Node::new(
            OsString::from("root"),
            4096,
            4096,
            1,
            NodeKind::Dir,
            NodeFlags::default(),
            vec![child],
        );
        App::new_browsing(
            root,
            PathBuf::from("/tmp/root"),
            SizeMode::Disk,
            UnitMode::Binary,
        )
    }

    fn render_to_string(app: &App, width: u16, height: u16) -> String {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).expect("create test terminal");
        terminal
            .draw(|frame| render(frame, app))
            .expect("draw frame");
        let buf = terminal.backend().buffer();
        let mut out = String::new();
        for y in 0..height {
            for x in 0..width {
                out.push_str(buf[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
    }

    #[test]
    fn renders_unclipped_header_and_shortcuts_on_80x24_and_50x24() {
        let app = sample_app();

        for width in [80u16, 50u16] {
            let screen = render_to_string(&app, width, 24);
            assert!(
                screen.contains("Total:"),
                "header summary line clipped at width {width}:\n{screen}"
            );
            assert!(
                screen.contains("y Copy") && screen.contains("? Help") && screen.contains("q Quit"),
                "footer shortcuts clipped at width {width}:\n{screen}"
            );
        }
    }

    #[test]
    fn renders_complete_help_modal_on_80x24() {
        let mut app = sample_app();
        app.modal = Some(Modal::Help);

        let screen = render_to_string(&app, 80, 24);
        assert!(
            screen.contains("Navigation")
                && screen.contains("Copy absolute / relative path(s)")
                && screen.contains("Flags: ! unreadable"),
            "help modal clipped on 80x24:\n{screen}"
        );
    }

    #[test]
    fn renders_info_modal_with_abs_and_rel_copy_hints_on_80x24() {
        let mut app = sample_app();
        app.modal = Some(Modal::Info {
            lines: vec![
                ("Name".to_string(), "sample.bin".to_string()),
                ("Path".to_string(), "/tmp/root/sample.bin".to_string()),
            ],
            path: PathBuf::from("/tmp/root/sample.bin"),
            rel_path: PathBuf::from("sample.bin"),
        });

        let screen = render_to_string(&app, 80, 24);
        assert!(
            screen.contains("[y] Copy abs")
                && screen.contains("[Y] Copy rel")
                && screen.contains("[Enter / i / Esc] Close"),
            "info modal shortcuts clipped on 80x24:\n{screen}"
        );
    }
}
