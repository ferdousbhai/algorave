#!/usr/bin/env bash
# Install Algorave for Omarchy from its latest GitHub release:
#
#   curl -fsSL https://ferdousbhai.com/algorave/install.sh | sudo bash
#
# Idempotent: safe to re-run to update to the latest release. Pass --with-skill
# to also register the optional coding-agent skill (~/.agents/skills/algorave).
set -euo pipefail

REPO="ferdousbhai/algorave"
RELEASE_TAG="${ALGORAVE_RELEASE_TAG:-v0.1.0}"
BASE_URL="${ALGORAVE_RELEASES:-https://github.com/$REPO/releases/download/$RELEASE_TAG}"
WITH_SKILL=0

for arg in "$@"; do
  case "$arg" in
    --with-skill) WITH_SKILL=1 ;;
    -h|--help)
      echo "Usage: sudo bash install.sh [--with-skill]"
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

SUDO=""
if (( EUID != 0 )); then
  command -v sudo >/dev/null || die "run with sudo (or as root)."
  SUDO="sudo"
fi

for tool in curl tar sha256sum install; do
  command -v "$tool" >/dev/null || die "$tool is required."
done

ARCH="$(uname -m)"
case "$ARCH" in
  x86_64|aarch64) ;;
  *) die "unsupported architecture: $ARCH (expected x86_64 or aarch64)." ;;
esac

if command -v pacman >/dev/null; then
  $SUDO pacman -S --needed --noconfirm gtk4 webkitgtk-6.0
fi

WORK="$(mktemp -d)"
trap 'rm -rf -- "$WORK"' EXIT

VERSION="${RELEASE_TAG#v}"
curl -fsSL -o "$WORK/SHA256SUMS" "$BASE_URL/SHA256SUMS"

verify_asset() {
  local name="$1"
  local line
  line="$(awk -v target="$name" '$2 == target || $2 == "*" target { print $1 "  " target; exit }' "$WORK/SHA256SUMS")"
  [[ -n $line ]] || die "SHA256SUMS has no entry for $name."
  (cd -- "$WORK" && printf '%s\n' "$line" | sha256sum -c --status -) \
    || die "SHA-256 verification failed for $name."
}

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
