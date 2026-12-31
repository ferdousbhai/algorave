# Verified Algorave Presets & Curated DJ Vibes

Every pattern below is verified against `@strudel/core` and Algorave's pinned sample manifests (`data/presets.json`).

## Curated DJ Vibes

| ID | Title | BPM | Tag | Prompt |
|---|---|---|---|---|
| `warehouse-techno` | Warehouse 4AM | 132 | Techno | Build a hypnotic 132 BPM dark Berlin warehouse techno set: start sparse with 909 kick and rolling sub rumble, layer metallic hats and tension, peak with screaming ladder acid resonance, then melt into a dub breakdown. |
| `acid-basement` | Acid 303 Basement | 136 | Acid | Play a high-energy 136 BPM acid house and 303 rave set in F minor with squelching ladder filter envelopes, punchy sidechained 909 drums, and euphoric chord stabs that evolve smoothly across sections. |
| `amen-sunrise` | Amen Sunrise | 168 | Jungle | Drop a lush 168 BPM liquid jungle and drum & bass set with chopped Amen breaks, rolling sub basslines, and airy high-passed pads that build from atmospheric intro into intricate breakbeat variations. |
| `dub-signal` | Dub Signal Garden | 114 | Dub | Create a hypnotic 114 BPM dub techno set in C minor with warm delayed minor-9th chord stabs, echoing 707 rimshots, deep sub pulses, and slow organic filter movement. |
| `deep-focus` | Deep Focus Pulse | 120 | Focus | Compose a clean, steady 120 BPM minimal house and Euclidean polyrhythm set designed for deep coding flow — warm muted drums, gentle bassline, evolving plucks, and zero harsh spikes. |
| `uk-garage` | 2-Step Midnight | 132 | Garage | Spin a 132 BPM UK garage and 2-step set in E minor with heavily swung shuffled hats, syncopated bass bounces, choppy square organ chords, and late-night club groove. |
| `tokyo-arcade` | Tokyo Midnight Arcade | 148 | Arcade | Launch a joyful 148 BPM chiptune and FM synth algorave set using z_square, z_triangle, and z_sawtooth melodies with bouncy octave basslines and crisp noise percussion. |
| `lofi-rain` | Lo-Fi Dust & Keys | 86 | Lo-Fi | Play a warm 86 BPM lo-fi boom bap set with swung EmuSP12 drums, dusty coarse-filtered guitar and piano chords, soft vinyl crackle, and soulful melodic phrases. |
| `ambient-drift` | Ambient Piano Drift | 76 | Ambient | Compose a serene, drumless 76 BPM ambient set led by expressive multisampled piano melodies, voice-led minor-9th chords, gentle generative plucks, and warm deep bass swells. |

## Verified Strudel Presets

### Warehouse 4AM (`warehouse-4am` · Techno · 130 BPM)

```js
stack(
  s("bd*4").bank("RolandTR909").gain(.9).mask("<1 1 1 1 1 1 1 [1 0]>/4"),
  s("[~ hh]*4").bank("RolandTR909").gain("[.5 .8]*4").cut(1).mask("<0 1 1 1 1 1 1 1>/4"),
  s("~ cp ~ cp").bank("RolandTR909").room(.3).gain(.6).mask("<0 0 1 1 0 1 1 1>/4"),
  s("~ ~ ~ [~ oh]").bank("RolandTR909").gain(.4).cut(1).mask("<0 0 0 0 1 1 1 1>/4"),
  note("<c1 c1 c1 [c1 eb1]>*4".add("<0 0 0 0 0 0 5 3>/2")).s("sawtooth").lpf(saw.rangex(200, 1800).slow(16)).lpq(6).ftype("ladder").decay(.15).sustain(0).gain(.7),
  s("metal:3*8").hpf(3000).gain(perlin.range(.1, .35)).pan(rand).mask("<1 1 1 0 1 1 1 1>/4")
).cpm(130/4)
```

### Acid 303 Basement (`acid-basement` · Acid · 136 BPM)

```js
stack(
  s("bd*4, ~ cp ~ cp").bank("RolandTR909").gain(.85).orbit(1).duckorbit(2).duckdepth(.7).duckattack(.12),
  s("hh*16").bank("RolandTR909").gain("[.2 .6 .35 .85]*4").cut(1),
  n("<[0 0 12 3 ~ 7 5 10] [0 3 ~ 12 7 5 3 ~] [0 0 7 12 ~ 10 7 3] [5 3 0 ~ 12 10 7 5]>").scale("F1:minor").s("sawtooth").ftype("ladder").lpf(sine.rangex(260, 1400).slow(8)).lpenv(5).lpd(.14).lpq(14).decay(.18).sustain(.05).distort(.28).gain(.65).orbit(2),
  note("<[f3,ab3,c4] ~ ~ [eb3,g3,bb3]>").s("supersaw").detune(.35).unison(4).lpf(1800).decay(.22).sustain(0).delay(".35:.1875:.45").room(.4).gain(.36).orbit(3)
).cpm(136/4)
```

### Amen Sunrise (`amen-sunrise` · Jungle · 165 BPM)

```js
stack(
  s("breaks165").fit().chop(16).gain(.85).sometimesBy(.2, x => x.speed(-1)).lastOf(8, x => x.ply(2)),
  s("bd ~ ~ bd ~ ~ bd ~").bank("RolandTR909").gain(.7).mask("<1 1 1 [1 0]>/4"),
  note("<g1 g1 [g1 bb1] f1 g1 g1 [g1 bb1] f1 eb1 eb1 [eb1 g1] f1 c1 c1 [c1 eb1] d1>").s("jungbass:3").lpf(300).gain(.9).clip(.8),
  note("<[g3,bb3,d4] [f3,a3,c4] [g3,bb3,d4] [f3,a3,c4] [eb3,g3,bb3] [f3,a3,c4] [c3,eb3,g3] [d3,f#3,a3]>/2").s("pad").attack(.5).release(2).gain(.3).room(.7).hpf(400)
).cpm(165/4)
```

### Garage Skip (`garage-skip` · Garage · 132 BPM)

```js
stack(
  s("bd ~ ~ bd ~ ~ bd ~").bank("RolandTR909").gain(.85),
  s("~ cp ~ cp").bank("RolandTR909").gain(.6).room(.2),
  s("[~ hh] [hh ~] [~ hh] [hh oh]").bank("RolandTR909").gain(.5).swingBy(1/5, 8).cut(1),
  stack(
    note("<[e2 ~ e2 ~] [~ g2 ~ b1]>").mask("<1 0>/8"),
    note("<[c2 ~ c2 ~] [~ e2 ~ g1] [d2 ~ d2 ~] [~ f#2 ~ a1] [c2 ~ c2 ~] [~ e2 ~ g1] [b1 ~ b1 ~] [~ d#2 ~ b1]>").mask("<0 1>/8")
  ).s("bass3").lpf(600).gain(.85),
  stack(
    n("<[7 ~ 5 ~] [~ 4 ~ 2]>".add("<0 0 -3 2>")).mask("<1 0>/8"),
    n("<[7 ~ 4 ~] [~ 2 ~ 4] [8 ~ 6 ~] [~ 3 ~ 6] [9 ~ 7 ~] [~ 5 ~ 4] [8 ~ 4 ~] [~ 4 ~ 1]>").mask("<0 1>/8")
  ).scale("E3:minor").s("square").lpf(1200).decay(.2).sustain(0).delay(".3:.1875:.5").gain(.4),
  note("<b4 ~ ~ [g4 e4]>").s("sax:2").gain(.3).room(.5).sometimes(x => x.hurry(.5)).mask("<1 1 0 1>/4")
).cpm(132/4)
```

### Moon Pool (`moon-pool` · House · 120 BPM)

```js
stack(
  s("bd*4").bank("RolandTR909").gain(.85).mask("<1 1 1 [1 0]>/4"),
  s("[~ hh]*4").bank("RolandTR909").gain(.4).cut(1),
  s("~ ~ ~ [~ sh]").bank("RolandTR727").gain(.4),
  chord("<Fm9 Ab^7 Db^7 Eb9 Fm9 Ab^7 Db^7 Eb9 Bbm9 Eb9 Ab^7 Db^7 Bbm9 Eb9 Fm9 C7>").voicing().s("piano").struct("~ x ~ [~ x]").lpf(1600).room(.5).gain(.45),
  note("<f1 ab1 db2 eb1 f1 ab1 db2 eb1 bb1 eb1 ab1 db2 bb1 eb1 f1 c2>").s("bass1").lpf(400).gain(.85).struct("x ~ ~ x ~ x ~ ~"),
  stack(
    note("<c5 ~ ~ eb5 ~ f5 ~ ~>/2").mask("<1 0>/8"),
    note("<[~ db5 ~ f5] [~ ~ g5 ~] [~ c5 ~ eb5] [~ f5 ~ ~] [~ db5 ~ f5] [~ g5 ~ f5] [~ ab5 ~ g5] [~ e5 ~ ~]>").mask("<0 1>/8")
  ).s("sine").fm(2).attack(.02).release(.8).delay(".5:.375:.6").gain(.3)
).cpm(120/4)
```

### Dub Signal Garden (`dub-signal-garden` · Dub · 90 BPM)

```js
stack(
  note("[~ [<[d3,a3,f4]!2 [d3,bb3,g4]!2> ~]]*2").s("piano").delay(.5),
  s("bd rim").bank("RolandTR707").delay(.5),
  n("<4 [3@3 4] [<2 0> ~@16] ~>").scale("D4:minor").s("sawtooth").room(.5).gain(.4),
  n("[0 [~ 0] 4 [3 2] [0 ~] [0 ~] <0 2> ~]/2").scale("D2:minor").s("sawtooth,triangle").lpf(800)
).cpm(90/4)
```

### Euclid Circuit (`euclid-circuit` · IDM · 128 BPM)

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

### Lagos Rooftop (`lagos-rooftop` · House · 118 BPM)

```js
stack(
  s("bd ~ bd ~, ~ ~ rim ~, [~ hh]*4").bank("RolandTR707").gain(.8),
  s("perc:2 ~ perc:4 perc:1 ~ perc:3 ~ perc:5").gain(.5).pan("0.3 0.7").room(.2).mask("<1 1 0 1>/4"),
  stack(
    note("<[e2 ~ e2 g2] [a2 ~ a2 b2]>").mask("<1 0>/8"),
    note("<[c2 ~ c2 e2] [d2 ~ d2 f#2]>").mask("<0 1>/8")
  ).s("jvbass").lpf(900).gain(.8),
  stack(
    n("<0 2 4 3> [~ 5] <7 6> ~".add("<0 2>")).mask("<1 0>/8"),
    n("<7 6 4 5> [~ <4 5>] <2 3> [~ <0 1>]".add("<0 1>")).mask("<0 1>/8")
  ).scale("E4:minor").s("pluck").delay(.3).gain(.6).sometimes(x => x.add(note(12)))
).cpm(118/4)
```

### Tokyo Arcade (`tokyo-arcade` · Arcade · 150 BPM)

```js
stack(
  stack(
    n("0 4 7 12 7 4 <2 3> 0".add("<0 5 3 -2>")).decay(.1).sustain(.2).mask("<1 0>/8"),
    n("<[5 ~ 7 9] [8 6 4 ~] [6 ~ 4 2] [5 4 5 7] [8 ~ 5 3] [4 6 8 ~] [9 7 4 7] [8 6 [4 6] 8]>").decay(.2).sustain(.3).mask("<0 1>/8")
  ).scale("C4:major").s("z_square").gain(.45).delay(".25:.125:.3"),
  stack(
    note("<c2 f2 g2 a2>*2").mask("<1 0>/8"),
    note("<f2 g2 e2 a2 d2 g2 c2 g2>").ply(2).mask("<0 1>/8")
  ).s("z_triangle").gain(.6),
  s("sbd*4, ~ [white*2] ~ white").decay(.08).sustain(0).gain(.6),
  n("<[0 2 4 5] [7 5 4 2]>*2".add(12)).scale("C4:major").s("z_sawtooth").gain(.2).pan(sine.slow(4)).mask("<1 1 0 1>/4")
).cpm(150/4)
```

### Neon Boulevard (`neon-boulevard` · Synth · 100 BPM)

```js
stack(
  s("bd ~ sd ~").bank("LinnDrum").gain(.9).room(.4),
  s("[hh hh] [hh oh] hh [hh hh]").bank("LinnDrum").gain(.45).cut(1),
  note("<a1 f1 c2 g1>*8").s("sawtooth").lpf(800).decay(.15).sustain(0).gain(.6).pan("0.4 0.6"),
  chord("<Am F C G Am F C G F G Am C F G Dm G>").voicing().s("supersaw").detune(.3).unison(4).spread(.6).attack(.05).release(.3).lpf(2000).gain(.35).struct("x ~ x ~ x [~ x] x ~"),
  stack(
    note("<e5 [~ c5] d5 [e5 g5]>/2").mask("<1 0>/8"),
    note("<[a5 ~ ~ g5] [~ e5 ~ ~] [e5 ~ d5 e5] [g5 ~ ~ ~] [a5 ~ ~ c6] [b5 ~ g5 ~] [a5 ~ f5 d5] [~ b4 d5 ~]>").mask("<0 1>/8")
  ).s("square").lpf(1500).vib("5:.2").delay(".4:.375:.5").gain(.3)
).cpm(100/4)
```

### Boom Bap Dust (`boom-bap-dust` · Lo-Fi · 90 BPM)

```js
stack(
  s("bd ~ [~ bd] ~ [bd ~] ~ bd ~, ~ ~ sd ~ ~ ~ sd ~").bank("EmuSP12").gain(.9).swingBy(1/8, 8),
  s("hh*8").bank("EmuSP12").gain("[.5 .3 .6 .3]*2").swingBy(1/8, 8).cut(1),
  stack(
    n("<0 3 5 7>".add("<0 [0 2]>")).mask("<1 0>/8"),
    n("<[7 ~ 5 ~] [2 ~ ~ 4] [3 ~ 6 ~] [4 ~ ~ 1] [7 ~ 9 ~] [9 ~ ~ 7] [8 ~ 6 ~] [4 ~ 1 ~]>").mask("<0 1>/8")
  ).scale("F3:minor").s("gtr").coarse(6).lpf(1800).gain(.5).delay(".2:.375:.3"),
  note("<f1 [~ f1] ab1 [c2 eb2] f1 [~ f1] ab1 [c2 eb2] db2 [~ db2] eb2 [eb2 c2] db2 [~ db2] eb2 [c2 eb2]>").s("bass").lpf(450).gain(.9),
  s("crackle").density(.3).gain(.3)
).cpm(90/4)
```

### Left Hand Waltz (`left-hand-waltz` · Piano · 108 BPM)

```js
stack(
  note("<[c2 [e3,g3] [e3,g3]] [a1 [e3,a3] [e3,a3]] [f2 [f3,a3] [f3,a3]] [g1 [d3,g3] [d3,g3]] [c2 [e3,g3] [e3,g3]] [a1 [e3,a3] [c3,e3]] [d2 [f3,a3] [f3,a3]] [g1 [d3,f3] [d3,f3]] [f2 [a3,c4] [a3,c4]] [g2 [b3,d4] [b3,d4]] [e2 [g3,b3] [g3,b3]] [a1 [e3,a3] [e3,a3]] [f2 [f3,a3] [f3,a3]] [d2 [f3,a3] [f3,a3]] [g1 [d3,f3] [d3,f3]] [c2 [e3,g3] g2]>").s("piano").velocity("[.85 .55 .6]").gain(.9).room(.4),
  n("<[4 ~ 2] [0@2 -2] [5 4 2] [1@2 -1] [4 ~ 7] [7 5 4] [3 2 1] [1 -1 1] [5 [4 5] 7] [6 [5 6] 8] [6 4 2] [4 [2 0] -2] [0 2 5] [5 3 1] [1 [2 1] -1] [0 ~ ~]>".add("<0 [0,-5]>/16")).scale("C5:major").s("piano").gain(.9).room(.5).delay(".2:.33:.3")
).cpm(108/3)
```

### Ambient Piano Drift (`ambient-drift-keys` · Ambient · 76 BPM)

```js
stack(
  chord("<Am9 F^7 Dm9 E7b9>").voicing().s("piano").slow(2).velocity("[.7 .55]").room(.75).roomsize(6).gain(.55).orbit(1),
  n("<[4 ~ 2 0] [-1 ~ 2 4] [7 ~ 5 4] [2 ~ 0 ~]>").scale("A4:minor").s("piano").delay(".35:.375:.45").room(.7).gain(.62).orbit(2),
  n(perlin.range(0, 7).floor().segment(6)).scale("A5:minor:pentatonic").s("pluck").degradeBy(.4).pan(rand).delay(".5:.5:.6").room(.8).gain(.24).orbit(3),
  note("<a1 f1 d1 e1>/2").s("triangle").attack(.6).release(2.5).lpf(350).gain(.55)
).cpm(76/4)
```
