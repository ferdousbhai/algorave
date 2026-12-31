# Algorave & Strudel Musical Craft

Write headphone-warm music people can stay inside for hours: real 8-bar compositional form, tactile sound design, and zero ear fatigue, never sterile arpeggio drills or harsh static loops.

## 1. The Four-Layer Architecture & Zero-Fatigue Mix Hygiene
Strong algorave patterns rarely need more than 4–6 clean voices sharing **at most 3 orbits** (`orbit(1)` dry drums, `orbit(2)` bass/chords, `orbit(3)` wet leads/FX) with `roomsize <= 4`:
1. **Rhythmic Anchor (50–120 Hz + 2.5–7 kHz)**: Kick (`bd`, `sbd`, `808bd`) + crisp hat/percussion pocket (`hh`, `oh`, `rim`, `cp`, `sn`, `sh`, `perc`). Always choke hats with `.cut(1)`, vary hat velocity (`.velocity("[.25 .75 .38 .88]*4")`), and roll off harsh digital fizz (`.lpf(5500..7500).hpf(2400)`).
2. **Low-End Bass (45–240 Hz)**: Tight sub/acid bassline (`sawtooth`, `square`, `triangle`, `sbd`, `bass1..3`, `jvbass`, `jungbass`, `moog`) locked to active chord roots (`chord(...).rootNotes(1)` or shared `.scale(...)`), never sitting flat on one drone note unless intentionally minimalist techno.
3. **Harmonic Body (240 Hz–2.2 kHz)**: Chords (`piano`, PWM `pulse`, `supersaw`, `gtr`, `pad`, FM `sine`/`triangle`) carved with `.hpf(220..320)` and `.lpf(1400..2400)` so they never muddy the bass or slice the ear.
4. **Melodic Hook / Lead / Texture (600 Hz–4.5 kHz)**: Memorable 4–8 bar phrasing with breathing room (`~` rests), call-and-response, or chopped rhythmic ear candy (`breaks165`, `amencutup`, `pluck`, `bleep`, `sax`, `z_square`, FM bells).
5. **Darken Every Reverb**: Bright stock reverb is the fastest "cheap synth" giveaway. Pair `.room(.45..0.72)` with `.roomlp(1800..2400).roomfade(2).roomsize(4)` so tails feel velvety instead of metallic.

## 2. Headroom, Punch & Sidechain Pumping
- Keep individual layer gains in `.gain(0.35..0.85)`; stacking 5 layers at `.gain(1)` clips the master bus.
- **Club Sidechain Pump**: Put your kick on `.orbit(1).duckorbit(2).duckdepth(0.7).duckattack(0.14)` and put bass/chords on `.orbit(2)`. Instant warehouse bounce.
- **Filter Envelopes Beat Static Filters**: Instead of bare `.s("sawtooth").lpf(800)`, give plucks and acid lines bite:
  `.s("sawtooth").lpf(260).lpenv(4.5).lpd(0.15).lpq(10).ftype("ladder").decay(0.2).sustain(0.08)`
- **Stereo Width Without Muddiness**: Keep kick and sub bass centered (`pan(0.5)`). Spread hats, plucks, and chord stabs with `.pan(perlin.range(0.25, 0.75))` or Haas width `.juxBy(0.45, x => x.late(0.008))`.

## 3. Macro-Form (8–16 Bar Architecture) & Anti-Slop Rules
A section plays for 45–90 seconds, so flat 1-bar loops exhaust the ear fast:
- **4–8 bar melodic & harmonic phrasing**: Write `<[b1] [b2] [b3] [b4]>` or 8-bar contours where bar 2 answers bar 1, bar 4 lifts, and bar 8 turns cleanly back into bar 1.
- **Phrase turnarounds**: Break repetition on bar 4 and bar 8 by pulling the kick on beat 4 (`.mask("<1 1 1 1 1 1 1 [1 1 1 0]>/8")`), triggering fills (`.lastOf(4, x => x.ply(2))`), or staging A/B sections with `arrange([8, a], [8, b])` and `/8` layer masks.
- **Rest is rhythm**: Leave deliberate `~` gaps so drums, bass, and dark delay tails shine through.
- **Avoid cliché slop**:
  - Do NOT write a mindless ascending/descending broken triad (`0 2 4 7 4 2 0`) repeated every bar.
  - Do NOT substitute bare unfiltered `sine`/`triangle` + static pads for real composition.

## 4. Focus / Flow Psychoacoustics (Brain.fm-Grade Listening)
For coding focus, study, sleep, or gentle evening sets, optimize for **effortless multi-hour immersion**:
- **Soft transients**: Use `.attack(.015..0.06)` on melodic voices and avoid sharp snare/clap cracks (favor warm `sbd`, brushed `sh`/`hh` under `.lpf(4800)`, or muted `rim`).
- **Gentle tempo-locked amplitude breathing**: Apply `.tremolosync(2..6).tremolodepth(.14..0.24)` on chord beds (`pulse` PWM or warm `pad`) to create soothing rhythmic entrainment without jarring jumps.
- **Warm spectral floor**: Pair low-passed felt `piano` (`.lpf(1850)`) and slow 16–32 bar `perlin` filter sweeps with whisper-quiet `crackle` or `pink`/`brown` texture.

## 5. Micro-Humanization, Swing & Analog Sound Design
- **Human Pocket**: Combine `.swingBy(1/8..1/5, 8)` with subtle micro-timing drift `.late(perlin.range(0, .008))` and ghost-note dynamics (`.gain(.15..0.28)` / `.velocity(...)`).
- **Analog Synthesis Depth**:
  - **Juno/Prophet PWM pads**: `.s("pulse").pw(.28).pwrate(.5).pwsweep(.22).hpf(260).lpf(sine.rangex(480, 1400).slow(16))`
  - **FM Rhodes / celesta / marimba**: `.s("sine").fm(2..4).fmh(2|3).fmenv(2.4)`
  - **Harmonic organs & glass**: `.partials([1, .5, .25, .12])`
  - **Analog chorus, drift & breath**: `.add(note("0,.08"))`, `.add(note(perlin.range(-0.05, 0.05)))`, `.noise(.06)`, `.phaser(.4)`, or `.drive(.2)` / `.coarse(4)`.
  - **Harmonized dub echoes**: `.off(1/8, x => x.add(note(7)).gain(.32))`
- **Euclidean & Breakbeat Motion**: Pair steady pulse with rotating odd-meter perc (`s("perc:3(5,16,2)")`) or chopped breaks (`s("breaks165").fit().chop(16).lpf(7200).lastOf(8, x => x.ply(2))`).

## 6. Self-Check Before Playing
1. ONE pure Strudel expression ending in `.cpm(bpm/4)` (or `/3`), all sounds verified?
2. Non-bass layers high-passed (`.hpf(200..350)`), digital highs tamed (`.lpf`), and reverbs darkened (`.roomlp`)?
3. At least one 4-bar or 8-bar turnaround / contour break so it doesn't loop robotically?
4. At most 3 orbits and `roomsize <= 4`?
5. On rejection, read the exact `"did you mean ...?"` hint and fix immediately.
