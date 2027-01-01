#!/usr/bin/env bash
# Install Algorave (Omarchy / Arch Linux x86_64 & aarch64, Apple Silicon macOS 15+)
# from its latest GitHub release. Run it with sudo on Linux, without on macOS.
#
# On Linux it adds Algorave's signed package repository, so `omarchy update`
# brings later versions. On macOS, re-run it to update. Pass --with-skill
# to also register the optional coding-agent skill (~/.agents/skills/algorave),
# or --user on macOS to install under ~/Applications and ~/.local/bin.
set -euo pipefail

REPO="ferdousbhai/algorave"
BASE_URL="${ALGORAVE_RELEASES:-https://github.com/$REPO/releases/latest/download}"
SIGNING_KEY_FINGERPRINT=52130299581DAD685226900CA89CA1A6A1E74251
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
SUDO=""

WORK="$(mktemp -d)"
TMPFILES=()
STAGE_APP=""
PREV_APP=""
cleanup() {
  local f
  for f in ${TMPFILES[@]+"${TMPFILES[@]}"}; do
    [[ ! -e $f ]] || $SUDO rm -f -- "$f"
  done
  rm -rf -- "$WORK"
  [[ -n $STAGE_APP ]] && rm -rf -- "$STAGE_APP" || true
  [[ -n $PREV_APP ]] && rm -rf -- "$PREV_APP" || true
}
trap cleanup EXIT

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
  echo "Downloading Algorave (macos-arm64)..."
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

  echo "Installed $("$BIN_DIR/algorave" --version) to $APP_DIR/Algorave.app and $BIN_DIR/algorave."
  case ":$PATH:" in
    *":$BIN_DIR:"*) ;;
    *) echo "Note: add $BIN_DIR to your PATH (e.g. export PATH=\"$BIN_DIR:\$PATH\")." ;;
  esac
  echo "Launch via 'algorave open' or $APP_DIR/Algorave.app."
  exit 0
fi

# ── Linux / Omarchy install path ─────────────────────────────────────────────

[[ "$OS" == "Linux" ]] || die "unsupported OS: $OS (expected Linux or Darwin)."
command -v pacman >/dev/null || die "pacman is required (Omarchy / Arch Linux)."

if (( EUID != 0 )); then
  command -v sudo >/dev/null || die "run with sudo (or as root)."
  SUDO="sudo"
fi

case "$ARCH" in
  x86_64) PACMAN_REPO=algorave ;;
  aarch64) PACMAN_REPO=algorave-aarch64 ;;
  *) die "unsupported architecture: $ARCH (expected x86_64 or aarch64)." ;;
esac

# --- add_signed_repo (shared) ---
# Trust a project's package-signing key (checked against the pinned
# fingerprint), add its signed pacman repository, and keep the repository
# across `omarchy refresh pacman`, which rewrites /etc/pacman.conf from
# Omarchy's defaults and then runs the user's pre-refresh-pacman hooks.
# Works as root (`sudo bash`) or as a desktop user (sudo inside). Other
# installers carry copies, each pinned by its repository's test; a copy
# is only as safe as its last port, so carry a change to every one.
write_signed_repo_conf() {
  local name="$1" release="$2"
  local conf="/etc/pacman.d/$name.conf" sudo='' conf_tmp
  (( EUID == 0 )) || sudo=sudo
  conf_tmp="$($sudo mktemp "$conf.XXXXXX")"
  TMPFILES+=("$conf_tmp")
  printf '[%s]\nSigLevel = Required DatabaseRequired\nServer = %s\n' "$name" "$release" | $sudo tee "$conf_tmp" >/dev/null
  $sudo chmod 644 "$conf_tmp"
  $sudo mv -f "$conf_tmp" "$conf"
}

add_signed_repo() {
  local name="$1" release="$2" fingerprint="$3"
  local include="Include = /etc/pacman.d/$name.conf"
  local sudo='' key user home uid='' hook_dir
  local -a as_user=()
  (( EUID == 0 )) || sudo=sudo
  key="$(mktemp)"
  TMPFILES+=("$key")
  if ! curl -fsSL "$release/$name-signing-key.asc" -o "$key"; then
    rm -f "$key"
    echo "Could not download the package-signing key from $release." >&2
    return 1
  fi
  # Exactly one primary key, and it is the pinned one: a subkey with the
  # pinned fingerprint, or a second primary bundled alongside, is refused.
  if ! gpg --batch --with-colons --show-keys "$key" 2>/dev/null | awk -F: -v pin="$fingerprint" '
    $1 == "fpr" && after_pub { primary = $10 }
    { after_pub = 0 }
    $1 == "pub" { pubs++; after_pub = 1 }
    END { exit !(pubs == 1 && primary == pin) }
  '; then
    rm -f "$key"
    echo "The downloaded key does not match the pinned fingerprint $fingerprint; nothing was changed." >&2
    return 1
  fi
  $sudo pacman-key --add "$key"
  $sudo pacman-key --lsign-key "$fingerprint"
  rm -f "$key"
  write_signed_repo_conf "$name" "$release"
  # ARM updates replace [omarchy] and everything below its header up to
  # the next section. Keep our Include before repository sections so it
  # cannot be mistaken for part of [omarchy], even on an existing install.
  # Runs in a subshell so its EXIT trap is self-contained when serialized into
  # the hook and never replaces the installer's own trap.
  restore_repo_include() (
    local repo_include=$1 temporary='' new='' run_sudo=''
    (( EUID == 0 )) || run_sudo=sudo
    trap '[[ -z $temporary ]] || rm -f "$temporary" 2>/dev/null || true; [[ -z $new || ( ! -e $new && ! -L $new ) ]] || $run_sudo rm -f "$new" 2>/dev/null || true' EXIT
    trap 'exit 130' INT
    trap 'exit 143' TERM
    temporary=$(mktemp)
    awk -v repo_include="$repo_include" '
      $0 == repo_include { next }
      !added && /^[[:space:]]*\[/ && !/^[[:space:]]*\[options\]/ {
        print repo_include
        added = 1
      }
      { print }
      END { if (!added) print repo_include }
    ' /etc/pacman.conf > "$temporary"
    if ! cmp -s "$temporary" /etc/pacman.conf; then
      # Whole or not at all: a new file beside it, preserving ownership and
      # permissions, renamed over it. A symlink (a managed dotfile) or a
      # bind-mounted pacman.conf is written in place instead.
      if [[ ! -L /etc/pacman.conf ]] && new="$($run_sudo mktemp /etc/pacman.conf.XXXXXX 2>/dev/null)"; then
        if $run_sudo tee "$new" < "$temporary" >/dev/null 2>&1 \
          && $run_sudo chown --reference=/etc/pacman.conf "$new" 2>/dev/null \
          && $run_sudo chmod --reference=/etc/pacman.conf "$new" 2>/dev/null \
          && $run_sudo mv -f "$new" /etc/pacman.conf 2>/dev/null; then
          exit 0
        fi
        $run_sudo rm -f "$new" 2>/dev/null || true
      fi
      $run_sudo tee /etc/pacman.conf < "$temporary" >/dev/null
    fi
  )
  restore_repo_include "$include"
  user="${SUDO_USER:-${USER:-$(id -un)}}"
  home="$(getent passwd -- "$user" | cut -d: -f6)" || home=''   # no such account: no hook
  if [[ -n $home && -d $home/.config/omarchy ]]; then
    # The home is the user's: write there as them, so a symlink in it cannot
    # turn root's write onto a system file.
    if (( EUID == 0 )); then
      uid="$(id -u -- "$user" 2>/dev/null)" || uid=''
      [[ -z $uid || $uid == 0 ]] || as_user=(runuser -u "$user" --)
    fi
    if (( EUID != 0 )) || [[ -n $uid ]]; then
      hook_dir="$home/.config/omarchy/hooks/pre-refresh-pacman.d"
      "${as_user[@]}" mkdir -p "$hook_dir"
      # The user's shell reads the pipe it inherits (root's pipe cannot be
      # reopened by path once runuser drops privileges), and mv replaces the
      # hook file, never writing through a link there.
      {
        printf '%s\n' '#!/bin/bash' 'set -euo pipefail' \
          "# Restore the [$name] repository before Omarchy's ARM source rewrite."
        declare -f restore_repo_include
        printf 'restore_repo_include %q\n' "$include"
      } | "${as_user[@]}" bash -c 'set -euo pipefail; umask 022; t=$(mktemp "$1.XXXXXX"); trap '\''rm -f "$t"'\'' EXIT; cat >"$t" && chmod 755 "$t" && mv -fT "$t" "$1"' _ "$hook_dir/$name"
    fi
  fi
  $sudo pacman -Sy
}
# --- end add_signed_repo ---

# stdin is this script when it is piped into bash: nothing here may read it.
add_signed_repo "$PACMAN_REPO" "$BASE_URL" "$SIGNING_KEY_FINGERPRINT" </dev/null
PACMAN_INSTALL=(-Syu)
# Omarchy keeps full upgrades to `omarchy update`; elsewhere a partial one is unsafe.
! command -v omarchy-pkg-add >/dev/null || PACMAN_INSTALL=(-S)
# Installers up to 0.4.0 copied these files into /usr; the package takes them over.
$SUDO pacman "${PACMAN_INSTALL[@]}" --needed --noconfirm \
  --overwrite '/usr/bin/algorave,/usr/share/applications/algorave.desktop,/usr/share/icons/hicolor/scalable/apps/algorave.svg,/usr/share/licenses/algorave/*' \
  "$PACMAN_REPO/algorave" </dev/null

DESKTOP_USER="${SUDO_USER:-$(id -un)}"
DESKTOP_HOME="$(getent passwd -- "$DESKTOP_USER" | cut -d: -f6)" || DESKTOP_HOME="$HOME"
if [[ -e $DESKTOP_HOME/.local/bin/algorave ]]; then
  echo "Note: $DESKTOP_HOME/.local/bin/algorave is an earlier copy that hides this one. Remove it to use the package." >&2
fi

if (( WITH_SKILL )); then
  if (( EUID != 0 )); then
    /usr/bin/algorave skill install >/dev/null || true
  elif [[ $DESKTOP_USER != root ]]; then
    runuser -u "$DESKTOP_USER" -- env HOME="$DESKTOP_HOME" /usr/bin/algorave skill install >/dev/null || true
  fi
fi

echo "Installed $(/usr/bin/algorave --version). Updates arrive with the rest of the system: omarchy update (or pacman -Syu elsewhere)."
