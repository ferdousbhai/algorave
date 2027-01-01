# algorave

Cross-platform live-coding algorave studio for Omarchy/Arch Linux and Apple Silicon macOS built with Rust (edition 2024), plain GTK 4 + pinned `omui` on Linux, native SwiftUI + AppKit (`packages/mac`, zero third-party Swift deps) on macOS, one shared Strudel/Superdough Web Audio engine (`engine/dist/`), and a continuous local/CLI AI DJ agent.

## Codebase Index

| Path | Owns |
|---|---|
| `engine/` | Self-contained Strudel 1.3 + Superdough 1.4 + Acorn safe AST evaluator (`safe-strudel.ts`), sound registry audit (`validation.ts`), cycle-aligned `xfade` transitions (`transitions.ts`), FFT spectrum sampler, zero-sample ambient layers, and Vite same-origin AudioWorklet extraction (`engine/dist/`, shared by both Linux WebKitGTK and macOS WKWebView). |
| `data/manifests/` | Commit-pinned Strudel sample manifests (`dirt.json`, `machines.json`, `piano.json`, `aliases.json`) embedded in Rust and bundled into `Algorave.app/Contents/Resources/manifests/` for instant offline sound auditing. |
| `data/presets.json` | Curated AI DJ vibe suggestions and 13 real-engine-verified instant-play Strudel presets. |
| `skills/algorave/` | Agent harness skill (`SKILL.md`) and Strudel craft & preset references (`references/{vocabulary,composition,genres,transitions,presets}.md`), installed via `algorave skill install` (`~/.agents/skills/algorave`, linked for Codex and Claude Code) and embedded via `src/skills.rs` for the `F2`/`⌘2` reference dialog; `SYSTEM_PROMPT` inlines a compact verified Strudel cheat sheet for the local DJ. |
| `src/cli.rs` | Cross-platform JSON CLI (`open`, `status`, `state`, `play`, `sleep`, `validate`, `dj`, `stop`, `skill [install\|uninstall]`) parsed before GUI startup. |
| `src/control.rs` | Owner-only Unix domain socket bridge (`ALGORAVE_SOCKET` -> `$XDG_RUNTIME_DIR/algorave/control.sock` -> `<temp_dir>/algorave-<uid>/control.sock`, matching Swift `ControlSocketPath` byte-for-byte). |
| `src/model.rs` | Tier 1 local OpenAI-compatible model discovery (`ALGORAVE_LLM_URL` -> `omarchy-local-ai` -> `LITERT_LM_BASE_URL` / `127.0.0.1:9379` -> `LLAMA_BASE_URL` -> `127.0.0.1:9931` -> `127.0.0.1:8080`, skipping decision-only servers). |
| `src/omarchy_agent.rs` | Tier 2 fallback runner for Omarchy's default agent (`~/.config/omarchy/defaults/agent`) on Linux or installed `agy`/`claude`/`codex`/`opencode`/`pi` in `PATH` on macOS/non-Omarchy hosts. |
| `src/agent.rs` | Pure-Rust streaming SSE `/chat/completions` live DJ agent with a single minimalist `play` tool, live state stamping, `SessionControl` wake/steer synchronization (and socket sleep delegation for `algorave dj`), Inkling `reasoning_effort` calibration, `<think>` splitting, and long-session context compaction. |
| `src/samples.rs` | `algorave://app/` asset & sample server with strict path sanitization and atomic disk caching under `$XDG_CACHE_HOME/algorave/samples/`. |
| `src/engine.rs` | Linux-only (`#[cfg(target_os = "linux")]`) hidden `webkit6::WebView` Strudel audio host + silent deterministic fake under `--features qa`. |
| `src/curl.rs` | System `libcurl` TLS transport with certificate verification and cross-thread socket abort (`CURLOPT_SOCKOPTFUNCTION`). |
| `src/http.rs` | Self-contained cross-platform HTTP/1.1 streaming & keep-alive pooled client (with macOS `TCP_KEEPALIVE` / `POLL_RDHUP` portability). |
| `src/xdg.rs` | Freedesktop XDG user directory resolution (`HOME`, `XDG_DATA_HOME`, `XDG_CACHE_HOME`, `XDG_RUNTIME_DIR`). |
| `src/private_file.rs` | Owner-private atomic file writes (`O_CREAT\|O_EXCL`, mode `0600`) and RAII test `TempDir`. |
| `src/store.rs` | Atomic JSON persistence for saved patterns (`library.json`) and studio settings (`session.json`), shared with `Algorave.app`. |
| `src/ui/` | Linux-only (`#[cfg(target_os = "linux")]`) native GTK 4 + `omui` studio (`mod.rs`), Cairo FFT/waveform visualizer (`visualizer.rs`), and syntax/beat-highlighted Strudel editor (`editor.rs`). |
| `packages/mac/` | Native Apple Silicon SwiftUI + AppKit `Algorave.app` (`0` third-party Swift deps): `AlgoraveCore` (exact Unix socket protocol, loopback `127.0.0.1:0` asset/sample server, presets, store, sleep coordinator), `AlgoraveApp` (native Canvas visualizer, AppKit NSTextView Strudel editor, hidden WKWebView Strudel engine, DJ console), `AlgoraveMacTests`, and `scripts/bundle-app.sh`. |
| `packaging/` | Arch `PKGBUILD`, its container build (`build-package`), signed repositories (`build-repo`), installer test (`test-install`), `.desktop` entry, SVG icon, and `homebrew/algorave.rb` Homebrew Cask. |
| `.github/workflows/` | `ci.yml` (Linux Arch container full `bin/check` + Apple Silicon `macos-15` Rust/Vitest/Swift/bundle verification) `release.yml` (a tag builds, tests and drafts the packages and `Algorave.app`), and `verify-release.yml` (installs each published release on both architectures). |

## Verification

```sh
bin/check
```

Runs:
1. `Cargo.lock` external-crate budget and banned-crate check.
2. `engine/` TypeScript typecheck + Vitest real-engine suite (verifies every preset and every `skills/algorave/references/genres.md` & `presets.md` blueprint against `@strudel/core` + `data/manifests/`).
3. `cargo fmt --check` and `cargo clippy --all-targets -- -D warnings`.
4. `cargo test` (unit tests, mock SSE agent tests, sample cache tests, `CatalogCheck`, shortcut parity).
5. `dev/qa.sh` (headless Broadway GTK 4 QA with `WEBKIT_DISABLE_DMABUF_RENDERER=1`, zero sound, zero desktop windows).

On macOS (`macos-15`):
```sh
cargo fmt --all --check && cargo clippy --locked --all-targets -- -D warnings && cargo test --locked && cargo build --release --locked
(cd engine && pnpm run typecheck && pnpm test && pnpm run build)
(cd packages/mac && swift build && swift test && swift build -c release)
bash packages/mac/scripts/bundle-app.sh --out-dir dist/macos
```

## Releasing

`bin/release X.Y.Z` does all of it: bumps the version, runs `bin/check`, tags, waits for `release.yml`, signs the packages with the maintainer's key and publishes. `omarchy update` then brings it. If it stops, run the same command again. When `install.sh` changed, first move the version and SHA-256 in `README.md` to the release that will carry it (`bin/check-install-command` says so).

## Invariants

- **Never make sound or open desktop windows in tests**: QA builds use `--features qa` (silent deterministic validator) over private Broadway via `omui`'s `dev/qa.sh`.
- **Single source of truth for shortcuts**: `src/ui/mod.rs::SHORTCUT_SECTIONS` must match the Keyboard Shortcuts table in `README.md` (enforced by test).
- **Exact macOS socket parity**: Rust `src/control.rs::resolve_socket_path` and Swift `packages/mac/Sources/AlgoraveCore/ControlProtocol.swift::ControlSocketPath.resolve` must always resolve to the exact same path.
- **Every preset and skill example must evaluate cleanly**: updating `data/presets.json` or `skills/algorave/references/{genres,presets}.md` must keep `cd engine && pnpm test` green.
- **Rebuild `engine/dist/` after changing `engine/src/`**: run `cd engine && pnpm run build` so both Linux `include_bytes!()` and macOS `Algorave.app/Contents/Resources/engine/` embed the latest bundle.
- **Subtractive UI & clean copy**: keep GTK4, SwiftUI, CLI output, and docs free of redundant hints, repeated CTAs, or raw Markdown syntax in UI labels, and keep docs `slop-detector` clean.
- **Ship to `main` and watch CI**: push finished work straight to `main`, watch every triggered GitHub Actions workflow until green (`gh run watch`), and report if a locally installed `algorave` binary lags `HEAD` without mutating running services or sessions.
