use crate::delete::{execute_deletes, DeleteEvent, DeleteMode, DeleteOutcome, DeleteTarget};
use crate::discovery::{
    collect_cleanable_caches, collect_top_files, inspect_modified_label, sort_flat_entries,
    FlatEntry, TOP_FILES_LIMIT,
};
use crate::scanner::{scan, ScanConfig, ScanProgress};
use crate::tree::{
    format_count, format_size, resolve_absolute_path, Node, NodeKind, SizeMode, SortOrder, UnitMode,
};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

const TOAST_TTL: Duration = Duration::from_secs(6);

/// Active browsing view inside `AppScreen::Browsing`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowseView {
    Dir,
    TopFiles,
    CleanableCaches,
}

/// Visual severity for footer toast notifications.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    Success,
    Warning,
}

/// Path format copied to the clipboard by `y` / `Y`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum YankMode {
    Absolute,
    Relative,
}

/// Active top-level application screen.
pub enum AppScreen {
    Scanning {
        progress: Arc<ScanProgress>,
        rx: Receiver<Result<Node, String>>,
        started_at: Instant,
    },
    Browsing,
}

/// Modal dialog displayed above the browsing view.
pub enum Modal {
    ConfirmTrash {
        targets: Vec<DeleteTarget>,
    },
    ConfirmPermanent {
        targets: Vec<DeleteTarget>,
        input: String,
    },
    Deleting {
        mode: DeleteMode,
        completed: usize,
        total: usize,
        current_name: String,
        rx: Receiver<DeleteEvent>,
    },
    Rescanning {
        progress: Arc<ScanProgress>,
        rx: Receiver<Result<Node, String>>,
        target_nav_stack: Vec<usize>,
        started_at: Instant,
    },
    Error {
        title: String,
        detail: String,
        suggest_permanent: bool,
    },
    Info {
        lines: Vec<(String, String)>,
        path: PathBuf,
        rel_path: PathBuf,
    },
    Help,
}

/// A visible row in the current directory or discovery list.
#[derive(Debug, Clone)]
pub enum VisibleRow {
    ParentDir,
    Child { child_index: usize, marked: bool },
    Flat { flat_index: usize, marked: bool },
}

/// Core TUI state machine.
pub struct App {
    pub screen: AppScreen,
    pub scan_config: ScanConfig,
    pub root: Option<Node>,
    pub root_path: PathBuf,
    pub nav_stack: Vec<usize>,
    pub cursor_stack: Vec<usize>,
    pub view: BrowseView,
    pub flat_entries: Vec<FlatEntry>,
    pub flat_cursor: usize,
    pub selected: HashSet<usize>,
    pub filter: Option<String>,
    pub filter_editing: bool,
    pub size_mode: SizeMode,
    pub sort_order: SortOrder,
    pub unit_mode: UnitMode,
    pub show_items: bool,
    pub modal: Option<Modal>,
    pub session_trashed_bytes: u64,
    pub session_deleted_bytes: u64,
    pub toast: Option<(String, ToastKind, Instant)>,
    pub tick_count: u64,
    pub should_quit: bool,
    pub exit_error: Option<String>,
    #[cfg(test)]
    pub last_copied: Option<String>,
}

impl App {
    pub fn new_scanning(scan_config: ScanConfig, size_mode: SizeMode, unit_mode: UnitMode) -> Self {
        let root_path = scan_config.root.clone();
        let progress = Arc::new(ScanProgress::new());
        let (tx, rx) = mpsc::channel();
        let worker_cfg = scan_config.clone();
        let worker_progress = Arc::clone(&progress);
        thread::spawn(move || {
            let res = scan(&worker_cfg, worker_progress);
            let _ = tx.send(res);
        });

        Self {
            screen: AppScreen::Scanning {
                progress,
                rx,
                started_at: Instant::now(),
            },
            scan_config,
            root: None,
            root_path,
            nav_stack: Vec::new(),
            cursor_stack: vec![0],
            view: BrowseView::Dir,
            flat_entries: Vec::new(),
            flat_cursor: 0,
            selected: HashSet::new(),
            filter: None,
            filter_editing: false,
            size_mode,
            sort_order: SortOrder::SizeDesc,
            unit_mode,
            show_items: true,
            modal: None,
            session_trashed_bytes: 0,
            session_deleted_bytes: 0,
            toast: None,
            tick_count: 0,
            should_quit: false,
            exit_error: None,
            #[cfg(test)]
            last_copied: None,
        }
    }

    /// Creates an `App` directly in browsing mode (useful for deterministic unit tests).
    #[cfg(test)]
    pub fn new_browsing(
        root: Node,
        root_path: PathBuf,
        size_mode: SizeMode,
        unit_mode: UnitMode,
    ) -> Self {
        let scan_config = ScanConfig {
            root: root_path.clone(),
            same_fs: true,
            excludes: None,
            threads: None,
        };
        Self {
            screen: AppScreen::Browsing,
            scan_config,
            root: Some(root),
            root_path,
            nav_stack: Vec::new(),
            cursor_stack: vec![0],
            view: BrowseView::Dir,
            flat_entries: Vec::new(),
            flat_cursor: 0,
            selected: HashSet::new(),
            filter: None,
            filter_editing: false,
            size_mode,
            sort_order: SortOrder::SizeDesc,
            unit_mode,
            show_items: true,
            modal: None,
            session_trashed_bytes: 0,
            session_deleted_bytes: 0,
            toast: None,
            tick_count: 0,
            should_quit: false,
            exit_error: None,
            last_copied: None,
        }
    }

    pub fn current_cursor(&self) -> usize {
        if self.view == BrowseView::Dir {
            self.cursor_stack.last().copied().unwrap_or(0)
        } else {
            self.flat_cursor
        }
    }

    fn set_current_cursor(&mut self, value: usize) {
        if self.view == BrowseView::Dir {
            if let Some(last) = self.cursor_stack.last_mut() {
                *last = value;
            } else {
                self.cursor_stack.push(value);
            }
        } else {
            self.flat_cursor = value;
        }
    }

    pub fn current_dir(&self) -> Option<&Node> {
        self.root.as_ref()?.resolve_node(&self.nav_stack)
    }

    pub fn current_path(&self) -> PathBuf {
        match &self.root {
            Some(root) => root.resolve_path(&self.root_path, &self.nav_stack),
            None => self.root_path.clone(),
        }
    }

    /// Computes visible rows for the active browsing or discovery view.
    pub fn visible_rows(&self) -> Vec<VisibleRow> {
        let needle = self
            .filter
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_lowercase);

        match self.view {
            BrowseView::Dir => {
                let Some(dir) = self.current_dir() else {
                    return Vec::new();
                };

                let mut rows = Vec::new();
                if !self.nav_stack.is_empty() {
                    rows.push(VisibleRow::ParentDir);
                }

                for (idx, child) in dir.children.iter().enumerate() {
                    if let Some(ref query) = needle {
                        if !child.display_name().to_lowercase().contains(query) {
                            continue;
                        }
                    }
                    rows.push(VisibleRow::Child {
                        child_index: idx,
                        marked: self.selected.contains(&idx),
                    });
                }

                rows
            }
            BrowseView::TopFiles => (0..self.flat_entries.len())
                .map(|idx| VisibleRow::Flat {
                    flat_index: idx,
                    marked: self.selected.contains(&idx),
                })
                .collect(),
            BrowseView::CleanableCaches => {
                let mut rows = Vec::new();
                for (idx, entry) in self.flat_entries.iter().enumerate() {
                    if let Some(ref query) = needle {
                        let matches_path = entry.rel_path.to_lowercase().contains(query);
                        let matches_cat = entry
                            .category
                            .is_some_and(|cat| cat.to_lowercase().contains(query));
                        if !matches_path && !matches_cat {
                            continue;
                        }
                    }
                    rows.push(VisibleRow::Flat {
                        flat_index: idx,
                        marked: self.selected.contains(&idx),
                    });
                }
                rows
            }
        }
    }

    fn clamp_cursor(&mut self) {
        let len = self.visible_rows().len();
        let clamped = if len == 0 {
            0
        } else {
            self.current_cursor().min(len - 1)
        };
        self.set_current_cursor(clamped);
    }

    pub fn set_toast(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), ToastKind::Success, Instant::now()));
    }

    pub fn set_warning_toast(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), ToastKind::Warning, Instant::now()));
    }

    pub fn active_toast(&self) -> Option<(&str, ToastKind)> {
        self.toast.as_ref().and_then(|(msg, kind, at)| {
            if at.elapsed() <= TOAST_TTL {
                Some((msg.as_str(), *kind))
            } else {
                None
            }
        })
    }

    /// Polls background scan, rescan, and delete channels.
    pub fn on_tick(&mut self) {
        self.tick_count = self.tick_count.wrapping_add(1);

        if let Some((_, _, at)) = &self.toast {
            if at.elapsed() > TOAST_TTL {
                self.toast = None;
            }
        }

        if let AppScreen::Scanning { rx, .. } = &self.screen {
            if let Ok(result) = rx.try_recv() {
                match result {
                    Ok(mut root) => {
                        root.sort_children(self.sort_order, self.size_mode);
                        self.root = Some(root);
                        self.screen = AppScreen::Browsing;
                        self.clamp_cursor();
                    }
                    Err(err) => {
                        if err == "Scan cancelled" {
                            self.should_quit = true;
                        } else {
                            self.exit_error = Some(err);
                            self.should_quit = true;
                        }
                    }
                }
                return;
            }
        }

        let mut finished_delete: Option<DeleteOutcome> = None;
        let mut rescan_result: Option<(Vec<usize>, Result<Node, String>)> = None;

        if let Some(modal) = &mut self.modal {
            match modal {
                Modal::Deleting {
                    completed,
                    total,
                    current_name,
                    rx,
                    ..
                } => {
                    while let Ok(evt) = rx.try_recv() {
                        match evt {
                            DeleteEvent::Progress {
                                completed: c,
                                total: t,
                                current_name: name,
                            } => {
                                *completed = c;
                                *total = t;
                                *current_name = name;
                            }
                            DeleteEvent::Finished(outcome) => {
                                finished_delete = Some(outcome);
                                break;
                            }
                        }
                    }
                }
                Modal::Rescanning {
                    rx,
                    target_nav_stack,
                    ..
                } => {
                    if let Ok(res) = rx.try_recv() {
                        rescan_result = Some((target_nav_stack.clone(), res));
                    }
                }
                _ => {}
            }
        }

        if let Some(outcome) = finished_delete {
            self.apply_delete_outcome(outcome);
        }

        if let Some((target_nav, res)) = rescan_result {
            self.modal = None;
            match res {
                Ok(mut rescanned) => {
                    Self::sort_subtree(&mut rescanned, self.sort_order, self.size_mode);
                    if let Some(root) = &mut self.root {
                        root.replace_subtree(&target_nav, rescanned);
                    }
                    self.selected.clear();
                    if self.view != BrowseView::Dir {
                        self.rebuild_flat_entries();
                    } else {
                        self.clamp_cursor();
                    }
                    self.set_toast("Directory rescanned");
                }
                Err(err) => {
                    if err != "Scan cancelled" {
                        self.modal = Some(Modal::Error {
                            title: "Rescan Failed".to_string(),
                            detail: err,
                            suggest_permanent: false,
                        });
                    }
                }
            }
        }
    }

    fn apply_delete_outcome(&mut self, outcome: DeleteOutcome) {
        self.modal = None;

        if !outcome.succeeded_tree_paths.is_empty() {
            let count = outcome.succeeded_tree_paths.len();
            if let Some(root) = &mut self.root {
                root.remove_paths(&outcome.succeeded_tree_paths);
            }
            self.selected.clear();
            if self.view != BrowseView::Dir {
                self.rebuild_flat_entries();
            } else {
                self.clamp_cursor();
            }

            let removed_bytes = match self.size_mode {
                SizeMode::Disk => outcome.succeeded_disk_bytes,
                SizeMode::Apparent => outcome.succeeded_apparent_bytes,
            };
            let formatted = format_size(removed_bytes, self.unit_mode);
            let item_word = if count == 1 { "item" } else { "items" };

            match outcome.mode {
                DeleteMode::Trash => {
                    self.session_trashed_bytes =
                        self.session_trashed_bytes.saturating_add(removed_bytes);
                    self.set_toast(format!(
                        "Moved {count} {item_word} ({formatted}) to Trash — empty Trash to reclaim space"
                    ));
                }
                DeleteMode::Permanent => {
                    self.session_deleted_bytes =
                        self.session_deleted_bytes.saturating_add(removed_bytes);
                    self.set_toast(format!(
                        "Permanently deleted {count} {item_word} ({formatted})"
                    ));
                }
            }
        }

        if !outcome.failures.is_empty() {
            let mut detail_lines = Vec::new();
            for (name, err) in outcome.failures.iter().take(4) {
                detail_lines.push(format!("{name}: {err}"));
            }
            if outcome.failures.len() > 4 {
                detail_lines.push(format!("...and {} more", outcome.failures.len() - 4));
            }
            self.modal = Some(Modal::Error {
                title: if outcome.mode == DeleteMode::Trash {
                    "Could Not Move to Trash".to_string()
                } else {
                    "Delete Failed".to_string()
                },
                detail: detail_lines.join("\n"),
                suggest_permanent: outcome.mode == DeleteMode::Trash,
            });
        }
    }

    /// Handles a key event and returns `true` when state changed.
    pub fn handle_key(&mut self, key: KeyEvent, page_size: usize) {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.request_cancel_or_quit();
            return;
        }

        if let AppScreen::Scanning { progress, .. } = &self.screen {
            if matches!(key.code, KeyCode::Char('q') | KeyCode::Esc) {
                progress.cancel();
                self.should_quit = true;
            }
            return;
        }

        if self.modal.is_some() {
            self.handle_modal_key(key);
            return;
        }

        if self.filter_editing {
            self.handle_filter_key(key);
            return;
        }

        match key.code {
            KeyCode::Char('q') => self.should_quit = true,
            KeyCode::Up | KeyCode::Char('k') => self.move_cursor(-1),
            KeyCode::Down | KeyCode::Char('j') => self.move_cursor(1),
            KeyCode::PageUp => self.move_cursor(-(page_size.max(1) as isize)),
            KeyCode::PageDown => self.move_cursor(page_size.max(1) as isize),
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.move_cursor(-(page_size.max(1) as isize));
            }
            KeyCode::Char('d') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.move_cursor(page_size.max(1) as isize);
            }
            KeyCode::Home | KeyCode::Char('g') => {
                self.set_current_cursor(0);
            }
            KeyCode::End | KeyCode::Char('G') => {
                let len = self.visible_rows().len();
                if len > 0 {
                    self.set_current_cursor(len - 1);
                }
            }
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => {
                if self.view != BrowseView::Dir {
                    self.locate_selected_flat_entry();
                } else {
                    self.enter_selected();
                }
            }
            KeyCode::Backspace | KeyCode::Left | KeyCode::Char('h') => {
                if self.view != BrowseView::Dir {
                    self.exit_flat_view();
                } else {
                    self.go_parent();
                }
            }
            KeyCode::Char(' ') => self.toggle_selection(),
            KeyCode::Char('y') => self.yank_paths(YankMode::Absolute),
            KeyCode::Char('Y') => self.yank_paths(YankMode::Relative),
            KeyCode::Char('f') => self.toggle_flat_view(BrowseView::TopFiles),
            KeyCode::Char('C') => self.toggle_flat_view(BrowseView::CleanableCaches),
            KeyCode::Char('d') => self.prompt_delete(DeleteMode::Trash),
            KeyCode::Char('D') => self.prompt_delete(DeleteMode::Permanent),
            KeyCode::Char('/') => {
                self.filter_editing = true;
                if self.filter.is_none() {
                    self.filter = Some(String::new());
                }
            }
            KeyCode::Esc => {
                if self.filter.is_some() {
                    self.filter = None;
                    self.selected.clear();
                    if self.view == BrowseView::TopFiles {
                        self.rebuild_flat_entries();
                    } else {
                        self.clamp_cursor();
                    }
                } else if self.view != BrowseView::Dir {
                    self.exit_flat_view();
                }
            }
            KeyCode::Char('s') => self.cycle_sort(),
            KeyCode::Char('a') => self.toggle_size_mode(),
            KeyCode::Char('u') => self.toggle_unit_mode(),
            KeyCode::Char('c') => self.show_items = !self.show_items,
            KeyCode::Char('i') => self.open_info_modal(),
            KeyCode::Char('r') => self.start_rescan(),
            KeyCode::Char('?') => self.modal = Some(Modal::Help),
            _ => {}
        }
    }

    fn request_cancel_or_quit(&mut self) {
        match &self.screen {
            AppScreen::Scanning { progress, .. } => {
                progress.cancel();
                self.should_quit = true;
            }
            AppScreen::Browsing => {
                if let Some(Modal::Rescanning { progress, .. }) = &self.modal {
                    progress.cancel();
                }
                self.should_quit = true;
            }
        }
    }

    fn handle_filter_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Enter => {
                self.filter_editing = false;
                if self
                    .filter
                    .as_deref()
                    .map(|s| s.trim().is_empty())
                    .unwrap_or(false)
                {
                    self.filter = None;
                }
                self.selected.clear();
                if self.view == BrowseView::TopFiles {
                    self.rebuild_flat_entries();
                } else {
                    self.clamp_cursor();
                }
            }
            KeyCode::Esc => {
                self.filter_editing = false;
                self.filter = None;
                self.selected.clear();
                if self.view == BrowseView::TopFiles {
                    self.rebuild_flat_entries();
                } else {
                    self.clamp_cursor();
                }
            }
            KeyCode::Backspace => {
                if let Some(ref mut f) = self.filter {
                    f.pop();
                }
                self.selected.clear();
                if self.view == BrowseView::TopFiles {
                    self.rebuild_flat_entries();
                }
                self.set_current_cursor(0);
            }
            KeyCode::Char(c) => {
                let buf = self.filter.get_or_insert_with(String::new);
                buf.push(c);
                self.selected.clear();
                if self.view == BrowseView::TopFiles {
                    self.rebuild_flat_entries();
                }
                self.set_current_cursor(0);
            }
            _ => {}
        }
    }

    fn handle_modal_key(&mut self, key: KeyEvent) {
        let Some(modal) = self.modal.take() else {
            return;
        };

        match modal {
            Modal::ConfirmTrash { targets } => match key.code {
                KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
                    self.spawn_delete(targets, DeleteMode::Trash);
                }
                KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc | KeyCode::Char('q') => {}
                _ => {
                    self.modal = Some(Modal::ConfirmTrash { targets });
                }
            },
            Modal::ConfirmPermanent { targets, mut input } => match key.code {
                KeyCode::Esc => {}
                KeyCode::Enter => {
                    if input.trim() == "yes" {
                        self.spawn_delete(targets, DeleteMode::Permanent);
                    } else {
                        self.modal = Some(Modal::ConfirmPermanent { targets, input });
                    }
                }
                KeyCode::Backspace => {
                    input.pop();
                    self.modal = Some(Modal::ConfirmPermanent { targets, input });
                }
                KeyCode::Char(c) => {
                    if input.len() < 16 {
                        input.push(c);
                    }
                    self.modal = Some(Modal::ConfirmPermanent { targets, input });
                }
                _ => {
                    self.modal = Some(Modal::ConfirmPermanent { targets, input });
                }
            },
            Modal::Deleting { .. } => {
                // Wait for worker completion; Ctrl-C is handled above.
                self.modal = Some(modal);
            }
            Modal::Rescanning {
                progress,
                rx,
                target_nav_stack,
                started_at,
            } => {
                if matches!(key.code, KeyCode::Esc | KeyCode::Char('q')) {
                    progress.cancel();
                } else {
                    self.modal = Some(Modal::Rescanning {
                        progress,
                        rx,
                        target_nav_stack,
                        started_at,
                    });
                }
            }
            Modal::Error {
                title,
                detail,
                suggest_permanent,
            } => match key.code {
                KeyCode::Char('D') if suggest_permanent => {
                    self.prompt_delete(DeleteMode::Permanent);
                }
                KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') | KeyCode::Char(' ') => {}
                _ => {
                    self.modal = Some(Modal::Error {
                        title,
                        detail,
                        suggest_permanent,
                    });
                }
            },
            Modal::Info {
                lines,
                path,
                rel_path,
            } => match key.code {
                KeyCode::Char('y') => {
                    self.copy_paths_to_clipboard(&[path], false, YankMode::Absolute);
                }
                KeyCode::Char('Y') => {
                    self.copy_paths_to_clipboard(&[rel_path], false, YankMode::Relative);
                }
                KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') | KeyCode::Char('i') => {}
                _ => {
                    self.modal = Some(Modal::Info {
                        lines,
                        path,
                        rel_path,
                    });
                }
            },
            Modal::Help => {
                if !matches!(
                    key.code,
                    KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') | KeyCode::Char('?')
                ) {
                    self.modal = Some(Modal::Help);
                }
            }
        }
    }

    fn move_cursor(&mut self, delta: isize) {
        let len = self.visible_rows().len();
        if len == 0 {
            self.set_current_cursor(0);
            return;
        }
        let cur = self.current_cursor() as isize;
        let next = (cur + delta).clamp(0, (len - 1) as isize) as usize;
        self.set_current_cursor(next);
    }

    fn enter_selected(&mut self) {
        let rows = self.visible_rows();
        let Some(row) = rows.get(self.current_cursor()).cloned() else {
            return;
        };

        match row {
            VisibleRow::ParentDir => self.go_parent(),
            VisibleRow::Child { child_index, .. } => {
                let is_dir = self
                    .current_dir()
                    .and_then(|dir| dir.children.get(child_index))
                    .map(|node| node.is_dir())
                    .unwrap_or(false);
                if !is_dir {
                    return;
                }
                self.nav_stack.push(child_index);
                self.cursor_stack.push(0);
                self.selected.clear();
                self.filter = None;
                self.filter_editing = false;
                self.resort_current_dir();
                self.clamp_cursor();
            }
            VisibleRow::Flat { .. } => {}
        }
    }

    fn go_parent(&mut self) {
        if self.nav_stack.is_empty() {
            return;
        }
        self.nav_stack.pop();
        if self.cursor_stack.len() > 1 {
            self.cursor_stack.pop();
        }
        self.selected.clear();
        self.filter = None;
        self.filter_editing = false;
        self.resort_current_dir();
        self.clamp_cursor();
    }

    fn toggle_selection(&mut self) {
        let rows = self.visible_rows();
        let Some(row) = rows.get(self.current_cursor()).cloned() else {
            return;
        };
        match row {
            VisibleRow::Child { child_index, .. } => {
                if !self.selected.remove(&child_index) {
                    self.selected.insert(child_index);
                }
                self.move_cursor(1);
            }
            VisibleRow::Flat { flat_index, .. } => {
                if !self.selected.remove(&flat_index) {
                    self.selected.insert(flat_index);
                }
                self.move_cursor(1);
            }
            VisibleRow::ParentDir => {}
        }
    }

    fn toggle_flat_view(&mut self, target: BrowseView) {
        if self.view == target {
            self.exit_flat_view();
            return;
        }
        self.view = target;
        self.flat_cursor = 0;
        self.selected.clear();
        self.filter = None;
        self.filter_editing = false;
        self.rebuild_flat_entries();
    }

    fn exit_flat_view(&mut self) {
        self.view = BrowseView::Dir;
        self.flat_entries.clear();
        self.flat_cursor = 0;
        self.selected.clear();
        self.filter = None;
        self.filter_editing = false;
        self.resort_current_dir();
        self.clamp_cursor();
    }

    fn rebuild_flat_entries(&mut self) {
        match self.view {
            BrowseView::Dir => {
                self.flat_entries.clear();
            }
            BrowseView::TopFiles => {
                let base_path = self.current_path();
                self.flat_entries = match self.current_dir() {
                    Some(dir) => collect_top_files(
                        dir,
                        &self.nav_stack,
                        &base_path,
                        self.size_mode,
                        self.sort_order,
                        self.filter.as_deref(),
                        TOP_FILES_LIMIT,
                    ),
                    None => Vec::new(),
                };
            }
            BrowseView::CleanableCaches => {
                let base_path = self.current_path();
                self.flat_entries = match self.current_dir() {
                    Some(dir) => collect_cleanable_caches(
                        dir,
                        &self.nav_stack,
                        &base_path,
                        self.size_mode,
                        self.sort_order,
                    ),
                    None => Vec::new(),
                };
            }
        }
        self.clamp_cursor();
    }

    fn locate_selected_flat_entry(&mut self) {
        let rows = self.visible_rows();
        let Some(VisibleRow::Flat { flat_index, .. }) = rows.get(self.current_cursor()).cloned()
        else {
            return;
        };
        let Some(entry) = self.flat_entries.get(flat_index) else {
            return;
        };
        if entry.tree_path.is_empty() {
            return;
        }

        let parent_stack = entry.tree_path[..entry.tree_path.len() - 1].to_vec();
        let target_child_idx = entry.tree_path[entry.tree_path.len() - 1];
        let Some(target_name) = self
            .root
            .as_ref()
            .and_then(|root| root.resolve_node(&parent_stack))
            .and_then(|dir| dir.children.get(target_child_idx))
            .map(|child| child.name.to_os_string())
        else {
            return;
        };

        self.view = BrowseView::Dir;
        self.flat_entries.clear();
        self.flat_cursor = 0;
        self.selected.clear();
        self.filter = None;
        self.filter_editing = false;

        self.nav_stack = parent_stack.clone();
        let mut new_cursors = Vec::with_capacity(parent_stack.len() + 1);
        for (depth, &idx) in parent_stack.iter().enumerate() {
            new_cursors.push(idx + usize::from(depth > 0));
        }
        new_cursors.push(0);
        self.cursor_stack = new_cursors;

        self.resort_current_dir();
        let dir_rows = self.visible_rows();
        if let Some(dir) = self.current_dir() {
            if let Some(row_pos) = dir_rows.iter().position(|row| match row {
                VisibleRow::Child { child_index, .. } => dir
                    .children
                    .get(*child_index)
                    .is_some_and(|c| c.name.as_ref() == target_name.as_os_str()),
                _ => false,
            }) {
                self.set_current_cursor(row_pos);
            }
        }
        self.clamp_cursor();
    }

    fn yank_paths(&mut self, mode: YankMode) {
        let (paths, is_current_dir_fallback) = match self.view {
            BrowseView::Dir => {
                let parent_path = self.current_path();
                if !self.selected.is_empty() {
                    let Some(root) = self.root.as_ref() else {
                        return;
                    };
                    let Some(dir) = self.current_dir() else {
                        return;
                    };
                    let mut indices: Vec<usize> = self.selected.iter().copied().collect();
                    indices.sort_unstable();
                    indices.retain(|&idx| idx < dir.children.len());
                    let list = indices
                        .into_iter()
                        .map(|idx| match mode {
                            YankMode::Absolute => parent_path.join(&*dir.children[idx].name),
                            YankMode::Relative => {
                                let mut tree_path = Vec::with_capacity(self.nav_stack.len() + 1);
                                tree_path.extend_from_slice(&self.nav_stack);
                                tree_path.push(idx);
                                root.resolve_relative_path(&tree_path)
                            }
                        })
                        .collect();
                    (list, false)
                } else {
                    let rows = self.visible_rows();
                    match rows.get(self.current_cursor()) {
                        Some(VisibleRow::Child { child_index, .. }) => {
                            let Some(root) = self.root.as_ref() else {
                                return;
                            };
                            let Some(child) = self
                                .current_dir()
                                .and_then(|d| d.children.get(*child_index))
                            else {
                                return;
                            };
                            let target = match mode {
                                YankMode::Absolute => parent_path.join(&*child.name),
                                YankMode::Relative => {
                                    let mut tree_path =
                                        Vec::with_capacity(self.nav_stack.len() + 1);
                                    tree_path.extend_from_slice(&self.nav_stack);
                                    tree_path.push(*child_index);
                                    root.resolve_relative_path(&tree_path)
                                }
                            };
                            (vec![target], false)
                        }
                        Some(VisibleRow::ParentDir) | None => {
                            let is_dir_fallback = match self.current_dir() {
                                Some(node) => node.is_dir(),
                                None => true,
                            };
                            let target = match mode {
                                YankMode::Absolute => parent_path,
                                YankMode::Relative => self.root.as_ref().map_or_else(
                                    || PathBuf::from("."),
                                    |root| root.resolve_relative_path(&self.nav_stack),
                                ),
                            };
                            (vec![target], is_dir_fallback)
                        }
                        Some(VisibleRow::Flat { .. }) => return,
                    }
                }
            }
            BrowseView::TopFiles | BrowseView::CleanableCaches => {
                let Some(root) = self.root.as_ref() else {
                    return;
                };
                if !self.selected.is_empty() {
                    let mut indices: Vec<usize> = self.selected.iter().copied().collect();
                    indices.sort_unstable();
                    indices.retain(|&idx| idx < self.flat_entries.len());
                    let list = indices
                        .into_iter()
                        .map(|idx| match mode {
                            YankMode::Absolute => self.flat_entries[idx].full_path.clone(),
                            YankMode::Relative => {
                                root.resolve_relative_path(&self.flat_entries[idx].tree_path)
                            }
                        })
                        .collect();
                    (list, false)
                } else {
                    let rows = self.visible_rows();
                    match rows.get(self.current_cursor()) {
                        Some(VisibleRow::Flat { flat_index, .. }) => {
                            let Some(entry) = self.flat_entries.get(*flat_index) else {
                                return;
                            };
                            let target = match mode {
                                YankMode::Absolute => entry.full_path.clone(),
                                YankMode::Relative => root.resolve_relative_path(&entry.tree_path),
                            };
                            (vec![target], false)
                        }
                        _ => {
                            self.set_warning_toast("Nothing selected to copy");
                            return;
                        }
                    }
                }
            }
        };

        if paths.is_empty() {
            self.set_warning_toast("Nothing selected to copy");
            return;
        }

        self.copy_paths_to_clipboard(&paths, is_current_dir_fallback, mode);
    }

    fn copy_paths_to_clipboard(
        &mut self,
        paths: &[PathBuf],
        is_current_dir_fallback: bool,
        mode: YankMode,
    ) {
        match mode {
            YankMode::Absolute => {
                self.copy_paths_to_clipboard_with(
                    paths,
                    is_current_dir_fallback,
                    mode,
                    resolve_absolute_path,
                );
            }
            YankMode::Relative => {
                self.copy_paths_to_clipboard_with(paths, is_current_dir_fallback, mode, |p| {
                    Ok(p.to_path_buf())
                });
            }
        }
    }

    fn copy_paths_to_clipboard_with<F>(
        &mut self,
        paths: &[PathBuf],
        is_current_dir_fallback: bool,
        mode: YankMode,
        mut resolve: F,
    ) where
        F: FnMut(&Path) -> Result<PathBuf, String>,
    {
        let mut resolved = Vec::with_capacity(paths.len());
        for path in paths {
            match resolve(path) {
                Ok(abs) => resolved.push(abs),
                Err(err) => {
                    self.set_warning_toast(err);
                    return;
                }
            }
        }
        let payload = resolved
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("\n");

        #[cfg(test)]
        let copy_res: Result<(), String> = {
            self.last_copied = Some(payload);
            Ok(())
        };

        #[cfg(not(test))]
        let copy_res = crate::clipboard::copy_text(&payload);

        match copy_res {
            Ok(()) => match mode {
                YankMode::Absolute => {
                    if resolved.len() > 1 {
                        self.set_toast(format!("Copied {} paths to clipboard", resolved.len()));
                    } else if is_current_dir_fallback {
                        self.set_toast(format!(
                            "Copied directory path: {}",
                            resolved[0].to_string_lossy()
                        ));
                    } else {
                        self.set_toast(format!("Copied path: {}", resolved[0].to_string_lossy()));
                    }
                }
                YankMode::Relative => {
                    if resolved.len() > 1 {
                        self.set_toast(format!(
                            "Copied {} relative paths to clipboard",
                            resolved.len()
                        ));
                    } else if is_current_dir_fallback {
                        self.set_toast(format!(
                            "Copied relative directory path: {}",
                            resolved[0].to_string_lossy()
                        ));
                    } else {
                        self.set_toast(format!(
                            "Copied relative path: {}",
                            resolved[0].to_string_lossy()
                        ));
                    }
                }
            },
            Err(err) => {
                self.set_warning_toast(err);
            }
        }
    }

    fn gather_delete_targets(&self) -> Vec<DeleteTarget> {
        match self.view {
            BrowseView::Dir => {
                let Some(dir) = self.current_dir() else {
                    return Vec::new();
                };
                let parent_path = self.current_path();

                let mut indices: Vec<usize> = if !self.selected.is_empty() {
                    let mut list: Vec<usize> = self.selected.iter().copied().collect();
                    list.sort_unstable();
                    list
                } else {
                    let rows = self.visible_rows();
                    match rows.get(self.current_cursor()) {
                        Some(VisibleRow::Child { child_index, .. }) => vec![*child_index],
                        _ => return Vec::new(),
                    }
                };

                indices.retain(|&idx| idx < dir.children.len());
                indices
                    .into_iter()
                    .map(|idx| {
                        let child = &dir.children[idx];
                        let mut tree_path = Vec::with_capacity(self.nav_stack.len() + 1);
                        tree_path.extend_from_slice(&self.nav_stack);
                        tree_path.push(idx);
                        DeleteTarget {
                            tree_path,
                            name: child.name.to_os_string(),
                            path: parent_path.join(&*child.name),
                            disk_size: child.disk_size,
                            apparent_size: child.apparent_size,
                        }
                    })
                    .collect()
            }
            BrowseView::TopFiles | BrowseView::CleanableCaches => {
                let mut indices: Vec<usize> = if !self.selected.is_empty() {
                    let mut list: Vec<usize> = self.selected.iter().copied().collect();
                    list.sort_unstable();
                    list
                } else {
                    let rows = self.visible_rows();
                    match rows.get(self.current_cursor()) {
                        Some(VisibleRow::Flat { flat_index, .. }) => vec![*flat_index],
                        _ => return Vec::new(),
                    }
                };

                indices.retain(|&idx| idx < self.flat_entries.len());
                indices
                    .into_iter()
                    .map(|idx| {
                        let entry = &self.flat_entries[idx];
                        DeleteTarget {
                            tree_path: entry.tree_path.clone(),
                            name: entry.name.clone(),
                            path: entry.full_path.clone(),
                            disk_size: entry.disk_size,
                            apparent_size: entry.apparent_size,
                        }
                    })
                    .collect()
            }
        }
    }

    fn prompt_delete(&mut self, mode: DeleteMode) {
        let targets = self.gather_delete_targets();
        if targets.is_empty() {
            return;
        }
        self.modal = Some(match mode {
            DeleteMode::Trash => Modal::ConfirmTrash { targets },
            DeleteMode::Permanent => Modal::ConfirmPermanent {
                targets,
                input: String::new(),
            },
        });
    }

    fn spawn_delete(&mut self, targets: Vec<DeleteTarget>, mode: DeleteMode) {
        let total = targets.len();
        let first_name = targets
            .first()
            .map(|t| t.name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let (tx, rx) = mpsc::channel();
        let scan_root = self.root_path.clone();

        thread::spawn(move || {
            execute_deletes(targets, scan_root, mode, tx);
        });

        self.modal = Some(Modal::Deleting {
            mode,
            completed: 0,
            total,
            current_name: first_name,
            rx,
        });
    }

    fn start_rescan(&mut self) {
        let target_path = self.current_path();
        let target_nav_stack = self.nav_stack.clone();
        let progress = Arc::new(ScanProgress::new());
        let (tx, rx) = mpsc::channel();

        let mut cfg = self.scan_config.clone();
        cfg.root = target_path;
        let worker_progress = Arc::clone(&progress);
        thread::spawn(move || {
            let res = scan(&cfg, worker_progress);
            let _ = tx.send(res);
        });

        self.modal = Some(Modal::Rescanning {
            progress,
            rx,
            target_nav_stack,
            started_at: Instant::now(),
        });
    }

    fn cycle_sort(&mut self) {
        self.sort_order = self.sort_order.next();
        self.selected.clear();
        match self.view {
            BrowseView::Dir => {
                self.resort_current_dir();
                self.clamp_cursor();
            }
            BrowseView::TopFiles => {
                self.rebuild_flat_entries();
            }
            BrowseView::CleanableCaches => {
                sort_flat_entries(&mut self.flat_entries, self.sort_order, self.size_mode);
                self.clamp_cursor();
            }
        }
    }

    fn toggle_size_mode(&mut self) {
        self.size_mode = match self.size_mode {
            SizeMode::Disk => SizeMode::Apparent,
            SizeMode::Apparent => SizeMode::Disk,
        };
        self.selected.clear();
        match self.view {
            BrowseView::Dir => {
                self.resort_current_dir();
                self.clamp_cursor();
            }
            BrowseView::TopFiles => {
                self.rebuild_flat_entries();
            }
            BrowseView::CleanableCaches => {
                sort_flat_entries(&mut self.flat_entries, self.sort_order, self.size_mode);
                self.clamp_cursor();
            }
        }
    }

    fn toggle_unit_mode(&mut self) {
        self.unit_mode = match self.unit_mode {
            UnitMode::Binary => UnitMode::Si,
            UnitMode::Si => UnitMode::Binary,
        };
    }

    fn resort_current_dir(&mut self) {
        let sort_order = self.sort_order;
        let size_mode = self.size_mode;
        if let Some(root) = &mut self.root {
            if let Some(dir) = root.resolve_node_mut(&self.nav_stack) {
                dir.sort_children(sort_order, size_mode);
            }
        }
    }

    fn sort_subtree(node: &mut Node, sort_order: SortOrder, size_mode: SizeMode) {
        node.sort_children(sort_order, size_mode);
        for child in &mut node.children {
            if child.is_dir() {
                Self::sort_subtree(child, sort_order, size_mode);
            }
        }
    }

    fn open_info_modal(&mut self) {
        let rows = self.visible_rows();
        let Some(row) = rows.get(self.current_cursor()).cloned() else {
            return;
        };

        let (
            name,
            full_path,
            rel_path,
            kind,
            disk_size,
            apparent_size,
            total_items,
            flags,
            category,
        ) = match row {
            VisibleRow::Child { child_index, .. } => {
                let Some(dir) = self.current_dir() else {
                    return;
                };
                let Some(child) = dir.children.get(child_index) else {
                    return;
                };
                let mut tree_path = Vec::with_capacity(self.nav_stack.len() + 1);
                tree_path.extend_from_slice(&self.nav_stack);
                tree_path.push(child_index);
                let rel_path = self.root.as_ref().map_or_else(
                    || PathBuf::from(&*child.name),
                    |root| root.resolve_relative_path(&tree_path),
                );
                (
                    child.display_name().into_owned(),
                    self.current_path().join(&*child.name),
                    rel_path,
                    child.kind,
                    child.disk_size,
                    child.apparent_size,
                    child.total_items(),
                    child.flags,
                    None,
                )
            }
            VisibleRow::Flat { flat_index, .. } => {
                let Some(entry) = self.flat_entries.get(flat_index) else {
                    return;
                };
                let rel_path = self.root.as_ref().map_or_else(
                    || PathBuf::from(&entry.name),
                    |root| root.resolve_relative_path(&entry.tree_path),
                );
                (
                    entry.name.to_string_lossy().into_owned(),
                    entry.full_path.clone(),
                    rel_path,
                    entry.kind,
                    entry.disk_size,
                    entry.apparent_size,
                    entry.total_items,
                    entry.flags,
                    entry.category,
                )
            }
            VisibleRow::ParentDir => return,
        };

        let kind_label = match kind {
            NodeKind::Dir => "Directory",
            NodeKind::File => "File",
            NodeKind::Symlink => "Symlink",
            NodeKind::Other => "Special",
        };
        let mut flag_notes = Vec::new();
        if flags.read_error {
            flag_notes.push("unreadable (!)");
        }
        if flags.partial_error {
            flag_notes.push("partial read error (.)");
        }
        if flags.dataless {
            flag_notes.push("cloud-only / dataless (C)");
        }
        if flags.hardlink_dedup {
            flag_notes.push("hardlink deduplicated (H)");
        }
        let flags_text = if flag_notes.is_empty() {
            "None".to_string()
        } else {
            flag_notes.join(", ")
        };

        let display_path = resolve_absolute_path(&full_path)
            .unwrap_or_else(|_| full_path.clone())
            .to_string_lossy()
            .into_owned();

        let mut lines = vec![
            ("Name".to_string(), name),
            ("Path".to_string(), display_path),
            ("Type".to_string(), kind_label.to_string()),
        ];
        if let Some(cat) = category {
            lines.push(("Category".to_string(), cat.to_string()));
        }
        lines.extend([
            (
                "Disk usage".to_string(),
                format!(
                    "{} ({} bytes)",
                    format_size(disk_size, self.unit_mode),
                    format_count(disk_size)
                ),
            ),
            (
                "Apparent size".to_string(),
                format!(
                    "{} ({} bytes)",
                    format_size(apparent_size, self.unit_mode),
                    format_count(apparent_size)
                ),
            ),
            ("Items".to_string(), format_count(total_items)),
        ]);
        if let Some(modified) = inspect_modified_label(&full_path) {
            lines.push(("Modified".to_string(), modified));
        }
        lines.push(("Flags".to_string(), flags_text));

        self.modal = Some(Modal::Info {
            lines,
            path: full_path,
            rel_path,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::NodeFlags;
    use std::ffi::OsString;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn sample_tree() -> Node {
        let child_a = Node::new(
            OsString::from("alpha.bin"),
            1000,
            1000,
            0,
            NodeKind::File,
            NodeFlags::default(),
            Vec::new(),
        );
        let nested = Node::new(
            OsString::from("nested.bin"),
            2000,
            2000,
            0,
            NodeKind::File,
            NodeFlags::default(),
            Vec::new(),
        );
        let dir_b = Node::new(
            OsString::from("folder"),
            2000,
            2000,
            1,
            NodeKind::Dir,
            NodeFlags::default(),
            vec![nested],
        );
        Node::new(
            OsString::from("root"),
            3000,
            3000,
            3,
            NodeKind::Dir,
            NodeFlags::default(),
            vec![dir_b, child_a],
        )
    }

    #[test]
    fn parent_entry_is_not_deletable_or_selectable() {
        let mut app = App::new_browsing(
            sample_tree(),
            PathBuf::from("/tmp/root"),
            SizeMode::Disk,
            UnitMode::Binary,
        );
        // Enter "folder" (index 0)
        app.handle_key(key(KeyCode::Enter), 10);
        assert_eq!(app.nav_stack, vec![0]);
        // Cursor is on "../" (index 0)
        app.handle_key(key(KeyCode::Char(' ')), 10);
        assert!(app.selected.is_empty());
        app.handle_key(key(KeyCode::Char('d')), 10);
        assert!(app.modal.is_none());
        app.handle_key(key(KeyCode::Char('D')), 10);
        assert!(app.modal.is_none());
    }

    #[test]
    fn selection_clears_on_navigation_and_permanent_requires_exact_yes() {
        let mut app = App::new_browsing(
            sample_tree(),
            PathBuf::from("/tmp/root"),
            SizeMode::Disk,
            UnitMode::Binary,
        );
        // Mark item 0 ("folder") and enter item 0
        app.handle_key(key(KeyCode::Char(' ')), 10);
        assert_eq!(app.selected.len(), 1);

        app.handle_key(key(KeyCode::Up), 10);
        app.handle_key(key(KeyCode::Enter), 10);
        assert!(app.selected.is_empty());

        // Move off "../" onto "nested.bin" and prompt permanent delete
        app.handle_key(key(KeyCode::Down), 10);
        app.handle_key(key(KeyCode::Char('D')), 10);
        assert!(matches!(app.modal, Some(Modal::ConfirmPermanent { .. })));

        // Typing "y" + Enter must keep the modal open
        app.handle_key(key(KeyCode::Char('y')), 10);
        app.handle_key(key(KeyCode::Enter), 10);
        assert!(matches!(app.modal, Some(Modal::ConfirmPermanent { .. })));

        // Esc cancels
        app.handle_key(key(KeyCode::Esc), 10);
        assert!(app.modal.is_none());
    }

    #[test]
    fn filter_maps_visible_rows_to_underlying_children() {
        let mut app = App::new_browsing(
            sample_tree(),
            PathBuf::from("/tmp/root"),
            SizeMode::Disk,
            UnitMode::Binary,
        );

        app.handle_key(key(KeyCode::Char('/')), 10);
        for ch in "alpha".chars() {
            app.handle_key(key(KeyCode::Char(ch)), 10);
        }
        app.handle_key(key(KeyCode::Enter), 10);

        let rows = app.visible_rows();
        assert_eq!(rows.len(), 1);
        assert!(matches!(rows[0], VisibleRow::Child { child_index: 1, .. }));
    }

    #[test]
    fn yank_copies_focused_marked_and_info_modal_paths() {
        let root_path = std::env::temp_dir().join("tdu_test_root");
        let folder_path = root_path.join("folder");
        let alpha_path = root_path.join("alpha.bin");

        let mut app = App::new_browsing(sample_tree(), root_path, SizeMode::Disk, UnitMode::Binary);

        // Copy focused item ("folder")
        app.handle_key(key(KeyCode::Char('y')), 10);
        assert_eq!(
            app.last_copied.as_deref(),
            Some(folder_path.to_string_lossy().as_ref())
        );
        assert!(app.active_toast().is_some_and(|(msg, kind)| {
            msg.contains(folder_path.to_string_lossy().as_ref()) && kind == ToastKind::Success
        }));

        // Mark both items and copy multi-selected paths newline-separated
        app.handle_key(key(KeyCode::Char(' ')), 10);
        app.handle_key(key(KeyCode::Char(' ')), 10);
        app.handle_key(key(KeyCode::Char('y')), 10);
        let expected_multi = format!("{}\n{}", folder_path.display(), alpha_path.display());
        assert_eq!(app.last_copied.as_deref(), Some(expected_multi.as_str()));

        // Open item details for "alpha.bin" and copy path with 'y'
        app.selected.clear();
        app.handle_key(key(KeyCode::Char('i')), 10);
        assert!(matches!(app.modal, Some(Modal::Info { .. })));
        app.handle_key(key(KeyCode::Char('y')), 10);
        assert!(app.modal.is_none());
        assert_eq!(
            app.last_copied.as_deref(),
            Some(alpha_path.to_string_lossy().as_ref())
        );

        // Enter "folder", focus "../", and verify 'y' falls back to current directory path
        app.handle_key(key(KeyCode::Up), 10);
        app.handle_key(key(KeyCode::Enter), 10);
        app.handle_key(key(KeyCode::Char('y')), 10);
        assert_eq!(
            app.last_copied.as_deref(),
            Some(folder_path.to_string_lossy().as_ref())
        );
    }

    #[test]
    fn top_files_and_cleanable_caches_views_locate_and_delete_accurately() {
        let cargo_toml = Node::new(
            OsString::from("Cargo.toml"),
            500,
            500,
            0,
            NodeKind::File,
            NodeFlags::default(),
            Vec::new(),
        );
        let big_artifact = Node::new(
            OsString::from("app.bin"),
            9000,
            9000,
            0,
            NodeKind::File,
            NodeFlags::default(),
            Vec::new(),
        );
        let target_dir = Node::new(
            OsString::from("target"),
            9000,
            9000,
            1,
            NodeKind::Dir,
            NodeFlags::default(),
            vec![big_artifact],
        );
        let project = Node::new(
            OsString::from("demo"),
            9500,
            9500,
            3,
            NodeKind::Dir,
            NodeFlags::default(),
            vec![target_dir, cargo_toml],
        );
        let top_file = Node::new(
            OsString::from("notes.txt"),
            1000,
            1000,
            0,
            NodeKind::File,
            NodeFlags::default(),
            Vec::new(),
        );
        let root = Node::new(
            OsString::from("root"),
            10500,
            10500,
            5,
            NodeKind::Dir,
            NodeFlags::default(),
            vec![project, top_file],
        );

        let root_path = std::env::temp_dir().join("tdu_test_root");
        let mut app = App::new_browsing(root, root_path.clone(), SizeMode::Disk, UnitMode::Binary);

        // Toggle Top Files ('f'): largest file should be demo/target/app.bin
        app.handle_key(key(KeyCode::Char('f')), 10);
        assert_eq!(app.view, BrowseView::TopFiles);
        assert_eq!(app.flat_entries.len(), 3);
        assert_eq!(app.flat_entries[0].rel_path, "demo/target/app.bin");

        // Pressing Enter locates app.bin inside demo/target/
        app.handle_key(key(KeyCode::Enter), 10);
        assert_eq!(app.view, BrowseView::Dir);
        assert_eq!(app.nav_stack, vec![0, 0]);
        assert_eq!(app.current_cursor(), 1); // row 0 is "../", row 1 is "app.bin"

        // Return to root and open Cleanable Caches ('C')
        app.handle_key(key(KeyCode::Backspace), 10);
        app.handle_key(key(KeyCode::Backspace), 10);
        assert!(app.nav_stack.is_empty());

        app.handle_key(key(KeyCode::Char('C')), 10);
        assert_eq!(app.view, BrowseView::CleanableCaches);
        assert_eq!(app.flat_entries.len(), 1);
        assert_eq!(app.flat_entries[0].rel_path, "demo/target/");

        // Copy cache path in Cleanable Caches view
        let expected_cache_path = root_path.join("demo").join("target");
        app.handle_key(key(KeyCode::Char('y')), 10);
        assert_eq!(
            app.last_copied.as_deref(),
            Some(expected_cache_path.to_string_lossy().as_ref())
        );

        // Verify delete targets gather the cache's tree_path accurately
        let targets = app.gather_delete_targets();
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].tree_path, vec![0, 0]);
        assert_eq!(targets[0].path, expected_cache_path);

        // Apply simulated delete outcome and verify tree + flat view update cleanly
        app.apply_delete_outcome(DeleteOutcome {
            succeeded_tree_paths: vec![vec![0, 0]],
            succeeded_disk_bytes: 9000,
            succeeded_apparent_bytes: 9000,
            failures: Vec::new(),
            mode: DeleteMode::Trash,
        });
        assert!(app.flat_entries.is_empty());
        assert_eq!(app.root.as_ref().unwrap().disk_size, 1500);

        // Esc exits flat view back to Dir view
        app.handle_key(key(KeyCode::Esc), 10);
        assert_eq!(app.view, BrowseView::Dir);
    }

    #[test]
    fn yank_resolves_relative_root_to_absolute_paths_across_all_views() {
        use std::path::{Component, Path};

        let make_tree = || {
            let cargo_toml = Node::new(
                OsString::from("Cargo.toml"),
                500,
                500,
                0,
                NodeKind::File,
                NodeFlags::default(),
                Vec::new(),
            );
            let big_artifact = Node::new(
                OsString::from("app.bin"),
                9000,
                9000,
                0,
                NodeKind::File,
                NodeFlags::default(),
                Vec::new(),
            );
            let target_dir = Node::new(
                OsString::from("target"),
                9000,
                9000,
                1,
                NodeKind::Dir,
                NodeFlags::default(),
                vec![big_artifact],
            );
            let project = Node::new(
                OsString::from("demo"),
                9500,
                9500,
                3,
                NodeKind::Dir,
                NodeFlags::default(),
                vec![target_dir, cargo_toml],
            );
            let top_file = Node::new(
                OsString::from("notes.txt"),
                1000,
                1000,
                0,
                NodeKind::File,
                NodeFlags::default(),
                Vec::new(),
            );
            Node::new(
                OsString::from("root"),
                10500,
                10500,
                5,
                NodeKind::Dir,
                NodeFlags::default(),
                vec![project, top_file],
            )
        };

        let cwd = resolve_absolute_path(Path::new(".")).expect("resolve cwd");
        assert!(cwd.is_absolute());

        for relative_root in [PathBuf::from("."), PathBuf::from("./src/..")] {
            let mut app = App::new_browsing(
                make_tree(),
                relative_root.clone(),
                SizeMode::Disk,
                UnitMode::Binary,
            );
            assert_eq!(app.root_path, relative_root);

            // 1. Focused entry in Dir view ("demo")
            let expected_demo = cwd.join("demo");
            app.handle_key(key(KeyCode::Char('y')), 10);
            let copied = app.last_copied.as_deref().expect("copied focused entry");
            assert_eq!(copied, expected_demo.to_string_lossy().as_ref());
            assert!(Path::new(copied).is_absolute());
            assert!(!Path::new(copied)
                .components()
                .any(|c| matches!(c, Component::CurDir | Component::ParentDir)));

            // 2. Multi-selected entries in Dir view ("demo" + "notes.txt")
            app.handle_key(key(KeyCode::Char(' ')), 10);
            app.handle_key(key(KeyCode::Char(' ')), 10);
            app.handle_key(key(KeyCode::Char('y')), 10);
            let expected_multi = format!(
                "{}\n{}",
                expected_demo.to_string_lossy(),
                cwd.join("notes.txt").to_string_lossy()
            );
            assert_eq!(app.last_copied.as_deref(), Some(expected_multi.as_str()));

            // 3. Enter "demo" and yank "../" fallback -> current directory absolute path
            app.selected.clear();
            app.handle_key(key(KeyCode::Home), 10);
            app.handle_key(key(KeyCode::Enter), 10);
            app.handle_key(key(KeyCode::Char('y')), 10);
            assert_eq!(
                app.last_copied.as_deref(),
                Some(expected_demo.to_string_lossy().as_ref())
            );

            // 4. Open Item Details modal ('i') on "Cargo.toml" and copy via 'y'
            // Rows inside "demo": 0="../", 1="target", 2="Cargo.toml"
            let expected_cargo = expected_demo.join("Cargo.toml");
            let expected_raw_cargo = relative_root.join("demo").join("Cargo.toml");
            app.handle_key(key(KeyCode::Down), 10);
            app.handle_key(key(KeyCode::Down), 10);
            app.handle_key(key(KeyCode::Char('i')), 10);
            match &app.modal {
                Some(Modal::Info { lines, path, .. }) => {
                    assert_eq!(path, &expected_raw_cargo);
                    assert!(lines.iter().any(
                        |(k, v)| k == "Path" && v == expected_cargo.to_string_lossy().as_ref()
                    ));
                }
                _ => panic!("expected Info modal"),
            }
            app.handle_key(key(KeyCode::Char('y')), 10);
            assert!(app.modal.is_none());
            assert_eq!(
                app.last_copied.as_deref(),
                Some(expected_cargo.to_string_lossy().as_ref())
            );

            // 5. Return to root, test Top Files ('f') view
            app.handle_key(key(KeyCode::Backspace), 10);
            app.handle_key(key(KeyCode::Char('f')), 10);
            app.handle_key(key(KeyCode::Char('y')), 10);
            let expected_top_file = expected_demo.join("target").join("app.bin");
            assert_eq!(
                app.last_copied.as_deref(),
                Some(expected_top_file.to_string_lossy().as_ref())
            );

            // 6. Test Cleanable Caches ('C') view
            app.handle_key(key(KeyCode::Char('C')), 10);
            app.handle_key(key(KeyCode::Char('y')), 10);
            let expected_cache = expected_demo.join("target");
            assert_eq!(
                app.last_copied.as_deref(),
                Some(expected_cache.to_string_lossy().as_ref())
            );
        }

        // 7. Single-file root launched via relative path
        let file_root = Node::new(
            OsString::from("notes.txt"),
            1000,
            1000,
            0,
            NodeKind::File,
            NodeFlags::default(),
            Vec::new(),
        );
        let mut single_file_app = App::new_browsing(
            file_root,
            PathBuf::from("./notes.txt"),
            SizeMode::Disk,
            UnitMode::Binary,
        );
        single_file_app.handle_key(key(KeyCode::Char('y')), 10);
        let expected_single = cwd.join("notes.txt");
        assert_eq!(
            single_file_app.last_copied.as_deref(),
            Some(expected_single.to_string_lossy().as_ref())
        );
        assert!(single_file_app.active_toast().is_some_and(|(msg, kind)| {
            msg.starts_with("Copied path: ")
                && msg.contains(expected_single.to_string_lossy().as_ref())
                && kind == ToastKind::Success
        }));
    }

    #[test]
    fn yank_failure_leaves_clipboard_unchanged_and_warns() {
        let mut app = App::new_browsing(
            sample_tree(),
            PathBuf::from("."),
            SizeMode::Disk,
            UnitMode::Binary,
        );
        app.last_copied = Some("/existing/clipboard".to_string());

        app.copy_paths_to_clipboard_with(&[PathBuf::from(".")], true, YankMode::Absolute, |_| {
            Err("Cannot resolve absolute path for '.': cwd removed".to_string())
        });

        assert_eq!(app.last_copied.as_deref(), Some("/existing/clipboard"));
        assert!(app.active_toast().is_some_and(|(msg, kind)| {
            kind == ToastKind::Warning && !msg.starts_with("Copied")
        }));
    }

    #[cfg(unix)]
    #[test]
    fn preserves_live_cwd_identity_across_rename_and_rejects_removed_cwd() {
        use std::os::unix::fs::MetadataExt;
        use std::process::Command;
        use std::time::{SystemTime, UNIX_EPOCH};

        if let Some(sandbox_os) = std::env::var_os("TDU_SUBPROC_CWD_TEST") {
            let sandbox = PathBuf::from(sandbox_os);
            let orig_dir = sandbox.join("orig");
            let renamed_dir = sandbox.join("renamed");

            let victim_node = Node::new(
                OsString::from("victim.bin"),
                4096,
                4096,
                0,
                NodeKind::File,
                NodeFlags::default(),
                Vec::new(),
            );
            let root = Node::new(
                OsString::from("."),
                4096,
                4096,
                1,
                NodeKind::Dir,
                NodeFlags::default(),
                vec![victim_node],
            );
            let mut app =
                App::new_browsing(root, PathBuf::from("."), SizeMode::Disk, UnitMode::Binary);

            let orig_meta = std::fs::metadata("victim.bin").expect("orig victim metadata");
            let orig_id = (orig_meta.dev(), orig_meta.ino());

            // Rename active cwd and place a replacement directory + decoy file at the old path.
            std::fs::rename(&orig_dir, &renamed_dir).expect("rename cwd");
            std::fs::create_dir(&orig_dir).expect("create replacement dir");
            std::fs::write(orig_dir.join("victim.bin"), b"decoy").expect("write decoy file");
            let decoy_meta =
                std::fs::metadata(orig_dir.join("victim.bin")).expect("decoy metadata");
            let decoy_id = (decoy_meta.dev(), decoy_meta.ino());
            assert_ne!(orig_id, decoy_id);

            // Non-destructive identity check: candidate delete target still resolves to the
            // original inode in `renamed`, not the replacement decoy in `orig`.
            let targets = app.gather_delete_targets();
            assert_eq!(targets.len(), 1);
            let candidate_meta =
                std::fs::metadata(&targets[0].path).expect("candidate target metadata");
            let candidate_id = (candidate_meta.dev(), candidate_meta.ino());
            assert_eq!(candidate_id, orig_id);
            assert_ne!(candidate_id, decoy_id);

            // Clipboard yank resolves against the live renamed cwd.
            app.handle_key(key(KeyCode::Char('y')), 10);
            let expected_live = std::fs::canonicalize(&renamed_dir)
                .expect("canonicalize renamed")
                .join("victim.bin");
            assert_eq!(
                app.last_copied.as_deref(),
                Some(expected_live.to_string_lossy().as_ref())
            );

            // Verify real removed-cwd error handling without touching prior clipboard state.
            let ephemeral = sandbox.join("ephemeral");
            std::fs::create_dir(&ephemeral).expect("create ephemeral dir");
            std::env::set_current_dir(&ephemeral).expect("enter ephemeral dir");
            std::fs::remove_dir(&ephemeral).expect("remove ephemeral dir");

            if std::env::current_dir().is_err() {
                app.last_copied = Some("unchanged_sentinel".to_string());
                app.handle_key(key(KeyCode::Char('y')), 10);
                assert_eq!(app.last_copied.as_deref(), Some("unchanged_sentinel"));
                assert!(app.active_toast().is_some_and(|(msg, kind)| {
                    kind == ToastKind::Warning && !msg.starts_with("Copied")
                }));

                let empty_root = Node::new(
                    OsString::from("."),
                    0,
                    0,
                    0,
                    NodeKind::Dir,
                    NodeFlags::default(),
                    Vec::new(),
                );
                let mut empty_app = App::new_browsing(
                    empty_root,
                    PathBuf::from("."),
                    SizeMode::Disk,
                    UnitMode::Binary,
                );
                empty_app.last_copied = Some("unchanged_sentinel".to_string());
                empty_app.handle_key(key(KeyCode::Char('y')), 10);
                assert_eq!(empty_app.last_copied.as_deref(), Some("unchanged_sentinel"));
                assert!(empty_app.active_toast().is_some_and(|(msg, kind)| {
                    kind == ToastKind::Warning && !msg.starts_with("Copied")
                }));
            }
            return;
        }

        struct TempDirGuard {
            path: PathBuf,
        }
        impl Drop for TempDirGuard {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.path);
            }
        }

        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let sandbox = std::env::temp_dir().join(format!(
            "tdu_cwd_rename_test_{}_{}",
            std::process::id(),
            stamp
        ));
        let orig_dir = sandbox.join("orig");
        std::fs::create_dir_all(&orig_dir).expect("create sandbox");
        let _guard = TempDirGuard {
            path: sandbox.clone(),
        };
        std::fs::write(orig_dir.join("victim.bin"), b"original").expect("write original file");

        let exe = std::env::current_exe().expect("current test binary");
        let output = Command::new(exe)
            .current_dir(&orig_dir)
            .env("TDU_SUBPROC_CWD_TEST", &sandbox)
            .args([
                "--exact",
                "app::tests::preserves_live_cwd_identity_across_rename_and_rejects_removed_cwd",
                "--test-threads=1",
                "--nocapture",
            ])
            .output()
            .expect("spawn isolated cwd test subprocess");

        assert!(
            output.status.success(),
            "subprocess cwd test failed:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn uppercase_y_copies_scan_root_relative_paths_across_all_views() {
        let make_tree = || {
            let cargo_toml = Node::new(
                OsString::from("Cargo.toml"),
                500,
                500,
                0,
                NodeKind::File,
                NodeFlags::default(),
                Vec::new(),
            );
            let big_artifact = Node::new(
                OsString::from("app.bin"),
                9000,
                9000,
                0,
                NodeKind::File,
                NodeFlags::default(),
                Vec::new(),
            );
            let target_dir = Node::new(
                OsString::from("target"),
                9000,
                9000,
                1,
                NodeKind::Dir,
                NodeFlags::default(),
                vec![big_artifact],
            );
            let project = Node::new(
                OsString::from("demo"),
                9500,
                9500,
                3,
                NodeKind::Dir,
                NodeFlags::default(),
                vec![target_dir, cargo_toml],
            );
            let top_file = Node::new(
                OsString::from("notes.txt"),
                1000,
                1000,
                0,
                NodeKind::File,
                NodeFlags::default(),
                Vec::new(),
            );
            Node::new(
                OsString::from("root"),
                10500,
                10500,
                5,
                NodeKind::Dir,
                NodeFlags::default(),
                vec![project, top_file],
            )
        };

        let expected_cargo = Path::new("demo").join("Cargo.toml");
        let expected_top_file = Path::new("demo").join("target").join("app.bin");
        let expected_cache = Path::new("demo").join("target");

        for root_path in [
            std::env::temp_dir().join("tdu_rel_yank_root"),
            PathBuf::from("."),
        ] {
            let mut app =
                App::new_browsing(make_tree(), root_path, SizeMode::Disk, UnitMode::Binary);

            // 1. Focused entry at root ("demo")
            app.handle_key(key(KeyCode::Char('Y')), 10);
            assert_eq!(app.last_copied.as_deref(), Some("demo"));
            assert!(app.active_toast().is_some_and(|(msg, kind)| {
                msg == "Copied relative path: demo" && kind == ToastKind::Success
            }));

            // 2. Multi-selected entries ("demo" + "notes.txt")
            app.handle_key(key(KeyCode::Char(' ')), 10);
            app.handle_key(key(KeyCode::Char(' ')), 10);
            app.handle_key(key(KeyCode::Char('Y')), 10);
            assert_eq!(app.last_copied.as_deref(), Some("demo\nnotes.txt"));
            assert!(app.active_toast().is_some_and(|(msg, kind)| {
                msg == "Copied 2 relative paths to clipboard" && kind == ToastKind::Success
            }));

            // 3. Inside "demo", focus "../" -> copies "demo" as relative directory path
            app.selected.clear();
            app.handle_key(key(KeyCode::Home), 10);
            app.handle_key(key(KeyCode::Enter), 10);
            app.handle_key(key(KeyCode::Char('Y')), 10);
            assert_eq!(app.last_copied.as_deref(), Some("demo"));
            assert!(app.active_toast().is_some_and(|(msg, kind)| {
                msg == "Copied relative directory path: demo" && kind == ToastKind::Success
            }));

            // 4. Inside "demo", open Info modal ('i') on "Cargo.toml" and copy with 'Y'
            app.handle_key(key(KeyCode::Down), 10);
            app.handle_key(key(KeyCode::Down), 10);
            app.handle_key(key(KeyCode::Char('i')), 10);
            assert!(matches!(app.modal, Some(Modal::Info { .. })));
            app.handle_key(key(KeyCode::Char('Y')), 10);
            assert!(app.modal.is_none());
            assert_eq!(
                app.last_copied.as_deref(),
                Some(expected_cargo.to_string_lossy().as_ref())
            );

            // 5. Open Top Files ('f') while still inside "demo" — relative path stays anchored to scan root
            app.handle_key(key(KeyCode::Char('f')), 10);
            app.handle_key(key(KeyCode::Char('Y')), 10);
            assert_eq!(
                app.last_copied.as_deref(),
                Some(expected_top_file.to_string_lossy().as_ref())
            );

            // Info modal opened from flat view also copies scan-root-relative path on 'Y'
            app.handle_key(key(KeyCode::Char('i')), 10);
            app.handle_key(key(KeyCode::Char('Y')), 10);
            assert!(app.modal.is_none());
            assert_eq!(
                app.last_copied.as_deref(),
                Some(expected_top_file.to_string_lossy().as_ref())
            );

            // 6. Cleanable Caches ('C') copies cache directory without trailing slash
            app.handle_key(key(KeyCode::Char('C')), 10);
            app.handle_key(key(KeyCode::Char('Y')), 10);
            assert_eq!(
                app.last_copied.as_deref(),
                Some(expected_cache.to_string_lossy().as_ref())
            );
        }

        // 7. Empty scan root directory -> "."
        let empty_root = Node::new(
            OsString::from("empty"),
            0,
            0,
            0,
            NodeKind::Dir,
            NodeFlags::default(),
            Vec::new(),
        );
        let mut empty_app = App::new_browsing(
            empty_root,
            PathBuf::from("."),
            SizeMode::Disk,
            UnitMode::Binary,
        );
        empty_app.handle_key(key(KeyCode::Char('Y')), 10);
        assert_eq!(empty_app.last_copied.as_deref(), Some("."));
        assert!(empty_app.active_toast().is_some_and(|(msg, kind)| {
            msg == "Copied relative directory path: ." && kind == ToastKind::Success
        }));

        // 8. Single-file scan root -> file name ("notes.txt")
        let file_root = Node::new(
            OsString::from("notes.txt"),
            1000,
            1000,
            0,
            NodeKind::File,
            NodeFlags::default(),
            Vec::new(),
        );
        let mut file_app = App::new_browsing(
            file_root,
            PathBuf::from("./notes.txt"),
            SizeMode::Disk,
            UnitMode::Binary,
        );
        file_app.handle_key(key(KeyCode::Char('Y')), 10);
        assert_eq!(file_app.last_copied.as_deref(), Some("notes.txt"));
        assert!(file_app.active_toast().is_some_and(|(msg, kind)| {
            msg == "Copied relative path: notes.txt" && kind == ToastKind::Success
        }));
    }
}
