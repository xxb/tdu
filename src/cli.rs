use clap::Parser;
use globset::{Glob, GlobSet, GlobSetBuilder};
use std::path::PathBuf;

/// A blazing-fast, Trash-first interactive disk usage analyzer.
#[derive(Debug, Parser, Clone)]
#[command(name = "tdu", version, about, long_about = None)]
pub struct Cli {
    /// Target directory or file to analyze
    #[arg(default_value = ".")]
    pub path: PathBuf,

    /// Show apparent file size instead of allocated disk usage
    #[arg(short = 'a', long = "apparent-size")]
    pub apparent_size: bool,

    /// Cross filesystem boundaries while scanning
    #[arg(short = 'X', long = "cross-fs")]
    pub cross_fs: bool,

    /// Stay on the same filesystem (default; accepted for compatibility)
    #[arg(short = 'x', long = "one-file-system", conflicts_with = "cross_fs")]
    pub one_file_system: bool,

    /// Exclude files or directories matching a glob pattern (repeatable)
    #[arg(long = "exclude", value_name = "PATTERN")]
    pub exclude: Vec<String>,

    /// Number of worker threads used for parallel scanning
    #[arg(short = 't', long = "threads", value_name = "N")]
    pub threads: Option<usize>,

    /// Print sorted summary to stdout instead of launching the TUI
    #[arg(short = 'n', long = "non-interactive")]
    pub non_interactive: bool,

    /// Use SI decimal units (1000-based) instead of binary IEC (1024-based)
    #[arg(long = "si")]
    pub si: bool,
}

impl Cli {
    /// Returns true if scanning should stay within the starting filesystem.
    pub fn same_fs(&self) -> bool {
        !self.cross_fs
    }

    /// Builds a compiled `GlobSet` from `--exclude` patterns, if any.
    pub fn build_excludes(&self) -> Result<Option<GlobSet>, String> {
        if self.exclude.is_empty() {
            return Ok(None);
        }

        let mut builder = GlobSetBuilder::new();
        for raw in &self.exclude {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            let glob = Glob::new(trimmed)
                .map_err(|err| format!("Invalid exclude pattern '{trimmed}': {err}"))?;
            builder.add(glob);
        }

        let set = builder
            .build()
            .map_err(|err| format!("Failed to compile exclude patterns: {err}"))?;
        if set.is_empty() {
            Ok(None)
        } else {
            Ok(Some(set))
        }
    }
}
