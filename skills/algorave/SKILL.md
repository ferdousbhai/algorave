---
name: algorave
description: Live-code music and DJ continuous time-aware Strudel sets through the native Algorave studio (Omarchy Linux and Apple Silicon macOS) via the algorave CLI. Use when asked to make music, play an algorave set, live-code Strudel patterns, evolve or steer the currently playing groove, or DJ a long session when no local model is running.
---

# Algorave

Control the native Algorave Strudel studio (`@strudel/core` + `superdough`, GTK 4 on Omarchy and SwiftUI `Algorave.app` on macOS) via `algorave` (JSON on stdout, Markdown for `skill`, 1-line stderr with `Try:` on error; exit `0` ok / `1` error).

## Quick Reference

| Task | Command |
|---|---|
| Check studio & model | `algorave status` |
| Launch studio window | `algorave open` (macOS launches `Algorave.app`; on Linux background with `nohup algorave >/dev/null 2>&1 &`) |
| Inspect live state | `algorave state` |
| Dry-run validate code | `algorave validate 'CODE'` (or `-` via stdin; plays no audio) |
| Play / crossfade (audio) | `algorave play --title "NAME" [--transition blend\|handoff\|cut] [--cycles N] 'CODE'` (or `-`) |
| Hold in real time | `algorave sleep [--bars 16 \| --seconds 35] [--note "TEXT"]` |
| Run built-in AI DJ | `algorave dj [--backend auto\|local\|cloud] [--once] "VIBE OR PROMPT"` |
| Silence playback | `algorave stop` |
| Install/remove skill | `algorave skill [install\|uninstall]` |

## Bundled References (`references/`)

- `references/genres.md`: 10 real-engine-verified algorave blueprints (Techno, Acid 303, House, Jungle, Garage, Dub, IDM, Lo-Fi, Arcade, Deep Focus/Ambient).
- `references/vocabulary.md`: verified drum machines, bare drums, Dirt-Samples, synths, ZZFX, effects, signals, transforms, and AST/event budgets.
- `references/composition.md`: 8-bar macro-form, zero-fatigue mix hygiene (`.hpf`, `.lpf`, `.roomlp`), Brain.fm-grade focus psychoacoustics (`tremolosync`), micro-humanization, and analog synthesis.
- `references/transitions.md`: live set arcs, Camelot-style harmonic continuity, 2-step DJ EQ-swap transitions, and real-time steering.
- `references/presets.md`: curated DJ vibes and all 13 verified instant-play Strudel presets with full code.

## Live DJ Loop

1. Run `algorave status`. If `"running": false`, launch `algorave open` on macOS (or `nohup algorave >/dev/null 2>&1 &` on Linux), wait ~1s, and verify `algorave state`.
2. Read `references/genres.md` once for tested blueprints (and `references/vocabulary.md`, `composition.md`, `transitions.md`, or `presets.md` as needed).
3. Start fast with `algorave play --title "Opening" --transition cut - <<'EOF' ... EOF` (pipe via `-` to avoid quoting issues). Only call `play` when the user wants audio.
4. Pace in real time with `algorave sleep --bars 16 --note "Letting groove lock in"` (`24–32` bars for hypnotic sections). On return inspect `wokenBy`:
   - `"stopped"` -> end cleanly; `"user_steer"` -> honor `userMessage` while preserving untouched layers.
   - `state.manualEditSinceLastTool == true` -> evolve from `state.activeCode` instead of overwriting.
   - Otherwise lock BPM & key and mutate **1–2 layers** with `--transition blend` (for chapter swaps, blend in high-passed `.hpf(280)` incoming hooks first, then swap low-end on the downbeat; use `handoff` for BPM/genre changes), then `sleep` again across an arc.

## Strudel Hard Rules & Mix Hygiene

- **One pure expression**: omit `const`/`let`/`var`, semicolons, `setcpm()`, `samples()`, `$:` labels (use `stack(...)`), and `.play()`/`.hush()`.
- **Tempo**: end outer `stack(...)` with `.cpm(bpm/4)` (or `/3` for 3/4).
- **Zero-fatigue sound**: write 4–8 bar contours with bar-4/bar-8 turnarounds, keep <= 3 orbits (`roomsize <= 4`), high-pass non-bass layers (`.hpf(200..350)`), tame digital highs (`.lpf`), darken reverbs (`.roomlp(2000).roomfade(2)`), and humanize timing/pitch/velocity (`.swingBy`, `.late`, `.add(note(perlin...))`).
- **Verified palette**: synths (`sine`, `triangle`, `sawtooth`, `square`, `pulse`, `supersaw`, `sbd`, `z_square`, `z_triangle`, `z_sawtooth`, `piano`), banks (`RolandTR909`, `RolandTR808`, `RolandTR707`, `RolandTR727`, `LinnDrum`, `EmuSP12`), Dirt-Samples (`breaks165`, `jungbass`, `bass1`, `bass3`, `jvbass`, `pluck`, `pad`, `gtr`, `sax`, `metal`, `perc`, `crackle`, `birds`, `birds3`).
- **Self-repair**: on rejection from `validate`/`play`, follow the exact error + `"did you mean ...?"` hint and retry.
