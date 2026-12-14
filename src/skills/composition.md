# Algorave & Strudel Musical Craft

Write music that makes heads nod in a dark room — never lifeless demos, sterile arpeggio drills, or static pad loops.

## 1. The Four-Layer Architecture
Strong algorave patterns rarely need more than 4–6 clean voices, each owning its own frequency lane:
1. **Rhythmic Anchor (50–120 Hz + 6–14 kHz)**: Kick (`bd`, `sbd`, `808bd`) + crisp hat/percussion pocket (`hh`, `oh`, `rim`, `cp`, `sn`, `sh`, `perc`). Always choke hats with `.cut(1)` and vary hat velocity (e.g. `.gain("[.25 .75 .4 .9]*4")`) so the groove breathes.
2. **Low-End Bass (45–250 Hz)**: Either a tight sub/acid bassline (`sawtooth`, `square`, `sbd`, `bass1..3`, `jvbass`, `jungbass`, `moog`) following the harmonic roots with syncopation, never sitting flat on one drone note unless intentionally minimalist techno.
3. **Harmonic Body (250 Hz–2.5 kHz)**: Chords (`piano`, `supersaw`, `gtr`, `pad`, `juno`, `triangle`+FM) sculpted with `.hpf(240)` or `.lpf(1800)` so they never muddy the bass. Place spacious reverbs on their own `.orbit(2)` or `.orbit(3)` so kick drums stay dry and punchy on `.orbit(1)`.
4. **Melodic Hook / Lead / Texture (800 Hz–6 kHz)**: A memorable phrase with contour and breathing room (`~` rests!), call-and-response across 4–8 bars, or chopped rhythmic ear candy (`breaks165`, `amencutup`, `pluck`, `bleep`, `sax`, `z_square`).

## 2. Headroom, Punch & Sidechain Pumping
- Keep individual layer gains in `.gain(0.35..0.85)` — stacking 5 layers at `.gain(1)` clips the master bus.
- **Club Sidechain Pump**: Put your kick on `.orbit(1).duckorbit(2).duckdepth(0.75).duckattack(0.16)` and put your bass/pads/chords on `.orbit(2)`. Instant warehouse bounce!
- **Filter Envelopes Beat Static Filters**: Instead of bare `.s("sawtooth").lpf(800)`, give plucks and acid lines bite:
  `.s("sawtooth").lpf(280).lpenv(4.5).lpd(0.16).lpq(10).ftype("ladder").decay(0.2).sustain(0.1)`
- **Stereo Width Without Muddiness**: Keep kick and sub bass centered (default `pan(0.5)`). Spread hats, plucks, and chord stabs with `.pan(perlin.range(0.25, 0.75))` or subtle `.juxBy(0.45, x => x.late(0.01))`.

## 3. Melodic Contour & Anti-Slop Rules
A section plays for 1.5–3 minutes, so the listener's ear needs real musical phrases:
- **Multi-bar phrasing**: Write 4-bar or 8-bar melodies with `<[bar1] [bar2] [bar3] [bar4]>` where bar 2 answers bar 1 and bar 4 turns around cleanly.
- **Rest is rhythm**: Leave deliberate `~` gaps so drums and delay tails shine through.
- **Avoid cliché slop**:
  - Do NOT write a mindless ascending/descending broken triad (`0 2 4 7 4 2 0`) repeated every single bar.
  - Do NOT substitute held pads + a single bass note + `wind`/`birds` for actual musical composition.
  - Prefer voices with character (`piano`, `pluck`, `gtr`, `jvbass`, `amencutup`, `breaks165`, `supersaw`, `z_square`, FM `sine`/`triangle` with `.fm(2..6)`) over bare unfiltered `sine` or `triangle`.
- **Internal life inside every section**: Add slow filter motion (`.lpf(sine.rangex(300, 2400).slow(16))`), occasional drum fills (`.lastOf(4, x => x.ply(2))` or `.mask("<1 1 1 [1 0]>/4")`), or subtle octave lifts (`.sometimesBy(0.2, x => x.add(note(12)))`).

## 4. Groove & Swing Secrets
- **House / Garage / Lo-Fi Swing**: Add `.swingBy(1/6, 8)` or `.swingBy(1/5, 8)` to hats and snares for instant human pocket.
- **Euclidean Polyrhythms**: Pair a steady 4/4 pulse (`bd*4`) with rotating odd-meter perc (`s("perc:3(5,16,2)").pan(0.3)`, `s("rim(3,8,1)").delay(".25:.1875:.4")`) to create hypnotic interlocking algorave motion.
- **Breakbeat Chopping**:
  - Classic full break: `s("breaks165").fit().chop(16).sometimesBy(0.2, x => x.speed(-1)).lastOf(8, x => x.ply(2))`
  - Slice-by-slice Amen: `n("0 1 2 3".add("<0 4 8 12>")).s("amencutup").cut(1).rarely(x => x.ply(2))`
- **Tape & Analog Warmth**: Subtle chorus (`.add(note("0,.08"))`), gentle tape drift (`.add(note(perlin.range(-0.08, 0.08)))`), or light saturation (`.drive(0.2)` / `.coarse(4)` on lo-fi guitars).

## 5. Self-Check Before Calling `play_pattern` or `queue_set`
1. Is it ONE pure Strudel expression (no `const`, `;`, `setcpm`, `$:`)?
2. Does it end with `.cpm(bpm/4)` at an appropriate tempo?
3. Are ALL sound names & banks verified from `vocabulary`?
4. Do every section's layers have complementary registers, balanced gains, and genuine rhythmic/melodic interest?
5. If a validator rejects a pattern, read its exact message (especially `"did you mean ...?"`) and fix the issue cleanly on the very next call.
