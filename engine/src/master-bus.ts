export const MASTER_BUS_CEILING = 0.95;
export const MASTER_BUS_MAX_INPUT = 2.0;
export const MASTER_BUS_MAKEUP_GAIN = 1.15;
const CURVE_SAMPLES = 4097;

export interface MasterBus {
  readonly input: AudioNode;
  readonly output: GainNode;
  setGain(gain: number): void;
  disconnect(): void;
}

/**
 * Odd-length symmetric tanh soft-clipper curve covering ±maxInput (+6 dBFS)
 * smoothly without WaveShaperNode's ±1 boundary corner clipping.
 * Exact unity slope at 0 keeps quiet ambient passages transparent while
 * rounding loud stacked transients below `ceiling` (-0.45 dBFS).
 */
export function buildSoftClipCurve(
  samples = CURVE_SAMPLES,
  ceiling = MASTER_BUS_CEILING,
  maxInput = MASTER_BUS_MAX_INPUT,
): Float32Array<ArrayBuffer> {
  const count = samples % 2 === 1 ? samples : samples + 1;
  const curve = new Float32Array(new ArrayBuffer(count * Float32Array.BYTES_PER_ELEMENT));
  const mid = (count - 1) / 2;
  for (let i = 0; i < count; i++) {
    if (i === mid) {
      curve[i] = 0;
      continue;
    }
    const x = (i - mid) / mid;
    const raw = x * maxInput;
    curve[i] = ceiling * Math.tanh(raw / ceiling);
  }
  return curve;
}

export function createMasterBus(context: AudioContext, initialGain = 0.9): MasterBus {
  const subCut = context.createBiquadFilter();
  subCut.type = "highpass";
  subCut.frequency.value = 32;
  subCut.Q.value = 0.707;

  const warmLow = context.createBiquadFilter();
  warmLow.type = "lowshelf";
  warmLow.frequency.value = 110;
  warmLow.gain.value = 1.5;

  const airTame = context.createBiquadFilter();
  airTame.type = "highshelf";
  airTame.frequency.value = 8_500;
  airTame.gain.value = -2.2;

  const glue = context.createDynamicsCompressor();
  glue.threshold.value = -14;
  glue.knee.value = 12;
  glue.ratio.value = 2.5;
  glue.attack.value = 0.018;
  glue.release.value = 0.18;

  // Combines +1.2 dB bus makeup gain with 1 / MASTER_BUS_MAX_INPUT pre-scaling
  // so peaks up to +6 dBFS saturate smoothly inside WaveShaperNode's [-1, 1] domain.
  const preLimiter = context.createGain();
  preLimiter.gain.value = MASTER_BUS_MAKEUP_GAIN / MASTER_BUS_MAX_INPUT;

  const limiter = context.createWaveShaper();
  limiter.curve = buildSoftClipCurve();
  limiter.oversample = "2x";

  const output = context.createGain();
  output.gain.value = clampMasterGain(initialGain);

  subCut
    .connect(warmLow)
    .connect(airTame)
    .connect(glue)
    .connect(preLimiter)
    .connect(limiter)
    .connect(output);

  const nodes: AudioNode[] = [subCut, warmLow, airTame, glue, preLimiter, limiter, output];

  return {
    input: subCut,
    output,
    setGain(gain: number) {
      const clamped = clampMasterGain(gain);
      if (context.state !== "closed") {
        output.gain.setTargetAtTime(clamped, context.currentTime, 0.05);
      } else {
        output.gain.value = clamped;
      }
    },
    disconnect() {
      for (const node of nodes) {
        try {
          node.disconnect();
        } catch {
          // Ignore already-disconnected nodes during audio recovery teardown.
        }
      }
    },
  };
}

export function clampMasterGain(gain: number): number {
  if (!Number.isFinite(gain)) return 0.9;
  return Math.min(1.2, Math.max(0, gain));
}
