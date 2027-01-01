# Algorave

Native live-coding music studio for [Omarchy](https://omarchy.org) / Arch Linux and Apple Silicon macOS, powered by Strudel Web Audio and a time-aware AI DJ. Open a native window that follows your system theme (GTK 4 + `omui` on Omarchy, SwiftUI + AppKit `Algorave.app` on macOS), type a vibe or Strudel pattern, and steer continuous live sets with a local model, your coding agent CLI, or offline presets.

![Algorave studio with live FFT visualizer, highlighted Strudel pattern, and AI DJ steering controls](docs/preview.webp)

## Install

On Omarchy / Arch Linux:

```sh
sudo bash -c 'f=$(mktemp) && trap "rm -f $f" EXIT &&
  curl -fsSLo "$f" https://github.com/ferdousbhai/algorave/releases/download/v0.4.1/install.sh &&
  echo "6df42ff5543f0152b4625088b25652bc782e20f555bcfc2cceb5be44de454ca1  $f" | sha256sum -c && bash "$f"'
```

This adds Algorave's signed package repository, so `omarchy update` brings later versions.

On Apple Silicon macOS (macOS 15+):

```sh
bash -c 'f=$(mktemp) && trap "rm -f $f" EXIT &&
  curl -fsSLo "$f" https://github.com/ferdousbhai/algorave/releases/download/v0.4.1/install.sh &&
  echo "6df42ff5543f0152b4625088b25652bc782e20f555bcfc2cceb5be44de454ca1  $f" | shasum -a 256 -c && bash "$f"'
```

Or via Homebrew Cask (stamped per release):

```sh
curl -fsSLO https://github.com/ferdousbhai/algorave/releases/latest/download/algorave.rb
brew install --cask ./algorave.rb
```

Run `algorave skill install` to register the optional coding-agent skill for Antigravity, Claude Code, Codex, and Ghost.

## What It Does

- **Native studio on Linux & macOS**:
  - **Omarchy / Linux**: Plain GTK 4 with `omui` (zero libadwaita), live-following Omarchy themes (`colors.toml`, light and dark), Hyprland `decoration:rounding`, and Omarchy language settings, with a hidden WebKitGTK 6 Strudel engine (`algorave://app/`).
  - **Apple Silicon macOS (`Algorave.app`)**: Pure SwiftUI + AppKit (`0` third-party Swift dependencies) with a native SwiftUI `Canvas` visualizer, AppKit `NSTextView` beat-highlighted Strudel editor, system dark/light appearance parity, and a hidden `WKWebView` hosting the exact same Strudel `engine/` bundle over a loopback-only secure context (`127.0.0.1`).
- **Zero-friction Strudel Web Audio**: Embedded Strudel 1.3 + Superdough 1.4 audio engine with zero browser autoplay click gate. Commit-pinned sample manifests are bundled offline, and audio samples cache atomically to `~/.cache/algorave/samples/`.
- **Time-aware local AI DJ + coding-agent fallback**:
  - **Local AI**: Discovers your local OpenAI-compatible model automatically (`ALGORAVE_LLM_URL` -> `omarchy-local-ai` -> `LITERT_LM_BASE_URL` / `127.0.0.1:9379` LiteRT-LM -> `LLAMA_BASE_URL` -> `127.0.0.1:9931` Inkling 2 Mini -> `127.0.0.1:8080`).
  - **Coding-agent CLI fallback**: When no local model is running, Algorave falls back to your configured Omarchy default agent (`omarchy default agent`) on Linux or auto-discovers installed `agy`, `claude`, or `codex` (and `opencode`/`pi`) from `PATH` on macOS and non-Omarchy hosts, driving the studio live over the `algorave` CLI + private Unix socket.
  - **Offline presets**: If neither is configured, prompts and vibes match and play built-in curated presets offline.
- **Single minimalist tool + KV-cached Strudel craft**: The local DJ uses a single `play` tool (validate + play/crossfade + optional real-time musical hold) backed by a compact verified Strudel cheat sheet in its KV-cached system prompt so music starts on Round 1 with zero lookup round-trips, plus real-engine sound-registry auditing so unknown sound names are caught and repaired before playback. Full Strudel craft guides remain embedded in the studio (`F2` / `⌘2`) and installed with the agent skill (`~/.agents/skills/algorave/references/`).
- **Live time-aware DJ sessions**: Every turn stamp and wake-up snapshot carries local wall-clock time, time-of-day, session elapsed time, bars played, recent set timeline, and active code. Both the local model (`play` with `hold_bars`) and external/fallback agents (`algorave play` + `algorave sleep`) let each groove breathe with a live countdown and **Next now** wake button, react immediately when you steer or edit code mid-hold, and crossfade smoothly across a long session.
- **External agent CLI & skill**: Install the built-in skill (`algorave skill install`) so any coding agent harness (Antigravity, Claude Code, Codex, Ghost, OpenCode, Pi) can DJ live directly through the `algorave` CLI on both Omarchy and macOS.
- **Live visuals and controls**: Native Cairo (Linux) / SwiftUI `Canvas` (macOS) harmonic ribbons + mirrored FFT spectrum + oscilloscope visualizer, live beat-synchronized token highlighting in the Strudel editor, one-click steering nudges (`Evolve`, `Build Up`, `Drop`, `Breakdown`, `More Acid`, `Half-Time`, `Ambient Out`), zero-sample Rain/Brown/Pink/White ambient noise layers, and local pattern library + `.strudel` export.

## CLI & Agent Skill (External Harness)

Install the built-in skill into `~/.agents/skills/algorave` (and link it for Claude Code / Codex):

```sh
algorave skill install
```

Drive a running Algorave studio window from any script or coding agent over its owner-private Unix socket (`$XDG_RUNTIME_DIR/algorave/control.sock` on Linux, `$TMPDIR/algorave-$UID/control.sock` on macOS, or `ALGORAVE_SOCKET`):

```sh
algorave open                                           # launch studio (GTK 4 on Omarchy, Algorave.app on macOS)
algorave status                                         # window + local model / agent availability
algorave state                                          # active code, BPM, local clock, elapsed time, bars, setLog
algorave validate 'CODE'                                # dry-run sound-registry & AST validation (no audio)
algorave play --title "Opening" --transition cut 'CODE' # validate & play/crossfade (or stdin via -)
algorave sleep --bars 16 --note "Locking in the groove" # real-time wait; wakes early on listener steer/skip
algorave dj --once "132 BPM dark Berlin warehouse"      # run the 3-tier AI DJ directly against the running studio
algorave stop                                           # silence playback
```

## Build from Source

### Linux / Omarchy

Requires Rust, GTK 4 (`gtk4`), WebKitGTK 6 (`webkitgtk-6.0`), `glib2`, and `curl`.

```sh
cargo build --release --locked
```

Install for the current user so Algorave appears in the Omarchy app launcher (`Super + Space`):

```sh
install -Dm755 target/release/algorave ~/.local/bin/algorave
install -Dm644 packaging/algorave.desktop ~/.local/share/applications/algorave.desktop
install -Dm644 packaging/algorave.svg ~/.local/share/icons/hicolor/scalable/apps/algorave.svg
```

### Apple Silicon macOS (macOS 15+)

Requires Xcode / Swift 6 toolchain and Rust (zero GTK/WebKitGTK or third-party Swift dependencies):

```sh
cargo build --release --locked
(cd packages/mac && swift test && swift build -c release)
bash packages/mac/scripts/bundle-app.sh --out-dir dist/macos
open dist/macos/Algorave.app
```

To rebuild the shared Strudel JS bundle after editing `engine/src/`:

```sh
cd engine && pnpm install && pnpm run build
```

Run the full Linux verification suite (Strudel engine tests, `rustfmt`, `clippy`, Rust tests, and headless Broadway QA):

```sh
bin/check
```

## Keyboard Shortcuts

| Key | Action |
|---|---|
| `Ctrl+Return` | Play or apply pattern |
| `Ctrl+.` | Stop playback |
| `Ctrl+E` | Evolve set with AI now |
| `Ctrl+L` | Focus DJ prompt |
| `Ctrl+B` | Toggle sidebar |
| `Ctrl+S` | Save pattern to library |
| `Ctrl+Shift+E` | Export pattern as .strudel file |
| `F2` | Browse built-in Strudel skills |
| `F1 / Ctrl+?` | Show or hide shortcuts |
| `Ctrl+W / Ctrl+Q` | Close window and quit |

On macOS (`Algorave.app`), use `⌘` in place of `Ctrl` (`⌘↩`, `⌘.`, `⌘E`, `⌘L`, `⌘B`, `⌘S`, `⇧⌘E`, `⌘2` for Skills, `⌘1` for AI Engine).

## License

Algorave-authored source is MIT licensed ([LICENSE](LICENSE)). Embedded Strudel and Superdough components are AGPL-3.0-or-later; see [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

## More Omarchy & macOS apps

All native Omarchy and macOS apps live at [ferdousbhai.com](https://ferdousbhai.com):

- [Ghost](https://ferdousbhai.com/ghost) ([GitHub](https://github.com/ferdousbhai/ghost)): local-first personal AI assistant for Omarchy, Linux, and Apple Silicon macOS over your mail, chats, calendar, notes, photos, and files, running on local models or your existing AI subscriptions.
- [For you](https://ferdousbhai.com/for-you) ([GitHub](https://github.com/ferdousbhai/for-you)): local AI chief of staff for Omarchy, Linux, and Apple Silicon macOS across mail, chats, calendar, and GitHub; mutes the noise, queues 1-click actions with undo, and wakes your coding agents when real events hit.
- [Omacloud](https://omacloud.computer/) ([GitHub](https://github.com/ferdousbhai/omacloud)): encrypted iCloud alternative, backup, sync, and machine migration for Omarchy files, dotfiles, settings, and keys.
- [iCloud for Omarchy](https://github.com/ferdousbhai/icloud-for-omarchy): native Linux apps and CLIs for iCloud Mail, Calendar, Contacts, Notes, Reminders, Photos, Find My, and iCloud Drive.
- [Messages](https://github.com/ferdousbhai/messages-for-omarchy): WhatsApp, Telegram, and Signal in one GTK4 app with a Screener, local plaintext folders, and CLIs.
- [Recall](https://github.com/ferdousbhai/recall-for-omarchy): offline Spotlight and semantic search for photos, screenshots, PDFs, audio, video, and code.
- [Lastbook](https://github.com/ferdousbhai/lastbook-for-omarchy): offline survival library with manuals, videos, encyclopedias, maps, and a local assistant.
