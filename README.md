# Algorave

Native [Omarchy](https://omarchy.org) live-coding music studio built with Rust, GTK 4 (`omui`), an embedded Strudel + Superdough Web Audio engine, and a continuous local AI DJ.

## What It Does

- **Native Omarchy window**: Plain GTK 4 with `omui` (zero libadwaita). Live-follows Omarchy themes (`colors.toml`, light and dark), Hyprland `decoration:rounding`, and Omarchy's language settings.
- **Zero-friction Strudel Web Audio**: Embedded Strudel 1.3 + Superdough 1.4 audio engine running over a local `algorave://app/` scheme with no open ports and no browser autoplay click gate. Commit-pinned sample manifests are bundled offline, and audio samples cache atomically to `~/.cache/algorave/samples/`.
- **Continuous local AI DJ**: Connects to your local OpenAI-compatible model using the same discovery order as Ghost and Lastbook (`ALGORAVE_LLM_URL` -> `omarchy-local-ai` -> `LLAMA_BASE_URL` -> `http://127.0.0.1:9931` Inkling 2 Mini -> `http://127.0.0.1:8080`), with zero cloud calls.
- **Minimalist tools + built-in Strudel skills**: The DJ uses five lean tools (`read_skill`, `get_state`, `play_pattern`, `queue_set`, `stop`) backed by four embedded Strudel & Algorave guides (`vocabulary`, `composition`, `genres`, `transitions`) plus real-engine sound-registry auditing so unknown sound names are caught and repaired before playback.
- **Auto-Evolve continuous sets**: Pick one of the curated **Vibes**, type a prompt, or press **Riff** on any preset. Before a queued set ends, Algorave automatically asks the local DJ to append fresh continuation sections and blends them smoothly on cycle boundaries.
- **Live visuals and controls**: Native Cairo oscilloscope + mirrored FFT spectrum visualizer, live beat-synchronized token highlighting in the Strudel editor, one-click steering nudges (`Evolve`, `Build Up`, `Drop`, `Breakdown`, `More Acid`, `Half-Time`, `Ambient Out`), zero-sample Rain/Brown/Pink/White ambient noise layers, and local pattern library + `.strudel` export.

## Build & Install

Requires Rust, GTK 4 (`gtk4`), WebKitGTK 6 (`webkitgtk-6.0`), and `glib2`.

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
| `Ctrl+N` | Skip to next queued section |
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
