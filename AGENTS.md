# algorave

Native Omarchy live-coding algorave studio built with Rust (edition 2024), plain GTK 4 + pinned `omui` v0.7.1 (zero libadwaita), an embedded WebKitGTK 6 Strudel/Superdough Web Audio engine (`algorave://app/`), and a built-in continuous local AI DJ agent (same discovery and streaming tool-loop pattern as Ghost and Lastbook).

## Codebase Index

| Path | Owns |
|---|---|
| `engine/` | Self-contained Strudel 1.3 + Superdough 1.4 + Acorn safe AST evaluator (`safe-strudel.ts`), sound registry audit (`validation.ts`), cycle-aligned `xfade` transitions (`transitions.ts`), FFT spectrum sampler, zero-sample ambient layers, and Vite same-origin AudioWorklet extraction (`engine/dist/`). |
| `data/manifests/` | Commit-pinned Strudel sample manifests (`dirt.json`, `machines.json`, `piano.json`, `aliases.json`) embedded in the binary for instant offline sound auditing. |
| `data/presets.json` | Curated AI DJ vibe suggestions and 13 real-engine-verified instant-play Strudel presets. |
| `src/skills/` | Built-in Strudel & Algorave skills (`vocabulary.md`, `composition.md`, `genres.md`, `transitions.md`) embedded via `src/skills.rs` for the `F2` reference dialog and CLI `algorave guide <topic>`; `SYSTEM_PROMPT` inlines a compact verified Strudel cheat sheet for the local DJ. |
| `skills/algorave/SKILL.md` | Agent harness skill installed via `algorave skill install` (`~/.agents/skills/algorave`, linked for Codex and Claude Code) for driving Algorave from any coding agent when no local model is running. |
| `src/cli.rs` | JSON CLI (`status`, `state`, `play`, `sleep`, `validate`, `stop`, `guide`, `presets`, `skill [install\|uninstall]`) parsed before GTK startup. |
| `src/control.rs` | Owner-only Unix domain socket bridge (`$XDG_RUNTIME_DIR/algorave/control.sock` / `ALGORAVE_SOCKET`) connecting CLI commands to the running studio window. |
| `src/model.rs` | Tier 1 local OpenAI-compatible model discovery (`ALGORAVE_LLM_URL` -> `omarchy-local-ai` with `start`/`hold` -> `LLAMA_BASE_URL` -> `127.0.0.1:9931` -> `127.0.0.1:8080`, skipping decision-only servers). |
| `src/omarchy_agent.rs` | Tier 2 fallback runner for Omarchy's default agent (`~/.config/omarchy/defaults/agent` / `omarchy default agent` — `agy`, `claude`, `codex`, `opencode`, `pi`) streaming NDJSON and driving the studio via `algorave` CLI + Unix socket. |
| `src/agent.rs` | Pure-Rust streaming SSE `/chat/completions` live DJ agent with a single minimalist `play` tool (validate + play/crossfade + optional real-time musical hold), live state stamping, `SessionControl` wake/steer synchronization, Inkling `reasoning_effort` calibration, `<think>` splitting, and long-session context compaction. |
| `src/samples.rs` | `algorave://app/` asset & sample server with strict path sanitization and atomic disk caching under `$XDG_CACHE_HOME/algorave/samples/`. |
| `src/engine.rs` | Hidden `webkit6::WebView` Strudel audio host (`register_uri_scheme_as_secure`, `media_playback_requires_user_gesture = false`) + silent deterministic fake under `--features qa`. |
| `src/curl.rs` | System `libcurl` (`libcurl.so.4`) TLS transport with certificate verification and cross-thread socket abort (`CURLOPT_SOCKOPTFUNCTION`). |
| `src/http.rs` | Self-contained HTTP/1.1 streaming & keep-alive pooled client (with redirect handling, `Abort` socket shutdown, and loopback test server). |
| `src/xdg.rs` | Freedesktop XDG user directory resolution (`HOME`, `XDG_DATA_HOME`, `XDG_CACHE_HOME`, `XDG_RUNTIME_DIR`). |
| `src/private_file.rs` | Owner-private atomic file writes (`O_CREAT\|O_EXCL`, mode `0600`) and RAII test `TempDir`. |
| `src/store.rs` | Atomic JSON persistence for saved patterns (`library.json`) and studio settings (`session.json`). |
| `src/ui/` | Native GTK 4 + `omui` studio (`mod.rs`), Cairo FFT/waveform visualizer (`visualizer.rs`), and syntax/beat-highlighted Strudel editor (`editor.rs`). |
| `src/i18n/en.json` | Complete UI string catalog verified by `omui::i18n::CatalogCheck`. |
| `dev/` | Headless Broadway QA runner (`qa.sh`), mock local OpenAI SSE server (`fake-llm.py`), and scripted UI tour (`qa/tour.jsonl`). |
| `packaging/` | Arch `PKGBUILD`, `.desktop` entry, and SVG icon. |

## Verification

```sh
bin/check
```

Runs:
1. `Cargo.lock` external-crate budget and banned-crate check.
2. `engine/` TypeScript typecheck + Vitest real-engine suite (verifies every preset and every `src/skills/genres.md` blueprint against `@strudel/core` + `data/manifests/`).
3. `cargo fmt --check` and `cargo clippy --all-targets -- -D warnings`.
4. `cargo test` (unit tests, mock SSE agent tests, sample cache tests, `CatalogCheck`, shortcut parity).
5. `dev/qa.sh` (headless Broadway GTK 4 QA with `WEBKIT_DISABLE_DMABUF_RENDERER=1`, zero sound, zero desktop windows).

## Invariants

- **Never make sound or open desktop windows in tests**: QA builds use `--features qa` (silent deterministic validator) over private Broadway via `omui`'s `dev/qa.sh`.
- **Single source of truth for shortcuts**: `src/ui/mod.rs::SHORTCUT_SECTIONS` must match the Keyboard Shortcuts table in `README.md` (enforced by test).
- **Every preset and skill example must evaluate cleanly**: updating `data/presets.json` or `src/skills/genres.md` must keep `cd engine && pnpm test` green.
- **Rebuild `engine/dist/` after changing `engine/src/`**: run `cd engine && pnpm run build` so `include_bytes!()` embeds the latest bundle.
