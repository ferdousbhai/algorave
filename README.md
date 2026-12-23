# Algorave

Native live-coding music studio for Arch Linux and [Omarchy](https://omarchy.org), powered by Strudel Web Audio and a time-aware AI DJ. Open a plain GTK 4 window that matches your theme, type a vibe or Strudel pattern, and steer continuous live sets with a local model, your default coding agent, or offline presets.

![Algorave studio with live FFT visualizer, highlighted Strudel pattern, and AI DJ steering controls](docs/preview.webp)

## Install

On Omarchy:

```sh
curl -fsSL https://ferdousbhai.com/algorave/install.sh | sudo bash
```

Pass `--with-skill` (or run `algorave skill install`) to register the optional coding-agent skill for Claude Code, Codex, and Antigravity.

## What It Does

- **Native Omarchy window**: Plain GTK 4 with `omui` (zero libadwaita). Live-follows Omarchy themes (`colors.toml`, light and dark), Hyprland `decoration:rounding`, and Omarchy's language settings.
- **Zero-friction Strudel Web Audio**: Embedded Strudel 1.3 + Superdough 1.4 audio engine running over a local `algorave://app/` scheme with no open ports and no browser autoplay click gate. Commit-pinned sample manifests are bundled offline, and audio samples cache atomically to `~/.cache/algorave/samples/`.
- **Time-aware local AI DJ + Omarchy default fallback**: Uses your local OpenAI-compatible model by default when available (`ALGORAVE_LLM_URL` -> `omarchy-local-ai` -> `LLAMA_BASE_URL` -> `http://127.0.0.1:9931` Inkling 2 Mini -> `http://127.0.0.1:8080`). If no local model is running, Algorave automatically falls back to your configured default Omarchy agent (`omarchy default agent`: `agy`, `claude`, `codex`, `opencode`, or `pi`), driving the studio live over the `algorave` CLI + private Unix socket. If neither is configured, prompts and vibes calmly match and play built-in curated presets offline.
- **Single minimalist tool + KV-cached Strudel craft**: The local DJ uses a single `play` tool (validate + play/crossfade + optional real-time musical hold) backed by a compact verified Strudel cheat sheet in its KV-cached system prompt so music starts on Round 1 with zero lookup round-trips, plus real-engine sound-registry auditing so unknown sound names are caught and repaired before playback. Full Strudel craft guides remain embedded in the studio (`F2`) and CLI (`algorave guide`).
- **Live time-aware DJ sessions**: Every turn stamp and wake-up snapshot carries local wall-clock time, time-of-day, session elapsed time, bars played, recent set timeline, and active code. Both the local model (`play` with `hold_bars`) and fallback/external agents (`algorave play` + `algorave sleep`) play a pattern, let it breathe with a live countdown and **Next now** wake button, react immediately when you steer or edit code mid-hold, and crossfade smoothly across a long session.
- **External agent CLI & skill**: Install the built-in skill (`algorave skill install`) so any coding agent harness (Antigravity, Claude Code, Codex, Ghost, OpenCode, Pi) can also DJ live directly through the `algorave` CLI.
- **Live visuals and controls**: Native Cairo oscilloscope + mirrored FFT spectrum visualizer, live beat-synchronized token highlighting in the Strudel editor, one-click steering nudges (`Evolve`, `Build Up`, `Drop`, `Breakdown`, `More Acid`, `Half-Time`, `Ambient Out`), zero-sample Rain/Brown/Pink/White ambient noise layers, and local pattern library + `.strudel` export.

## CLI & Agent Skill (External Harness)

Install the built-in skill into `~/.agents/skills/algorave` (and link it for Claude Code / Codex):

```sh
algorave skill install
```

Drive a running Algorave studio window from any script or coding agent over its private Unix socket (`$XDG_RUNTIME_DIR/algorave/control.sock`):

```sh
algorave status                                         # window + local model status
algorave state                                          # active code, BPM, local clock, elapsed time, bars, setLog
algorave guide genres                                   # read built-in Strudel craft guides (offline)
algorave presets                                        # list curated vibes & presets as JSON (offline)
algorave play --title "Opening" --transition cut 'CODE' # validate & play/crossfade (or stdin via -)
algorave sleep --bars 16 --note "Locking in the groove" # real-time wait; wakes early on listener steer/skip
algorave stop                                           # silence playback
```

## Build from Source

Requires Rust, GTK 4 (`gtk4`), WebKitGTK 6 (`webkitgtk-6.0`), `glib2`, and `curl`.

```sh
cargo build --release
```

Install for the current user so Algorave appears in the Omarchy app launcher (`Super + Space`):

```sh
install -Dm755 target/release/algorave ~/.local/bin/algorave
install -Dm644 packaging/algorave.desktop ~/.local/share/applications/algorave.desktop
install -Dm644 packaging/algorave.svg ~/.local/share/icons/hicolor/scalable/apps/algorave.svg
```

To rebuild the embedded Strudel JS bundle after editing `engine/src/`:

```sh
cd engine && pnpm install && pnpm run build
```

Run the full verification suite (Strudel engine tests, `rustfmt`, `clippy`, Rust tests, and headless Broadway QA):

```sh
bin/check
```

## Keyboard Shortcuts

| Key | Action |
|---|---|
| `Ctrl+Return` | Play or apply pattern |
| `Ctrl+.` | Stop playback |
| `Ctrl+E` | Evolve set with local AI now |
| `Ctrl+L` | Focus DJ prompt |
| `Ctrl+B` | Toggle sidebar |
| `Ctrl+S` | Save pattern to library |
| `Ctrl+Shift+E` | Export pattern as .strudel file |
| `F2` | Browse built-in Strudel skills |
| `F1 / Ctrl+?` | Show or hide shortcuts |
| `Ctrl+W / Ctrl+Q` | Close window and quit |

## License

Algorave-authored source is MIT licensed ([LICENSE](LICENSE)). Embedded Strudel and Superdough components are AGPL-3.0-or-later; see [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

## More Linux & Omarchy apps

All native Linux and Omarchy apps live at [ferdousbhai.com](https://ferdousbhai.com):

- [Ghost](https://github.com/ferdousbhai/ghost): personal desktop assistant over your local mail, chats, calendar, notes, and files.
- [Omacloud](https://github.com/ferdousbhai/omacloud): encrypted backup, sync, and machine migration for Linux files, dotfiles, settings, and packages.
- [iCloud for Omarchy](https://github.com/ferdousbhai/icloud-for-omarchy): native Linux apps and CLIs for iCloud Mail, Calendar, Contacts, Notes, Reminders, Photos, Find My, and iCloud Drive.
- [Messages](https://github.com/ferdousbhai/messages-for-omarchy): WhatsApp, Telegram, and Signal in one GTK4 app with a Screener, local plaintext folders, and CLIs.
- [Recall](https://github.com/ferdousbhai/recall-for-omarchy): offline Spotlight and semantic search for photos, screenshots, PDFs, audio, video, and code.
- [Lastbook](https://github.com/ferdousbhai/lastbook-for-omarchy): offline survival library with manuals, videos, encyclopedias, maps, and a local assistant.
