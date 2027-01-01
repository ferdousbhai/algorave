import { readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { beforeAll, describe, expect, it, vi } from "vitest";
import { evalScope, signal, silence, strudelScope, xfade, type StrudelPattern, type StrudelRepl } from "@strudel/core";
import {
  createSafeStrudelScope,
  evaluateSafeStrudelExpression,
  isQueryablePattern,
  type SafeStrudelScope,
} from "./safe-strudel";
import { auditHapSounds, closestSoundNames, type AuditableHap } from "./validation";
import {
  buildTransitionCode,
  buildTransitionPattern,
  composeTransitionPattern,
  resolveTransitionCycles,
} from "./transitions";
import { loadPinnedSamples } from "./pinned-samples";
import { AlgoraveEngine } from "./main";
import { AMBIENT_TEARDOWN_DELAY_MS, AmbientMixer } from "./ambient-layers";
import {
  buildSoftClipCurve,
  createMasterBus,
  MASTER_BUS_CEILING,
  MASTER_BUS_MAKEUP_GAIN,
  MASTER_BUS_MAX_INPUT,
} from "./master-bus";

const ROOT = path.resolve(fileURLToPath(new URL("../..", import.meta.url)));

interface EvaluatedHap extends AuditableHap {
  context?: { locations?: Array<{ start: number; end: number }> };
  value?: {
    readonly bank?: number | string | null;
    readonly gain?: number;
    readonly s?: number | string | null;
  };
}

interface EvaluatedPattern {
  queryArc: (begin: number, end: number) => EvaluatedHap[];
}

interface PresetFile {
  vibes: Array<{ id: string; title: string; bpm: number; prompt: string }>;
  patterns: Array<{ id: string; title: string; mood: string; bpm: number; code: string }>;
}

let safeScope: SafeStrudelScope;
let soundRegistry: Set<string>;

function buildSoundRegistry(): Set<string> {
  const names = new Set<string>([
    "sine",
    "sawtooth",
    "square",
    "triangle",
    "pulse",
    "supersaw",
    "sbd",
    "white",
    "pink",
    "brown",
    "crackle",
    "z_sawtooth",
    "z_sine",
    "z_square",
    "z_triangle",
    "z_tan",
    "z_noise",
    "oh",
    "clap",
    "rim",
    "piano",
  ]);
  const readJson = (file: string) =>
    JSON.parse(readFileSync(path.join(ROOT, "data/manifests", file), "utf8")) as Record<string, unknown>;

  for (const key of Object.keys(readJson("dirt.json"))) {
    if (key !== "_base") names.add(key.toLowerCase());
  }
  const machines = readJson("machines.json");
  for (const key of Object.keys(machines)) {
    if (key !== "_base") names.add(key.toLowerCase());
  }
  const aliases = readJson("aliases.json");
  for (const [bank, aliasVal] of Object.entries(aliases)) {
    const aliasList = Array.isArray(aliasVal) ? aliasVal : [aliasVal];
    const prefix = `${bank}_`;
    for (const key of Object.keys(machines)) {
      if (key.startsWith(prefix)) {
        const suffix = key.slice(prefix.length);
        for (const a of aliasList) {
          if (typeof a === "string") names.add(`${a}_${suffix}`.toLowerCase());
        }
      }
    }
  }
  return names;
}

function extractJsBlocks(markdown: string): Array<{ label: string; code: string }> {
  const blocks: Array<{ label: string; code: string }> = [];
  const headingRe = /^##\s+(.+)$/gm;
  const headings: Array<{ index: number; title: string }> = [];
  for (const m of markdown.matchAll(headingRe)) {
    headings.push({ index: m.index ?? 0, title: m[1]?.trim() ?? "block" });
  }
  const fenceRe = /```js\n([\s\S]*?)```/g;
  for (const m of markdown.matchAll(fenceRe)) {
    const pos = m.index ?? 0;
    const owner = [...headings].reverse().find((h) => h.index < pos)?.title ?? `block@${pos}`;
    blocks.push({ label: owner, code: m[1]?.trim() ?? "" });
  }
  return blocks;
}

beforeAll(async () => {
  await evalScope(
    import("@strudel/core"),
    import("@strudel/mini"),
    import("@strudel/tonal"),
  );
  safeScope = createSafeStrudelScope({ ...strudelScope });
  soundRegistry = buildSoundRegistry();
});

function evaluatePattern(code: string): EvaluatedPattern {
  const pattern = evaluateSafeStrudelExpression(code, safeScope);
  if (!isQueryablePattern<EvaluatedPattern>(pattern)) {
    throw new Error("expression did not produce a Strudel pattern");
  }
  return pattern;
}

function assertValidAndAudited(label: string, code: string): void {
  const pattern = evaluatePattern(code);
  const haps = pattern.queryArc(0, 4);
  expect(haps.length, `${label}: expected events`).toBeGreaterThan(0);
  const unknown = auditHapSounds(haps, (name) => soundRegistry.has(name.toLowerCase()));
  expect(unknown, `${label}: unknown sounds`).toEqual([]);
  const target = evaluatePattern('s("bd*4")') as unknown as StrudelPattern;
  const directBlend = buildTransitionPattern(
    pattern as unknown as StrudelPattern,
    target,
    8,
    4,
    "blend",
    { xfade, signal, silence },
  );
  expect(directBlend.queryArc(9, 10).length, `${label}: direct blend crossfade`).toBeGreaterThan(0);
  const directHandoff = buildTransitionPattern(
    pattern as unknown as StrudelPattern,
    target,
    8,
    4,
    "handoff",
    { xfade, signal, silence },
  );
  expect(directHandoff.queryArc(8, 12).length, `${label}: direct handoff crossfade`).toBeGreaterThan(0);
  const blended = evaluatePattern(buildTransitionCode(code, 's("bd*4")', 8, 4, "blend"));
  expect(blended.queryArc(9, 10).length, `${label}: blend crossfade`).toBeGreaterThan(0);
  const handoff = evaluatePattern(buildTransitionCode(code, 's("bd*4")', 8, 4, "handoff"));
  expect(handoff.queryArc(8, 12).length, `${label}: handoff crossfade`).toBeGreaterThan(0);
}

describe("presets.json", () => {
  const presets = JSON.parse(
    readFileSync(path.join(ROOT, "data/presets.json"), "utf8"),
  ) as PresetFile;

  it.each(presets.patterns)("$title evaluates, passes sound audit, and crossfades", ({ title, code }) => {
    assertValidAndAudited(title, code);
  });

  it("has unique preset and vibe ids", () => {
    expect(new Set(presets.patterns.map((p) => p.id)).size).toBe(presets.patterns.length);
    expect(new Set(presets.vibes.map((v) => v.id)).size).toBe(presets.vibes.length);
  });
});

describe("skills/algorave/references/genres.md blueprints", () => {
  const md = readFileSync(path.join(ROOT, "skills/algorave/references/genres.md"), "utf8");
  const blocks = extractJsBlocks(md);

  it("contains all 10 genre blueprints", () => {
    expect(blocks.length).toBe(10);
  });

  it.each(blocks)("$label evaluates, passes sound audit, and crossfades", ({ label, code }) => {
    assertValidAndAudited(label, code);
  });
});

describe("skills/algorave/references/presets.md catalog", () => {
  const md = readFileSync(path.join(ROOT, "skills/algorave/references/presets.md"), "utf8");
  const blocks = extractJsBlocks(md);

  it("contains all 13 verified presets", () => {
    expect(blocks.length).toBe(13);
  });

  it.each(blocks)("$label evaluates, passes sound audit, and crossfades", ({ label, code }) => {
    assertValidAndAudited(label, code);
  });
});

describe("skills.rs SYSTEM_PROMPT idioms", () => {
  const rs = readFileSync(path.join(ROOT, "src/skills.rs"), "utf8");
  const blocks = extractJsBlocks(rs);

  it("contains all 5 verified inline reference idioms", () => {
    expect(blocks.length).toBe(5);
  });

  it.each(blocks)("$label evaluates, passes sound audit, and crossfades", ({ label, code }) => {
    assertValidAndAudited(label, code);
  });
});

describe("algorave expanded vocabulary & safety", () => {
  it("evaluates Strudel 1.3 algorave idioms cleanly", () => {
    const snippets: readonly [string, string][] = [
      ["euclid + iter", 's("bd").euclid(3, 8).iter(4)'],
      ["euclidRot", 's("hh").euclidRot(5, 8, 2)'],
      ["euclidLegato", 'note("c3 e3 g3").euclidLegato(3, 8).s("sawtooth")'],
      ["swing", 's("hh*8").swing(4)'],
      ["filter envelopes", 'note("c2 eb2").s("sawtooth").lpf(300).lpenv(4).lpa(.01).lpd(.2).lps(.1).lpr(.2).lpq(10)'],
      ["chord dict/anchor", 'chord("<Cm9 Fm7>").dict("ireal").anchor("c4").mode("below").voicing().s("piano")'],
      ["partials", 'note("c3 g3").s("sine").partials([1, 0.5, 0.25])'],
      ["delayfeedback", 's("rim").delay(.5).delaytime(.375).delayfeedback(.6)'],
      ["press/inside/outside", 's("bd sd hh cp").press().inside(2, x => x.rev())'],
      ["source locations preserved", 's("bd hh sd cp")'],
    ];
    for (const [label, code] of snippets) {
      const pat = evaluatePattern(code);
      expect(pat.queryArc(0, 4).length, label).toBeGreaterThan(0);
    }
  });

  it("evaluates high-frequency mini-notation filters while still bounding event explosions", () => {
    const validFrequencyMini: readonly [string, string][] = [
      ["lpf mini up to 12 kHz", 'note("c2 eb2").s("sawtooth").lpf("<800 2400 6000 12000>")'],
      ["hpf mini 5-8 kHz", 's("hh*8").hpf("5000 8000")'],
      ["roomlp mini 6 kHz", 's("cp").room(.5).roomlp("6000")'],
    ];
    for (const [label, code] of validFrequencyMini) {
      const pat = evaluatePattern(code);
      expect(pat.queryArc(0, 4).length, label).toBeGreaterThan(0);
    }

    expect(() => evaluateSafeStrudelExpression('s("bd*600")', safeScope)).toThrow("cumulative event multiplier");
    expect(() => evaluateSafeStrudelExpression('s("bd!600")', safeScope)).toThrow("cumulative event multiplier");
    expect(() => evaluateSafeStrudelExpression('n("0 .. 600").s("piano")', safeScope)).toThrow("cumulative event multiplier");
    expect(() => evaluateSafeStrudelExpression('s("bd(3,600)")', safeScope)).toThrow("cumulative event multiplier");
    expect(() => evaluateSafeStrudelExpression('note("c2").s("sawtooth").lpf("1000001")', safeScope)).toThrow(
      "may not exceed 1000000",
    );
  });

  it("supports transition durations beyond 32 cycles and rejects invalid cycle counts", () => {
    expect(resolveTransitionCycles("blend")).toBe(8);
    expect(resolveTransitionCycles("handoff")).toBe(6);
    expect(resolveTransitionCycles("blend", 64)).toBe(64);
    expect(resolveTransitionCycles("handoff", 128)).toBe(128);
    expect(() => resolveTransitionCycles("blend", 0)).toThrow();
    expect(() => resolveTransitionCycles("blend", -4)).toThrow();
    expect(() => resolveTransitionCycles("blend", Number.NaN)).toThrow();
    expect(() => resolveTransitionCycles("blend", Number.POSITIVE_INFINITY)).toThrow();

    const longBlend = evaluatePattern(buildTransitionCode('s("bd*4")', 's("hh*8")', 8, 64, "blend"));
    expect(longBlend.queryArc(8, 12).length).toBeGreaterThan(0);
  });

  it("loads embedded sample manifests larger than 512 KB", async () => {
    const bigDirt: Record<string, string> = {};
    for (let i = 0; i < 15_000; i++) {
      bigDirt[`snd_${i}`] = `snd_${i}/sample_${String(i).padStart(5, "0")}.wav`;
    }
    const bigDirtJson = JSON.stringify(bigDirt);
    expect(bigDirtJson.length).toBeGreaterThan(512_000);

    const responses: Record<string, string> = {
      "algorave://app/samples/manifests/dirt.json": bigDirtJson,
      "algorave://app/samples/manifests/machines.json": JSON.stringify({ RolandTR909_bd: "tr909/bd.wav" }),
      "algorave://app/samples/manifests/piano.json": JSON.stringify({ piano: { c3: "c3.wav" } }),
      "algorave://app/samples/manifests/aliases.json": JSON.stringify({ RolandTR909: "909" }),
    };

    const originalFetch = globalThis.fetch;
    globalThis.fetch = (async (input: string | URL | Request) => {
      const url = typeof input === "string" ? input : input instanceof URL ? input.toString() : input.url;
      const body = responses[url];
      if (!body) return new Response("not found", { status: 404 });
      return new Response(body, { status: 200, headers: { "Content-Type": "application/json" } });
    }) as typeof fetch;

    try {
      const loadedUrls: string[] = [];
      let aliasCount = 0;
      const ok = await loadPinnedSamples(
        {
          async samples(_source, baseUrl) {
            loadedUrls.push(baseUrl);
          },
          async aliasBank(aliases) {
            aliasCount = Object.keys(aliases).length;
          },
        },
        "algorave://app",
      );
      expect(ok).toBe(true);
      expect(loadedUrls).toHaveLength(3);
      expect(aliasCount).toBe(1);
    } finally {
      globalThis.fetch = originalFetch;
    }
  });

  it("rejects event explosions and unsafe JS", () => {
    expect(() => evaluateSafeStrudelExpression('s("bd").striate(600)', safeScope)).toThrow("cumulative event multiplier");
    expect(() => evaluateSafeStrudelExpression('const x = s("bd"); x', safeScope)).toThrow();
    expect(() => evaluateSafeStrudelExpression('setcpm(120)', safeScope)).toThrow();
    expect(() => evaluateSafeStrudelExpression('s("bd").constructor', safeScope)).toThrow("not allowed");
    expect(() => evaluateSafeStrudelExpression('s("bd")["__proto__"]', safeScope)).toThrow("Only plain .method()");
    expect(() => evaluateSafeStrudelExpression('globalThis', safeScope)).toThrow("not allowed");
    expect(() => evaluateSafeStrudelExpression('({ a: 1 })', safeScope)).toThrow("Algorave's Strudel expression language");
  });

  it("suggests close sound names via edit distance", () => {
    expect(closestSoundNames("sawtoth", ["sawtooth", "square", "sine"])).toContain("sawtooth");
  });

  it("guards zero destination.maxChannelCount in the built engine bundle", () => {
    const bundle = readFileSync(path.join(ROOT, "engine/dist/engine.js"), "utf8");
    expect(bundle).toMatch(
      /maxChannelCount;if\([A-Za-z_$][\w$]*>0\)try\{this\.audioContext\.destination\.channelCount=[A-Za-z_$][\w$]*\}catch\{\}/,
    );
  });
});

describe("atomic validate_and_play and direct xfade transitions", () => {
  it("composes blend and handoff directly on evaluated StrudelPattern objects with preserved locations", () => {
    const fromCode = 's("bd*4").gain(.8)';
    const toCode = 'note("c2 eb2").s("sawtooth").gain(.6)';
    const fromPat = evaluatePattern(fromCode) as unknown as StrudelPattern;
    const toPat = evaluatePattern(toCode) as unknown as StrudelPattern;

    const blendDirect = buildTransitionPattern(fromPat, toPat, 8, 4, "blend", {
      xfade,
      signal,
      silence,
    });
    const blendMidHaps = blendDirect.queryArc(9.5, 10.5);
    expect(blendMidHaps.length).toBeGreaterThan(0);
    // Direct xfade retains original source locations on both patterns without string-splice offset shift.
    const locations = blendMidHaps.flatMap((h) => h.context?.locations ?? []);
    expect(locations.length).toBeGreaterThan(0);
    expect(locations.some((loc) => loc.start < fromCode.length)).toBe(true);

    const handoffDirect = buildTransitionPattern(fromPat, toPat, 8, 4, "handoff", {
      xfade,
      signal,
      silence,
    });
    expect(handoffDirect.queryArc(8, 10).length).toBeGreaterThan(0);
    expect(handoffDirect.queryArc(10, 12).length).toBeGreaterThan(0);

    // Fallback to buildTransitionCode is only called when fromPattern is null.
    let fallbackCalls = 0;
    const directRes = composeTransitionPattern(
      fromPat,
      fromCode,
      toPat,
      toCode,
      8,
      4,
      "blend",
      { xfade, signal, silence },
      (src) => {
        fallbackCalls++;
        return evaluatePattern(src) as unknown as StrudelPattern;
      },
    );
    expect(directRes).not.toBeNull();
    expect(fallbackCalls).toBe(0);

    const fallbackRes = composeTransitionPattern(
      null,
      fromCode,
      toPat,
      toCode,
      8,
      4,
      "handoff",
      { xfade, signal, silence },
      (src) => {
        fallbackCalls++;
        return evaluatePattern(src) as unknown as StrudelPattern;
      },
    );
    expect(fallbackRes).not.toBeNull();
    expect(fallbackCalls).toBe(1);
  });

  it("evaluates once, queries once for audit + orbits, xfade-composes directly, and rejects invalid code without disrupting audio", async () => {
    let nowCycle = 0;
    let evalCount = 0;
    let queryCount = 0;
    let hushCount = 0;
    const setPatterns: StrudelPattern[] = [];
    const prunedOrbits: ReadonlySet<string>[] = [];
    const posted: Record<string, unknown>[] = [];

    const mockRepl: StrudelRepl = {
      scheduler: { cps: 0.5, now: () => nowCycle },
      async setPattern(pattern) {
        setPatterns.push(pattern);
        // Simulate transition advancing to completion on the next tick.
        if (setPatterns.length === 2 || setPatterns.length === 4) {
          nowCycle += 10;
        }
        return pattern;
      },
      stop() {
        hushCount++;
      },
    };

    const engine = new AlgoraveEngine({
      repl: mockRepl,
      safeScope,
      evaluate(code) {
        evalCount++;
        const raw = evaluateSafeStrudelExpression(code, safeScope);
        if (!isQueryablePattern<StrudelPattern>(raw)) return null;
        return new Proxy(raw, {
          get(target, prop, receiver) {
            if (prop === "queryArc") {
              return (...args: Parameters<StrudelPattern["queryArc"]>) => {
                queryCount++;
                return target.queryArc(...args);
              };
            }
            return Reflect.get(target, prop, receiver);
          },
        });
      },
      hasSound: (name) => soundRegistry.has(name.toLowerCase()),
      availableSounds: () => [...soundRegistry],
      getTime: () => nowCycle,
      getCps: () => 0.5,
      hush: () => {
        hushCount++;
      },
      pruneOrbits: (keep) => {
        prunedOrbits.push(new Set(keep));
      },
      post: (ev) => {
        posted.push(ev);
      },
      disableTimers: true,
    });

    // 1. Opening cut: exactly 1 evaluate, 1 queryArc(0, 4), extracts orbit keys {0, 3}.
    const openCode = 'stack(s("bd*4").orbit(0), note("c2 eb2").s("sawtooth").orbit(3))';
    const r1 = await engine.validateAndPlay(openCode, "cut");
    expect(r1.ok).toBe(true);
    expect(r1.valid).toBe(true);
    expect(r1.playbackState).toBe("playing");
    expect(r1.activeCode).toBe(openCode);
    expect(evalCount).toBe(1);
    expect(queryCount).toBe(1);
    expect(prunedOrbits).toEqual([new Set(["0", "3"])]);
    expect(setPatterns).toHaveLength(1);

    // 2. Blend transition: still ONLY 1 evaluate (NO string-splice re-parse of from/to!) and 1 queryArc!
    evalCount = 0;
    queryCount = 0;
    const blendCode = 'stack(s("bd*4, hh*8").orbit(1), note("c2 g2").s("sine").orbit(2))';
    const r2 = await engine.validateAndPlay(blendCode, "blend", 4);
    expect(r2.ok).toBe(true);
    expect(r2.valid).toBe(true);
    expect(r2.activeCode).toBe(blendCode);
    expect(evalCount).toBe(1);
    expect(queryCount).toBe(1);
    // setPatterns[1] = direct xfade transition pattern, setPatterns[2] = final candidate.
    expect(setPatterns).toHaveLength(3);
    expect(prunedOrbits.at(-1)).toEqual(new Set(["1", "2"]));

    // 3. Handoff transition: also 1 evaluate and 1 queryArc.
    evalCount = 0;
    queryCount = 0;
    const handoffCode = 'note("c3 e3 g3").s("piano").orbit(4)';
    const r3 = await engine.validateAndPlay(handoffCode, "handoff", 4);
    expect(r3.ok).toBe(true);
    expect(r3.valid).toBe(true);
    expect(evalCount).toBe(1);
    expect(queryCount).toBe(1);
    expect(setPatterns).toHaveLength(5);
    expect(prunedOrbits.at(-1)).toEqual(new Set(["4"]));

    // 4. Invalid code (unknown sound + miniEventBound DoS guard) rejects WITHOUT disrupting active audio!
    const patternsBefore = setPatterns.length;
    const postedBefore = posted.length;
    const badTypo = await engine.validateAndPlay('note("c2").s("sawtoth")', "blend");
    expect(badTypo.ok).toBe(false);
    expect(badTypo.valid).toBe(false);
    expect(badTypo.problems?.[0]).toContain("sawtooth");

    const badDos = await engine.validateAndPlay('s("bd*600")', "cut");
    expect(badDos.ok).toBe(false);
    expect(badDos.valid).toBe(false);
    expect(badDos.problems?.[0]).toContain("cumulative event multiplier");

    expect(setPatterns).toHaveLength(patternsBefore);
    expect(hushCount).toBe(0);
    expect(posted).toHaveLength(postedBefore);

    // 5. Standalone validate command still works via handleCommand.
    await engine.handleCommand({ id: 42, cmd: "validate", code: 'note("c2").s("sawtooth")' });
    const valReply = posted.find((m) => m.type === "reply" && m.id === 42);
    expect(valReply?.ok).toBe(true);
    expect((valReply?.data as { ok: boolean; problems: string[] })?.ok).toBe(true);
  });
});

describe("AmbientMixer DSP teardown", () => {
  function createMockAudioContext() {
    let bufferStarts = 0;
    let bufferStops = 0;
    let oscStarts = 0;
    let oscStops = 0;
    let disconnects = 0;
    let createdNodes = 0;

    const makeParam = () => ({
      value: 0,
      setTargetAtTime: vi.fn(),
    });
    const makeNode = (extra: Record<string, unknown> = {}) => {
      createdNodes++;
      const node = {
        connect(dest: unknown) {
          return dest;
        },
        disconnect() {
          disconnects++;
        },
        ...extra,
      };
      return node;
    };

    const ctx = {
      state: "running",
      sampleRate: 48_000,
      currentTime: 0,
      destination: makeNode(),
      createBuffer(channels: number, frames: number) {
        const channelData = Array.from({ length: channels }, () => new Float32Array(frames));
        return { getChannelData: (ch: number) => channelData[ch] };
      },
      createBufferSource() {
        return makeNode({
          buffer: null,
          loop: false,
          start() {
            bufferStarts++;
          },
          stop() {
            bufferStops++;
          },
        });
      },
      createGain() {
        return makeNode({ gain: makeParam() });
      },
      createIIRFilter() {
        return makeNode();
      },
      createBiquadFilter() {
        return makeNode({ type: "lowpass", frequency: makeParam(), Q: makeParam() });
      },
      createOscillator() {
        return makeNode({
          frequency: makeParam(),
          start() {
            oscStarts++;
          },
          stop() {
            oscStops++;
          },
        });
      },
    } as unknown as AudioContext;

    return {
      ctx,
      stats: () => ({ bufferStarts, bufferStops, oscStarts, oscStops, disconnects, createdNodes }),
    };
  }

  it("tears down the DSP graph after the 0.4s fade to 0 and cleanly rebuilds when raised again", () => {
    vi.useFakeTimers();
    try {
      const { ctx, stats } = createMockAudioContext();
      const mixer = new AmbientMixer();

      // Zero sliders never build the graph.
      mixer.setAudible(true, ctx);
      expect(mixer.isActive).toBe(false);
      expect(stats().bufferStarts).toBe(0);

      // Raising any slider builds and starts the DSP graph once.
      mixer.setLevels({ rain: 0.6 }, ctx);
      expect(mixer.isActive).toBe(true);
      expect(stats().bufferStarts).toBe(1);
      expect(stats().oscStarts).toBe(1);

      // Returning to 0 schedules teardown; raising again mid-fade cancels teardown without rebuilding.
      mixer.setLevels({ rain: 0 }, ctx);
      vi.advanceTimersByTime(200);
      expect(mixer.isActive).toBe(true);
      mixer.setLevels({ brown: 0.4 }, ctx);
      vi.advanceTimersByTime(AMBIENT_TEARDOWN_DELAY_MS + 100);
      expect(mixer.isActive).toBe(true);
      expect(stats().bufferStarts).toBe(1);
      expect(stats().bufferStops).toBe(0);

      // Returning all sliders to 0 and waiting past fade tears down and disconnects the entire graph.
      mixer.setLevels({ brown: 0 }, ctx);
      vi.advanceTimersByTime(AMBIENT_TEARDOWN_DELAY_MS);
      expect(mixer.isActive).toBe(false);
      expect(stats().bufferStops).toBe(1);
      expect(stats().oscStops).toBe(1);
      expect(stats().disconnects).toBeGreaterThanOrEqual(10);

      // Raising a slider again cleanly rebuilds the graph.
      mixer.setLevels({ pink: 0.5 }, ctx);
      expect(mixer.isActive).toBe(true);
      expect(stats().bufferStarts).toBe(2);
      expect(stats().oscStarts).toBe(2);

      // Stopping playback fades out and tears down too.
      mixer.setAudible(false, ctx);
      vi.advanceTimersByTime(AMBIENT_TEARDOWN_DELAY_MS);
      expect(mixer.isActive).toBe(false);
      expect(stats().bufferStops).toBe(2);
      expect(stats().oscStops).toBe(2);
    } finally {
      vi.useRealTimers();
    }
  });
});

describe("MasterBus zero-dependency mastering chain", () => {
  it("generates an odd-length symmetric unity-at-zero soft-clip curve bounded below ceiling", () => {
    const curve = buildSoftClipCurve(4097, MASTER_BUS_CEILING, MASTER_BUS_MAX_INPUT);
    expect(curve.length).toBe(4097);
    const mid = (curve.length - 1) / 2;
    expect(curve[mid]).toBe(0);

    // Exact odd symmetry & strict monotonicity.
    for (let i = 0; i < mid; i++) {
      expect(curve[curve.length - 1 - i]).toBeCloseTo(-curve[i]!, 6);
      expect(curve[i + 1]!).toBeGreaterThan(curve[i]!);
    }

    // Unity slope near 0 keeps quiet passages uncolored.
    const dx = (1 / mid) * MASTER_BUS_MAX_INPUT;
    const slopeAtZero = (curve[mid + 1]! - curve[mid - 1]!) / (2 * dx);
    expect(slopeAtZero).toBeCloseTo(1.0, 3);

    // Hard peak ceiling stays strictly below MASTER_BUS_CEILING even at +6 dBFS input.
    expect(Math.abs(curve[0]!)).toBeLessThan(MASTER_BUS_CEILING);
    expect(Math.abs(curve[curve.length - 1]!)).toBeLessThan(MASTER_BUS_CEILING);
    expect(curve[curve.length - 1]!).toBeGreaterThan(0.9);
  });

  it("wires EQ -> glue compressor -> pre-scaled soft limiter -> output gain and cleans up", () => {
    const connections: Array<[string, string]> = [];
    let disconnects = 0;
    const makeParam = () => ({ value: 0, setTargetAtTime: vi.fn() });
    const makeNode = (label: string, extra: Record<string, unknown> = {}) => {
      const node = {
        label,
        connect(dest: { label?: string }) {
          connections.push([label, dest.label ?? "unknown"]);
          return dest;
        },
        disconnect() {
          disconnects++;
        },
        ...extra,
      };
      return node;
    };

    let biquadIdx = 0;
    let gainIdx = 0;
    const biquads: Array<Record<string, unknown>> = [];
    const gains: Array<{ gain: { value: number; setTargetAtTime: ReturnType<typeof vi.fn> } }> = [];
    let compNode: Record<string, unknown> | null = null;
    let shaperNode: Record<string, unknown> | null = null;

    const ctx = {
      state: "running",
      currentTime: 1.5,
      createBiquadFilter() {
        const n = makeNode(`biquad_${biquadIdx++}`, {
          type: "lowpass",
          frequency: makeParam(),
          Q: makeParam(),
          gain: makeParam(),
        });
        biquads.push(n);
        return n;
      },
      createDynamicsCompressor() {
        compNode = makeNode("compressor", {
          threshold: makeParam(),
          knee: makeParam(),
          ratio: makeParam(),
          attack: makeParam(),
          release: makeParam(),
        });
        return compNode;
      },
      createWaveShaper() {
        shaperNode = makeNode("shaper", { curve: null, oversample: "none" });
        return shaperNode;
      },
      createGain() {
        const n = makeNode(`gain_${gainIdx++}`, { gain: makeParam() });
        gains.push(n as unknown as { gain: { value: number; setTargetAtTime: ReturnType<typeof vi.fn> } });
        return n;
      },
    } as unknown as AudioContext;

    const bus = createMasterBus(ctx, 0.85);
    expect(connections).toEqual([
      ["biquad_0", "biquad_1"],
      ["biquad_1", "biquad_2"],
      ["biquad_2", "compressor"],
      ["compressor", "gain_0"],
      ["gain_0", "shaper"],
      ["shaper", "gain_1"],
    ]);
    expect(biquads.map((b) => b.type)).toEqual(["highpass", "lowshelf", "highshelf"]);
    expect(gains[0]!.gain.value).toBeCloseTo(MASTER_BUS_MAKEUP_GAIN / MASTER_BUS_MAX_INPUT, 6);
    expect(gains[1]!.gain.value).toBe(0.85);
    expect((shaperNode as unknown as { oversample: string }).oversample).toBe("2x");
    expect((shaperNode as unknown as { curve: Float32Array }).curve.length).toBe(4097);

    // Master gain clamps cleanly and glides smoothly.
    bus.setGain(2.5);
    expect(gains[1]!.gain.setTargetAtTime).toHaveBeenCalledWith(1.2, 1.5, 0.05);
    bus.setGain(-0.4);
    expect(gains[1]!.gain.setTargetAtTime).toHaveBeenCalledWith(0, 1.5, 0.05);

    bus.disconnect();
    expect(disconnects).toBe(7);
  });
});
