use std::borrow::Cow;
use std::cmp::Ordering;
use std::ffi::{OsStr, OsString};
use std::path::{Component, Path, PathBuf};

/// Classification of a scanned filesystem entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeKind {
    Dir,
    File,
    Symlink,
    Other,
}

/// Compact diagnostic flags attached to a node.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct NodeFlags {
    pub read_error: bool,
    pub partial_error: bool,
    pub dataless: bool,
    pub hardlink_dedup: bool,
}

impl NodeFlags {
    /// Single-character status indicator similar to classic disk usage analyzers.
    pub fn badge(self) -> &'static str {
        if self.read_error {
            "!"
        } else if self.partial_error {
            "."
        } else if self.dataless {
            "C"
        } else if self.hardlink_dedup {
            "H"
        } else {
            " "
        }
    }
}

/// Which size metric is currently displayed and used for sorting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SizeMode {
    Disk,
    Apparent,
}

impl SizeMode {
    pub fn label(self) -> &'static str {
        match self {
            SizeMode::Disk => "Disk",
            SizeMode::Apparent => "Apparent",
        }
    }
}

/// Display units for byte counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnitMode {
    Binary,
    Si,
}

impl UnitMode {
    pub fn label(self) -> &'static str {
        match self {
            UnitMode::Binary => "IEC",
            UnitMode::Si => "SI",
        }
    }
}

/// Sort order for directory children.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortOrder {
    SizeDesc,
    SizeAsc,
    NameAsc,
    NameDesc,
    ItemsDesc,
}

impl SortOrder {
    pub fn next(self) -> Self {
        match self {
            SortOrder::SizeDesc => SortOrder::SizeAsc,
            SortOrder::SizeAsc => SortOrder::NameAsc,
            SortOrder::NameAsc => SortOrder::NameDesc,
            SortOrder::NameDesc => SortOrder::ItemsDesc,
            SortOrder::ItemsDesc => SortOrder::SizeDesc,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            SortOrder::SizeDesc => "Size v",
            SortOrder::SizeAsc => "Size ^",
            SortOrder::NameAsc => "Name ^",
            SortOrder::NameDesc => "Name v",
            SortOrder::ItemsDesc => "Items v",
        }
    }
}

/// Summary of bytes and item counts removed from a directory.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RemovedStats {
    pub disk_size: u64,
    pub apparent_size: u64,
    pub items: u64,
}

/// A node in the scanned filesystem tree.
#[derive(Debug, Clone)]
pub struct Node {
    pub name: Box<OsStr>,
    pub disk_size: u64,
    pub apparent_size: u64,
    pub descendant_count: u64,
    pub kind: NodeKind,
    pub flags: NodeFlags,
    pub children: Vec<Node>,
}

impl Node {
    /// Creates a new leaf or directory node.
    pub fn new(
        name: OsString,
        disk_size: u64,
        apparent_size: u64,
        descendant_count: u64,
        kind: NodeKind,
        flags: NodeFlags,
        children: Vec<Node>,
    ) -> Self {
        Self {
            name: name.into_boxed_os_str(),
            disk_size,
            apparent_size,
            descendant_count,
            kind,
            flags,
            children,
        }
    }

    /// Returns the size corresponding to the active `SizeMode`.
    pub fn size(&self, mode: SizeMode) -> u64 {
        match mode {
            SizeMode::Disk => self.disk_size,
            SizeMode::Apparent => self.apparent_size,
        }
    }

    /// Returns a UTF-8 lossy representation suitable for display.
    pub fn display_name(&self) -> Cow<'_, str> {
        self.name.to_string_lossy()
    }

    /// Returns true when the node represents a directory.
    pub fn is_dir(&self) -> bool {
        self.kind == NodeKind::Dir
    }

    /// Total items represented by this node itself plus its descendants.
    pub fn total_items(&self) -> u64 {
        1 + self.descendant_count
    }

    /// Sorts direct children using the specified order and size mode.
    pub fn sort_children(&mut self, order: SortOrder, size_mode: SizeMode) {
        self.children
            .sort_by(|a, b| compare_nodes(a, b, order, size_mode));
    }

    /// Resolves a node along `nav_stack` of child indices.
    pub fn resolve_node(&self, nav_stack: &[usize]) -> Option<&Node> {
        let mut current = self;
        for &idx in nav_stack {
            current = current.children.get(idx)?;
        }
        Some(current)
    }

    /// Resolves a mutable node along `nav_stack` of child indices.
    pub fn resolve_node_mut(&mut self, nav_stack: &[usize]) -> Option<&mut Node> {
        let mut current = self;
        for &idx in nav_stack {
            current = current.children.get_mut(idx)?;
        }
        Some(current)
    }

    /// Resolves the filesystem path corresponding to `nav_stack` rooted at `root_path`.
    pub fn resolve_path(&self, root_path: &Path, nav_stack: &[usize]) -> PathBuf {
        let mut path = root_path.to_path_buf();
        let mut current = self;
        for &idx in nav_stack {
            if let Some(child) = current.children.get(idx) {
                path.push(&*child.name);
                current = child;
            } else {
                break;
            }
        }
        path
    }

    /// Resolves the path relative to the scan root corresponding to `nav_stack`.
    ///
    /// Returns `"."` for the scan root directory itself, or the root entry's file name when
    /// the scan target is a single non-directory entry.
    pub fn resolve_relative_path(&self, nav_stack: &[usize]) -> PathBuf {
        if nav_stack.is_empty() {
            if !self.is_dir() && !self.name.is_empty() {
                PathBuf::from(&*self.name)
            } else {
                PathBuf::from(".")
            }
        } else {
            let rel = self.resolve_path(Path::new(""), nav_stack);
            if rel.as_os_str().is_empty() {
                PathBuf::from(".")
            } else {
                rel
            }
        }
    }

    /// Removes `child_indices` from the node at `nav_stack` and updates all ancestor totals.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn remove_children(
        &mut self,
        nav_stack: &[usize],
        child_indices: &[usize],
    ) -> RemovedStats {
        let paths: Vec<Vec<usize>> = child_indices
            .iter()
            .map(|&idx| {
                let mut path = Vec::with_capacity(nav_stack.len() + 1);
                path.extend_from_slice(nav_stack);
                path.push(idx);
                path
            })
            .collect();
        self.remove_paths(&paths)
    }

    /// Removes nodes at arbitrary index paths from the tree and updates all ancestor totals.
    ///
    /// Overlapping descendant paths are dropped and remaining paths are removed in descending
    /// lexicographic order so sibling index shifts never invalidate subsequent removals.
    pub fn remove_paths(&mut self, paths: &[Vec<usize>]) -> RemovedStats {
        if paths.is_empty() {
            return RemovedStats::default();
        }

        // Keep non-empty paths, deduplicate, and drop any path covered by an ancestor path.
        let mut sorted: Vec<Vec<usize>> = paths.iter().filter(|p| !p.is_empty()).cloned().collect();
        sorted.sort();
        sorted.dedup();

        let mut disjoint: Vec<Vec<usize>> = Vec::with_capacity(sorted.len());
        for path in sorted {
            if disjoint
                .last()
                .is_some_and(|prev| path.len() > prev.len() && path.starts_with(prev))
            {
                continue;
            }
            disjoint.push(path);
        }

        // Remove in descending lexicographic order so higher sibling indices are removed first.
        disjoint.sort_by(|a, b| b.cmp(a));

        let mut total = RemovedStats::default();
        for path in disjoint {
            let (parent_stack, last) = path.split_at(path.len() - 1);
            let child_idx = last[0];

            let removed_one = {
                let Some(parent) = self.resolve_node_mut(parent_stack) else {
                    continue;
                };
                if child_idx >= parent.children.len() {
                    continue;
                }
                let removed = parent.children.remove(child_idx);
                RemovedStats {
                    disk_size: removed.disk_size,
                    apparent_size: removed.apparent_size,
                    items: removed.total_items(),
                }
            };

            if removed_one.items > 0 {
                let mut current = &mut *self;
                apply_removal_delta(current, removed_one);
                for &idx in parent_stack {
                    if let Some(next) = current.children.get_mut(idx) {
                        apply_removal_delta(next, removed_one);
                        current = next;
                    } else {
                        break;
                    }
                }
                total.disk_size = total.disk_size.saturating_add(removed_one.disk_size);
                total.apparent_size = total
                    .apparent_size
                    .saturating_add(removed_one.apparent_size);
                total.items = total.items.saturating_add(removed_one.items);
            }
        }

        total
    }

    /// Replaces the subtree at `nav_stack` with `new_node`, adjusting all ancestor totals.
    pub fn replace_subtree(&mut self, nav_stack: &[usize], new_node: Node) {
        if nav_stack.is_empty() {
            *self = new_node;
            return;
        }

        let Some(existing) = self.resolve_node(nav_stack) else {
            return;
        };

        let disk_delta = new_node.disk_size as i128 - existing.disk_size as i128;
        let apparent_delta = new_node.apparent_size as i128 - existing.apparent_size as i128;
        let count_delta = new_node.descendant_count as i128 - existing.descendant_count as i128;

        // Update root and intermediate ancestors (stop before the replaced node itself).
        let mut current = self;
        apply_signed_delta(current, disk_delta, apparent_delta, count_delta);
        for &idx in &nav_stack[..nav_stack.len() - 1] {
            if let Some(next) = current.children.get_mut(idx) {
                apply_signed_delta(next, disk_delta, apparent_delta, count_delta);
                current = next;
            } else {
                return;
            }
        }

        let last_idx = nav_stack[nav_stack.len() - 1];
        if let Some(slot) = current.children.get_mut(last_idx) {
            *slot = new_node;
        }
    }
}

fn apply_removal_delta(node: &mut Node, stats: RemovedStats) {
    node.disk_size = node.disk_size.saturating_sub(stats.disk_size);
    node.apparent_size = node.apparent_size.saturating_sub(stats.apparent_size);
    node.descendant_count = node.descendant_count.saturating_sub(stats.items);
}

fn apply_signed_delta(node: &mut Node, disk_delta: i128, apparent_delta: i128, count_delta: i128) {
    node.disk_size = apply_i128_delta(node.disk_size, disk_delta);
    node.apparent_size = apply_i128_delta(node.apparent_size, apparent_delta);
    node.descendant_count = apply_i128_delta(node.descendant_count, count_delta);
}

fn apply_i128_delta(base: u64, delta: i128) -> u64 {
    let updated = (base as i128) + delta;
    if updated <= 0 {
        0
    } else if updated > u64::MAX as i128 {
        u64::MAX
    } else {
        updated as u64
    }
}

fn compare_nodes(a: &Node, b: &Node, order: SortOrder, size_mode: SizeMode) -> Ordering {
    match order {
        SortOrder::SizeDesc => b
            .size(size_mode)
            .cmp(&a.size(size_mode))
            .then_with(|| compare_names(a, b)),
        SortOrder::SizeAsc => a
            .size(size_mode)
            .cmp(&b.size(size_mode))
            .then_with(|| compare_names(a, b)),
        SortOrder::NameAsc => compare_names(a, b),
        SortOrder::NameDesc => compare_names(b, a),
        SortOrder::ItemsDesc => b
            .total_items()
            .cmp(&a.total_items())
            .then_with(|| b.size(size_mode).cmp(&a.size(size_mode)))
            .then_with(|| compare_names(a, b)),
    }
}

fn compare_names(a: &Node, b: &Node) -> Ordering {
    // Keep directories grouped gently ahead only on identical lowercased names,
    // while sorting case-insensitively first and raw OsStr as deterministic tie-breaker.
    let a_lower = a.display_name().to_lowercase();
    let b_lower = b.display_name().to_lowercase();
    a_lower.cmp(&b_lower).then_with(|| a.name.cmp(&b.name))
}

/// Formats a byte size cleanly in binary IEC or decimal SI units.
pub fn format_size(bytes: u64, unit: UnitMode) -> String {
    const BINARY_UNITS: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    const SI_UNITS: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];

    let (base, labels) = match unit {
        UnitMode::Binary => (1024.0_f64, &BINARY_UNITS),
        UnitMode::Si => (1000.0_f64, &SI_UNITS),
    };

    if bytes < base as u64 {
        return format!("{bytes} B");
    }

    let mut value = bytes as f64;
    let mut idx = 0usize;
    while value >= base && idx + 1 < labels.len() {
        value /= base;
        idx += 1;
    }

    if value >= 100.0 {
        format!("{value:.0} {}", labels[idx])
    } else if value >= 10.0 {
        format!("{value:.1} {}", labels[idx])
    } else {
        format!("{value:.2} {}", labels[idx])
    }
}

/// Formats an item count with comma separators for readability.
pub fn format_count(count: u64) -> String {
    let raw = count.to_string();
    let mut out = String::with_capacity(raw.len() + raw.len() / 3);
    for (idx, ch) in raw.chars().rev().enumerate() {
        if idx > 0 && idx % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

/// Resolves `path` to a clean, normalized absolute `PathBuf` without `.` or `..` segments.
///
/// - Relative paths (and empty paths treated as `.`) are anchored against the current working
///   directory via `std::path::absolute`.
/// - Does not dereference a symlink at the target path itself, preserving symlink entries and
///   dangling symlinks without adding Windows `\\?\` verbatim prefixes.
/// - On Unix, if the path contains `..`, resolves the prefix up through the last `..` via the
///   filesystem so `symlink/..` matches OS traversal.
/// - Returns `Err` if the working directory or any `..` prefix cannot be resolved to a clean
///   absolute path.
pub fn resolve_absolute_path(path: &Path) -> Result<PathBuf, String> {
    resolve_absolute_path_with(path, |p| std::path::absolute(p))
}

fn resolve_absolute_path_with<F>(path: &Path, make_absolute: F) -> Result<PathBuf, String>
where
    F: FnOnce(&Path) -> std::io::Result<PathBuf>,
{
    let input = if path.as_os_str().is_empty() {
        Path::new(".")
    } else {
        path
    };

    let anchored = make_absolute(input).map_err(|err| {
        format!(
            "Cannot resolve absolute path for '{}': {err}",
            input.display()
        )
    })?;

    #[cfg(unix)]
    let normalized = {
        let comps: Vec<Component<'_>> = anchored.components().collect();
        if let Some(last_parent_idx) = comps
            .iter()
            .rposition(|c| matches!(c, Component::ParentDir))
        {
            let mut prefix = PathBuf::new();
            for c in &comps[..=last_parent_idx] {
                prefix.push(c.as_os_str());
            }
            let mut canon = std::fs::canonicalize(&prefix).map_err(|err| {
                format!(
                    "Cannot resolve absolute path for '{}': {err}",
                    input.display()
                )
            })?;
            for c in &comps[last_parent_idx + 1..] {
                if let Component::Normal(part) = c {
                    canon.push(part);
                }
            }
            canon
        } else {
            lexical_normalize(&anchored)
        }
    };

    #[cfg(not(unix))]
    let normalized = lexical_normalize(&anchored);

    if !normalized.is_absolute()
        || normalized
            .components()
            .any(|c| matches!(c, Component::CurDir | Component::ParentDir))
    {
        return Err(format!(
            "Cannot resolve absolute path for '{}'",
            input.display()
        ));
    }

    Ok(normalized)
}

fn lexical_normalize(path: &Path) -> PathBuf {
    let mut prefix: Option<OsString> = None;
    let mut has_root = false;
    let mut stack: Vec<OsString> = Vec::new();

    for comp in path.components() {
        match comp {
            Component::Prefix(p) => {
                prefix = Some(p.as_os_str().to_os_string());
                has_root = false;
                stack.clear();
            }
            Component::RootDir => {
                has_root = true;
                stack.clear();
            }
            Component::CurDir => {}
            Component::ParentDir => {
                if stack.last().is_some_and(|last| last != "..") {
                    stack.pop();
                } else if !has_root {
                    stack.push(OsString::from(".."));
                }
            }
            Component::Normal(part) => {
                stack.push(part.to_os_string());
            }
        }
    }

    let mut out = PathBuf::new();
    if let Some(p) = prefix {
        out.push(p);
    }
    if has_root {
        out.push(Component::RootDir.as_os_str());
    }
    for part in stack {
        out.push(part);
    }
    if out.as_os_str().is_empty() {
        out.push(".");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file_node(name: &str, disk: u64, apparent: u64) -> Node {
        Node::new(
            OsString::from(name),
            disk,
            apparent,
            0,
            NodeKind::File,
            NodeFlags::default(),
            Vec::new(),
        )
    }

    fn dir_node(name: &str, children: Vec<Node>) -> Node {
        let disk = children.iter().map(|c| c.disk_size).sum();
        let apparent = children.iter().map(|c| c.apparent_size).sum();
        let descendants = children.iter().map(|c| c.total_items()).sum();
        Node::new(
            OsString::from(name),
            disk,
            apparent,
            descendants,
            NodeKind::Dir,
            NodeFlags::default(),
            children,
        )
    }

    #[test]
    fn formats_binary_and_si_sizes() {
        assert_eq!(format_size(0, UnitMode::Binary), "0 B");
        assert_eq!(format_size(512, UnitMode::Binary), "512 B");
        assert_eq!(format_size(1024, UnitMode::Binary), "1.00 KiB");
        assert_eq!(format_size(15 * 1024 * 1024, UnitMode::Binary), "15.0 MiB");
        assert_eq!(format_size(1000, UnitMode::Si), "1.00 KB");
        assert_eq!(format_size(250 * 1000 * 1000, UnitMode::Si), "250 MB");
    }

    #[test]
    fn formats_counts() {
        assert_eq!(format_count(0), "0");
        assert_eq!(format_count(999), "999");
        assert_eq!(format_count(1_234_567), "1,234,567");
    }

    #[test]
    fn remove_children_updates_ancestors_accurately() {
        let leaf_a = file_node("a.bin", 4096, 3000);
        let leaf_b = file_node("b.bin", 8192, 7000);
        let sub = dir_node("sub", vec![leaf_a, leaf_b]);
        let sibling = file_node("keep.txt", 4096, 100);
        let mut root = dir_node("root", vec![sub, sibling]);

        assert_eq!(root.disk_size, 16384);
        assert_eq!(root.apparent_size, 10100);
        assert_eq!(root.descendant_count, 4);

        let stats = root.remove_children(&[0], &[0, 1, 0]);
        assert_eq!(stats.disk_size, 12288);
        assert_eq!(stats.apparent_size, 10000);
        assert_eq!(stats.items, 2);

        assert_eq!(root.children[0].disk_size, 0);
        assert_eq!(root.children[0].descendant_count, 0);
        assert!(root.children[0].children.is_empty());
        assert_eq!(root.disk_size, 4096);
        assert_eq!(root.apparent_size, 100);
        assert_eq!(root.descendant_count, 2);
    }

    #[test]
    fn remove_paths_across_multiple_depths_updates_all_ancestors() {
        let deep_a = file_node("deep_a.bin", 4096, 3000);
        let deep_b = file_node("deep_b.bin", 8192, 6000);
        let deep_keep = file_node("deep_keep.bin", 2048, 1500);
        let nested = dir_node("nested", vec![deep_a, deep_b, deep_keep]);
        let branch_a = dir_node(
            "branch_a",
            vec![nested, file_node("sibling.bin", 1024, 500)],
        );
        let cache = dir_node("node_modules", vec![file_node("pkg.js", 16384, 12000)]);
        let branch_b = dir_node("branch_b", vec![cache, file_node("keep.rs", 512, 200)]);
        let mut root = dir_node("root", vec![branch_a, branch_b]);

        // Remove two siblings inside branch_a/nested, one file in branch_a, and branch_b/node_modules
        // (plus a redundant descendant path inside node_modules to verify prefix deduplication).
        let stats = root.remove_paths(&[
            vec![0, 0, 0],
            vec![0, 0, 1],
            vec![0, 1],
            vec![1, 0],
            vec![1, 0, 0],
        ]);

        assert_eq!(stats.disk_size, 4096 + 8192 + 1024 + 16384);
        assert_eq!(stats.apparent_size, 3000 + 6000 + 500 + 12000);
        assert_eq!(stats.items, 1 + 1 + 1 + 2);

        assert_eq!(root.disk_size, 2048 + 512);
        assert_eq!(root.apparent_size, 1500 + 200);
        assert_eq!(root.children[0].disk_size, 2048);
        assert_eq!(root.children[0].children.len(), 1);
        assert_eq!(root.children[0].children[0].children.len(), 1);
        assert_eq!(
            root.children[0].children[0].children[0].display_name(),
            "deep_keep.bin"
        );
        assert_eq!(root.children[1].disk_size, 512);
        assert_eq!(root.children[1].children.len(), 1);
        assert_eq!(root.children[1].children[0].display_name(), "keep.rs");
    }

    #[test]
    fn replace_subtree_adjusts_ancestor_deltas() {
        let sub = dir_node("sub", vec![file_node("old.bin", 8192, 5000)]);
        let mut root = dir_node("root", vec![sub, file_node("other.bin", 4096, 1000)]);

        let replacement = dir_node(
            "sub",
            vec![
                file_node("new1.bin", 16384, 10000),
                file_node("new2.bin", 4096, 2000),
            ],
        );
        root.replace_subtree(&[0], replacement);

        assert_eq!(root.disk_size, 24576);
        assert_eq!(root.apparent_size, 13000);
        assert_eq!(root.descendant_count, 4);
    }

    #[test]
    fn sorts_children_across_orders() {
        let mut root = dir_node(
            "root",
            vec![
                file_node("beta", 100, 100),
                file_node("Alpha", 300, 300),
                dir_node(
                    "gamma",
                    vec![file_node("x", 50, 50), file_node("y", 50, 50)],
                ),
            ],
        );

        root.sort_children(SortOrder::SizeDesc, SizeMode::Disk);
        assert_eq!(root.children[0].display_name(), "Alpha");

        root.sort_children(SortOrder::NameAsc, SizeMode::Disk);
        assert_eq!(root.children[0].display_name(), "Alpha");
        assert_eq!(root.children[1].display_name(), "beta");
        assert_eq!(root.children[2].display_name(), "gamma");

        root.sort_children(SortOrder::ItemsDesc, SizeMode::Disk);
        assert_eq!(root.children[0].display_name(), "gamma");
    }

    #[test]
    fn node_flags_badge_prioritizes_indicators() {
        assert_eq!(NodeFlags::default().badge(), " ");
        assert_eq!(
            NodeFlags {
                hardlink_dedup: true,
                ..NodeFlags::default()
            }
            .badge(),
            "H"
        );
        assert_eq!(
            NodeFlags {
                dataless: true,
                hardlink_dedup: true,
                ..NodeFlags::default()
            }
            .badge(),
            "C"
        );
        assert_eq!(
            NodeFlags {
                partial_error: true,
                dataless: true,
                ..NodeFlags::default()
            }
            .badge(),
            "."
        );
        assert_eq!(
            NodeFlags {
                read_error: true,
                partial_error: true,
                ..NodeFlags::default()
            }
            .badge(),
            "!"
        );
    }

    #[test]
    fn resolves_relative_and_dot_segments() {
        use std::time::{SystemTime, UNIX_EPOCH};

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
        let base_parent = std::env::temp_dir().join(format!(
            "tdu_rel_path_test_{}_{}",
            std::process::id(),
            stamp
        ));
        let cwd = base_parent.join("app");
        let sub = cwd.join("sub");
        let sibling = base_parent.join("sibling");
        std::fs::create_dir_all(&sub).expect("create sub dir");
        std::fs::create_dir_all(&sibling).expect("create sibling dir");
        let _guard = TempDirGuard {
            path: base_parent.clone(),
        };

        let anchor = |p: &Path| {
            if p.is_absolute() {
                Ok(p.to_path_buf())
            } else {
                Ok(cwd.join(p))
            }
        };

        assert_eq!(
            resolve_absolute_path_with(Path::new("."), anchor).expect("dot"),
            cwd
        );
        assert_eq!(
            resolve_absolute_path_with(Path::new(""), anchor).expect("empty"),
            cwd
        );
        assert_eq!(
            resolve_absolute_path_with(Path::new("./src/./main.rs"), anchor).expect("curdir"),
            cwd.join("src").join("main.rs")
        );

        #[cfg(unix)]
        let expected_parent = std::fs::canonicalize(&base_parent).expect("canonicalize parent");
        #[cfg(not(unix))]
        let expected_parent = base_parent.clone();

        assert_eq!(
            resolve_absolute_path_with(Path::new("../sibling/file.txt"), anchor).expect("parent"),
            expected_parent.join("sibling").join("file.txt")
        );
        assert_eq!(
            resolve_absolute_path_with(&cwd.join("sub").join("..").join("file.txt"), anchor)
                .expect("nested parent"),
            expected_parent.join("app").join("file.txt")
        );
    }

    #[test]
    fn returns_err_when_anchoring_fails_or_remains_relative() {
        assert!(resolve_absolute_path_with(Path::new("."), |_| {
            Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "cwd removed",
            ))
        })
        .is_err());

        assert!(resolve_absolute_path_with(Path::new("foo"), |_| {
            Ok(PathBuf::from("relative/foo"))
        })
        .is_err());
    }

    #[test]
    fn resolves_current_dir_dot_to_clean_absolute_path() {
        let abs = resolve_absolute_path(Path::new(".")).expect("resolve dot");
        assert!(abs.is_absolute(), "expected absolute path, got {abs:?}");
        assert!(
            !abs.components()
                .any(|c| matches!(c, Component::CurDir | Component::ParentDir)),
            "expected no . or .. components, got {abs:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn resolves_parent_after_symlink_while_preserving_leaf_symlinks() {
        use std::os::unix::fs::symlink;
        use std::time::{SystemTime, UNIX_EPOCH};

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
        let root = std::env::temp_dir().join(format!(
            "tdu_abs_path_test_{}_{}",
            std::process::id(),
            stamp
        ));
        let real_parent = root.join("real").join("parent");
        let real_sub = real_parent.join("sub");
        std::fs::create_dir_all(&real_sub).expect("create test dirs");
        let _guard = TempDirGuard { path: root.clone() };

        let alias = root.join("alias");
        symlink(&real_sub, &alias).expect("create dir symlink");

        let dangling_link = real_parent.join("dangling_link");
        symlink(Path::new("/nonexistent_target_xyz"), &dangling_link)
            .expect("create dangling symlink");

        let expected_parent = std::fs::canonicalize(&real_parent).expect("canonicalize parent");
        assert_eq!(
            resolve_absolute_path(&alias.join("..")).expect("symlink parent"),
            expected_parent
        );
        assert_eq!(
            resolve_absolute_path(&alias.join("..").join("dangling_link"))
                .expect("symlink parent with dangling leaf"),
            expected_parent.join("dangling_link")
        );
        assert_eq!(
            resolve_absolute_path(&dangling_link).expect("dangling leaf"),
            dangling_link
        );
    }

    #[test]
    fn resolves_paths_relative_to_scan_root() {
        let sub = dir_node(
            "sub",
            vec![file_node("a.bin", 100, 100), file_node("b.bin", 200, 200)],
        );
        let root = dir_node("root", vec![sub]);

        assert_eq!(root.resolve_relative_path(&[]), Path::new("."));
        assert_eq!(root.resolve_relative_path(&[0]), Path::new("sub"));
        assert_eq!(
            root.resolve_relative_path(&[0, 1]),
            Path::new("sub").join("b.bin")
        );

        let file_root = file_node("notes.txt", 100, 100);
        assert_eq!(file_root.resolve_relative_path(&[]), Path::new("notes.txt"));
    }
}
