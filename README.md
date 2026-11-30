# tdu

**Turbo Disk Usage** — a blazing-fast, Trash-first interactive disk usage analyzer written in Rust.

`tdu` brings familiar `ncdu` keyboard navigation together with multi-threaded filesystem scanning and safe, reversible deletion into your system Trash by default.

## Highlights

- **Parallel scanning**: Uses a work-stealing `rayon` thread pool to saturate modern SSDs and multi-core CPUs, including parallel entry inspection inside large flat directories.
- **Trash-first safety**: Pressing `d` moves selected files or directories to your OS Trash / Recycle Bin so accidental deletions can be recovered.
- **Guarded permanent delete**: Pressing `D` provides a fallback when Trash is unavailable (for example on some external volumes or restricted paths), requiring explicit `yes` confirmation.
- **Accurate accounting**:
  - Tracks both allocated disk usage (`st_blocks * 512`) and apparent file size.
  - Deduplicates hardlinks by `(dev, ino)` so shared files are counted only once.
  - Never traverses symlinks during scanning or deletion.
  - Stays on a single filesystem by default (and skips redundant macOS APFS `/System/Volumes/Data` firmlink double-counting when scanning `/`).
- **Clean, adaptive TUI**: Theme-neutral colors that work on dark, light, and high-contrast terminals, live `/` filtering, multi-select (`Space`), in-place directory rescanning (`r`), and a non-interactive `-n` mode for scripts.
- **Privacy by design**: Zero telemetry, zero network access, and no scan history persisted to disk.

## Installation

Build and install from source using Cargo (Rust 1.75+):

```bash
cargo install --path .
```

Or build a standalone release binary:

```bash
cargo build --release
# Binary is at ./target/release/tdu
```

## Usage

```bash
# Scan the current directory interactively
tdu

# Scan a specific path
tdu /path/to/directory

# Print a sorted non-interactive summary to stdout
tdu -n /path/to/directory

# Show apparent file size using SI decimal units (KB, MB, GB)
tdu -a --si /path/to/directory

# Exclude matching patterns and cap scanner threads
tdu --exclude node_modules --exclude '*.log' -t 8 /path/to/directory
```

### CLI Options

| Flag | Description |
| --- | --- |
| `[PATH]` | Target directory or file to analyze (defaults to `.`) |
| `-a, --apparent-size` | Show apparent file size instead of allocated disk usage |
| `-X, --cross-fs` | Cross filesystem boundaries while scanning |
| `-x, --one-file-system` | Stay on one filesystem (default; accepted for compatibility) |
| `--exclude <PATTERN>` | Exclude files or directories matching a glob pattern (repeatable) |
| `-t, --threads <N>` | Number of worker threads used for parallel scanning |
| `-n, --non-interactive` | Print sorted top-level summary to stdout instead of launching the TUI |
| `--si` | Use SI decimal units (`1000`-based) instead of binary IEC (`1024`-based) |
| `-h, --help` | Print help information |
| `-V, --version` | Print version information |

## Interactive Keybindings

| Key | Action |
| --- | --- |
| `↑` / `k`, `↓` / `j` | Move cursor up / down |
| `Enter` / `→` / `l` | Open selected directory |
| `Backspace` / `←` / `h` | Return to parent directory |
| `g` / `Home`, `G` / `End` | Jump to top / bottom |
| `PgUp` / `Ctrl-u`, `PgDn` / `Ctrl-d` | Scroll one page up / down |
| `Space` | Toggle multi-select mark (`*`) on the focused entry |
| `d` | Move focused or marked item(s) to system Trash |
| `D` | Permanently delete focused or marked item(s) (requires typing `yes`) |
| `/` | Live case-insensitive filter in current directory (`Esc` clears) |
| `s` | Cycle sort order (`Size`, `Name`, `Items`) |
| `a` | Toggle allocated disk usage vs apparent size |
| `u` | Toggle binary IEC (`KiB`/`MiB`) vs decimal SI (`KB`/`MB`) units |
| `c` | Toggle item count column |
| `i` | Show detailed metadata for the focused entry |
| `r` | Rescan the current directory in the background |
| `?` | Open help overlay |
| `q` / `Ctrl-c` | Close modal or quit |

## Notes on Trash & Disk Space

- Moving files to Trash preserves your ability to restore them from the system Trash / Recycle Bin.
- Because trashed items remain on the same volume until emptied, **available disk space is reclaimed once you empty the system Trash**.
- On macOS, `tdu` uses `NSFileManager` for Trash operations so it works smoothly from terminal sessions without prompting for Finder automation permissions.

## License

[MIT](LICENSE)
