# Algorave Genre Blueprints & Tested Recipes

Every snippet below is verified against Algorave's live Strudel runtime and sound registry. Use them as structural inspiration — adapt keys, scales, rhythms, and motifs to match the user's prompt rather than copying verbatim.

## 1. Warehouse Techno (128–136 BPM)
Key ingredients: 909 four-on-the-floor with 4-bar cutout, metallic high-passed hats, rolling 16th sub/saw rumble bass with slow ladder sweep, offbeat claps.
```js
stack(
  s("bd*4").bank("RolandTR909").gain(.88).orbit(1).duckorbit(2).duckdepth(.65).duckattack(.14).mask("<1 1 1 1 1 1 1 [1 0]>/4"),
  s("[~ hh]*4").bank("RolandTR909").gain("[.45 .8]*4").cut(1),
  s("~ cp ~ cp").bank("RolandTR909").room(.3).gain(.55).mask("<0 1 1 1>/4"),
  note("<c1 c1 c1 [c1 eb1]>*4".add("<0 0 0 0 0 0 5 3>/2")).s("sawtooth").lpf(saw.rangex(220, 1900).slow(16)).lpq(7).ftype("ladder").decay(.14).sustain(0).gain(.72).orbit(2),
  s("metal:3*8").hpf(3200).gain(perlin.range(.12, .32)).pan(rand)
).cpm(132/4)
```

## 2. Acid 303 / Rave (132–140 BPM)
Key ingredients: High-resonance ladder filter with snappy `.lpenv()`, accented octaves & slides, punchy 909/808 kit, occasional rave stabs.
```js
stack(
  s("bd*4, ~ cp ~ cp").bank("RolandTR909").gain(.85).orbit(1).duckorbit(2).duckdepth(.7).duckattack(.12),
  s("hh*16").bank("RolandTR909").gain("[.2 .6 .35 .85]*4").cut(1),
  n("<[0 0 12 3 ~ 7 5 10] [0 3 ~ 12 7 5 3 ~] [0 0 7 12 ~ 10 7 3] [5 3 0 ~ 12 10 7 5]>").scale("F1:minor").s("sawtooth").ftype("ladder").lpf(sine.rangex(260, 1400).slow(8)).lpenv(5).lpd(.14).lpq(14).decay(.18).sustain(.05).distort(.28).gain(.65).orbit(2),
  note("<[f3,ab3,c4] ~ ~ [eb3,g3,bb3]>").s("supersaw").detune(.35).unison(4).lpf(1800).decay(.22).sustain(0).delay(".35:.1875:.45").room(.4).gain(.36).orbit(3)
).cpm(136/4)
```

## 3. Deep & Minimal House (120–126 BPM)
Key ingredients: Warm 909/707 groove with swing, shaker pocket, voice-led jazz/minor-9th chord stabs, bouncy syncopated bass, airy FM bell motif.
```js
stack(
  s("bd*4").bank("RolandTR909").gain(.85).orbit(1).duckorbit(2).duckdepth(.55).duckattack(.15),
  s("[~ hh]*4").bank("RolandTR909").gain("[.45 .75]*4").swingBy(1/8, 8).cut(1),
  s("~ ~ ~ [~ sh]").bank("RolandTR727").gain(.4),
  chord("<Fm9 Ab^7 Db^7 Eb9>").voicing().s("piano").struct("~ x ~ [~ x]").lpf(1700).room(.5).gain(.5).orbit(2),
  note("<f1 ab1 db2 eb1>").s("bass1").lpf(420).gain(.82).struct("x ~ ~ x ~ x ~ ~").orbit(2),
  n("<[~ 0 ~ 2] [~ ~ 4 ~] [~ 7 ~ 5] [~ 4 ~ 2]>").scale("F4:minor").s("sine").fm(2.5).fmh(2).attack(.01).release(.6).delay(".45:.375:.55").gain(.32).orbit(3)
).cpm(122/4)
```

## 4. Jungle / Drum & Bass (160–174 BPM)
Key ingredients: Chopped `breaks165` or `amencutup`, reinforced sub kick, deep `jungbass` or filtered `808bd` bassline, floating atmospheric pads with `.hpf(400)`.
```js
stack(
  s("breaks165").fit().chop(16).gain(.82).sometimesBy(.2, x => x.speed(-1)).lastOf(8, x => x.ply(2)),
  s("bd ~ ~ bd ~ ~ bd ~").bank("RolandTR909").gain(.68).mask("<1 1 1 [1 0]>/4"),
  note("<g1 g1 [g1 bb1] f1 eb1 eb1 [eb1 g1] d1>").s("jungbass:3").lpf(320).gain(.88).clip(.85),
  note("<[g3,bb3,d4] [f3,a3,c4] [eb3,g3,bb3] [d3,f#3,a3]>/2").s("pad").attack(.4).release(1.8).gain(.32).room(.7).hpf(420).orbit(2)
).cpm(168/4)
```

## 5. UK Garage / 2-Step (130–136 BPM)
Key ingredients: Skipped 2-step kick, heavy `.swingBy(1/5, 8)` shuffled hats, syncopated Reese/sub bass, choppy square organ stabs.
```js
stack(
  s("bd ~ ~ bd ~ ~ bd ~, ~ cp ~ cp").bank("RolandTR909").gain(.84),
  s("[~ hh] [hh ~] [~ hh] [hh oh]").bank("RolandTR909").gain(.52).swingBy(1/5, 8).cut(1),
  note("<[e2 ~ e2 ~] [~ g2 ~ b1] [c2 ~ c2 ~] [~ d2 ~ b1]>").s("bass3").lpf(620).gain(.85),
  n("<[7 ~ 5 ~] [~ 4 ~ 2] [7 ~ 4 ~] [~ 2 ~ 4]>").scale("E3:minor").s("square").lpf(1300).decay(.18).sustain(0).delay(".3:.1875:.5").gain(.42)
).cpm(132/4)
```

## 6. Dub Techno / Dub Signal (90–118 BPM)
Key ingredients: Deep muted kick + rimshot delay trails, minor chord stabs washed in dotted-eighth feedback delay (`.delay(".6:.375:.68")`), sub pulse, slow perlin filter drift.
```js
stack(
  s("bd*4").bank("RolandTR808").lpf(600).gain(.82).orbit(1),
  s("~ rim ~ [~ rim?]").bank("RolandTR707").delay(".45:.375:.6").room(.45).gain(.55).orbit(2),
  s("hh*8").bank("RolandTR707").gain(perlin.range(.18, .48)).cut(1),
  chord("<Cm9 Cm9 Fm9 Gm7>").voicing().s("sawtooth").struct("~ x ~ ~").lpf(perlin.rangex(350, 1800).slow(12)).lpq(5).decay(.22).sustain(0).delay(".62:.375:.7").room(.7).roomsize(5).gain(.42).orbit(3),
  note("<c1 ~ [~ c1] ~ f1 ~ [~ g1] ~>").s("triangle").lpf(280).gain(.82)
).cpm(114/4)
```

## 7. Polyrhythmic / Euclidean Algorave / IDM (118–138 BPM)
Key ingredients: Interlocking Euclidean hits `(5,16)` against `(3,8)`, FM percussion & metallic plucks, `.juxBy()` stereo phase shifts, `.iter()` / `.chunk()` mutations.
```js
stack(
  s("bd(3,8), ~ sd(2,8,2)").bank("RolandTR808").gain(.82),
  s("hh(11,16)").bank("RolandTR808").gain("[.25 .7]*8").cut(1),
  s("perc:2(5,16,1)").pan(sine.range(.2, .8).slow(3)).delay(".3:.125:.45").gain(.48),
  s("rim(7,16,3)").bank("RolandTR707").pan(.65).delay(".25:.1875:.4").gain(.42),
  n("0 2 4 7 5 3".add("<0 2 -1 3>")).euclid(7, 16).scale("D4:dorian").s("pluck").fm(perlin.range(.5, 4).slow(6)).juxBy(.5, x => x.iter(4)).delay(".35:.25:.5").gain(.5),
  note("<d1 ~ d2 [~ a1] c1 ~ c2 [~ g1]>").s("sawtooth").lpf(550).lpenv(3).decay(.2).sustain(0).gain(.75)
).cpm(128/4)
```

## 8. Lo-Fi Boom Bap (80–94 BPM)
Key ingredients: `EmuSP12` or `AkaiMPC60` kit with `.swingBy(1/8, 8)`, `.coarse(4..6)` dusty guitar/piano chops, warm sub bass, subtle `crackle`.
```js
stack(
  s("bd ~ [~ bd] ~ [bd ~] ~ bd ~, ~ ~ sd ~ ~ ~ sd ~").bank("EmuSP12").gain(.86).swingBy(1/8, 8),
  s("hh*8").bank("EmuSP12").gain("[.48 .28 .58 .28]*2").swingBy(1/8, 8).cut(1),
  n("<[0 2 4 ~] [7 ~ 4 2] [0 ~ 2 4] [5 4 2 ~]>").scale("F3:minor").s("gtr").coarse(5).lpf(1700).gain(.48).delay(".25:.375:.32").room(.35),
  note("<f1 [~ f1] ab1 [c2 eb2] db2 [~ db2] eb2 [c2 eb2]>").s("bass").lpf(420).gain(.85),
  s("crackle").density(.25).gain(.24)
).cpm(88/4)
```

## 9. Chiptune / Arcade Rave (140–155 BPM)
Key ingredients: ZZFX oscillators (`z_square`, `z_triangle`, `z_sawtooth`), fast octave/chord arps, synthesized `sbd` + `white` noise snare/hats, energetic melodies.
```js
stack(
  n("<[0 4 7 12 7 4 2 0] [5 7 9 7 5 4 2 ~] [3 5 7 10 7 5 3 2] [4 2 0 ~ 7 5 4 2]>").scale("C4:minor").s("z_square").decay(.12).sustain(.2).delay(".25:.125:.3").gain(.42),
  note("<c2 f2 eb2 g1>*2").s("z_triangle").gain(.62),
  s("sbd*4, ~ [white*2] ~ white").decay(.07).sustain(0).gain(.6),
  n("<[0 2 4 7] [7 5 4 2]>*2".add(12)).scale("C4:minor").s("z_sawtooth").gain(.22).pan(sine.slow(4))
).cpm(148/4)
```

## 10. Ambient / Generative Piano & Drift (65–90 BPM)
Key ingredients: Expressive multisampled `piano` melody with contour (not empty pads!), gentle Euclidean plucks or soft FM bells, wide reverb (`room(.75)`), subtle slow-moving harmony.
```js
stack(
  chord("<Am9 F^7 Dm9 E7b9>").voicing().s("piano").slow(2).velocity("[.7 .55]").room(.75).roomsize(6).gain(.55).orbit(1),
  n("<[4 ~ 2 0] [-1 ~ 2 4] [7 ~ 5 4] [2 ~ 0 ~]>").scale("A4:minor").s("piano").delay(".35:.375:.45").room(.7).gain(.62).orbit(2),
  n(perlin.range(0, 7).floor().segment(6)).scale("A5:minor:pentatonic").s("pluck").degradeBy(.4).pan(rand).delay(".5:.5:.6").room(.8).gain(.24).orbit(3),
  note("<a1 f1 d1 e1>/2").s("triangle").attack(.6).release(2.5).lpf(350).gain(.55)
).cpm(76/4)
```
