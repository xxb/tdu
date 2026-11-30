#!/bin/sh
set -eu

REPO="xxb/tdu"
BIN_NAME="tdu"

err() {
    printf 'Error: %s\n' "$1" >&2
    exit 1
}

info() {
    printf '%s\n' "$1"
}

has_cmd() {
    command -v "$1" >/dev/null 2>&1
}

download() {
    url="$1"
    dest="$2"
    if has_cmd curl; then
        curl -fsSL "$url" -o "$dest"
    elif has_cmd wget; then
        wget -qO "$dest" "$url"
    else
        err "Neither curl nor wget is available."
    fi
}

compute_sha256() {
    file="$1"
    if has_cmd sha256sum; then
        sha256sum "$file" | awk '{print $1}'
    elif has_cmd shasum; then
        shasum -a 256 "$file" | awk '{print $1}'
    else
        err "Neither sha256sum nor shasum is available to verify the download."
    fi
}

detect_target() {
    os=$(uname -s)
    arch=$(uname -m)

    case "$os" in
        Darwin)
            case "$arch" in
                arm64 | aarch64) printf 'aarch64-apple-darwin' ;;
                x86_64 | amd64) printf 'x86_64-apple-darwin' ;;
                *) err "Unsupported macOS architecture: $arch" ;;
            esac
            ;;
        Linux)
            case "$arch" in
                x86_64 | amd64) printf 'x86_64-unknown-linux-musl' ;;
                aarch64 | arm64) printf 'aarch64-unknown-linux-musl' ;;
                *) err "Unsupported Linux architecture: $arch" ;;
            esac
            ;;
        *)
            err "Unsupported operating system: $os"
            ;;
    esac
}

main() {
    if ! has_cmd tar; then
        err "tar is required to unpack the release archive."
    fi

    target=$(detect_target)
    archive="tdu-${target}.tar.gz"

    if [ -n "${TDU_VERSION:-}" ]; then
        case "$TDU_VERSION" in
            v*) version="$TDU_VERSION" ;;
            *) version="v${TDU_VERSION}" ;;
        esac
        base_url="https://github.com/${REPO}/releases/download/${version}"
    else
        base_url="https://github.com/${REPO}/releases/latest/download"
    fi

    if [ -n "${TDU_INSTALL_DIR:-}" ]; then
        install_dir="$TDU_INSTALL_DIR"
    elif [ "$(id -u)" -eq 0 ]; then
        install_dir="/usr/local/bin"
    else
        install_dir="${HOME}/.local/bin"
    fi

    tmp_dir=$(mktemp -d 2>/dev/null || mktemp -d -t tdu-install)
    trap 'rm -rf "$tmp_dir"' EXIT HUP INT TERM

    archive_path="${tmp_dir}/${archive}"
    sums_path="${tmp_dir}/SHA256SUMS.txt"

    info "Downloading ${archive}..."
    download "${base_url}/${archive}" "$archive_path"
    download "${base_url}/SHA256SUMS.txt" "$sums_path"

    expected=$(awk -v f="$archive" '$2 == f {print $1}' "$sums_path")
    if [ -z "$expected" ]; then
        err "Checksum entry for ${archive} not found in SHA256SUMS.txt."
    fi

    actual=$(compute_sha256 "$archive_path")
    if [ "$expected" != "$actual" ]; then
        err "SHA256 mismatch for ${archive}: expected ${expected}, got ${actual}."
    fi
    info "Verified SHA256 checksum."

    extract_dir="${tmp_dir}/extract"
    mkdir -p "$extract_dir"
    tar -xzf "$archive_path" -C "$extract_dir"

    if [ ! -f "${extract_dir}/${BIN_NAME}" ]; then
        err "Binary '${BIN_NAME}' not found inside ${archive}."
    fi

    mkdir -p "$install_dir"
    dest_path="${install_dir}/${BIN_NAME}"
    if has_cmd install; then
        install -m 0755 "${extract_dir}/${BIN_NAME}" "$dest_path"
    else
        cp "${extract_dir}/${BIN_NAME}" "$dest_path"
        chmod 0755 "$dest_path"
    fi

    installed_ver=$("$dest_path" --version 2>/dev/null || true)
    info "Installed ${installed_ver:-$BIN_NAME} to ${dest_path}"

    case ":${PATH}:" in
        *":${install_dir}:"*) ;;
        *)
            info ""
            info "Note: '${install_dir}' is not currently in your PATH."
            info "Add it to your shell profile:"
            info "  export PATH=\"${install_dir}:\$PATH\""
            ;;
    esac
}

main "$@"
