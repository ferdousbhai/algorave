---
name: algorave
description: Live-code music and DJ continuous time-aware Strudel sets through the native Omarchy Algorave studio via the algorave CLI. Use when asked to make music, play an algorave set, live-code Strudel patterns, evolve or steer the currently playing groove, or DJ a long session when no local model is running.
---

# Live-Coding Music & Continuous DJing with Algorave

Algorave is a native Omarchy Strudel studio with a built-in real `@strudel/core` + `superdough` audio engine. When a local model is running, Algorave's built-in DJ uses it automatically; from any coding agent harness (Antigravity, Claude Code, Codex, Ghost, OpenCode, Pi), you can control the live studio directly through the `algorave` CLI below.

Commands print JSON to stdout (except `guide` and `skill`, which print Markdown) and a 1-line error to stderr (exit `0` on success, `1` on error).

```bash
algorave status                                         # check if studio window is running + local model status
algorave state                                          # live code, title, BPM, local clock, elapsed seconds, bars, setLog
algorave guide [genres|vocabulary|composition|transitions|presets]   # built-in Strudel craft & verified genre recipes
algorave presets                                        # JSON list of curated vibes and instant-play presets
algorave validate 'CODE'                                # validate Strudel code against live sound registry (or stdin via -)
algorave play --title "NAME" [--transition blend|handoff|cut] [--cycles N] 'CODE'   # validate & play/crossfade (or stdin via -)
algorave sleep [--bars 16 | --seconds 35] [--note "Letting groove lock in"]         # wait in real time; wakes on listener steer/skip
algorave queue [--mode replace|append] --file set.json  # validate & queue [{title, code, minutes}] (or stdin via -)
algorave stop                                           # silence playback and clear queue
algorave open                                           # launch the desktop studio window
```

## Starting a Live Time-Aware DJ Session

1. **Ensure the window is running**: Run `algorave status`. If `"running": false`, launch the window in the background (`nohup algorave >/dev/null 2>&1 &`) and poll `algorave state` after ~1 second until ready.
2. **Consult the built-in craft guides first**: Run `algorave guide genres` once for tested blueprints (and `algorave guide vocabulary` / `composition` / `transitions` whenever you need verified drum machine banks, Dirt-Samples, synth tricks, or mix balance).
3. **Start audio fast**: Call `algorave play --title "Opening" --transition cut ...` (piping multiline Strudel code via stdin with `-` avoids shell quoting headaches).
4. **Stay time-aware like a real DJ**: After playing a pattern, call `algorave sleep --bars 16 --note "Letting the opening groove breathe"` (or `24–32` bars / `35–65` seconds for hypnotic sections).
   - Algorave displays your live countdown in the studio window.
   - When `algorave sleep` returns, inspect its JSON output:
     - `sleptSeconds`, `wokenBy` (`"elapsed"`, `"user_next"`, `"user_steer"`, `"stopped"`), optional `userMessage`, and fresh `state` (with `clock.localTime`, `clock.timeOfDay`, `clock.sessionElapsedSeconds`, `clock.currentPatternBars`, `clock.setLog`, and `manualEditSinceLastTool`).
   - If `wokenBy` is `"stopped"`, end the session cleanly.
   - If `wokenBy` is `"user_steer"`, honor `userMessage` immediately while preserving untouched layers.
   - If `state.manualEditSinceLastTool` is `true`, read `state.activeCode` and evolve *from* the listener's live edits instead of overwriting them.
   - Otherwise, mutate **1–2 layers** while keeping tempo locked for `--transition blend` (use `--transition handoff` if changing BPM or genre), call `algorave play`, and call `algorave sleep` again to keep the set moving organically across a real arc (opening → groove build → peak → breakdown → fresh twist).

## Strudel Engine Rules

- **Single pure Strudel expression**: no `const`/`let`/`var`, no semicolons, no `setcpm()`, no `samples()`, no `$:` labels (wrap layers in `stack(...)`), no `.play()` or `.hush()`.
- **Tempo**: Always end the outer `stack(...)` with `.cpm(bpm/4)` (or `/3` for 3/4 time).
- **Verified sound palette**: Use only registered synths (`sine`, `triangle`, `sawtooth`, `square`, `supersaw`, `zzfx`, `z_square`, `z_triangle`, `z_sawtooth`, `piano`), drum banks (`RolandTR909`, `RolandTR808`, `RolandTR707`, `RolandTR727`, `LinnDrum`, `EmuSP12`), and Dirt-Samples (`breaks165`, `jungbass`, `bass1`, `bass3`, `jvbass`, `pluck`, `pad`, `gtr`, `sax`, `metal`, `perc`, `crackle`, etc.).
- **Self-repair**: If `algorave play` or `algorave validate` rejects a pattern, read its exact error and `"did you mean ...?"` suggestion, fix it, and retry immediately.
