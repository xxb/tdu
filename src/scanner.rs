use crate::tree::{Node, NodeFlags, NodeKind, SizeMode, SortOrder};
use globset::GlobSet;
use rayon::prelude::*;
#[cfg(unix)]
use std::collections::HashSet;
use std::ffi::OsString;
use std::fs::{self, DirEntry, Metadata};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[cfg(target_os = "macos")]
use std::os::macos::fs::MetadataExt as MacosMetadataExt;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;

#[cfg(unix)]
const SHARD_COUNT: usize = 16;
const PARALLEL_ENTRY_THRESHOLD: usize = 64;
const ACTIVE_DIR_SLOTS: usize = 32;
#[cfg(target_os = "macos")]
const SF_DATALESS: u32 = 0x4000_0000;

/// Configuration for a filesystem scan.
#[derive(Clone)]
pub struct ScanConfig {
    pub root: PathBuf,
    #[cfg_attr(not(unix), allow(dead_code))]
    pub same_fs: bool,
    pub excludes: Option<GlobSet>,
    pub threads: Option<usize>,
}

/// Guard that clears a worker's active `read_dir` slot when dropped.
pub struct ActiveDirGuard<'a> {
    slot: &'a Mutex<Option<(PathBuf, Instant)>>,
}

impl Drop for ActiveDirGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.slot.lock() {
            *guard = None;
        }
    }
}

/// Live atomic progress shared between scanner workers and the UI.
pub struct ScanProgress {
    pub files: AtomicU64,
    pub dirs: AtomicU64,
    pub bytes: AtomicU64,
    pub errors: AtomicU64,
    pub cancelled: AtomicBool,
    pub current_path: Mutex<String>,
    started_at: Instant,
    last_activity_ms: AtomicU64,
    active_dirs: Vec<Mutex<Option<(PathBuf, Instant)>>>,
}

impl ScanProgress {
    pub fn new() -> Self {
        let active_dirs = (0..ACTIVE_DIR_SLOTS).map(|_| Mutex::new(None)).collect();
        Self {
            files: AtomicU64::new(0),
            dirs: AtomicU64::new(0),
            bytes: AtomicU64::new(0),
            errors: AtomicU64::new(0),
            cancelled: AtomicBool::new(false),
            current_path: Mutex::new(String::new()),
            started_at: Instant::now(),
            last_activity_ms: AtomicU64::new(0),
            active_dirs,
        }
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    pub fn record_activity(&self) {
        let elapsed_ms = self.started_at.elapsed().as_millis().min(u64::MAX as u128) as u64;
        self.last_activity_ms.store(elapsed_ms, Ordering::Relaxed);
    }

    pub fn idle_duration(&self) -> Duration {
        let last = Duration::from_millis(self.last_activity_ms.load(Ordering::Relaxed));
        self.started_at.elapsed().saturating_sub(last)
    }

    pub fn enter_read_dir(&self, path: &Path) -> ActiveDirGuard<'_> {
        let idx = rayon::current_thread_index().unwrap_or(0) % self.active_dirs.len();
        let slot = &self.active_dirs[idx];
        if let Ok(mut guard) = slot.lock() {
            *guard = Some((path.to_path_buf(), Instant::now()));
        }
        ActiveDirGuard { slot }
    }

    pub fn stalled_dirs(&self, min_age: Duration) -> Vec<(String, Duration)> {
        let mut stalled = Vec::new();
        for slot in &self.active_dirs {
            if let Ok(guard) = slot.try_lock() {
                if let Some((path, since)) = guard.as_ref() {
                    let age = since.elapsed();
                    if age >= min_age {
                        stalled.push((path.to_string_lossy().into_owned(), age));
                    }
                }
            }
        }
        stalled.sort_by_key(|a| std::cmp::Reverse(a.1));
        stalled
    }

    pub fn snapshot(&self) -> (u64, u64, u64, u64, String) {
        let path = self
            .current_path
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default();
        (
            self.files.load(Ordering::Relaxed),
            self.dirs.load(Ordering::Relaxed),
            self.bytes.load(Ordering::Relaxed),
            self.errors.load(Ordering::Relaxed),
            path,
        )
    }
}

impl Default for ScanProgress {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(unix)]
struct ShardedSeen {
    shards: [Mutex<HashSet<(u64, u64)>>; SHARD_COUNT],
}

#[cfg(unix)]
impl ShardedSeen {
    fn new() -> Self {
        Self {
            shards: std::array::from_fn(|_| Mutex::new(HashSet::new())),
        }
    }

    /// Inserts `(dev, ino)` and returns `true` if it was newly inserted, `false` if already seen.
    fn insert(&self, dev: u64, ino: u64) -> bool {
        let hash = (dev.wrapping_mul(0x9E37_79B9_7F4A_7C15)) ^ ino;
        let idx = (hash as usize) & (SHARD_COUNT - 1);
        let mut guard = self.shards[idx].lock().unwrap_or_else(|e| e.into_inner());
        guard.insert((dev, ino))
    }
}

struct ScanContext<'a> {
    config: &'a ScanConfig,
    progress: &'a ScanProgress,
    #[cfg(unix)]
    root_dev: u64,
    #[cfg(unix)]
    seen_hardlinks: ShardedSeen,
    #[cfg(unix)]
    seen_dirs: ShardedSeen,
    skip_macos_data_firmlink: bool,
}

enum EntryResult {
    Node(Node),
    Subdir {
        name: OsString,
        path: PathBuf,
        rel_path: PathBuf,
        #[cfg(unix)]
        dev: u64,
        #[cfg(unix)]
        ino: u64,
    },
    Skip,
    Error,
}

/// Scans `config.root` in parallel and returns the root `Node` sorted by disk size descending.
pub fn scan(config: &ScanConfig, progress: Arc<ScanProgress>) -> Result<Node, String> {
    #[cfg(target_os = "macos")]
    disable_dataless_materialization();

    progress.record_activity();

    let meta = fs::metadata(&config.root)
        .map_err(|err| format!("Cannot access '{}': {err}", config.root.display()))?;

    let root_name = config
        .root
        .file_name()
        .map(|s| s.to_os_string())
        .unwrap_or_else(|| config.root.as_os_str().to_os_string());

    if !meta.is_dir() {
        let (disk_size, apparent_size, kind) = leaf_metrics(&meta, true);
        progress.files.fetch_add(1, Ordering::Relaxed);
        progress.bytes.fetch_add(disk_size, Ordering::Relaxed);
        progress.record_activity();
        return Ok(Node::new(
            root_name,
            disk_size,
            apparent_size,
            0,
            kind,
            NodeFlags {
                dataless: is_dataless(&meta),
                ..NodeFlags::default()
            },
            Vec::new(),
        ));
    }

    if is_dataless(&meta) {
        progress.dirs.fetch_add(1, Ordering::Relaxed);
        progress.record_activity();
        return Ok(Node::new(
            root_name,
            0,
            meta.len(),
            0,
            NodeKind::Dir,
            NodeFlags {
                dataless: true,
                ..NodeFlags::default()
            },
            Vec::new(),
        ));
    }

    let thread_count = config.threads.unwrap_or_else(|| {
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .clamp(2, 16)
    });

    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(thread_count.max(1))
        .build()
        .map_err(|err| format!("Failed to initialize scanner thread pool: {err}"))?;

    #[cfg(target_os = "macos")]
    let skip_macos_data_firmlink = config.root == Path::new("/");
    #[cfg(not(target_os = "macos"))]
    let skip_macos_data_firmlink = false;

    #[cfg(unix)]
    let seen_dirs = ShardedSeen::new();
    #[cfg(unix)]
    let root_dev = meta.dev();
    #[cfg(unix)]
    seen_dirs.insert(root_dev, meta.ino());

    let ctx = ScanContext {
        config,
        progress: &progress,
        #[cfg(unix)]
        root_dev,
        #[cfg(unix)]
        seen_hardlinks: ShardedSeen::new(),
        #[cfg(unix)]
        seen_dirs,
        skip_macos_data_firmlink,
    };

    let root_node = pool.install(|| scan_dir(&ctx, &config.root, Path::new(""), root_name));

    if progress.is_cancelled() {
        return Err("Scan cancelled".to_string());
    }

    Ok(root_node)
}

fn scan_dir(ctx: &ScanContext<'_>, dir_path: &Path, rel_dir: &Path, dir_name: OsString) -> Node {
    if ctx.progress.is_cancelled() {
        return Node::new(
            dir_name,
            0,
            0,
            0,
            NodeKind::Dir,
            NodeFlags::default(),
            Vec::new(),
        );
    }

    let dir_count = ctx.progress.dirs.fetch_add(1, Ordering::Relaxed);
    ctx.progress.record_activity();
    if dir_count & 0xFF == 0 {
        if let Ok(mut guard) = ctx.progress.current_path.lock() {
            *guard = dir_path.to_string_lossy().into_owned();
        }
    }

    let read_result = {
        let _active_guard = ctx.progress.enter_read_dir(dir_path);
        fs::read_dir(dir_path).map(|read_dir| read_dir.collect::<Vec<_>>())
    };
    ctx.progress.record_activity();

    let entries = match read_result {
        Ok(collected) => collected,
        Err(_) => {
            ctx.progress.errors.fetch_add(1, Ordering::Relaxed);
            return Node::new(
                dir_name,
                0,
                0,
                0,
                NodeKind::Dir,
                NodeFlags {
                    read_error: true,
                    ..NodeFlags::default()
                },
                Vec::new(),
            );
        }
    };

    let mut children = Vec::new();
    let mut subdirs = Vec::new();
    let mut partial_error = false;

    let process_entry = |entry_res: std::io::Result<DirEntry>| -> EntryResult {
        if ctx.progress.is_cancelled() {
            return EntryResult::Skip;
        }
        let Ok(entry) = entry_res else {
            ctx.progress.errors.fetch_add(1, Ordering::Relaxed);
            return EntryResult::Error;
        };

        let file_name = entry.file_name();
        let entry_path = entry.path();
        let rel_path = if rel_dir.as_os_str().is_empty() {
            PathBuf::from(&file_name)
        } else {
            rel_dir.join(&file_name)
        };

        if ctx.skip_macos_data_firmlink && entry_path == Path::new("/System/Volumes/Data") {
            return EntryResult::Skip;
        }

        if let Some(excludes) = &ctx.config.excludes {
            if excludes.is_match(&file_name) || excludes.is_match(&rel_path) {
                return EntryResult::Skip;
            }
        }

        // `DirEntry::metadata` uses `lstat` on Unix and does not traverse symlinks.
        let meta = match entry.metadata() {
            Ok(meta) => meta,
            Err(_) => {
                ctx.progress.errors.fetch_add(1, Ordering::Relaxed);
                return EntryResult::Node(Node::new(
                    file_name,
                    0,
                    0,
                    0,
                    NodeKind::Other,
                    NodeFlags {
                        read_error: true,
                        ..NodeFlags::default()
                    },
                    Vec::new(),
                ));
            }
        };

        let file_type = meta.file_type();
        if file_type.is_dir() {
            if is_dataless(&meta) {
                ctx.progress.dirs.fetch_add(1, Ordering::Relaxed);
                ctx.progress.record_activity();
                return EntryResult::Node(Node::new(
                    file_name,
                    0,
                    meta.len(),
                    0,
                    NodeKind::Dir,
                    NodeFlags {
                        dataless: true,
                        ..NodeFlags::default()
                    },
                    Vec::new(),
                ));
            }
            #[cfg(unix)]
            {
                let dev = meta.dev();
                let ino = meta.ino();
                if ctx.config.same_fs && dev != ctx.root_dev {
                    return EntryResult::Skip;
                }
                return EntryResult::Subdir {
                    name: file_name,
                    path: entry_path,
                    rel_path,
                    dev,
                    ino,
                };
            }
            #[cfg(not(unix))]
            {
                return EntryResult::Subdir {
                    name: file_name,
                    path: entry_path,
                    rel_path,
                };
            }
        }

        #[cfg_attr(not(unix), allow(unused_mut))]
        let (mut disk_size, mut apparent_size, kind) = leaf_metrics(&meta, false);
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut flags = NodeFlags {
            dataless: is_dataless(&meta),
            ..NodeFlags::default()
        };

        #[cfg(unix)]
        if meta.nlink() > 1 && !ctx.seen_hardlinks.insert(meta.dev(), meta.ino()) {
            disk_size = 0;
            apparent_size = 0;
            flags.hardlink_dedup = true;
        }

        let file_idx = ctx.progress.files.fetch_add(1, Ordering::Relaxed);
        ctx.progress.bytes.fetch_add(disk_size, Ordering::Relaxed);
        if file_idx & 0x3F == 0 {
            ctx.progress.record_activity();
        }

        EntryResult::Node(Node::new(
            file_name,
            disk_size,
            apparent_size,
            0,
            kind,
            flags,
            Vec::new(),
        ))
    };

    let processed: Vec<EntryResult> = if entries.len() >= PARALLEL_ENTRY_THRESHOLD {
        entries.into_par_iter().map(process_entry).collect()
    } else {
        entries.into_iter().map(process_entry).collect()
    };

    for item in processed {
        match item {
            EntryResult::Node(node) => {
                if node.flags.read_error || node.flags.partial_error {
                    partial_error = true;
                }
                children.push(node);
            }
            EntryResult::Subdir {
                name,
                path,
                rel_path,
                #[cfg(unix)]
                dev,
                #[cfg(unix)]
                ino,
            } => {
                #[cfg(unix)]
                if !ctx.seen_dirs.insert(dev, ino) {
                    continue;
                }
                subdirs.push((name, path, rel_path));
            }
            EntryResult::Skip => {}
            EntryResult::Error => {
                partial_error = true;
            }
        }
    }

    if !ctx.progress.is_cancelled() {
        let dir_nodes: Vec<Node> = if subdirs.len() > 1 {
            subdirs
                .into_par_iter()
                .map(|(name, path, rel_path)| scan_dir(ctx, &path, &rel_path, name))
                .collect()
        } else {
            subdirs
                .into_iter()
                .map(|(name, path, rel_path)| scan_dir(ctx, &path, &rel_path, name))
                .collect()
        };
        children.extend(dir_nodes);
    }

    let mut disk_total = 0u64;
    let mut apparent_total = 0u64;
    let mut descendant_total = 0u64;

    for child in &children {
        disk_total = disk_total.saturating_add(child.disk_size);
        apparent_total = apparent_total.saturating_add(child.apparent_size);
        descendant_total = descendant_total.saturating_add(child.total_items());
        if child.flags.read_error || child.flags.partial_error {
            partial_error = true;
        }
    }

    let mut node = Node::new(
        dir_name,
        disk_total,
        apparent_total,
        descendant_total,
        NodeKind::Dir,
        NodeFlags {
            partial_error,
            ..NodeFlags::default()
        },
        children,
    );
    node.sort_children(SortOrder::SizeDesc, SizeMode::Disk);
    node
}

fn leaf_metrics(meta: &Metadata, follow_root: bool) -> (u64, u64, NodeKind) {
    let ft = meta.file_type();
    let kind = if !follow_root && ft.is_symlink() {
        NodeKind::Symlink
    } else if ft.is_file() {
        NodeKind::File
    } else if ft.is_dir() {
        NodeKind::Dir
    } else {
        NodeKind::Other
    };

    #[cfg(unix)]
    let (disk_size, apparent_size) = (meta.blocks().saturating_mul(512), meta.len());

    #[cfg(not(unix))]
    let (disk_size, apparent_size) = (meta.len(), meta.len());

    (disk_size, apparent_size, kind)
}

#[cfg(target_os = "macos")]
fn disable_dataless_materialization() {
    const IOPOL_TYPE_VFS_MATERIALIZE_DATALESS_FILES: libc::c_int = 5;
    const IOPOL_SCOPE_PROCESS: libc::c_int = 0;
    const IOPOL_MATERIALIZE_DATALESS_FILES_OFF: libc::c_int = 1;

    extern "C" {
        fn setiopolicy_np(
            iotype: libc::c_int,
            scope: libc::c_int,
            policy: libc::c_int,
        ) -> libc::c_int;
    }

    // Prevent directory traversal from triggering cloud file downloads (TN3150).
    unsafe {
        setiopolicy_np(
            IOPOL_TYPE_VFS_MATERIALIZE_DATALESS_FILES,
            IOPOL_SCOPE_PROCESS,
            IOPOL_MATERIALIZE_DATALESS_FILES_OFF,
        );
    }
}

#[cfg(target_os = "macos")]
fn is_dataless(meta: &Metadata) -> bool {
    (meta.st_flags() & SF_DATALESS) != 0
}

#[cfg(not(target_os = "macos"))]
fn is_dataless(_meta: &Metadata) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use globset::{Glob, GlobSetBuilder};
    use std::fs::File;
    use std::io::Write;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TempDirGuard {
        path: PathBuf,
    }

    impl TempDirGuard {
        fn new(prefix: &str) -> Self {
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            let dir = std::env::temp_dir().join(format!(
                "tdu_test_{prefix}_{}_{}",
                std::process::id(),
                stamp
            ));
            fs::create_dir_all(&dir).expect("create temp test dir");
            Self { path: dir }
        }
    }

    impl Drop for TempDirGuard {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn write_bytes(path: &Path, len: usize) {
        let mut file = File::create(path).expect("create test file");
        let buf = vec![b'x'; len];
        file.write_all(&buf).expect("write test bytes");
    }

    #[test]
    fn scans_nested_tree_and_excludes_patterns() {
        let tmp = TempDirGuard::new("scan");
        let keep_dir = tmp.path.join("keep");
        let skip_dir = tmp.path.join("node_modules");
        fs::create_dir_all(&keep_dir).unwrap();
        fs::create_dir_all(&skip_dir).unwrap();

        write_bytes(&keep_dir.join("data.bin"), 4096);
        write_bytes(&tmp.path.join("debug.log"), 2048);
        write_bytes(&skip_dir.join("pkg.js"), 8192);

        let mut builder = GlobSetBuilder::new();
        builder.add(Glob::new("node_modules").unwrap());
        builder.add(Glob::new("*.log").unwrap());
        let excludes = builder.build().unwrap();

        let config = ScanConfig {
            root: tmp.path.clone(),
            same_fs: true,
            excludes: Some(excludes),
            threads: Some(2),
        };
        let node = scan(&config, Arc::new(ScanProgress::new())).expect("scan succeeds");

        assert_eq!(node.children.len(), 1);
        assert_eq!(node.children[0].display_name(), "keep");
        assert_eq!(node.apparent_size, 4096);
        assert_eq!(node.descendant_count, 2);
    }

    #[cfg(unix)]
    #[test]
    fn deduplicates_hardlinks_and_does_not_follow_symlinks() {
        use std::os::unix::fs::symlink;

        let tmp = TempDirGuard::new("links");
        let target_dir = tmp.path.join("real_dir");
        fs::create_dir_all(&target_dir).unwrap();
        let original = target_dir.join("orig.bin");
        write_bytes(&original, 8192);

        let hardlink = tmp.path.join("hardlink.bin");
        fs::hard_link(&original, &hardlink).unwrap();

        let dir_link = tmp.path.join("link_to_real");
        symlink(&target_dir, &dir_link).unwrap();

        let config = ScanConfig {
            root: tmp.path.clone(),
            same_fs: true,
            excludes: None,
            threads: Some(2),
        };
        let node = scan(&config, Arc::new(ScanProgress::new())).expect("scan succeeds");

        // Total apparent size should count the 8192-byte file only once, plus small symlink len.
        let file_total: u64 = node
            .children
            .iter()
            .filter(|c| c.kind != NodeKind::Symlink)
            .map(|c| c.apparent_size)
            .sum();
        assert_eq!(file_total, 8192);
        assert!(node
            .children
            .iter()
            .any(|c| c.display_name() == "link_to_real" && c.kind == NodeKind::Symlink));
    }

    #[test]
    fn progress_tracks_active_read_dir_and_activity_idle_time() {
        let progress = ScanProgress::new();
        assert!(progress.stalled_dirs(Duration::ZERO).is_empty());

        {
            let _guard = progress.enter_read_dir(Path::new("/tmp/sample-blocked"));
            let active = progress.stalled_dirs(Duration::ZERO);
            assert_eq!(active.len(), 1);
            assert!(active[0].0.ends_with("sample-blocked"));
        }

        assert!(progress.stalled_dirs(Duration::ZERO).is_empty());

        std::thread::sleep(Duration::from_millis(20));
        assert!(progress.idle_duration() >= Duration::from_millis(15));
        progress.record_activity();
        assert!(progress.idle_duration() < Duration::from_millis(15));
    }
}
