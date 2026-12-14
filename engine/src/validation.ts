export interface UnknownSound {
  name: string;
  suggestions: readonly string[];
}

export type ValidationProblem =
  | { kind: "evaluation"; error: string }
  | { kind: "empty" }
  | { kind: "unknown-sounds"; sounds: readonly UnknownSound[] };

export type AuditableHapValue =
  | number
  | string
  | boolean
  | null
  | undefined
  | {
      readonly s?: number | string | null;
      readonly bank?: number | string | null;
    };

export interface AuditableHap {
  readonly value?: AuditableHapValue;
}

export function auditHapSounds(
  haps: readonly AuditableHap[],
  hasSound: (name: string) => boolean,
): string[] {
  const unknown: string[] = [];
  const seen = new Set<string>();

  for (const hap of haps) {
    const resolved = hapSoundName(hap);
    if (resolved === null || seen.has(resolved)) continue;
    seen.add(resolved);
    if (!hasSound(resolved)) unknown.push(resolved);
  }

  return unknown;
}

function hapSoundName(hap: AuditableHap): string | null {
  const value = hap.value;
  if (typeof value !== "object" || value === null) return null;

  const sound = typeof value.s === "string" ? value.s : null;
  if (sound === null) return null;
  const base = sound.split(":", 1)[0] ?? "";
  if (base === "" || base === "-" || base === "~" || base === "_") return null;

  const bank = typeof value.bank === "string" ? value.bank : null;
  return bank === null ? base : `${bank}_${base}`;
}

export function closestSoundNames(
  name: string,
  available: readonly string[],
  limit = 3,
): string[] {
  const target = name.toLowerCase();
  const maxDistance = Math.max(2, Math.floor(target.length / 3));

  const ranked: { candidate: string; distance: number }[] = [];
  for (const candidate of available) {
    const distance = editDistance(target, candidate.toLowerCase(), maxDistance);
    if (distance <= maxDistance) ranked.push({ candidate, distance });
  }

  ranked.sort(
    (a, b) =>
      a.distance - b.distance || a.candidate.localeCompare(b.candidate),
  );
  return ranked.slice(0, limit).map((entry) => entry.candidate);
}

export function describeValidationProblem(problem: ValidationProblem): string {
  switch (problem.kind) {
    case "evaluation":
      return `Evaluation error: ${problem.error}`;
    case "empty":
      return "Pattern evaluates but produces no events — nothing would play.";
    case "unknown-sounds":
      return `Unknown sound names (these would play silence): ${problem.sounds
        .map((sound) => {
          const hint =
            sound.suggestions.length > 0
              ? ` (did you mean ${sound.suggestions.map((n) => `"${n}"`).join(" or ")}?)`
              : "";
          return `"${sound.name}"${hint}`;
        })
        .join("; ")}`;
  }
}

function editDistance(a: string, b: string, limit: number): number {
  if (a === b) return 0;
  if (Math.abs(a.length - b.length) > limit) return limit + 1;

  let previous = Array.from({ length: b.length + 1 }, (_, i) => i);
  for (let i = 1; i <= a.length; i++) {
    const current = [i];
    let rowMinimum = i;
    for (let j = 1; j <= b.length; j++) {
      const substitution =
        (previous[j - 1] ?? 0) + (a[i - 1] === b[j - 1] ? 0 : 1);
      const cost = Math.min(
        (previous[j] ?? 0) + 1,
        (current[j - 1] ?? 0) + 1,
        substitution,
      );
      current.push(cost);
      rowMinimum = Math.min(rowMinimum, cost);
    }
    if (rowMinimum > limit) return limit + 1;
    previous = current;
  }
  return previous[b.length] ?? limit + 1;
}
