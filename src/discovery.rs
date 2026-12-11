use crate::tree::{Node, NodeFlags, NodeKind, SizeMode, SortOrder};
use std::cmp::{Ordering, Reverse};
use std::collections::BinaryHeap;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Maximum number of files collected in the Top Files view.
pub const TOP_FILES_LIMIT: usize = 200;

/// Flattened descendant entry used by Top Files and Cleanable Caches views.
#[derive(Debug, Clone)]
pub struct FlatEntry {
    pub tree_path: Vec<usize>,
    pub rel_path: String,
    pub full_path: PathBuf,
    pub name: OsString,
    pub disk_size: u64,
    pub apparent_size: u64,
    pub total_items: u64,
    pub kind: NodeKind,
    pub flags: NodeFlags,
    pub category: Option<&'static str>,
}

impl FlatEntry {
    /// Returns the size corresponding to the active `SizeMode`.
    pub fn size(&self, mode: SizeMode) -> u64 {
        match mode {
            SizeMode::Disk => self.disk_size,
            SizeMode::Apparent => self.apparent_size,
        }
    }
}

/// Sorts flat discovery entries according to the active sort order and size metric.
pub fn sort_flat_entries(entries: &mut [FlatEntry], order: SortOrder, size_mode: SizeMode) {
    entries.sort_by(|a, b| match order {
        SortOrder::SizeDesc => b
            .size(size_mode)
            .cmp(&a.size(size_mode))
            .then_with(|| cmp_rel_path(a, b)),
        SortOrder::SizeAsc => a
            .size(size_mode)
            .cmp(&b.size(size_mode))
            .then_with(|| cmp_rel_path(a, b)),
        SortOrder::NameAsc => cmp_rel_path(a, b),
        SortOrder::NameDesc => cmp_rel_path(b, a),
        SortOrder::ItemsDesc => b
            .total_items
            .cmp(&a.total_items)
            .then_with(|| b.size(size_mode).cmp(&a.size(size_mode)))
            .then_with(|| cmp_rel_path(a, b)),
    });
}

fn cmp_rel_path(a: &FlatEntry, b: &FlatEntry) -> Ordering {
    a.rel_path
        .to_lowercase()
        .cmp(&b.rel_path.to_lowercase())
        .then_with(|| a.rel_path.cmp(&b.rel_path))
}

#[derive(Eq, PartialEq)]
struct HeapCandidate {
    size: u64,
    seq: usize,
    rel_indices: Vec<usize>,
}

impl Ord for HeapCandidate {
    fn cmp(&self, other: &Self) -> Ordering {
        self.size
            .cmp(&other.size)
            .then_with(|| other.seq.cmp(&self.seq))
    }
}

impl PartialOrd for HeapCandidate {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Collects up to `limit` largest files strictly beneath `base_node`.
pub fn collect_top_files(
    base_node: &Node,
    base_nav_stack: &[usize],
    base_full_path: &Path,
    size_mode: SizeMode,
    sort_order: SortOrder,
    filter: Option<&str>,
    limit: usize,
) -> Vec<FlatEntry> {
    if limit == 0 {
        return Vec::new();
    }

    let needle = filter
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase);

    let mut heap: BinaryHeap<Reverse<HeapCandidate>> = BinaryHeap::with_capacity(limit + 1);
    let mut seq = 0usize;
    let mut rel_indices = Vec::new();

    if let Some(ref query) = needle {
        let mut rel_parts = Vec::new();
        walk_top_files_filtered(
            base_node,
            size_mode,
            limit,
            query,
            &mut rel_indices,
            &mut rel_parts,
            &mut seq,
            &mut heap,
        );
    } else {
        walk_top_files_fast(
            base_node,
            size_mode,
            limit,
            &mut rel_indices,
            &mut seq,
            &mut heap,
        );
    }

    let mut entries = Vec::with_capacity(heap.len());
    for Reverse(candidate) in heap {
        if let Some(entry) = materialize_entry(
            base_node,
            base_nav_stack,
            base_full_path,
            &candidate.rel_indices,
            None,
        ) {
            entries.push(entry);
        }
    }

    sort_flat_entries(&mut entries, sort_order, size_mode);
    entries
}

fn push_candidate(
    heap: &mut BinaryHeap<Reverse<HeapCandidate>>,
    limit: usize,
    size: u64,
    seq: &mut usize,
    rel_indices: &[usize],
) {
    if heap.len() < limit {
        *seq = seq.wrapping_add(1);
        heap.push(Reverse(HeapCandidate {
            size,
            seq: *seq,
            rel_indices: rel_indices.to_vec(),
        }));
    } else if let Some(Reverse(smallest)) = heap.peek() {
        if size > smallest.size {
            heap.pop();
            *seq = seq.wrapping_add(1);
            heap.push(Reverse(HeapCandidate {
                size,
                seq: *seq,
                rel_indices: rel_indices.to_vec(),
            }));
        }
    }
}

fn walk_top_files_fast(
    node: &Node,
    size_mode: SizeMode,
    limit: usize,
    rel_indices: &mut Vec<usize>,
    seq: &mut usize,
    heap: &mut BinaryHeap<Reverse<HeapCandidate>>,
) {
    for (idx, child) in node.children.iter().enumerate() {
        rel_indices.push(idx);
        match child.kind {
            NodeKind::File => {
                push_candidate(heap, limit, child.size(size_mode), seq, rel_indices);
            }
            NodeKind::Dir => {
                walk_top_files_fast(child, size_mode, limit, rel_indices, seq, heap);
            }
            _ => {}
        }
        rel_indices.pop();
    }
}

#[allow(clippy::too_many_arguments)]
fn walk_top_files_filtered(
    node: &Node,
    size_mode: SizeMode,
    limit: usize,
    query: &str,
    rel_indices: &mut Vec<usize>,
    rel_parts: &mut Vec<String>,
    seq: &mut usize,
    heap: &mut BinaryHeap<Reverse<HeapCandidate>>,
) {
    for (idx, child) in node.children.iter().enumerate() {
        rel_indices.push(idx);
        rel_parts.push(child.display_name().into_owned());
        match child.kind {
            NodeKind::File => {
                let rel_lower = rel_parts.join("/").to_lowercase();
                if rel_lower.contains(query) {
                    push_candidate(heap, limit, child.size(size_mode), seq, rel_indices);
                }
            }
            NodeKind::Dir => {
                walk_top_files_filtered(
                    child,
                    size_mode,
                    limit,
                    query,
                    rel_indices,
                    rel_parts,
                    seq,
                    heap,
                );
            }
            _ => {}
        }
        rel_parts.pop();
        rel_indices.pop();
    }
}

fn materialize_entry(
    base_node: &Node,
    base_nav_stack: &[usize],
    base_full_path: &Path,
    rel_indices: &[usize],
    category: Option<&'static str>,
) -> Option<FlatEntry> {
    let mut current = base_node;
    let mut full_path = base_full_path.to_path_buf();
    let mut rel_parts = Vec::with_capacity(rel_indices.len());

    for &idx in rel_indices {
        let child = current.children.get(idx)?;
        full_path.push(&*child.name);
        rel_parts.push(child.display_name().into_owned());
        current = child;
    }

    let mut rel_path = rel_parts.join("/");
    if current.is_dir() {
        rel_path.push('/');
    }

    let mut tree_path = Vec::with_capacity(base_nav_stack.len() + rel_indices.len());
    tree_path.extend_from_slice(base_nav_stack);
    tree_path.extend_from_slice(rel_indices);

    Some(FlatEntry {
        tree_path,
        rel_path,
        full_path,
        name: current.name.to_os_string(),
        disk_size: current.disk_size,
        apparent_size: current.apparent_size,
        total_items: current.total_items(),
        kind: current.kind,
        flags: current.flags,
        category,
    })
}

fn has_child(node: &Node, name: &str) -> bool {
    let needle = OsStr::new(name);
    node.children.iter().any(|c| c.name.as_ref() == needle)
}

fn has_any_child(node: &Node, names: &[&str]) -> bool {
    names.iter().any(|name| has_child(node, name))
}

/// Classifies whether `dir` is a well-known regenerable build or dependency cache directory.
///
/// Rules are intentionally conservative to avoid false positives on user source directories
/// such as `src/target` or uncommitted data folders.
pub fn classify_cleanable_cache(dir: &Node, parent: &Node) -> Option<&'static str> {
    if !dir.is_dir() || (dir.disk_size == 0 && dir.apparent_size == 0) || dir.flags.dataless {
        return None;
    }

    let name = dir.name.to_str()?;
    match name {
        "node_modules" => Some("Node.js dependencies"),
        ".pnpm-store" => Some("pnpm store cache"),
        ".next" => Some("Next.js build cache"),
        ".nuxt" => Some("Nuxt build cache"),
        ".svelte-kit" => Some("SvelteKit build cache"),
        ".turbo" => Some("Turborepo cache"),
        ".parcel-cache" => Some("Parcel build cache"),
        ".angular" => Some("Angular CLI cache"),
        "__pycache__" => Some("Python bytecode cache"),
        ".pytest_cache" => Some("pytest cache"),
        ".mypy_cache" => Some("mypy cache"),
        ".ruff_cache" => Some("Ruff cache"),
        ".tox" | ".nox" => Some("Python test environments"),
        ".venv" | "venv" if has_child(dir, "pyvenv.cfg") => Some("Python virtual environment"),
        "target"
            if has_child(dir, "CACHEDIR.TAG")
                || has_child(dir, ".rustc_info.json")
                || has_child(parent, "Cargo.toml") =>
        {
            Some("Rust / Cargo target")
        }
        "target" if has_any_child(parent, &["pom.xml", "build.sbt"]) => Some("JVM build target"),
        ".gradle"
            if has_any_child(
                parent,
                &[
                    "build.gradle",
                    "build.gradle.kts",
                    "settings.gradle",
                    "settings.gradle.kts",
                    "gradlew",
                ],
            ) =>
        {
            Some("Gradle project cache")
        }
        "caches" | "daemon" | "wrapper" if parent.name.as_ref() == OsStr::new(".gradle") => {
            Some("Gradle user cache")
        }
        "build"
            if has_any_child(
                parent,
                &[
                    "build.gradle",
                    "build.gradle.kts",
                    "settings.gradle",
                    "settings.gradle.kts",
                ],
            ) =>
        {
            Some("Gradle build output")
        }
        "build" if has_child(parent, "pubspec.yaml") => Some("Flutter / Dart build output"),
        "build" if has_child(dir, "CMakeCache.txt") => Some("CMake build directory"),
        ".dart_tool" => Some("Dart / Flutter tool cache"),
        ".build" if has_child(parent, "Package.swift") => Some("SwiftPM build artifacts"),
        "Pods" if has_child(parent, "Podfile") => Some("CocoaPods dependencies"),
        "DerivedData"
            if parent.name.as_ref() == OsStr::new("Xcode")
                || has_child(dir, "ModuleCache.noindex") =>
        {
            Some("Xcode DerivedData")
        }
        ".zig-cache" | "zig-cache" => Some("Zig build cache"),
        ".terraform" => Some("Terraform provider cache"),
        ".ccache" | ".sccache" => Some("Compiler cache"),
        _ if has_child(dir, "CACHEDIR.TAG") => Some("Tagged cache (CACHEDIR.TAG)"),
        _ => None,
    }
}

/// Collects disjoint regenerable cache directories strictly beneath `base_node`.
pub fn collect_cleanable_caches(
    base_node: &Node,
    base_nav_stack: &[usize],
    base_full_path: &Path,
    size_mode: SizeMode,
    sort_order: SortOrder,
) -> Vec<FlatEntry> {
    let mut entries = Vec::new();
    let mut rel_indices = Vec::new();

    walk_cleanable_caches(
        base_node,
        base_node,
        base_nav_stack,
        base_full_path,
        &mut rel_indices,
        &mut entries,
    );

    sort_flat_entries(&mut entries, sort_order, size_mode);
    entries
}

fn walk_cleanable_caches(
    base_node: &Node,
    parent: &Node,
    base_nav_stack: &[usize],
    base_full_path: &Path,
    rel_indices: &mut Vec<usize>,
    out: &mut Vec<FlatEntry>,
) {
    for (idx, child) in parent.children.iter().enumerate() {
        if !child.is_dir() {
            continue;
        }
        rel_indices.push(idx);
        if let Some(category) = classify_cleanable_cache(child, parent) {
            if let Some(entry) = materialize_entry(
                base_node,
                base_nav_stack,
                base_full_path,
                rel_indices,
                Some(category),
            ) {
                out.push(entry);
            }
            // Do not recurse into matched cache directories so nested caches are never
            // double-counted or double-targeted.
        } else {
            walk_cleanable_caches(
                base_node,
                child,
                base_nav_stack,
                base_full_path,
                rel_indices,
                out,
            );
        }
        rel_indices.pop();
    }
}

/// Inspects a filesystem path on demand and formats its last-modified timestamp in UTC + relative age.
pub fn inspect_modified_label(path: &Path) -> Option<String> {
    let mtime = fs::symlink_metadata(path).ok()?.modified().ok()?;
    format_system_time(mtime, SystemTime::now())
}

/// Formats `mtime` relative to `now` as `YYYY-MM-DD HH:MM UTC (<relative age>)`.
pub fn format_system_time(mtime: SystemTime, now: SystemTime) -> Option<String> {
    let secs = mtime.duration_since(UNIX_EPOCH).ok()?.as_secs() as i64;
    let days = secs.div_euclid(86_400);
    let sod = secs.rem_euclid(86_400);
    let hour = sod / 3_600;
    let minute = (sod % 3_600) / 60;

    // Howard Hinnant's civil-from-days algorithm (Gregorian calendar).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };

    let utc = format!("{year:04}-{m:02}-{d:02} {hour:02}:{minute:02} UTC");
    match now.duration_since(mtime) {
        Err(_) => Some(utc),
        Ok(age) => {
            let secs_ago = age.as_secs();
            let rel = if secs_ago < 60 {
                "just now".to_string()
            } else if secs_ago < 3_600 {
                format!("{}m ago", secs_ago / 60)
            } else if secs_ago < 86_400 {
                format!("{}h ago", secs_ago / 3_600)
            } else if secs_ago < 30 * 86_400 {
                let d_ago = secs_ago / 86_400;
                if d_ago == 1 {
                    "1 day ago".to_string()
                } else {
                    format!("{d_ago} days ago")
                }
            } else if secs_ago < 365 * 86_400 {
                let mos = (secs_ago / (30 * 86_400)).max(1);
                if mos == 1 {
                    "1 month ago".to_string()
                } else {
                    format!("{mos} months ago")
                }
            } else {
                format!("{:.1} years ago", age.as_secs_f64() / (365.25 * 86_400.0))
            };
            Some(format!("{utc} ({rel})"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn file_node(name: &str, size: u64) -> Node {
        Node::new(
            OsString::from(name),
            size,
            size,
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
    fn top_files_collects_largest_across_depths_and_filters() {
        let root = dir_node(
            "root",
            vec![
                dir_node(
                    "logs",
                    vec![file_node("app.log", 500), file_node("old.log", 9_000)],
                ),
                dir_node(
                    "media",
                    vec![dir_node("2026", vec![file_node("clip.mp4", 20_000)])],
                ),
                file_node("readme.md", 100),
            ],
        );

        let top2 = collect_top_files(
            &root,
            &[],
            Path::new("/tmp/root"),
            SizeMode::Disk,
            SortOrder::SizeDesc,
            None,
            2,
        );
        assert_eq!(top2.len(), 2);
        assert_eq!(top2[0].rel_path, "media/2026/clip.mp4");
        assert_eq!(top2[0].tree_path, vec![1, 0, 0]);
        assert_eq!(top2[1].rel_path, "logs/old.log");
        assert_eq!(top2[1].tree_path, vec![0, 1]);

        let logs_only = collect_top_files(
            &root,
            &[],
            Path::new("/tmp/root"),
            SizeMode::Disk,
            SortOrder::SizeDesc,
            Some(".log"),
            10,
        );
        assert_eq!(logs_only.len(), 2);
        assert_eq!(logs_only[0].rel_path, "logs/old.log");
        assert_eq!(logs_only[1].rel_path, "logs/app.log");
    }

    #[test]
    fn cleanable_caches_matches_verified_markers_and_skips_nested_or_source_target() {
        let rust_proj = dir_node(
            "rust_app",
            vec![
                file_node("Cargo.toml", 512),
                dir_node("target", vec![file_node("debug.bin", 50_000)]),
                dir_node(
                    "src",
                    vec![dir_node("target", vec![file_node("x86.rs", 2_000)])],
                ),
            ],
        );
        let js_proj = dir_node(
            "web_app",
            vec![dir_node(
                "node_modules",
                vec![dir_node(
                    "pkg",
                    vec![dir_node("node_modules", vec![file_node("inner.js", 4_000)])],
                )],
            )],
        );
        let py_proj = dir_node(
            "py_app",
            vec![
                dir_node(
                    ".venv",
                    vec![file_node("pyvenv.cfg", 120), file_node("site.bin", 8_000)],
                ),
                dir_node("venv", vec![file_node("notes.txt", 1_000)]),
            ],
        );
        let gradle_user_home = dir_node(
            ".gradle",
            vec![
                file_node("gradle.properties", 256),
                dir_node("init.d", vec![file_node("custom.gradle", 400)]),
                dir_node("caches", vec![file_node("modules.jar", 12_000)]),
            ],
        );
        let gradle_proj = dir_node(
            "android_app",
            vec![
                file_node("build.gradle.kts", 300),
                dir_node(".gradle", vec![file_node("file-hashes.bin", 6_000)]),
            ],
        );
        let root = dir_node(
            "workspace",
            vec![rust_proj, js_proj, py_proj, gradle_user_home, gradle_proj],
        );

        let caches = collect_cleanable_caches(
            &root,
            &[],
            Path::new("/tmp/workspace"),
            SizeMode::Disk,
            SortOrder::SizeDesc,
        );

        let paths: Vec<&str> = caches.iter().map(|e| e.rel_path.as_str()).collect();
        assert_eq!(
            paths,
            vec![
                "rust_app/target/",
                ".gradle/caches/",
                "py_app/.venv/",
                "android_app/.gradle/",
                "web_app/node_modules/",
            ]
        );
        assert_eq!(caches[0].category, Some("Rust / Cargo target"));
        assert_eq!(caches[1].category, Some("Gradle user cache"));
        assert_eq!(caches[2].category, Some("Python virtual environment"));
        assert_eq!(caches[3].category, Some("Gradle project cache"));
        assert_eq!(caches[4].category, Some("Node.js dependencies"));
    }

    #[test]
    fn formats_utc_and_relative_modified_timestamp() {
        // 2026-11-30 05:06:00 UTC = 1_796_015_160 seconds since UNIX_EPOCH.
        let mtime = UNIX_EPOCH + Duration::from_secs(1_796_015_160);
        let now = mtime + Duration::from_secs(11 * 86_400);
        let formatted = format_system_time(mtime, now).expect("valid timestamp");
        assert_eq!(formatted, "2026-11-30 05:06 UTC (11 days ago)");

        let two_years_later = mtime + Duration::from_secs(731 * 86_400);
        let old = format_system_time(mtime, two_years_later).expect("valid old timestamp");
        assert_eq!(old, "2026-11-30 05:06 UTC (2.0 years ago)");
    }
}
