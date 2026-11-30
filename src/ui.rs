use crate::app::{App, AppScreen, Modal, VisibleRow};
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
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(2),
            Constraint::Min(3),
            Constraint::Length(2),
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
    let mode_tag = format!(
        "[{} | {} | {}]",
        app.size_mode.label(),
        app.sort_order.label(),
        app.unit_mode.label()
    );

    let reserved = mode_tag.len() + total_size.len() + total_items.len() + 24;
    let max_path_width = (area.width as usize).saturating_sub(reserved).max(14);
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

    let mut summary_spans = vec![
        Span::styled(" Total: ", Style::default().fg(Color::DarkGray)),
        Span::styled(
            total_size,
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled("  Items: ", Style::default().fg(Color::DarkGray)),
        Span::raw(total_items),
    ];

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
    let header = Paragraph::new(vec![top_line, bottom_line]).block(
        Block::default()
            .borders(Borders::BOTTOM)
            .border_style(Style::default().fg(Color::DarkGray)),
    );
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
            "(empty directory)"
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
    let max_child_size = dir
        .children
        .iter()
        .map(|c| c.size(app.size_mode))
        .max()
        .unwrap_or(0);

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
                let size_str = format_size(child_size, app.unit_mode);
                let mark = if *marked { "*" } else { " " };
                let mark_style = if *marked {
                    Style::default()
                        .fg(Color::Magenta)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(Color::DarkGray)
                };

                let flag = child.flags.badge();
                let flag_style = if child.flags.read_error {
                    Style::default().fg(Color::Red).add_modifier(Modifier::BOLD)
                } else if child.flags.partial_error {
                    Style::default().fg(Color::Yellow)
                } else if child.flags.dataless {
                    Style::default().fg(Color::Blue)
                } else if child.flags.hardlink_dedup {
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
                    let ratio = if max_child_size == 0 {
                        0.0
                    } else {
                        (child_size as f64 / max_child_size as f64).clamp(0.0, 1.0)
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
                        (child_size as f64 / dir_size as f64) * 100.0
                    };
                    spans.push(Span::styled(
                        format!("{pct:5.1}% "),
                        Style::default().fg(Color::DarkGray),
                    ));
                }

                spans.push(Span::styled(format!("{flag} "), flag_style));

                let items_suffix = if show_items_col {
                    format!(" ({})", format_count(child.total_items()))
                } else {
                    String::new()
                };

                let fixed_used = 2
                    + 10
                    + if bar_width > 0 { bar_width + 3 } else { 0 }
                    + if show_pct { 7 } else { 0 }
                    + 2
                    + items_suffix.len();
                let name_budget = width.saturating_sub(fixed_used).max(8);

                let raw_name = child.display_name();
                let display_name = match child.kind {
                    NodeKind::Dir => format!("{raw_name}/"),
                    NodeKind::Symlink => format!("{raw_name}@"),
                    _ => raw_name.into_owned(),
                };
                let clipped_name = right_truncate(&display_name, name_budget);

                let name_style = match child.kind {
                    NodeKind::Dir => Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                    NodeKind::Symlink => Style::default().fg(Color::Magenta),
                    _ => Style::default(),
                };

                spans.push(Span::styled(clipped_name, name_style));
                if !items_suffix.is_empty() {
                    spans.push(Span::styled(
                        items_suffix,
                        Style::default().fg(Color::DarkGray),
                    ));
                }

                ListItem::new(Line::from(spans))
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

fn render_footer(frame: &mut Frame<'_>, area: Rect, app: &App) {
    let top_line = if let Some(msg) = app.active_toast() {
        Line::from(vec![
            Span::styled(" ✓ ", Style::default().fg(Color::Green)),
            Span::styled(msg, Style::default().fg(Color::Green)),
        ])
    } else if app.filter_editing {
        Line::from(Span::styled(
            " Type to filter  |  Enter: apply  |  Esc: clear",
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
        let session_text = if session_parts.is_empty() {
            "Ready — d moves safely to Trash".to_string()
        } else {
            session_parts.join("  |  ")
        };
        Line::from(Span::styled(
            format!(" {session_text}"),
            Style::default().fg(Color::DarkGray),
        ))
    };

    let keys_line = Line::from(Span::styled(
        " ↑↓/jk Move  Enter Open  Space Mark  d Trash  D PermDel  / Filter  s Sort  a Apparent  r Rescan  ? Help  q Quit",
        Style::default().fg(Color::DarkGray),
    ));

    let footer = Paragraph::new(vec![top_line, keys_line]).block(
        Block::default()
            .borders(Borders::TOP)
            .border_style(Style::default().fg(Color::DarkGray)),
    );
    frame.render_widget(footer, area);
}

fn render_modal(frame: &mut Frame<'_>, area: Rect, app: &App, modal: &Modal) {
    match modal {
        Modal::ConfirmTrash { targets } => {
            let box_area = centered_rect(64, 46, area);
            frame.render_widget(Clear, box_area);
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
            let box_area = centered_rect(66, 48, area);
            frame.render_widget(Clear, box_area);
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
            let box_area = centered_rect(68, 44, area);
            frame.render_widget(Clear, box_area);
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
        Modal::Info { lines: info_lines } => {
            let box_area = centered_rect(72, 46, area);
            frame.render_widget(Clear, box_area);
            let mut lines = vec![Line::from("")];
            for (k, v) in info_lines {
                lines.push(Line::from(vec![
                    Span::styled(format!(" {k:<14}: "), Style::default().fg(Color::DarkGray)),
                    Span::raw(v),
                ]));
            }
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                " Press Enter, i, or Esc to close",
                Style::default().fg(Color::DarkGray),
            )));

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
            let box_area = centered_rect(74, 70, area);
            frame.render_widget(Clear, box_area);
            let lines = vec![
                Line::from(""),
                Line::from(Span::styled(
                    " Navigation",
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                )),
                Line::from("   Up/k, Down/j      Move cursor"),
                Line::from("   Enter/Right/l     Enter selected directory"),
                Line::from("   Backspace/Left/h  Return to parent directory"),
                Line::from("   g / G             Jump to top / bottom"),
                Line::from("   PgUp / PgDn       Scroll one page"),
                Line::from(""),
                Line::from(Span::styled(
                    " Actions & Views",
                    Style::default()
                        .fg(Color::Cyan)
                        .add_modifier(Modifier::BOLD),
                )),
                Line::from("   Space             Toggle multi-select mark"),
                Line::from("   d                 Move focused/marked item(s) to Trash"),
                Line::from("   D                 Permanent delete (requires typing 'yes')"),
                Line::from("   /                 Filter current directory (Esc clears)"),
                Line::from("   s                 Cycle sort (Size / Name / Items)"),
                Line::from("   a                 Toggle Disk Usage vs Apparent Size"),
                Line::from("   u                 Toggle IEC (KiB/MiB) vs SI (KB/MB)"),
                Line::from("   c                 Toggle item count column"),
                Line::from("   i                 Show item details"),
                Line::from("   r                 Rescan current directory"),
                Line::from("   q / Ctrl-C        Quit"),
                Line::from(""),
                Line::from(Span::styled(
                    " Flags:  ! unreadable   . child error   C cloud/dataless   H hardlink",
                    Style::default().fg(Color::DarkGray),
                )),
            ];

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
