# tdu

[![CI](https://github.com/xxb/tdu/actions/workflows/ci.yml/badge.svg)](https://github.com/xxb/tdu/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/xxb/tdu)](https://github.com/xxb/tdu/releases/latest)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

**Turbo Disk Usage** — a blazing-fast, Trash-first interactive disk usage analyzer written in Rust.

`tdu` brings familiar `ncdu` keyboard navigation together with multi-threaded filesystem scanning and safe, reversible deletion into your system Trash by default.

## Quick Install

### macOS & Linux

```sh
curl -fsSL https://raw.githubusercontent.com/xxb/tdu/main/install.sh | sh
```

- Automatically detects your OS and CPU architecture (`macOS arm64/x86_64`, `Linux x86_64/aarch64 musl`).
- Verifies the archive against `SHA256SUMS.txt` before installing.
- Installs to `~/.local/bin` (or `/usr/local/bin` when run as root). Override with `TDU_INSTALL_DIR` or pin a release with `TDU_VERSION=v0.1.0`.

### Windows (PowerShell)

```powershell
irm https://raw.githubusercontent.com/xxb/tdu/main/install.ps1 | iex
```

- Verifies the release archive against `SHA256SUMS.txt` and installs to `%LOCALAPPDATA%\tdu\bin` (adding it to your User `PATH` if needed).

### From Source (Cargo)

```bash
cargo install --git https://github.com/xxb/tdu
```

Or from a local checkout (Rust 1.75+):

```bash
cargo install --path .
```

## Highlights

- **Parallel scanning**: Uses a work-stealing `rayon` thread pool to saturate modern SSDs and multi-core CPUs, including parallel entry inspection inside large flat directories.
- **Trash-first safety**: Pressing `d` moves selected files or directories to your OS Trash / Recycle Bin so accidental deletions can be recovered.
- **Guarded permanent delete**: Pressing `D` provides a fallback when Trash is unavailable (for example on some external volumes or restricted paths), requiring explicit `yes` confirmation.
- **Accurate accounting**:
  - Tracks both allocated disk usage (`st_blocks * 512`) and apparent file size.
  - Deduplicates hardlinks by `(dev, ino)` so shared files are counted only once.
  - Never traverses symlinks during scanning or deletion.
  - Stays on a single filesystem by default (and skips redundant macOS APFS `/System/Volumes/Data` firmlink double-counting when scanning `/`).
- **Clean, adaptive TUI**: Theme-neutral colors that work on dark, light, and high-contrast terminals, width-adaptive shortcut hints, live `/` filtering, multi-select (`Space`), one-key path copying (`y` / `Y` for absolute / relative paths, local clipboard + OSC 52 over SSH), flat Top Files (`f`) and Cleanable Caches (`C`) discovery views, in-place directory rescanning (`r`), and a non-interactive `-n` mode for scripts.
- **Privacy by design**: Zero telemetry, zero network access, and no scan history persisted to disk.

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
| `Enter` / `→` / `l` | Open selected directory (or locate item in its parent folder from flat views) |
| `Backspace` / `←` / `h` | Return to parent directory (or exit flat view) |
| `g` / `Home`, `G` / `End` | Jump to top / bottom |
| `PgUp` / `Ctrl-u`, `PgDn` / `Ctrl-d` | Scroll one page up / down |
| `Space` | Toggle multi-select mark (`*`) on the focused entry |
| `y` | Copy focused or marked absolute path(s) to clipboard (local + OSC 52 over SSH) |
| `Y` | Copy focused or marked path(s) relative to scan root (local + OSC 52 over SSH) |
| `f` | Toggle Top Files view (largest files across subdirectories) |
| `C` | Toggle Cleanable Caches view (verified build & dependency cache directories) |
| `d` | Move focused or marked item(s) to system Trash |
| `D` | Permanently delete focused or marked item(s) (requires typing `yes`) |
| `/` | Live case-insensitive filter in current view (`Esc` clears or exits flat view) |
| `s` | Cycle sort order (`Size`, `Name`, `Items`) |
| `a` | Toggle allocated disk usage vs apparent size |
| `u` | Toggle binary IEC (`KiB`/`MiB`) vs decimal SI (`KB`/`MB`) units |
| `c` | Toggle item count column |
| `i` | Show detailed metadata & last-modified time for the focused entry (`y` / `Y` copies absolute / relative path) |
| `r` | Rescan the current directory in the background |
| `?` | Open help overlay |
| `q` / `Ctrl-c` | Close modal or quit |

## macOS Notes

- **Cloud-only / dataless files**: `tdu` disables kernel file materialization during scans and skips recursing into cloud-evicted (`SF_DATALESS`) folders, marking them with a `C` flag instead of triggering iCloud Drive or FileProvider downloads.
- **Home directory & remote SSH scans**: Scanning protected folders under `~/` (such as `Library/Containers`, `Desktop`, `Documents`, or `Downloads`) from a terminal or remote SSH session without **Full Disk Access** can trigger macOS permission prompts that block directory reads. Grant **Full Disk Access** to your terminal app (or `sshd-keygen-wrapper` for remote sessions) in **System Settings → Privacy & Security**, or skip protected paths with `--exclude`.

## Notes on Trash & Disk Space

- Moving files to Trash preserves your ability to restore them from the system Trash / Recycle Bin.
- Because trashed items remain on the same volume until emptied, **available disk space is reclaimed once you empty the system Trash**.
- On macOS, `tdu` uses `NSFileManager` for Trash operations so it works smoothly from terminal sessions without prompting for Finder automation permissions.

## Contributing

Contributions are welcome! Please read [CONTRIBUTING.md](CONTRIBUTING.md) for the PR workflow, Conventional Commit guidelines, and automated release details.

## License

[MIT](LICENSE)
