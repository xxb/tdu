use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;

/// Deletion mode chosen by the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteMode {
    Trash,
    Permanent,
}

/// A single item queued for deletion.
#[derive(Debug, Clone)]
pub struct DeleteTarget {
    pub tree_path: Vec<usize>,
    pub name: OsString,
    pub path: PathBuf,
    pub disk_size: u64,
    pub apparent_size: u64,
}

/// Progress or completion message emitted by the background delete worker.
#[derive(Debug, Clone)]
pub enum DeleteEvent {
    Progress {
        completed: usize,
        total: usize,
        current_name: String,
    },
    Finished(DeleteOutcome),
}

/// Result summary of a delete batch.
#[derive(Debug, Clone)]
pub struct DeleteOutcome {
    pub succeeded_tree_paths: Vec<Vec<usize>>,
    pub succeeded_disk_bytes: u64,
    pub succeeded_apparent_bytes: u64,
    pub failures: Vec<(String, String)>,
    pub mode: DeleteMode,
}

/// Validates that `path` is safe to delete and not a protected root boundary.
pub fn validate_delete_path(path: &Path, scan_root: &Path) -> Result<(), String> {
    if path.as_os_str().is_empty() {
        return Err("Refusing to delete an empty path".to_string());
    }

    if path.parent().is_none() {
        return Err("Refusing to delete a filesystem root".to_string());
    }

    if path == scan_root {
        return Err("Refusing to delete the scan root itself".to_string());
    }

    Ok(())
}

/// Moves a file, symlink, or directory into the OS Trash / Recycle Bin.
pub fn delete_to_trash(path: &Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        use trash::macos::{DeleteMethod, TrashContextExtMacos};
        let mut ctx = trash::TrashContext::new();
        ctx.set_delete_method(DeleteMethod::NsFileManager);
        ctx.delete(path)
            .map_err(|err| format!("Failed to move to Trash: {err}"))
    }

    #[cfg(not(target_os = "macos"))]
    {
        trash::delete(path).map_err(|err| format!("Failed to move to Trash: {err}"))
    }
}

/// Permanently deletes a path without following symlinks into target directories.
pub fn delete_permanent(path: &Path) -> Result<(), String> {
    let meta = fs::symlink_metadata(path)
        .map_err(|err| format!("Cannot inspect '{}': {err}", path.display()))?;

    if meta.is_dir() {
        fs::remove_dir_all(path)
            .map_err(|err| format!("Failed to remove directory '{}': {err}", path.display()))
    } else {
        fs::remove_file(path).map_err(|err| format!("Failed to remove '{}': {err}", path.display()))
    }
}

/// Executes deletion for all `targets` sequentially on a worker thread.
pub fn execute_deletes(
    targets: Vec<DeleteTarget>,
    scan_root: PathBuf,
    mode: DeleteMode,
    tx: Sender<DeleteEvent>,
) {
    let total = targets.len();
    let mut succeeded_tree_paths = Vec::new();
    let mut succeeded_disk_bytes = 0u64;
    let mut succeeded_apparent_bytes = 0u64;
    let mut failures = Vec::new();

    for (idx, target) in targets.into_iter().enumerate() {
        let display_name = target.name.to_string_lossy().into_owned();
        let _ = tx.send(DeleteEvent::Progress {
            completed: idx,
            total,
            current_name: display_name.clone(),
        });

        let result = validate_delete_path(&target.path, &scan_root).and_then(|()| match mode {
            DeleteMode::Trash => delete_to_trash(&target.path),
            DeleteMode::Permanent => delete_permanent(&target.path),
        });

        match result {
            Ok(()) => {
                succeeded_tree_paths.push(target.tree_path);
                succeeded_disk_bytes = succeeded_disk_bytes.saturating_add(target.disk_size);
                succeeded_apparent_bytes =
                    succeeded_apparent_bytes.saturating_add(target.apparent_size);
            }
            Err(err) => {
                failures.push((display_name, err));
            }
        }
    }

    let _ = tx.send(DeleteEvent::Finished(DeleteOutcome {
        succeeded_tree_paths,
        succeeded_disk_bytes,
        succeeded_apparent_bytes,
        failures,
        mode,
    }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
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
                "tdu_del_test_{prefix}_{}_{}",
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

    #[test]
    fn validate_delete_path_protects_roots() {
        let root = Path::new("/tmp/sample");
        assert!(validate_delete_path(Path::new(""), root).is_err());
        assert!(validate_delete_path(Path::new("/"), root).is_err());
        assert!(validate_delete_path(root, root).is_err());
        assert!(validate_delete_path(&root.join("child"), root).is_ok());
    }

    #[cfg(unix)]
    #[test]
    fn permanent_delete_on_symlink_preserves_target_dir() {
        use std::os::unix::fs::symlink;

        let tmp = TempDirGuard::new("symlink");
        let target_dir = tmp.path.join("important");
        fs::create_dir_all(&target_dir).unwrap();
        let target_file = target_dir.join("keep.txt");
        File::create(&target_file).unwrap();

        let link_path = tmp.path.join("shortcut");
        symlink(&target_dir, &link_path).unwrap();

        delete_permanent(&link_path).expect("delete symlink");
        assert!(!link_path.exists());
        assert!(target_dir.exists());
        assert!(target_file.exists());
    }

    #[test]
    fn permanent_delete_removes_files_and_directories() {
        let tmp = TempDirGuard::new("perm");
        let file = tmp.path.join("a.txt");
        let subdir = tmp.path.join("nested");
        fs::create_dir_all(&subdir).unwrap();
        File::create(&file).unwrap();
        File::create(subdir.join("b.txt")).unwrap();

        delete_permanent(&file).expect("delete file");
        assert!(!file.exists());

        delete_permanent(&subdir).expect("delete dir");
        assert!(!subdir.exists());
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "touches the user's macOS Trash; run explicitly with --ignored"]
    fn trash_smoke_test_moves_and_cleans_up() {
        let home = PathBuf::from(std::env::var_os("HOME").expect("HOME set"));
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let file_name = format!("tdu_trash_smoke_{stamp}.txt");
        let probe_dir = std::env::temp_dir().join(format!("tdu_smoke_{stamp}"));
        fs::create_dir_all(&probe_dir).unwrap();
        let probe_file = probe_dir.join(&file_name);
        File::create(&probe_file).unwrap();

        let trash_dir = home.join(".Trash");
        let trashed_path = trash_dir.join(&file_name);

        let result = delete_to_trash(&probe_file);
        let exists_after = probe_file.exists();
        let in_trash = trashed_path.exists();

        // Clean up disposable probe from Trash and temp dir before asserting.
        let _ = fs::remove_file(&trashed_path);
        let _ = fs::remove_dir_all(&probe_dir);

        result.expect("move probe file to macOS Trash");
        assert!(!exists_after);
        assert!(in_trash, "expected file in user Trash");
    }
}
