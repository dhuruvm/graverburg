#!/bin/sh
set -eu

REPO="dhuruvm/graverburg"
BIN_NAME="graverburg"
VERSION="${GRAVERBURG_VERSION:-latest}"

if [ -n "${GRAVERBURG_INSTALL_DIR:-}" ]; then
    INSTALL_DIR="$GRAVERBURG_INSTALL_DIR"
elif [ "$(id -u)" -eq 0 ]; then
    INSTALL_DIR="/usr/local/bin"
else
    INSTALL_DIR="$HOME/.local/bin"
fi

log() {
    printf '[graverburg] %s\n' "$1"
}

err() {
    printf '[graverburg] error: %s\n' "$1" >&2
}

detect_target() {
    os="$(uname -s)"
    arch="$(uname -m)"

    case "$os" in
        Linux)  os_part="unknown-linux-gnu" ;;
        Darwin) os_part="apple-darwin" ;;
        *)
            return 1
            ;;
    esac

    case "$arch" in
        x86_64|amd64)   arch_part="x86_64" ;;
        aarch64|arm64)  arch_part="aarch64" ;;
        *)
            return 1
            ;;
    esac

    printf '%s-%s\n' "$arch_part" "$os_part"
}

download_file() {
    url="$1"
    dest="$2"
    if command -v curl >/dev/null 2>&1; then
        curl -fsSL "$url" -o "$dest"
    elif command -v wget >/dev/null 2>&1; then
        wget -qO "$dest" "$url"
    else
        err "neither curl nor wget is installed"
        return 1
    fi
}

verify_sha256() {
    file="$1"
    sha_file="$2"
    expected="$(awk '{print $1}' "$sha_file")"
    if command -v sha256sum >/dev/null 2>&1; then
        actual="$(sha256sum "$file" | awk '{print $1}')"
    elif command -v shasum >/dev/null 2>&1; then
        actual="$(shasum -a 256 "$file" | awk '{print $1}')"
    else
        log "sha256sum/shasum not found; skipping checksum verification"
        return 0
    fi

    if [ "$expected" != "$actual" ]; then
        err "checksum mismatch: expected $expected, got $actual"
        return 1
    fi
    log "SHA-256 checksum verified"
}

install_from_source() {
    if ! command -v cargo >/dev/null 2>&1; then
        err "prebuilt binary unavailable and 'cargo' is not installed."
        err "Install Rust 1.95+ from https://rustup.rs and re-run, or run:"
        err "  cargo install --git https://github.com/$REPO.git graverburg-cli --locked"
        exit 1
    fi

    log "Installing from source via Cargo..."
    cargo install --git "https://github.com/$REPO.git" graverburg-cli --locked
    log "Installed via Cargo. Ensure \$HOME/.cargo/bin is in your PATH."
}

main() {
    if [ "${GRAVERBURG_FROM_SOURCE:-0}" = "1" ]; then
        install_from_source
        exit 0
    fi

    if ! target="$(detect_target)"; then
        log "Unsupported OS/arch ($(uname -s)/$(uname -m)) for prebuilt binaries; falling back to source build."
        install_from_source
        exit 0
    fi

    archive="${BIN_NAME}-${target}.tar.gz"
    if [ "$VERSION" = "latest" ]; then
        base_url="https://github.com/${REPO}/releases/latest/download"
    else
        base_url="https://github.com/${REPO}/releases/download/${VERSION}"
    fi

    tmpdir="$(mktemp -d)"
    trap 'rm -rf "$tmpdir"' EXIT INT TERM

    archive_path="${tmpdir}/${archive}"
    sha_path="${tmpdir}/${archive}.sha256"

    log "Downloading ${BIN_NAME} (${target}, ${VERSION})..."
    if ! download_file "${base_url}/${archive}" "$archive_path" 2>/dev/null; then
        log "Prebuilt release not found at ${base_url}/${archive}; falling back to Cargo source install."
        install_from_source
        exit 0
    fi

    if download_file "${base_url}/${archive}.sha256" "$sha_path" 2>/dev/null; then
        verify_sha256 "$archive_path" "$sha_path"
    fi

    tar -xzf "$archive_path" -C "$tmpdir"

    mkdir -p "$INSTALL_DIR"
    if [ -f "${tmpdir}/${BIN_NAME}" ]; then
        install_src="${tmpdir}/${BIN_NAME}"
    else
        install_src="$(find "$tmpdir" -type f -name "$BIN_NAME" | head -n 1)"
    fi

    if [ -z "${install_src:-}" ] || [ ! -f "$install_src" ]; then
        err "failed to locate '${BIN_NAME}' inside archive"
        exit 1
    fi

    chmod +x "$install_src"
    mv "$install_src" "${INSTALL_DIR}/${BIN_NAME}"

    log "Installed ${BIN_NAME} to ${INSTALL_DIR}/${BIN_NAME}"

    case ":${PATH}:" in
        *":${INSTALL_DIR}:"*) ;;
        *)
            log "Add ${INSTALL_DIR} to your PATH:"
            log "  export PATH=\"${INSTALL_DIR}:\$PATH\""
            ;;
    esac

    "${INSTALL_DIR}/${BIN_NAME}" --version || true
}

main "$@"
