# Live Set Arcs, Time-Aware Pacing & Continuous Evolution

Algorave is a live, time-aware DJ & composition engine — pace your sets like a real club or studio DJ, never rushing frantic 5-second flips and never freezing on static 1-bar loops.

## 1. Real-Time Live DJ Pacing (`play_pattern` + `sleep`)
When `autoEvolve` is enabled (or when driving Algorave from an external agent via `algorave play` + `algorave sleep`), stay on the decks and pace the set across real musical time:
1. **Opening / Lock-In (16–24 bars / ~30–50 s)**: Start fast with `play_pattern` introducing the rhythmic anchor and atmosphere cleanly (kick + filtered bass or chords + subtle hats). Call `sleep(bars: 16, note: "Locking in the opening pocket")`.
2. **Groove Build (24–32 bars / ~45–65 s)**: Wake up, check `state.clock` (`sessionElapsedSeconds`, `currentPatternBars`, `localTime`, `timeOfDay`), bring in full percussion pocket, open the bass filter, introduce the primary motif with `play_pattern(..., transition: "blend")`, then `sleep(bars: 24, note: "Opening the groove")`.
3. **Peak / Lift (24–32 bars / ~45–70 s)**: Full energy — brighter filter cutoff, acid resonance or counter-melody, snare fills (`.lastOf(4, ...)`), wide stereo hooks. Let peak sections ride!
4. **Breakdown / Tension (16 bars / ~30–40 s)**: Strip the kick or drop to half-time with `.mask()`, let delay trails & chords breathe, optionally add a subtle `.djf(saw.slow(8).range(.5, .85))` riser.
5. **Second Peak / Fresh Twist (24–32 bars)**: Return with a fresh harmonic twist (relative major/minor or Dorian shift) or a new percussion variation, then keep cycling organically across the long session.

## 2. Time-of-Day & Session Elapsed Awareness
Use `state.clock` on every wake-up:
- **`sessionElapsedSeconds` & `setLog`**: Track where you are in the arc (e.g., 0–3 min warmup, 3–10 min building & first peak, 10–15 min deep groove & breakdown, 15+ min new chapter or subtle harmonic pivot).
- **`currentPatternBars` & `barDurationSeconds`**: Match sleep durations to clean powers of 2 (`8`, `16`, `24`, `32` bars). Use shorter sleeps (`8–16` bars) for breakdowns/risers and longer sleeps (`24–32` bars) for hypnotic techno, house, or ambient passages.
- **`localTime` & `timeOfDay`**: If the listener asks for open-ended music ("play something for right now"), let morning/afternoon lean crisp & focused, evening warm & groovy, and late night deeper & more hypnotic.
- **`manualEditSinceLastTool`**: If true, the listener live-coded edits in the editor while you slept — read `state.activeCode` and evolve *from* their code instead of discarding their jam!

## 3. Smooth Mutation Rules (The 1–2 Change Rule)
Between adjacent sections in a set:
- **Keep tempo identical** during `"blend"` crossfades (`xfade` plays BOTH sections simultaneously for 8 cycles — mismatched tempos clash!).
- If shifting genre or tempo drastically (e.g. 132 BPM Techno → 86 BPM Lo-Fi), use `play_pattern` with `transition: "handoff"` (fades out the old groove before bringing in the new tempo) or `transition: "cut"` for an intentional DJ drop.
- **Change 1–2 layers per transition** rather than replacing every instrument at once: keep the drum kit and key while evolving the bassline rhythm, opening a filter, swapping chord voicings, or adding a lead hook.
- **Make changes audibly clear**: A listener should immediately hear the progression when a new section blends in — not just a tiny gain tweak.

## 4. Reacting to Live Steering & Pre-Planned Queues
- When `sleep` returns `"wokenBy": "user_steer"`, honor `userMessage` immediately while preserving everything they didn't ask to change (if they say *"more acid"*, keep their drums/tempo and weave the 303 line into the stack!), then resume `sleep`.
- When `sleep` returns `"wokenBy": "user_next"`, move straight into the next planned musical evolution.
- Use `queue_set(sections, mode)` whenever the listener explicitly asks for a pre-queued multi-section setlist or when appending sections to an existing queue.
