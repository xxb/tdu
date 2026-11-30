use crate::scanner::{scan, ScanConfig, ScanProgress};
use crate::tree::{format_count, format_size, NodeKind, SizeMode, SortOrder, UnitMode};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

const NON_INTERACTIVE_STALL_THRESHOLD: Duration = Duration::from_secs(10);

/// Runs a headless scan and prints a sorted summary table to stdout.
pub fn run(config: &ScanConfig, size_mode: SizeMode, unit_mode: UnitMode) -> Result<(), String> {
    let progress = Arc::new(ScanProgress::new());
    let done = Arc::new(AtomicBool::new(false));

    let monitor_progress = Arc::clone(&progress);
    let monitor_done = Arc::clone(&done);
    let monitor = thread::spawn(move || {
        let mut warned = false;
        while !monitor_done.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_secs(1));
            if monitor_done.load(Ordering::Relaxed) || warned {
                continue;
            }
            let idle = monitor_progress.idle_duration();
            if idle >= NON_INTERACTIVE_STALL_THRESHOLD {
                warned = true;
                let stalled = monitor_progress.stalled_dirs(Duration::from_secs(3));
                eprintln!("tdu: scan stalled (no progress for {}s).", idle.as_secs());
                for (path, age) in stalled.iter().take(3) {
                    eprintln!("  blocked ({}s): {path}", age.as_secs());
                }
                #[cfg(target_os = "macos")]
                eprintln!(
                    "  macOS tip: check desktop permission prompts (or grant Full Disk Access), or use --exclude."
                );
                #[cfg(not(target_os = "macos"))]
                eprintln!(
                    "  tip: an unresponsive mount or protected folder may be blocking; use --exclude to skip it."
                );
            }
        }
    });

    let scan_result = scan(config, Arc::clone(&progress));
    done.store(true, Ordering::Relaxed);
    let _ = monitor.join();

    let mut root = scan_result?;
    root.sort_children(SortOrder::SizeDesc, size_mode);

    let total_size = root.size(size_mode);
    println!(
        "{} ({}, {} items)",
        config.root.display(),
        format_size(total_size, unit_mode),
        format_count(root.total_items())
    );
    println!("{}", "-".repeat(60));

    for child in &root.children {
        let child_size = child.size(size_mode);
        let pct = if total_size == 0 {
            0.0
        } else {
            (child_size as f64 / total_size as f64) * 100.0
        };
        let suffix = match child.kind {
            NodeKind::Dir => "/",
            NodeKind::Symlink => "@",
            _ => "",
        };
        println!(
            "{:>10}  {:5.1}%  {}  {}{}",
            format_size(child_size, unit_mode),
            pct,
            child.flags.badge(),
            child.display_name(),
            suffix
        );
    }

    let errors = progress.errors.load(Ordering::Relaxed);
    if errors > 0 {
        eprintln!("Warning: {errors} path(s) could not be read");
    }

    Ok(())
}
