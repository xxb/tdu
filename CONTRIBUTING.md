# Contributing to tdu

Thank you for helping make `tdu` faster, safer, and cleaner.

## Branch & Pull Request Workflow

Direct pushes to `main` are blocked. All changes must go through a Pull Request:

1. Create a short-lived branch from `main`:
   ```bash
   git checkout main && git pull --ff-only
   git checkout -b feat/short-description
   ```
2. Make focused, well-tested changes.
3. Run all local checks before pushing:
   ```bash
   cargo fmt --all -- --check
   cargo clippy --all-targets -- -D warnings
   cargo test --all-targets
   ```
   If you modified `install.sh`, also verify POSIX syntax:
   ```bash
   sh -n install.sh
   shellcheck -s sh install.sh
   ```
4. Open a Pull Request against `main` using a **Conventional Commit** PR title.
5. Wait for all CI checks (`Format`, `Clippy`, `Test` on Linux/macOS/Windows, `Install Script Check`, and `Semantic PR Title`) to pass before squash-merging.

## PR Title Conventions & Automated Releases

`tdu` uses squash merges and [Release Please](https://github.com/googleapis/release-please) for fully automated versioning and changelogs:

| Prefix | Meaning | Version Bump |
| --- | --- | --- |
| `feat:` | New feature | Minor (`0.x.0`) |
| `fix:` | Bug fix | Patch (`0.0.x`) |
| `perf:` | Performance improvement | Patch (`0.0.x`) |
| `docs:` | Documentation changes | No release |
| `refactor:` | Internal refactoring | No release |
| `ci:` / `chore:` | CI, tooling, maintenance | No release |
| `feat!:` / `BREAKING CHANGE:` | Breaking change | Major / Minor (pre-1.0) |

When changes are merged to `main`, Release Please opens or updates a Release PR with an updated `CHANGELOG.md` and `Cargo.toml` version. Merging that Release PR automatically tags the release, builds binaries for all 5 supported targets, generates `SHA256SUMS.txt`, and publishes the GitHub Release.

## Privacy & Safety Guidelines

- Never commit personal file paths, usernames, hostnames, or email addresses in code, tests, or docs.
- Never add telemetry or unexpected network calls.
- Deletion tests must remain hermetic in temporary directories and never modify the user's real Trash during default `cargo test` runs.
