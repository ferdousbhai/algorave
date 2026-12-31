# Live Set Arcs, Harmonic Mixing & 2-Step DJ Transitions

Algorave is a live, time-aware DJ & composition engine. Pace sets like a club or studio DJ: avoid frantic 5-second flips, double-kick crossfade mud, and static 1-bar loops.

## 1. Real-Time Live DJ Pacing (`play` with `hold_bars` / `algorave play` + `algorave sleep`)
When `autoEvolve` is enabled (or when driving Algorave from an external agent via `algorave play` + `algorave sleep`), stay on the decks and pace the set across real musical time:
1. **Opening / Lock-In (16–24 bars / ~30–50 s)**: Start fast introducing the rhythmic anchor and atmosphere cleanly (kick + filtered bass or chords + subtle hats), holding 16 bars (`hold_bars: 16`, `note: "Locking in the opening pocket"`).
2. **Groove Build (24–32 bars / ~45–65 s)**: Wake up, check `state.clock` (`sessionElapsedSeconds`, `currentPatternBars`, `localTime`, `timeOfDay`), bring in full percussion pocket, open the bass filter, introduce the primary motif with `transition: "blend"`, and hold 24 bars (`note: "Opening the groove"`).
3. **Peak / Lift (24–32 bars / ~45–70 s)**: Full energy with brighter filter cutoff, acid resonance or counter-melody, bar-4/bar-8 fills (`.lastOf(8, ...)`), and wide stereo hooks. Let peak sections ride.
4. **Breakdown / Tension Bridge (8–16 bars / ~20–40 s)**: Strip the kick or drop to half-time with `.mask()`, let dark delay trails & chords breathe, optionally add a subtle `.djf(saw.slow(8).range(.5, .85))` riser.
5. **Second Peak / Harmonic Twist (24–32 bars)**: Return with a deliberate harmonic shift (relative major/minor or ±5th) or fresh rhythmic voice, then keep cycling organically across the long session.

## 2. Harmonic Continuity (Camelot-Style Mixing)
- **Lock key & scale across `"blend"` transitions**: Overlapping two tracks in clashing keys ruins immersion instantly. Keep the same tonal center for 2–3 chapters and derive basslines from chords (`chord(...).rootNotes(1)` or shared `.scale(...)`).
- **Planned chapter modulations**: When refreshing a long set after 10–15 minutes, step cleanly along the circle of fifths (±5th) or switch to the relative major/minor (e.g., `F minor` → `Ab major` or `C minor`) during a kick-less breakdown or `"handoff"`.

## 3. 2-Step DJ EQ-Swap Transitions & Mutation Rules
Because `"blend"` runs `xfade` across both patterns simultaneously, colliding two full kicks and two full basslines sounds muddy:
- **Same-groove evolution (1–2 layers)**: Keep the exact same BPM, key, kick, and bass anchor while evolving 1–2 upper/mid layers (opening a filter, swapping chord voicings, adding a counter-melody) with `transition: "blend"`.
- **Chapter swap (2-step DJ mix)**:
  1. **Bridge (`"blend"`, 8–16 bars)**: Keep the outgoing low-end (or strip the kick) while blending in the incoming melodic/percussive hook **high-passed** (`.hpf(280)`).
  2. **Drop (`"cut"` or short 2–4 cycle `"blend"` on the downbeat)**: Bring in the new bassline and kick cleanly so the low-end swaps in one decisive club move.
- **Tempo / genre jump**: When changing BPM or genre drastically (e.g. 132 BPM Techno → 86 BPM Focus/Lo-Fi), use `transition: "handoff"` (fades out the old groove before starting the new tempo) or `"cut"` for an intentional drop.
- **Make changes audibly clear**: A listener should immediately hear musical progression when a new section lands, not just a tiny gain tweak.

## 4. Time-of-Day & Session Elapsed Awareness
Use `state.clock` on every wake-up:
- **`sessionElapsedSeconds` & `setLog`**: Track where you are in the arc (0–3 min warmup, 3–10 min building & first peak, 10–15 min deep groove & breakdown, 15+ min new chapter or harmonic pivot).
- **`currentPatternBars` & `barDurationSeconds`**: Match hold durations to clean powers of 2 (`8`, `16`, `24`, `32` bars). Use shorter holds (`8–16` bars) for breakdowns/bridges and longer holds (`24–32` bars) for hypnotic techno, house, focus, or ambient passages.
- **`localTime` & `timeOfDay`**: For open-ended requests ("play something for right now"), let morning/afternoon lean crisp & focused, evening warm & melodic, and late night deeper & hypnotic.
- **`manualEditSinceLastTool`**: If true, the listener live-coded edits in the editor while the groove rode; read `state.activeCode` and evolve *from* their code instead of discarding their jam.

## 5. Reacting to Live Steering
- When waking with `"wokenBy": "user_steer"`, honor `userMessage` immediately while preserving everything they didn't ask to change (if they say *"more acid"*, keep their drums/tempo/key and weave the 303 line into the stack), then continue holding in real time.
- When waking with `"wokenBy": "user_next"`, move straight into the next planned musical evolution.
- If the listener asks to keep the current groove riding unchanged, call `play` without `code` (just `hold_bars` and `note`) or `algorave sleep`.
