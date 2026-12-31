# Algorave Genre Blueprints & Tested Recipes

Every snippet below is verified against Algorave's live Strudel runtime and sound registry. Each uses zero-fatigue mix hygiene (`.hpf()` on non-bass voices, tamed highs, darkened `.roomlp()` reverbs, <= 3 orbits, `roomsize <= 4`) and 8-bar phrasing. Adapt keys, tempos, and motifs to match the listener rather than copying verbatim.

## 1. Warehouse Techno (128–136 BPM)
Key ingredients: 909 four-on-the-floor with 8-bar turnaround cutout, velocity-sculpted high-passed hats, rolling 16th sub/saw rumble bass with slow ladder sweep, dark-reverb claps.
```js
stack(
  s("bd*4").bank("RolandTR909").gain(.86).orbit(1).duckorbit(2).duckdepth(.65).duckattack(.14).mask("<1 1 1 1 1 1 1 [1 1 1 0]>/8"),
  s("[~ hh]*4").bank("RolandTR909").velocity("[.42 .78]*4").hpf(2400).lpf(6800).late(perlin.range(0, .005)).cut(1).orbit(1),
  s("~ cp ~ cp").bank("RolandTR909").hpf(400).lpf(5200).room(.35).roomlp(2000).roomsize(4).gain(.52).mask("<0 1 1 1>/4").orbit(3),
  note("<c1 c1 c1 [c1 eb1]>*4".add("<0 0 0 0 0 0 5 3>/2")).s("sawtooth").lpf(saw.rangex(220, 1750).slow(16)).lpq(7).ftype("ladder").decay(.14).sustain(0).gain(.72).orbit(2),
  s("metal:3*8").hpf(3200).lpf(7200).gain(perlin.range(.1, .28)).pan(perlin.range(.25, .75).slow(6)).orbit(3)
).cpm(132/4)
```

## 2. Acid 303 / Rave (132–140 BPM)
Key ingredients: High-resonance ladder filter with snappy `.lpenv()`, accented octaves & slides, punchy 909 kit with bar-8 drop, dark-reverb supersaw rave stabs.
```js
stack(
  s("bd*4, ~ cp ~ cp").bank("RolandTR909").gain(.85).mask("<1 1 1 1 1 1 1 [1 1 1 0]>/8").orbit(1).duckorbit(2).duckdepth(.7).duckattack(.12),
  s("hh*16").bank("RolandTR909").velocity("[.22 .6 .35 .85]*4").hpf(2400).lpf(6800).late(perlin.range(0, .005)).cut(1).orbit(1),
  n("<[0 0 12 3 ~ 7 5 10] [0 3 ~ 12 7 5 3 ~] [0 0 7 12 ~ 10 7 3] [5 3 0 ~ 12 10 7 5]>").scale("F1:minor").s("sawtooth").ftype("ladder").lpf(sine.rangex(240, 1500).slow(16)).lpenv(5).lpd(.14).lpq(13).decay(.18).sustain(.05).distort(.24).gain(.65).orbit(2),
  note("<[f3,ab3,c4] ~ ~ [eb3,g3,bb3]>").s("supersaw").detune(.35).unison(4).hpf(280).lpf(1900).decay(.24).sustain(0).delay(".35:.1875:.45").room(.45).roomlp(2000).roomsize(4).gain(.35).mask("<0 1 1 1 1 1 1 1>/8").orbit(3)
).cpm(136/4)
```

## 3. Deep & Minimal House (120–126 BPM)
Key ingredients: Swung 909/727 pocket, felt piano minor-9th chords + warm PWM `pulse` bed, chord-locked `.rootNotes(1)` bass, analog-drifted FM Rhodes motif.
```js
stack(
  s("bd*4").bank("RolandTR909").gain(.84).mask("<1 1 1 1 1 1 1 [1 1 1 0]>/8").orbit(1).duckorbit(2).duckdepth(.55).duckattack(.15),
  s("[~ hh]*4").bank("RolandTR909").velocity("[.42 .76]*4").hpf(2600).lpf(6400).swingBy(1/8, 8).late(perlin.range(0, .006)).cut(1).orbit(1),
  s("~ ~ ~ [~ sh]").bank("RolandTR727").hpf(3200).lpf(6200).gain(.36).orbit(1),
  chord("<Fm9 Ab^7 Db^7 Eb9>/2").voicing().s("piano").struct("~ x ~ [~ x]").hpf(240).lpf(1800).room(.52).roomlp(2000).roomsize(4).gain(.5).orbit(2),
  chord("<Fm9 Ab^7 Db^7 Eb9>/2").voicing().s("pulse").pw(.28).pwrate(.6).pwsweep(.22).attack(.4).release(1.4).hpf(320).lpf(perlin.rangex(600, 1500).slow(16)).gain(.2).orbit(3),
  chord("<Fm9 Ab^7 Db^7 Eb9>/2").rootNotes(1).s("bass1").lpf(380).struct("x ~ ~ x ~ x ~ ~").gain(.82).orbit(2),
  n("<[~ 0 ~ 2] [~ ~ 4 ~] [~ 7 ~ 5] [~ 4 ~ 2] [~ 0 ~ 4] [~ ~ 7 ~] [~ 5 ~ 4] [~ 2 ~ ~]>").scale("F4:minor").s("sine").fm(2.5).fmh(2).fmenv(2.4).add(note(perlin.range(-0.04, 0.04))).attack(.01).release(.6).delay(".45:.375:.52").room(.5).roomlp(2100).roomsize(4).gain(.32).orbit(3)
).cpm(122/4)
```

## 4. Jungle / Drum & Bass (160–174 BPM)
Key ingredients: Tamed `breaks165` chops with bar-8 fills, reinforced sub kick with 8-bar dropout, deep `jungbass`, dark-reverb atmospheric chords carved above 380 Hz.
```js
stack(
  s("breaks165").fit().chop(16).lpf(7200).gain(.82).sometimesBy(.2, x => x.speed(-1)).lastOf(8, x => x.ply(2)).orbit(1),
  s("bd ~ ~ bd ~ ~ bd ~").bank("RolandTR909").gain(.68).mask("<1 1 1 1 1 1 1 [1 0]>/8").orbit(1),
  note("<g1 g1 [g1 bb1] f1 eb1 eb1 [eb1 g1] d1>").s("jungbass:3").lpf(320).gain(.86).clip(.85).orbit(2),
  chord("<Gm9 F6 Eb^7 D7#9>/2").voicing().s("pad").attack(.45).release(1.8).hpf(380).lpf(2200).room(.68).roomlp(2000).roomsize(4).gain(.3).orbit(3)
).cpm(168/4)
```

## 5. UK Garage / 2-Step (130–136 BPM)
Key ingredients: Skipped 2-step kick, heavy `.swingBy(1/5, 8)` shuffled hats with micro-drift, syncopated bass, warm detuned square organ stabs.
```js
stack(
  s("bd ~ ~ bd ~ ~ bd ~, ~ cp ~ cp").bank("RolandTR909").gain(.84).mask("<1 1 1 1 1 1 1 [1 0]>/8").orbit(1),
  s("[~ hh] [hh ~] [~ hh] [hh oh]").bank("RolandTR909").velocity("[.4 .65 .45 .75]").hpf(2400).lpf(6400).swingBy(1/5, 8).late(perlin.range(0, .006)).cut(1).orbit(1),
  note("<[e2 ~ e2 ~] [~ g2 ~ b1] [c2 ~ c2 ~] [~ d2 ~ b1]>").s("bass3").lpf(560).gain(.84).orbit(2),
  n("<[7 ~ 5 ~] [~ 4 ~ 2] [7 ~ 4 ~] [~ 2 ~ 4]>").scale("E3:minor").s("square").add(note("0,.07")).hpf(280).lpf(1350).decay(.18).sustain(0).delay(".3:.1875:.48").room(.42).roomlp(2000).roomsize(4).gain(.4).orbit(3)
).cpm(132/4)
```

## 6. Dub Techno / Dub Signal (90–118 BPM)
Key ingredients: Deep muted kick + dark-delay rimshots, phased detuned minor chord stabs washed in dotted-eighth feedback delay, warm sub pulse, slow perlin filter drift.
```js
stack(
  s("bd*4").bank("RolandTR808").lpf(560).gain(.82).mask("<1 1 1 1 1 1 1 [1 0]>/8").orbit(1),
  s("~ rim ~ [~ rim?]").bank("RolandTR707").hpf(350).lpf(4500).delay(".45:.375:.58").room(.45).roomlp(1900).roomsize(4).gain(.52).orbit(3),
  s("hh*8").bank("RolandTR707").hpf(2800).lpf(6000).gain(perlin.range(.16, .44)).late(perlin.range(0, .006)).cut(1).orbit(1),
  chord("<Cm9 Cm9 Fm9 Gm7>/2").voicing().s("sawtooth").struct("~ x ~ ~").add(note("0,.08")).hpf(260).lpf(perlin.rangex(360, 1750).slow(16)).lpq(5).decay(.22).sustain(0).phaser(.4).delay(".6:.375:.68").room(.68).roomlp(1900).roomsize(4).gain(.4).orbit(3),
  chord("<Cm9 Cm9 Fm9 Gm7>/2").rootNotes(1).s("triangle").struct("x ~ [~ x] ~").lpf(260).gain(.8).orbit(2)
).cpm(114/4)
```

## 7. Polyrhythmic / Euclidean Algorave / IDM (118–138 BPM)
Key ingredients: Interlocking Euclidean hits `(5,16)` against `(3,8)`, FM percussion & harmonized `.off()` plucks, Haas stereo width, crisp low-end anchor.
```js
stack(
  s("bd(3,8), ~ sd(2,8,2)").bank("RolandTR808").gain(.82).mask("<1 1 1 1 1 1 1 [1 0]>/8").orbit(1),
  s("hh(11,16)").bank("RolandTR808").velocity("[.24 .68]*8").hpf(2600).lpf(6200).late(perlin.range(0, .006)).cut(1).orbit(1),
  s("perc:2(5,16,1)").hpf(400).lpf(5000).pan(sine.range(.22, .78).slow(3)).delay(".3:.125:.44").gain(.44).orbit(3),
  s("rim(7,16,3)").bank("RolandTR707").hpf(500).lpf(4800).pan(.65).delay(".25:.1875:.38").gain(.38).orbit(3),
  n("0 2 4 7 5 3".add("<0 2 -1 3>")).euclid(7, 16).scale("D4:dorian").s("pluck").hpf(280).lpf(2800).fm(perlin.range(.5, 3.5).slow(8)).off(1/8, x => x.add(note(7)).gain(.3)).juxBy(.45, x => x.late(.008)).delay(".35:.25:.48").room(.45).roomlp(2100).roomsize(4).gain(.46).orbit(3),
  note("<d1 ~ d2 [~ a1] c1 ~ c2 [~ g1]>").s("sawtooth").lpf(520).lpenv(3).decay(.2).sustain(0).gain(.74).orbit(2)
).cpm(128/4)
```

## 8. Lo-Fi Boom Bap (80–94 BPM)
Key ingredients: `EmuSP12` swung groove with tamed highs, `.coarse(5)` dusty guitar contour with analog drift, warm sub bass, subtle filtered `crackle`.
```js
stack(
  s("bd ~ [~ bd] ~ [bd ~] ~ bd ~, ~ ~ sd ~ ~ ~ sd ~").bank("EmuSP12").lpf(5400).gain(.84).swingBy(1/8, 8).mask("<1 1 1 1 1 1 1 [1 0]>/8").orbit(1),
  s("hh*8").bank("EmuSP12").velocity("[.46 .24 .56 .26]*2").hpf(2400).lpf(4800).swingBy(1/8, 8).late(perlin.range(0, .008)).cut(1).orbit(1),
  n("<[0 2 4 ~] [7 ~ 4 2] [0 ~ 2 4] [5 4 2 ~] [0 2 5 ~] [7 ~ 5 4] [2 ~ 4 7] [5 4 2 ~]>").scale("F3:minor").s("gtr").coarse(5).hpf(240).lpf(1700).add(note(perlin.range(-0.05, 0.05))).delay(".25:.375:.32").room(.4).roomlp(1900).roomsize(4).gain(.46).orbit(3),
  note("<f1 [~ f1] ab1 [c2 eb2] db2 [~ db2] eb2 [c2 eb2]>").s("bass").lpf(380).gain(.82).orbit(2),
  s("crackle").density(.22).hpf(400).lpf(2400).gain(.16).orbit(1)
).cpm(88/4)
```

## 9. Chiptune / Arcade Rave (140–155 BPM)
Key ingredients: ZZFX oscillators (`z_square`, `z_triangle`, `z_sawtooth`) with tamed brightness so square waves stay crisp without ear fatigue, synthesized `sbd` + noise snare, energetic 4-bar melodies.
```js
stack(
  n("<[0 4 7 12 7 4 2 0] [5 7 9 7 5 4 2 ~] [3 5 7 10 7 5 3 2] [4 2 0 ~ 7 5 4 2]>").scale("C4:minor").s("z_square").hpf(280).lpf(3600).decay(.12).sustain(.2).delay(".25:.125:.3").gain(.4).orbit(3),
  note("<c2 f2 eb2 g1>*2").s("z_triangle").lpf(650).gain(.62).orbit(2),
  s("sbd*4, ~ [white*2] ~ white").lpf(5500).decay(.07).sustain(0).gain(.58).mask("<1 1 1 1 1 1 1 [1 0]>/8").orbit(1),
  n("<[0 2 4 7] [7 5 4 2]>*2".add(12)).scale("C4:minor").s("z_sawtooth").hpf(500).lpf(3200).gain(.2).pan(sine.range(.25, .75).slow(4)).orbit(3)
).cpm(148/4)
```

## 10. Deep Focus / Ambient Piano & Drift (65–90 BPM)
Key ingredients: Brain.fm-grade zero-fatigue listening with felt `piano` chords, PWM breathing bed with gentle `.tremolosync()` modulation, warm FM celesta 8-bar contour with analog pitch drift, and grounded soft sub bass.
```js
stack(
  chord("<Am9 F^7 Dm9 E7b9>/2").voicing().s("piano").struct("x ~ [~ x] ~").velocity("[.66 .46]").hpf(220).lpf(1850).room(.65).roomlp(1900).roomsize(4).gain(.52).orbit(2),
  chord("<Am9 F^7 Dm9 E7b9>/2").voicing().s("pulse").pw(.3).pwrate(.35).pwsweep(.2).attack(.85).release(2.2).hpf(260).lpf(sine.rangex(450, 1150).slow(16)).tremolosync(2).tremolodepth(.16).room(.68).roomlp(1600).roomsize(4).gain(.22).orbit(3),
  n("<[4 ~ 2 0] [-1 ~ 2 4] [7 ~ 5 4] [2 ~ 0 ~] [4 ~ 7 5] [2 ~ 4 0] [5 ~ 4 2] [0 ~ ~ ~]>").scale("A4:minor").s("sine").fm(1.8).fmh(3).fmenv(2.2).add(note(perlin.range(-0.04, 0.04))).attack(.015).decay(.42).sustain(.05).release(.85).lpf(2400).delay(".38:.375:.46").room(.62).roomlp(2000).roomsize(4).pan(sine.range(.32, .68).slow(8)).gain(.35).orbit(3),
  chord("<Am9 F^7 Dm9 E7b9>/2").rootNotes(1).s("triangle").attack(.5).release(2.2).lpf(260).gain(.56).orbit(2),
  s("crackle").density(.16).hpf(400).lpf(2400).gain(.11).orbit(1)
).cpm(76/4)
```
