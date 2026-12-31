#!/usr/bin/env bash
# Assemble Algorave.app for Apple Silicon macOS, sign it inside-out, and package
# algorave-macos-arm64.tar.gz + SHA256SUMS.
#
# Compatible with macOS Bash 3.2 + BSD tar/shasum as well as Linux GNU tools
# (use --skip-codesign for cross-platform bundle layout checks).
set -euo pipefail

usage() {
  cat <<'EOF'
Usage: bundle-app.sh [options]

Options:
  --version <x.y.z>         Bundle version (default: Cargo.toml [package] version)
  --out-dir <dir>           Output directory (default: <repo>/dist/macos)
  --algorave-app <path>     Path to AlgoraveApp Swift executable
  --algorave-cli <path>     Path to algorave Rust CLI executable
  --codesign-identity <id>  Signing identity (default: $CODESIGN_IDENTITY or "-" ad-hoc)
  --skip-codesign           Assemble bundle without invoking codesign
  --no-archive              Assemble Algorave.app only (skip tarball and SHA256SUMS)
  -h, --help                Show this help
EOF
}

die() {
  printf 'bundle-app.sh: %s\n' "$1" >&2
  exit 1
}

resolve_dir() {
  (CDPATH='' cd -- "$1" && pwd -P)
}

resolve_file() {
  local target="$1"
  local dir base
  dir="$(dirname -- "$target")"
  base="$(basename -- "$target")"
  printf '%s/%s\n' "$(resolve_dir "$dir")" "$base"
}

read_package_version() {
  awk '
    /^\[/ { in_package = ($0 == "[package]") }
    in_package && /^version[[:space:]]*=/ {
      gsub(/^[^"]*"|"[^"]*$/, "")
      print
      exit
    }
  ' "$1/Cargo.toml"
}

validate_version() {
  local ver="$1"
  local semver_re='^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$'
  if [[ ! "$ver" =~ $semver_re || "$ver" == "0.0.0" ]]; then
    die "invalid release version: \"$ver\""
  fi
}

find_swift_bin() {
  local name="$1"
  if [[ -x "$mac_root/.build/release/$name" ]]; then
    printf '%s\n' "$mac_root/.build/release/$name"
  elif [[ -x "$mac_root/.build/arm64-apple-macosx/release/$name" ]]; then
    printf '%s\n' "$mac_root/.build/arm64-apple-macosx/release/$name"
  else
    printf '%s\n' "$mac_root/.build/release/$name"
  fi
}

find_rust_bin() {
  if [[ -x "$repo_root/target/aarch64-apple-darwin/release/algorave" ]]; then
    printf '%s\n' "$repo_root/target/aarch64-apple-darwin/release/algorave"
  else
    printf '%s\n' "$repo_root/target/release/algorave"
  fi
}

sha256_write() {
  local file="$1"
  if command -v shasum >/dev/null 2>&1; then
    shasum -a 256 -- "$file"
  elif command -v sha256sum >/dev/null 2>&1; then
    sha256sum -- "$file"
  else
    die "neither shasum nor sha256sum is available"
  fi
}

sha256_verify() {
  local sums="$1"
  if command -v shasum >/dev/null 2>&1; then
    shasum -a 256 -c "$sums"
  elif command -v sha256sum >/dev/null 2>&1; then
    sha256sum -c "$sums"
  else
    die "neither shasum nor sha256sum is available"
  fi
}

script_dir="$(resolve_dir "$(dirname -- "${BASH_SOURCE[0]}")")"
mac_root="$(resolve_dir "$script_dir/..")"
repo_root="$(resolve_dir "$mac_root/../..")"

version="${ALGORAVE_VERSION:-}"
out_dir="${ALGORAVE_OUT_DIR:-$repo_root/dist/macos}"
app_bin="${ALGORAVE_APP_BIN:-}"
cli_bin="${ALGORAVE_CLI_BIN:-}"
codesign_identity="${CODESIGN_IDENTITY:--}"
skip_codesign=0
no_archive=0

while (( $# > 0 )); do
  case "$1" in
    --version)
      (( $# >= 2 )) || die "--version requires an argument"
      version="$2"
      shift 2
      ;;
    --out-dir)
      (( $# >= 2 )) || die "--out-dir requires an argument"
      out_dir="$2"
      shift 2
      ;;
    --algorave-app)
      (( $# >= 2 )) || die "--algorave-app requires an argument"
      app_bin="$2"
      shift 2
      ;;
    --algorave-cli)
      (( $# >= 2 )) || die "--algorave-cli requires an argument"
      cli_bin="$2"
      shift 2
      ;;
    --codesign-identity)
      (( $# >= 2 )) || die "--codesign-identity requires an argument"
      codesign_identity="$2"
      shift 2
      ;;
    --skip-codesign)
      skip_codesign=1
      shift
      ;;
    --no-archive)
      no_archive=1
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      die "unknown option: $1"
      ;;
  esac
done

if [[ -z "$version" ]]; then
  version="$(read_package_version "$repo_root")"
fi
validate_version "$version"

if [[ -z "$app_bin" ]]; then
  app_bin="$(find_swift_bin AlgoraveApp)"
fi
if [[ -z "$cli_bin" ]]; then
  cli_bin="$(find_rust_bin)"
fi

[[ -x "$app_bin" ]] || die "AlgoraveApp executable not found or not executable: $app_bin"
[[ -x "$cli_bin" ]] || die "algorave CLI executable not found or not executable: $cli_bin"

engine_dir="$repo_root/engine/dist"
manifests_dir="$repo_root/data/manifests"
presets_src="$repo_root/data/presets.json"
skills_dir="$repo_root/skills/algorave/references"
entitlements_src="$mac_root/Resources/AlgoraveApp.entitlements"
license_src="$repo_root/LICENSE"
notices_src="$repo_root/THIRD_PARTY_NOTICES.md"

for f in \
  "$engine_dir/index.html" \
  "$engine_dir/engine.js" \
  "$engine_dir/superdough-worklets.js" \
  "$manifests_dir/dirt.json" \
  "$manifests_dir/machines.json" \
  "$manifests_dir/piano.json" \
  "$manifests_dir/aliases.json" \
  "$presets_src" \
  "$skills_dir/vocabulary.md" \
  "$skills_dir/composition.md" \
  "$skills_dir/genres.md" \
  "$skills_dir/transitions.md" \
  "$entitlements_src" \
  "$license_src" \
  "$notices_src"; do
  [[ -f "$f" ]] || die "missing required bundle resource: $f"
done

app_bin="$(resolve_file "$app_bin")"
cli_bin="$(resolve_file "$cli_bin")"

work="$(mktemp -d "${TMPDIR:-/tmp}/algorave-bundle.XXXXXX")"
cleanup() {
  rm -rf -- "$work"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

stage_app="$work/Algorave.app"
contents="$stage_app/Contents"

mkdir -p \
  "$contents/MacOS" \
  "$contents/Helpers" \
  "$contents/Resources/engine" \
  "$contents/Resources/manifests" \
  "$contents/Resources/skills"

printf 'APPL????' > "$contents/PkgInfo"

install -m 755 -- "$app_bin" "$contents/MacOS/AlgoraveApp"
install -m 755 -- "$cli_bin" "$contents/Helpers/algorave"

install -m 644 -- "$engine_dir/index.html" "$contents/Resources/engine/index.html"
install -m 644 -- "$engine_dir/engine.js" "$contents/Resources/engine/engine.js"
install -m 644 -- "$engine_dir/superdough-worklets.js" "$contents/Resources/engine/superdough-worklets.js"

install -m 644 -- "$manifests_dir/dirt.json" "$contents/Resources/manifests/dirt.json"
install -m 644 -- "$manifests_dir/machines.json" "$contents/Resources/manifests/machines.json"
install -m 644 -- "$manifests_dir/piano.json" "$contents/Resources/manifests/piano.json"
install -m 644 -- "$manifests_dir/aliases.json" "$contents/Resources/manifests/aliases.json"

install -m 644 -- "$presets_src" "$contents/Resources/presets.json"

install -m 644 -- "$skills_dir/vocabulary.md" "$contents/Resources/skills/vocabulary.md"
install -m 644 -- "$skills_dir/composition.md" "$contents/Resources/skills/composition.md"
install -m 644 -- "$skills_dir/genres.md" "$contents/Resources/skills/genres.md"
install -m 644 -- "$skills_dir/transitions.md" "$contents/Resources/skills/transitions.md"

install -m 644 -- "$entitlements_src" "$contents/Resources/AlgoraveApp.entitlements"
install -m 644 -- "$license_src" "$contents/Resources/LICENSE"
install -m 644 -- "$notices_src" "$contents/Resources/THIRD_PARTY_NOTICES.md"

cat > "$contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleDevelopmentRegion</key>
	<string>en</string>
	<key>CFBundleDisplayName</key>
	<string>Algorave</string>
	<key>CFBundleExecutable</key>
	<string>AlgoraveApp</string>
	<key>CFBundleIdentifier</key>
	<string>com.ferdousbhai.Algorave</string>
	<key>CFBundleInfoDictionaryVersion</key>
	<string>6.0</string>
	<key>CFBundleName</key>
	<string>Algorave</string>
	<key>CFBundlePackageType</key>
	<string>APPL</string>
	<key>CFBundleShortVersionString</key>
	<string>${version}</string>
	<key>CFBundleVersion</key>
	<string>${version}</string>
	<key>LSApplicationCategoryType</key>
	<string>public.app-category.music</string>
	<key>LSMinimumSystemVersion</key>
	<string>15.0</string>
	<key>NSHighResolutionCapable</key>
	<true/>
	<key>NSPrincipalClass</key>
	<string>NSApplication</string>
	<key>NSSupportsAutomaticTermination</key>
	<false/>
	<key>NSSupportsSuddenTermination</key>
	<false/>
</dict>
</plist>
EOF

if command -v plutil >/dev/null 2>&1; then
  plutil -lint "$contents/Info.plist" >/dev/null
  plutil -lint "$contents/Resources/AlgoraveApp.entitlements" >/dev/null
fi

if (( skip_codesign == 0 )); then
  command -v codesign >/dev/null 2>&1 || die "codesign not found (run on macOS or pass --skip-codesign)"

  entitlements_dst="$contents/Resources/AlgoraveApp.entitlements"
  if [[ "$codesign_identity" == "-" ]]; then
    codesign --force --sign - "$contents/Helpers/algorave"
    codesign --force --sign - "$contents/MacOS/AlgoraveApp"
    codesign --force --sign - --entitlements "$entitlements_dst" "$stage_app"
  else
    sign_flags=(--force --options runtime --sign "$codesign_identity")
    if [[ "$codesign_identity" == Developer\ ID* || "${CODESIGN_TIMESTAMP:-0}" == "1" ]]; then
      sign_flags+=(--timestamp)
    fi
    codesign "${sign_flags[@]}" "$contents/Helpers/algorave"
    codesign "${sign_flags[@]}" "$contents/MacOS/AlgoraveApp"
    codesign "${sign_flags[@]}" --entitlements "$entitlements_dst" "$stage_app"
  fi
  codesign --verify --deep --strict --verbose=2 "$stage_app"
fi

mkdir -p "$out_dir"
out_dir="$(resolve_dir "$out_dir")"
rm -rf -- "$out_dir/Algorave.app"
mv -- "$stage_app" "$out_dir/Algorave.app"

if (( no_archive == 0 )); then
  archive_name="algorave-macos-arm64.tar.gz"
  tmp_archive="$work/$archive_name"
  COPYFILE_DISABLE=1 tar -czf "$tmp_archive" -C "$out_dir" Algorave.app
  mv -- "$tmp_archive" "$out_dir/$archive_name"
  (
    cd -- "$out_dir"
    sha256_write "$archive_name" > SHA256SUMS
    sha256_verify SHA256SUMS >/dev/null
  )
  printf 'Bundled Algorave.app (%s) -> %s/%s\n' "$version" "$out_dir" "$archive_name"
else
  printf 'Bundled Algorave.app (%s) -> %s/Algorave.app\n' "$version" "$out_dir"
fi
