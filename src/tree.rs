use std::borrow::Cow;
use std::cmp::Ordering;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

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

    /// Removes `child_indices` from the node at `nav_stack` and updates all ancestor totals.
    pub fn remove_children(
        &mut self,
        nav_stack: &[usize],
        child_indices: &[usize],
    ) -> RemovedStats {
        if child_indices.is_empty() {
            return RemovedStats::default();
        }

        let mut unique_indices = child_indices.to_vec();
        unique_indices.sort_unstable_by(|a, b| b.cmp(a));
        unique_indices.dedup();

        let stats = {
            let Some(target) = self.resolve_node_mut(nav_stack) else {
                return RemovedStats::default();
            };

            let mut stats = RemovedStats::default();
            for idx in unique_indices {
                if idx < target.children.len() {
                    let removed = target.children.remove(idx);
                    stats.disk_size = stats.disk_size.saturating_add(removed.disk_size);
                    stats.apparent_size = stats.apparent_size.saturating_add(removed.apparent_size);
                    stats.items = stats.items.saturating_add(removed.total_items());
                }
            }
            stats
        };

        if stats.items == 0 {
            return stats;
        }

        // Subtract removed totals from the target directory and every ancestor up to root.
        let mut current = self;
        apply_removal_delta(current, stats);
        for &idx in nav_stack {
            if let Some(next) = current.children.get_mut(idx) {
                apply_removal_delta(next, stats);
                current = next;
            } else {
                break;
            }
        }

        stats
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
}
