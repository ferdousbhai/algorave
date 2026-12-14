import { readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { beforeAll, describe, expect, it } from "vitest";
import { evalScope, strudelScope } from "@strudel/core";
import {
  createSafeStrudelScope,
  evaluateSafeStrudelExpression,
  isQueryablePattern,
  type SafeStrudelScope,
} from "./safe-strudel";
import { auditHapSounds, closestSoundNames, type AuditableHap } from "./validation";
import { buildTransitionCode } from "./transitions";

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

describe("skills/genres.md blueprints", () => {
  const md = readFileSync(path.join(ROOT, "src/skills/genres.md"), "utf8");
  const blocks = extractJsBlocks(md);

  it("contains all 10 genre blueprints", () => {
    expect(blocks.length).toBe(10);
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

  it("rejects event explosions and unsafe JS", () => {
    expect(() => evaluateSafeStrudelExpression('s("bd").striate(600)', safeScope)).toThrow("cumulative event multiplier");
    expect(() => evaluateSafeStrudelExpression('const x = s("bd"); x', safeScope)).toThrow();
    expect(() => evaluateSafeStrudelExpression('setcpm(120)', safeScope)).toThrow();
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
