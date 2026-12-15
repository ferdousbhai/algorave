export const DEFAULT_TRANSITION_CYCLES = 8;
export const HANDOFF_TRANSITION_CYCLES = 6;
const MIN_TRANSITION_LEAD_CYCLES = 0.25;

export type TransitionStyle = "blend" | "handoff" | "cut";

export function resolveTransitionCycles(
  style: "blend" | "handoff",
  cycles?: number,
): number {
  if (cycles === undefined) {
    return style === "blend"
      ? DEFAULT_TRANSITION_CYCLES
      : HANDOFF_TRANSITION_CYCLES;
  }
  if (!Number.isFinite(cycles) || cycles < 1) {
    throw new Error("Transition cycles must be a finite number >= 1.");
  }
  return cycles;
}

export function getTransitionStartCycle(currentCycle: number): number {
  assertFiniteNumber(currentCycle, "current cycle");
  return Math.ceil(currentCycle + MIN_TRANSITION_LEAD_CYCLES);
}

export function buildTransitionCode(
  fromCode: string,
  toCode: string,
  startCycle: number,
  durationCycles: number,
  style: "blend" | "handoff" = "blend",
): string {
  const from = fromCode.trim();
  const to = toCode.trim();
  if (!from || !to) throw new Error("Both transition patterns are required.");
  assertFiniteNumber(startCycle, "transition start");
  assertFiniteNumber(durationCycles, "transition duration");
  if (durationCycles <= 0) {
    throw new Error("Transition duration must be greater than zero.");
  }

  if (style === "blend") {
    return xfadeCode(from, ramp(startCycle, durationCycles), to);
  }
  const half = durationCycles / 2;
  const fadeOut = xfadeCode(from, `${ramp(startCycle, half)} / 2 + 0.5`, "silence");
  return xfadeCode(fadeOut, `${ramp(startCycle + half, half)} / 2`, to);
}

function ramp(startCycle: number, durationCycles: number): string {
  return `Math.max(0, Math.min(1, (cycle - ${startCycle}) / ${durationCycles}))`;
}

function xfadeCode(from: string, position: string, to: string): string {
  return `xfade(\n  (\n${indent(from, 4)}\n  ),\n  signal((cycle) => ${position}),\n  (\n${indent(to, 4)}\n  )\n)`;
}

function indent(code: string, spaces: number): string {
  const prefix = " ".repeat(spaces);
  return code
    .split("\n")
    .map((line) => `${prefix}${line}`)
    .join("\n");
}

function assertFiniteNumber(value: number, label: string): void {
  if (!Number.isFinite(value)) throw new Error(`Invalid ${label}.`);
}
