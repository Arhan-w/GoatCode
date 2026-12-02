#!/usr/bin/env bash
set -euo pipefail

REPO="${IBEX_REPO:-Arhan-w/ibex}"
FALLBACK_REPO="Arhan-w/GoatCode"
BRANCH="${IBEX_BRANCH:-main}"
INSTALL_DIR="${IBEX_INSTALL_DIR:-$HOME/.ibex/bin}"
VENDOR_DIR="${IBEX_VENDOR_DIR:-$HOME/.ibex/ide-vendor}"

OS="$(uname -s | tr '[:upper:]' '[:lower:]')"
ARCH="$(uname -m)"

case "$OS" in
  linux*)  PLATFORM="linux" ;;
  darwin*) PLATFORM="darwin" ;;
  msys*|mingw*|cygwin*) PLATFORM="windows" ;;
  *)
    echo "Unsupported OS: $OS" >&2
    exit 1
    ;;
esac

case "$ARCH" in
  x86_64|amd64) ARCH="x64" ;;
  arm64|aarch64) ARCH="arm64" ;;
  *)
    echo "Unsupported architecture: $ARCH" >&2
    exit 1
    ;;
esac

if [ "$PLATFORM" = "windows" ]; then
  EXE_EXT=".exe"
else
  EXE_EXT=""
fi

ASSET_BIN="ibex-${PLATFORM}-${ARCH}${EXE_EXT}"
ASSET_IDE="ibex-${PLATFORM}-${ARCH}-ide.tar.gz"
LEGACY_BIN="goat-${PLATFORM}-${ARCH}${EXE_EXT}"
LEGACY_IDE="goat-${PLATFORM}-${ARCH}-ide.tar.gz"

mkdir -p "$INSTALL_DIR"
TARGET="$INSTALL_DIR/ibex${EXE_EXT}"
ALIAS_TARGET="$INSTALL_DIR/goat${EXE_EXT}"

echo "Installing ibex ($PLATFORM-$ARCH) into $INSTALL_DIR..."

download_release_asset() {
  local repo="$1"
  local asset="$2"
  local dest="$3"
  local url="https://github.com/${repo}/releases/latest/download/${asset}"
  if command -v curl >/dev/null 2>&1; then
    curl -fsSL "$url" -o "$dest" 2>/dev/null && return 0
  elif command -v wget >/dev/null 2>&1; then
    wget -q "$url" -O "$dest" 2>/dev/null && return 0
  fi
  return 1
}

try_release_install() {
  local tmp_dir
  tmp_dir="$(mktemp -d)"

  # Prefer ibex IDE bundle, then legacy goat IDE bundle
  for pair in "${REPO}:${ASSET_IDE}:ibex" "${FALLBACK_REPO}:${LEGACY_IDE}:goat"; do
    IFS=':' read -r repo asset bin_name <<< "$pair"
    local archive="$tmp_dir/${asset}"
    if download_release_asset "$repo" "$asset" "$archive"; then
      if tar -xzf "$archive" -C "$tmp_dir" 2>/dev/null; then
        local found_bin=""
        for candidate in "$tmp_dir/ibex${EXE_EXT}" "$tmp_dir/goat${EXE_EXT}" "$tmp_dir/${bin_name}${EXE_EXT}"; do
          if [ -f "$candidate" ]; then
            found_bin="$candidate"
            break
          fi
        done
        if [ -n "$found_bin" ]; then
          cp "$found_bin" "$TARGET"
          chmod +x "$TARGET" 2>/dev/null || true
          cp "$TARGET" "$ALIAS_TARGET"
          chmod +x "$ALIAS_TARGET" 2>/dev/null || true
          if [ -d "$tmp_dir/ide-vendor" ]; then
            mkdir -p "$VENDOR_DIR"
            cp -R "$tmp_dir/ide-vendor/." "$VENDOR_DIR/"
          fi
          rm -rf "$tmp_dir"
          return 0
        fi
      fi
    fi
  done

  # Fallback to standalone release binary
  for pair in "${REPO}:${ASSET_BIN}" "${FALLBACK_REPO}:${LEGACY_BIN}"; do
    IFS=':' read -r repo asset <<< "$pair"
    if download_release_asset "$repo" "$asset" "$TARGET"; then
      chmod +x "$TARGET" 2>/dev/null || true
      cp "$TARGET" "$ALIAS_TARGET"
      chmod +x "$ALIAS_TARGET" 2>/dev/null || true
      rm -rf "$tmp_dir"
      return 0
    fi
  done

  rm -rf "$tmp_dir"
  return 1
}

build_from_source() {
  local src_dir
  src_dir="$(mktemp -d)"
  echo "No prebuilt release binary found; building ibex from source..."

  if command -v git >/dev/null 2>&1; then
    git clone --depth 1 --branch "$BRANCH" "https://github.com/${REPO}.git" "$src_dir/ibex"
  else
    curl -fsSL "https://github.com/${REPO}/archive/refs/heads/${BRANCH}.tar.gz" -o "$src_dir/src.tar.gz"
    tar -xzf "$src_dir/src.tar.gz" -C "$src_dir"
    mv "$src_dir"/ibex-* "$src_dir/ibex"
  fi

  cd "$src_dir/ibex"

  if [ -d "src/ide/vendor/vs" ]; then
    mkdir -p "$VENDOR_DIR"
    cp -R src/ide/vendor/vs "$VENDOR_DIR/"
  fi

  if command -v cargo >/dev/null 2>&1 && [ -f "rust/Cargo.toml" ]; then
    echo "Building native Rust binaries via Cargo..."
    cargo build --release --manifest-path rust/Cargo.toml
    local bin_dir="rust/target/release"
    [ -f "target/release/ibex${EXE_EXT}" ] && bin_dir="target/release"
    cp "${bin_dir}/ibex${EXE_EXT}" "$TARGET"
    if [ -f "${bin_dir}/goat${EXE_EXT}" ]; then
      cp "${bin_dir}/goat${EXE_EXT}" "$ALIAS_TARGET"
    else
      cp "$TARGET" "$ALIAS_TARGET"
    fi
    chmod +x "$TARGET" "$ALIAS_TARGET" 2>/dev/null || true
    rm -rf "$src_dir"
    return 0
  fi

  if ! command -v bun >/dev/null 2>&1; then
    echo "Installing Bun runtime to compile ibex..."
    curl -fsSL https://bun.sh/install | bash
    export PATH="$HOME/.bun/bin:$PATH"
  fi

  bun install --production
  bun build src/index.ts --compile --outfile "$TARGET"
  chmod +x "$TARGET" 2>/dev/null || true
  cp "$TARGET" "$ALIAS_TARGET"
  chmod +x "$ALIAS_TARGET" 2>/dev/null || true
  rm -rf "$src_dir"
}

if ! try_release_install; then
  build_from_source
fi

# Add ~/.ibex/bin to shell rc if not already present
add_to_path() {
  local rc_file="$1"
  if [ -f "$rc_file" ] || [ "$rc_file" = "$HOME/.bashrc" ]; then
    if ! grep -q '\.ibex/bin' "$rc_file" 2>/dev/null; then
      printf '\n# ibex CLI\nexport PATH="%s:$PATH"\n' "$INSTALL_DIR" >> "$rc_file"
      echo "Added $INSTALL_DIR to $rc_file"
    fi
  fi
}

case ":${PATH}:" in
  *":${INSTALL_DIR}:"*) ;;
  *)
    add_to_path "$HOME/.bashrc"
    [ -f "$HOME/.zshrc" ] && add_to_path "$HOME/.zshrc"
    ;;
esac

echo ""
echo "ibex installed successfully!"
echo "  Binary:  $TARGET"
echo "  Alias:   $ALIAS_TARGET"
echo ""
echo "Restart your terminal (or run: export PATH=\"$INSTALL_DIR:\$PATH\") and type:"
echo "  ibex"
