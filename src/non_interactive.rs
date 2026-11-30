use crate::scanner::{scan, ScanConfig, ScanProgress};
use crate::tree::{format_count, format_size, NodeKind, SizeMode, SortOrder, UnitMode};
use std::sync::Arc;

/// Runs a headless scan and prints a sorted summary table to stdout.
pub fn run(config: &ScanConfig, size_mode: SizeMode, unit_mode: UnitMode) -> Result<(), String> {
    let progress = Arc::new(ScanProgress::new());
    let mut root = scan(config, Arc::clone(&progress))?;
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

    let errors = progress.errors.load(std::sync::atomic::Ordering::Relaxed);
    if errors > 0 {
        eprintln!("Warning: {errors} path(s) could not be read");
    }

    Ok(())
}
