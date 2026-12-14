# Strudel Vocabulary & Engine Reference

Only use sounds, banks, and methods listed here. Unknown sound names do NOT throw inside Strudel — they silently drop events, so Algorave's validator rejects any name absent from the live registry.

## Mini-Notation (inside `"double quotes"` or `` `backticks` ``)
- `a b c d` — sequence equally within 1 cycle
- `~` or `-` — rest (silence)
- `[a b]` — subsequence fitting into 1 step (nestable)
- `<a b c>` — slow alternation: 1 element per cycle
- `a*4` — speed up / repeat 4x (floats allowed, e.g. `*1.5`)
- `[a b]/2` — slow down across 2 cycles
- `a@3` — elongate weight (takes 3 time units)
- `a!3` — replicate 3 times without speeding up
- `a, b` — parallel polyphony / chord / simultaneous layers
- `a:2` — pick sample index 2 (indexes wrap modulo sample count)
- `a?` — 50% drop chance (`a?0.2` = 20% drop chance)
- `a|b|c` — random choice per cycle
- `bd(3,8)` — Euclidean rhythm (3 hits across 8 steps); `bd(3,8,2)` rotates offset by 2
- `{a b c, x y}%4` — polymeter aligned to 4 steps per cycle
- `a b . c d e` — feet grouping (each `.`-separated group gets equal time)
- `0 .. 7` — numeric range ramp

## Tempo
Default is 30 cycles/minute (1 cycle = 2 seconds). Always append `.cpm(bpm/4)` to your outer `stack(...)` so 1 cycle = 1 four-beat bar (e.g., `.cpm(130/4)` for 130 BPM, `.cpm(108/3)` for 3/4 waltz). Never call `setcpm()` or `setcps()`.

## Drum Machines (`.bank("MachineName")`)
Applies prefix `<Machine>_<part>` to standard drum parts:
`bd` (kick), `sd` (snare), `hh` (closed hat), `oh` (open hat), `cp` (clap), `rim` (rimshot), `rd` (ride), `cr` (crash), `lt`/`mt`/`ht` (low/mid/high toms), `cb` (cowbell), `sh` (shaker), `tb` (tambourine), `perc`, `fx`, `misc` (not every machine has every part; validator confirms exact parts).

Verified machines:
`RolandTR909`, `RolandTR808`, `RolandTR707`, `RolandTR727`, `RolandTR606`, `RolandTR626`, `RolandTR505`, `RolandCompurhythm78`, `RolandCompurhythm1000`, `RolandR8`, `RolandMC303`, `LinnDrum`, `LinnLM1`, `LinnLM2`, `Linn9000`, `AkaiLinn`, `AkaiMPC60`, `AkaiXR10`, `MPC1000`, `OberheimDMX`, `EmuSP12`, `EmuDrumulator`, `AlesisHR16`, `AlesisSR16`, `BossDR110`, `BossDR220`, `BossDR55`, `BossDR550`, `CasioRZ1`, `CasioSK1`, `CasioVL1`, `KorgDDM110`, `KorgKPR77`, `KorgKR55`, `KorgM1`, `KorgMinipops`, `KorgPoly800`, `KorgT3`, `YamahaRX5`, `YamahaRX21`, `YamahaRY30`, `YamahaRM50`, `RhythmAce`, `SequentialCircuitsDrumtracks`, `SequentialCircuitsTom`, `SimmonsSDS5`, `ViscoSpaceDrum`, `MFB512`.

Banks are patternable: `.bank("<RolandTR909 RolandTR808>")`.
Without `.bank()`, bare drum names available are: `bd`, `sd`, `sn` (52 snare hits — prefer `sn` over `sd` when bare; inside `.bank(...)` always use `sd`, never `sn`), `hh`, `oh`, `cp`, `clap`, `rim`, `cr`, `lt`, `mt`, `ht`, `cb`, `perc` (NOT `rd`/`sh`/`tb` — those require a bank).

## Sample Palette (Dirt-Samples + Multisampled Piano)
Grouped by role (pick variants via `:n` or `.n()`, indexes wrap):
- **Breaks & Loops**: `breaks125`, `breaks152`, `breaks157`, `breaks165`, `amencutup` (32 sequential Amen slices), `jungle`, `house`, `techno`, `electro1`, `rave`, `rave2`, `ravemono`
- **Kicks & Drums**: `808bd`, `808sd`, `808hc`, `808oh`, `808cy`, `808ht`, `808mt`, `808lt`, `808lc`, `808mc`, `808`, `909`, `clubkick`, `hardkick`, `popkick`, `reverbkick`, `kicklinn`, `linnhats`, `realclaps`, `gretsch`, `drum`, `drumtraks`, `dr`, `dr2`, `dr55`, `dr_few`, `ifdrums`, `jazz`, `odx`, `sequential`, `gab`, `gabba`, `gabbaloud`, `gabbalouder`, `hardcore`, `hc`, `hh27`, `stomp`, `rm`, `rs`, `ho`
- **Percussion & World**: `tabla`, `tabla2`, `tablex`, `east`, `world`, `voodoo`, `hand`, `can`, `clak`, `click`, `glasstap`, `metal`, `tink`, `tok`, `bottle`, `chin`, `feel`, `feelfx`, `industrial`, `toys`
- **Bass**: `bass`, `bass0`, `bass1`, `bass2`, `bass3`, `bassdm`, `jungbass`, `jvbass`, `moog`, `wobble`, `hoover`, `stab`
- **Melodic & Keys**: `piano` (commit-pinned multisampled acoustic piano), `gtr`, `pluck`, `arpy`, `arp`, `casio`, `juno`, `moog`, `pad`, `padlong`, `sax`, `trump`, `sitar`, `bleep`, `blip`, `fm`, `newnotes`, `notes`, `sid`, `simplesine`, `em2`, `psr`, `tech`, `mute`, `hit`
- **FX, Glitch & Texture**: `glitch`, `glitch2`, `noise`, `noise2`, `space`, `future`, `invaders`, `dist`, `bubble`, `breath`, `mouth`, `yeah`, `alphabet`, `numbers`, `circus`, `speedupdown`, `birds`, `birds3`, `crow`, `fire`, `insect`, `outdoor`, `wind`

Note: General MIDI `gm_*` soundfonts are NOT loaded. Use `piano`, synths, FM, `supersaw`, `z_*`, or Dirt-Samples melodic instruments above.

## Built-In Synths (Zero-Latency, Always Offline-Ready)
- **Oscillators**: `sine`, `sawtooth`, `square`, `triangle` (default for `note()`), `pulse`, `supersaw`, `sbd` (synthesized 808/909-style sub kick)
- **Noise**: `white`, `pink`, `brown`, `crackle` (shape density with `.density(0.1..1)`)
- **Chiptune (ZZFX)**: `z_sawtooth`, `z_sine`, `z_square`, `z_triangle`, `z_tan`, `z_noise`
- **Synth Shaping**:
  - Add `.noise(0.05..0.4)` to any oscillator for analog breath/grit.
  - Supersaw: `.s("supersaw").detune(0.2..0.7).unison(3..7).spread(0.5..1)`
  - Pulse PWM: `.s("pulse").pw(0.15..0.5).pwrate(0.5..4).pwsweep(0.2..0.4)`
  - FM synthesis: `.fm(1..12).fmh(0.5|1|2|3.5).fmenv(1..6).fmwave("sine"|"triangle")`
  - Additive harmonics: `.partials([1, 0.5, 0.25, 0.12])`
  - Vibrato: `.vib("4:.15")` (`rate:depth`)
  - Pitch envelope: `.penv(12).pattack(.01).pdecay(.08)`

## Pitch, Scales & Chords
- `note("c2 eb2 g2 bb2")` — note names (`#`/`b` accidentals, octaves `c1..b6`) or MIDI numbers (`48` = `c3`)
- `n("0 2 4 7").scale("C3:minor")` — scale degrees stay strictly in key. Scales: `major`, `minor`, `dorian`, `phrygian`, `lydian`, `mixolydian`, `locrian`, `harmonic minor`, `melodic minor`, `minor:pentatonic`, `major:pentatonic`. Scales are patternable: `.scale("<C3:minor F3:dorian>/4")`.
- `chord("<Cm9 Fm7 Bb13 Eb^7>").voicing()` — voice-led jazz/house/ambient chords; `.dict("ireal")`, `.anchor("c4")`, `.mode("below"|"above"|"root")`, `.offset(-1..1)`.
- `.voicing().arp("0 2 1 3")` — arpeggiate active chord tones.
- `chord("<Cm9 Fm7>").rootNotes(2)` — generate matching bassline roots in octave 2.
- Pitch math: `.add("<0 0 0 12>")`, `.add("0,7")` (fifth stack), `.transpose(semitones)`, `.scaleTranspose(steps)`.

## Effects Signal Chain (All Patternable — Repeated Calls Override)
1. **Amplitude & Envelope**: `.gain(0..1)`, `.velocity(0..1)`, `.attack(s)`, `.decay(s)`, `.sustain(0..1)`, `.release(s)`, `.adsr("a:d:s:r")`, `.clip(n)`, `.legato(n)`
2. **Filters & Filter Envelopes**: `.lpf(hz)` / `.cutoff(hz)`, `.lpq(q)` / `.resonance(q)`, `.ftype("12db"|"24db"|"ladder")`, `.lpenv(octaves)`, `.lpa(s)`, `.lpd(s)`, `.lps(0..1)`, `.lpr(s)`; `.hpf(hz)`, `.hpq(q)`, `.hpenv()`, `.hpa()`..`.hpr()`; `.bpf(hz)`, `.bpq(q)`, `.bpenv()`; `.djf(0..1)` (<0.5 LP, >0.5 HP); `.vowel("<a e i o u>")`
3. **Dirt & Saturation**: `.drive(0..1)`, `.distort(0..1)`, `.shape(0..1)`, `.crush(2..16)`, `.coarse(1..16)`
4. **Modulation, Space & Dynamics**: `.pan(0..1)`, `.phaser(hz)` (`.phaserdepth`, `.phasercenter`, `.phasersweep`), `.tremolosync(cyc)` (`.tremolodepth`, `.tremoloshape`), `.compressor(db)`, `.postgain(n)`
5. **Orbits, Sidechain & Sends**: `.orbit(n)` (separate reverb/delay buses per layer), `.duckorbit(n)`, `.duckdepth(0..1)`, `.duckattack(s)`, `.duckonset(s)`, `.delay(0..1)` or `.delay("vol:time:feedback")`, `.delaytime(s)`, `.delayfeedback(0..0.9)`, `.room(0..1)`, `.roomsize(1..10)`, `.roomdim()`, `.roomfade()`, `.roomlp(hz)`, `.dry(0..1)`
6. **Sample Slicing & Choking**: `.cut(1)` (choke group), `.speed(rate)` (negative reverses), `.begin(0..1)`, `.end(0..1)`, `.loop(1).loopBegin().loopEnd()`, `.loopAt(cycles)`, `.fit()`, `.chop(n)`, `.striate(n)`, `.slice(n, "0 2 1 3")`, `.splice(n, "0 2 1 3")`, `.scrub("0 .5 .25")`

## Continuous Signals
`sine`, `cosine`, `saw`, `tri`, `square`, `rand`, `perlin`, `irand(n)`, `brand`, `brandBy(p)` (plus bipolar `sine2`, `cosine2`, `saw2`, `tri2`, `square2`).
- Always use `.rangex(min, max)` for frequency/filter sweeps (exponential hearing): `.lpf(sine.rangex(250, 3200).slow(8))`.
- Use `.range(min, max)` for linear parameters (gain, pan, fm, resonance).
- Quantize into melodies: `n(perlin.range(0, 7).floor().segment(8)).scale("D4:dorian")`.
- Signals sample per event — add `.segment(16)` on sustained notes so filter sweeps stay silky.

## Pattern Transforms
- Time: `.fast(n)`, `.slow(n)`, `.hurry(n)`, `.early(n)`, `.late(n)`, `.swing(n)`, `.swingBy(amount, subdiv)`, `.iter(n)`, `.iterBack(n)`, `.rev()`, `.palindrome()`, `.linger(frac)`, `.press()`, `.pressBy(frac)`, `.fastGap(n)`, `.ribbon(offset, cycles)`
- Structure & Rhythm: `.euclid(pulses, steps)`, `.euclidRot(pulses, steps, rot)`, `.euclidLegato(pulses, steps)`, `.struct("x ~ x*2 ~")`, `.beat("0,3,6,10,14", 16)`, `.mask("1 1 1 0")`, `.invert()`
- Layering & Echoes: `stack(...)`, `cat(...)`, `seq(...)`, `arrange([4, a], [2, b])`, `xfade(a, pos, b)`, `.superimpose(fn)`, `.layer(fn1, fn2)`, `.off(time, fn)`, `.jux(fn)`, `.juxBy(0.5, fn)`, `.echo(times, time, feedback)`, `.echoWith(times, time, (x, i) => ...)`, `.stut(times, fb, time)`, `.ply(n)`
- Conditionals & Random: `.every(n, fn)`, `.firstOf(n, fn)`, `.lastOf(n, fn)`, `.when(cond, fn)`, `.within(0, 0.5, fn)`, `.inside(n, fn)`, `.outside(n, fn)`, `.chunk(n, fn)`, `.chunkBack(n, fn)`, `.sometimes(fn)`, `.sometimesBy(p, fn)`, `.often(fn)`, `.rarely(fn)`, `.almostAlways(fn)`, `.almostNever(fn)`, `.someCycles(fn)`, `.someCyclesBy(p, fn)`, `.degrade()`, `.degradeBy(p)`, `.undegradeBy(p)`, `.scramble(n)`, `.shuffle(n)`, `.repeatCycles(n)`, `choose(...)`, `chooseCycles(...)`, `wchoose([a, 3], [b, 1])`, `run(n)`, `silence`

## Hard Engine Rules (Violations Are Rejected)
1. **Single expression only**: No `const`/`let`/`var`, no semicolons, no `setcpm()`, no `samples()`, no `$:` labels (use `stack(...)`), no `.play()` or `.hush()`. Comments (`//`) and arrow functions (`x => x.rev()`) are allowed.
2. **Cumulative event budget <= 512**: Total expansions across `*n`, `!n`, `chop`, `density`, `echo`, `echoWith`, `fast`, `hurry`, `ply`, `run`, `scramble`, `segment`, `shuffle`, `striate`, `stut` must stay <= 512.
3. **AST budget**: <= 2000 nodes, <= 100 nesting depth (long `.a().b().c()` chains count toward depth).
4. **No unknown sounds**: Every sound/bank pair must exist in the verified lists above.
