#!/usr/bin/env bash
# Install Algorave (Omarchy / Arch Linux x86_64 & aarch64, Apple Silicon macOS 15+)
# from its latest GitHub release:
#
#   Linux (Omarchy): curl -fsSL https://ferdousbhai.com/algorave/install.sh | sudo bash
#   macOS (arm64):   curl -fsSL https://ferdousbhai.com/algorave/install.sh | bash
#
# Idempotent: safe to re-run to update to the latest release. Pass --with-skill
# to also register the optional coding-agent skill (~/.agents/skills/algorave),
# or --user on macOS to install under ~/Applications and ~/.local/bin.
set -euo pipefail

REPO="ferdousbhai/algorave"
RELEASE_TAG="${ALGORAVE_RELEASE_TAG:-v0.3.1}"
BASE_URL="${ALGORAVE_RELEASES:-https://github.com/$REPO/releases/download/$RELEASE_TAG}"
WITH_SKILL=0
USER_INSTALL=0

for arg in "$@"; do
  case "$arg" in
    --with-skill) WITH_SKILL=1 ;;
    --user) USER_INSTALL=1 ;;
    -h|--help)
      echo "Usage: bash install.sh [--with-skill] [--user]"
      exit 0
      ;;
    *)
      echo "algorave install: unknown option: $arg" >&2
      exit 2
      ;;
  esac
done

die() {
  printf 'algorave install: %s\n' "$*" >&2
  exit 1
}

for tool in curl tar install; do
  command -v "$tool" >/dev/null || die "$tool is required."
done

OS="$(uname -s)"
ARCH="$(uname -m)"

WORK="$(mktemp -d)"
STAGE_APP=""
PREV_APP=""
cleanup() {
  rm -rf -- "$WORK"
  [[ -n $STAGE_APP ]] && rm -rf -- "$STAGE_APP" || true
  [[ -n $PREV_APP ]] && rm -rf -- "$PREV_APP" || true
}
trap cleanup EXIT

VERSION="${RELEASE_TAG#v}"

verify_asset() {
  local name="$1"
  local sha
  sha="$(awk -v target="$name" '$2 == target || $2 == "*" target { print $1; exit }' "$WORK/SHA256SUMS")"
  [[ -n $sha ]] || die "SHA256SUMS has no entry for $name."
  [[ "$sha" =~ ^[0-9a-fA-F]{64}$ ]] || die "SHA256SUMS has an invalid SHA-256 digest for $name."
  local line="${sha}  ${name}"
  if command -v sha256sum >/dev/null 2>&1; then
    (cd -- "$WORK" && printf '%s\n' "$line" | sha256sum -c --status -) \
      || die "SHA-256 verification failed for $name."
  elif command -v shasum >/dev/null 2>&1; then
    (cd -- "$WORK" && printf '%s\n' "$line" | shasum -a 256 -c --status -) \
      || die "SHA-256 verification failed for $name."
  else
    die "sha256sum or shasum is required for SHA-256 verification."
  fi
}

if [[ "$OS" == "Darwin" ]]; then
  (( EUID != 0 )) || die "do not run macOS install with sudo; run as your normal user."

  case "$ARCH" in
    arm64) ;;
    *) die "unsupported macOS architecture: $ARCH (Algorave requires Apple Silicon arm64 on macOS 15+)." ;;
  esac

  if command -v sw_vers >/dev/null 2>&1; then
    MAC_VER="$(sw_vers -productVersion 2>/dev/null || true)"
    MAC_MAJOR="${MAC_VER%%.*}"
    if [[ ! "$MAC_MAJOR" =~ ^[0-9]+$ ]] || (( MAC_MAJOR < 15 )); then
      die "unsupported macOS version: ${MAC_VER:-unknown} (Algorave requires macOS 15+)."
    fi
  fi

  if (( USER_INSTALL )) || [[ ! -w /Applications ]]; then
    APP_DIR="$HOME/Applications"
    BIN_DIR="$HOME/.local/bin"
  else
    APP_DIR="/Applications"
    if [[ -d /usr/local/bin && -w /usr/local/bin ]]; then
      BIN_DIR="/usr/local/bin"
    else
      BIN_DIR="$HOME/.local/bin"
    fi
  fi

  MAC_ASSET="algorave-macos-arm64.tar.gz"
  curl -fsSL -o "$WORK/SHA256SUMS" "$BASE_URL/SHA256SUMS"
  echo "Downloading Algorave ${VERSION} (macos-arm64)..."
  curl -fsSL -o "$WORK/$MAC_ASSET" "$BASE_URL/$MAC_ASSET"
  verify_asset "$MAC_ASSET"

  tar -xzf "$WORK/$MAC_ASSET" -C "$WORK"
  if [[ -L "$WORK/Algorave.app" || ! -d "$WORK/Algorave.app" \
        || ! -x "$WORK/Algorave.app/Contents/MacOS/AlgoraveApp" \
        || ! -x "$WORK/Algorave.app/Contents/Helpers/algorave" ]]; then
    die "archive did not contain a valid Algorave.app bundle."
  fi

  mkdir -p "$APP_DIR" "$BIN_DIR"
  STAGE_APP="$APP_DIR/.Algorave.app.new.$$"
  PREV_APP="$APP_DIR/.Algorave.app.prev.$$"
  rm -rf -- "$STAGE_APP" "$PREV_APP"
  cp -Rp "$WORK/Algorave.app" "$STAGE_APP"
  if [[ -e "$APP_DIR/Algorave.app" ]]; then
    mv "$APP_DIR/Algorave.app" "$PREV_APP"
  fi
  if ! mv "$STAGE_APP" "$APP_DIR/Algorave.app"; then
    if [[ -e "$PREV_APP" ]]; then
      mv "$PREV_APP" "$APP_DIR/Algorave.app" || true
    fi
    die "failed installing Algorave.app into $APP_DIR."
  fi
  STAGE_APP=""
  rm -rf -- "$PREV_APP"
  PREV_APP=""

  ln -sf "$APP_DIR/Algorave.app/Contents/Helpers/algorave" "$BIN_DIR/algorave"

  if (( WITH_SKILL )); then
    "$BIN_DIR/algorave" skill install >/dev/null || true
  fi

  echo "Installed Algorave ${VERSION} to $APP_DIR/Algorave.app and $BIN_DIR/algorave."
  case ":$PATH:" in
    *":$BIN_DIR:"*) ;;
    *) echo "Note: add $BIN_DIR to your PATH (e.g. export PATH=\"$BIN_DIR:\$PATH\")." ;;
  esac
  echo "Launch via 'algorave open' or $APP_DIR/Algorave.app."
  exit 0
fi

# ── Linux / Omarchy install path (unchanged) ─────────────────────────────────

[[ "$OS" == "Linux" ]] || die "unsupported OS: $OS (expected Linux or Darwin)."

SUDO=""
if (( EUID != 0 )); then
  command -v sudo >/dev/null || die "run with sudo (or as root)."
  SUDO="sudo"
fi

command -v sha256sum >/dev/null || die "sha256sum is required."

case "$ARCH" in
  x86_64|aarch64) ;;
  *) die "unsupported architecture: $ARCH (expected x86_64 or aarch64)." ;;
esac

if command -v pacman >/dev/null; then
  $SUDO pacman -S --needed --noconfirm gtk4 webkitgtk-6.0
fi

curl -fsSL -o "$WORK/SHA256SUMS" "$BASE_URL/SHA256SUMS"

BIN_ASSET="algorave-${VERSION}-${ARCH}.tar.gz"
SRC_ASSET="algorave-${VERSION}-src.tar.gz"

if grep -Eq "[[:space:]]\*?${BIN_ASSET}$" "$WORK/SHA256SUMS"; then
  echo "Downloading Algorave ${VERSION} (${ARCH})..."
  curl -fsSL -o "$WORK/$BIN_ASSET" "$BASE_URL/$BIN_ASSET"
  verify_asset "$BIN_ASSET"
  tar -xzf "$WORK/$BIN_ASSET" -C "$WORK"
  STAGE="$WORK/algorave-${VERSION}-${ARCH}"
  $SUDO install -Dm755 "$STAGE/algorave" /usr/bin/algorave
  $SUDO install -Dm644 "$STAGE/algorave.desktop" /usr/share/applications/algorave.desktop
  $SUDO install -Dm644 "$STAGE/algorave.svg" /usr/share/icons/hicolor/scalable/apps/algorave.svg
  $SUDO install -Dm644 "$STAGE/LICENSE" /usr/share/licenses/algorave/LICENSE
  $SUDO install -Dm644 "$STAGE/THIRD_PARTY_NOTICES.md" /usr/share/licenses/algorave/THIRD_PARTY_NOTICES.md
else
  echo "Building Algorave ${VERSION} from verified release source (${ARCH})..."
  if ! command -v cargo >/dev/null && command -v pacman >/dev/null; then
    $SUDO pacman -S --needed --noconfirm rust
  fi
  command -v cargo >/dev/null || die "cargo is required to build from source on $ARCH."
  curl -fsSL -o "$WORK/$SRC_ASSET" "$BASE_URL/$SRC_ASSET"
  verify_asset "$SRC_ASSET"
  tar -xzf "$WORK/$SRC_ASSET" -C "$WORK"
  SRC_DIR="$WORK/algorave-${VERSION}"
  (cd -- "$SRC_DIR" && cargo build --release --locked)
  $SUDO install -Dm755 "$SRC_DIR/target/release/algorave" /usr/bin/algorave
  $SUDO install -Dm644 "$SRC_DIR/packaging/algorave.desktop" /usr/share/applications/algorave.desktop
  $SUDO install -Dm644 "$SRC_DIR/packaging/algorave.svg" /usr/share/icons/hicolor/scalable/apps/algorave.svg
  $SUDO install -Dm644 "$SRC_DIR/LICENSE" /usr/share/licenses/algorave/LICENSE
  $SUDO install -Dm644 "$SRC_DIR/THIRD_PARTY_NOTICES.md" /usr/share/licenses/algorave/THIRD_PARTY_NOTICES.md
fi

command -v update-desktop-database >/dev/null && $SUDO update-desktop-database /usr/share/applications 2>/dev/null || true
command -v gtk-update-icon-cache >/dev/null && $SUDO gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor 2>/dev/null || true

if (( WITH_SKILL )); then
  if [[ -n ${SUDO_USER:-} && $SUDO_USER != root ]]; then
    sudo -u "$SUDO_USER" /usr/bin/algorave skill install >/dev/null || true
  elif (( EUID != 0 )); then
    /usr/bin/algorave skill install >/dev/null || true
  fi
fi

echo "Installed Algorave ${VERSION} to /usr/bin/algorave (launch via 'algorave' or Omarchy launcher)."
