use crate::delete::{execute_deletes, DeleteEvent, DeleteMode, DeleteOutcome, DeleteTarget};
use crate::scanner::{scan, ScanConfig, ScanProgress};
use crate::tree::{format_count, format_size, Node, NodeKind, SizeMode, SortOrder, UnitMode};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

const TOAST_TTL: Duration = Duration::from_secs(6);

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
    },
    Help,
}

/// A visible row in the current directory list.
#[derive(Debug, Clone)]
pub enum VisibleRow {
    ParentDir,
    Child { child_index: usize, marked: bool },
}

/// Core TUI state machine.
pub struct App {
    pub screen: AppScreen,
    pub scan_config: ScanConfig,
    pub root: Option<Node>,
    pub root_path: PathBuf,
    pub nav_stack: Vec<usize>,
    pub cursor_stack: Vec<usize>,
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
    pub toast: Option<(String, Instant)>,
    pub tick_count: u64,
    pub should_quit: bool,
    pub exit_error: Option<String>,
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
        }
    }

    pub fn current_cursor(&self) -> usize {
        self.cursor_stack.last().copied().unwrap_or(0)
    }

    fn set_current_cursor(&mut self, value: usize) {
        if let Some(last) = self.cursor_stack.last_mut() {
            *last = value;
        } else {
            self.cursor_stack.push(value);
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

    /// Computes visible rows (optional `../` plus filtered children).
    pub fn visible_rows(&self) -> Vec<VisibleRow> {
        let Some(dir) = self.current_dir() else {
            return Vec::new();
        };

        let mut rows = Vec::new();
        if !self.nav_stack.is_empty() {
            rows.push(VisibleRow::ParentDir);
        }

        let needle = self
            .filter
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_lowercase());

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
        self.toast = Some((msg.into(), Instant::now()));
    }

    pub fn active_toast(&self) -> Option<&str> {
        self.toast.as_ref().and_then(|(msg, at)| {
            if at.elapsed() <= TOAST_TTL {
                Some(msg.as_str())
            } else {
                None
            }
        })
    }

    /// Polls background scan, rescan, and delete channels.
    pub fn on_tick(&mut self) {
        self.tick_count = self.tick_count.wrapping_add(1);

        if let Some((_, at)) = &self.toast {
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
                    self.clamp_cursor();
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

        if !outcome.succeeded_indices.is_empty() {
            let count = outcome.succeeded_indices.len();
            if let Some(root) = &mut self.root {
                root.remove_children(&self.nav_stack, &outcome.succeeded_indices);
            }
            self.selected.clear();
            self.clamp_cursor();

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
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => self.enter_selected(),
            KeyCode::Backspace | KeyCode::Left | KeyCode::Char('h') => self.go_parent(),
            KeyCode::Char(' ') => self.toggle_selection(),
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
                    self.clamp_cursor();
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
                self.clamp_cursor();
            }
            KeyCode::Esc => {
                self.filter_editing = false;
                self.filter = None;
                self.selected.clear();
                self.clamp_cursor();
            }
            KeyCode::Backspace => {
                if let Some(ref mut f) = self.filter {
                    f.pop();
                }
                self.selected.clear();
                self.set_current_cursor(0);
            }
            KeyCode::Char(c) => {
                let buf = self.filter.get_or_insert_with(String::new);
                buf.push(c);
                self.selected.clear();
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
            Modal::Info { lines } => {
                if !matches!(
                    key.code,
                    KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') | KeyCode::Char('i')
                ) {
                    self.modal = Some(Modal::Info { lines });
                }
            }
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
        if let VisibleRow::Child { child_index, .. } = row {
            if !self.selected.remove(&child_index) {
                self.selected.insert(child_index);
            }
            self.move_cursor(1);
        }
    }

    fn gather_delete_targets(&self) -> Vec<DeleteTarget> {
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
                DeleteTarget {
                    child_index: idx,
                    name: child.name.to_os_string(),
                    path: parent_path.join(&*child.name),
                    disk_size: child.disk_size,
                    apparent_size: child.apparent_size,
                }
            })
            .collect()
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
        self.resort_current_dir();
        self.clamp_cursor();
    }

    fn toggle_size_mode(&mut self) {
        self.size_mode = match self.size_mode {
            SizeMode::Disk => SizeMode::Apparent,
            SizeMode::Apparent => SizeMode::Disk,
        };
        self.selected.clear();
        self.resort_current_dir();
        self.clamp_cursor();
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
        let Some(VisibleRow::Child { child_index, .. }) = rows.get(self.current_cursor()).cloned()
        else {
            return;
        };

        let Some(dir) = self.current_dir() else {
            return;
        };
        let Some(child) = dir.children.get(child_index) else {
            return;
        };

        let full_path = self.current_path().join(&*child.name);
        let kind_label = match child.kind {
            NodeKind::Dir => "Directory",
            NodeKind::File => "File",
            NodeKind::Symlink => "Symlink",
            NodeKind::Other => "Special",
        };
        let mut flag_notes = Vec::new();
        if child.flags.read_error {
            flag_notes.push("unreadable (!)");
        }
        if child.flags.partial_error {
            flag_notes.push("partial read error (.)");
        }
        if child.flags.dataless {
            flag_notes.push("cloud-only / dataless (C)");
        }
        if child.flags.hardlink_dedup {
            flag_notes.push("hardlink deduplicated (H)");
        }
        let flags_text = if flag_notes.is_empty() {
            "None".to_string()
        } else {
            flag_notes.join(", ")
        };

        let lines = vec![
            ("Name".to_string(), child.display_name().into_owned()),
            ("Path".to_string(), full_path.to_string_lossy().into_owned()),
            ("Type".to_string(), kind_label.to_string()),
            (
                "Disk usage".to_string(),
                format!(
                    "{} ({} bytes)",
                    format_size(child.disk_size, self.unit_mode),
                    format_count(child.disk_size)
                ),
            ),
            (
                "Apparent size".to_string(),
                format!(
                    "{} ({} bytes)",
                    format_size(child.apparent_size, self.unit_mode),
                    format_count(child.apparent_size)
                ),
            ),
            ("Items".to_string(), format_count(child.total_items())),
            ("Flags".to_string(), flags_text),
        ];

        self.modal = Some(Modal::Info { lines });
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
}
