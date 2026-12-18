export interface AmbientLevels {
  rain: number;
  brown: number;
  pink: number;
  white: number;
}

const NOISE_SECONDS = 4;
const GLIDE_SECONDS = 0.4;
const LAYER_HEADROOM = 0.5;
/** Delay past the 0.4 s fade-to-zero before tearing down the Web Audio DSP graph. */
export const AMBIENT_TEARDOWN_DELAY_MS = Math.ceil(GLIDE_SECONDS * 1000) + 50;

function levelGain(level: number): number {
  const clamped = Math.min(1, Math.max(0, level));
  return clamped * clamped * LAYER_HEADROOM;
}

function onePole(context: AudioContext, pole: number, gain: number): IIRFilterNode {
  return context.createIIRFilter([gain], [1, -pole]);
}

function glide(param: AudioParam, value: number, context: AudioContext): void {
  param.setTargetAtTime(value, context.currentTime, GLIDE_SECONDS / 3);
}

export class AmbientMixer {
  private context: AudioContext | null = null;
  private output: AudioNode | null = null;
  private source: AudioBufferSourceNode | null = null;
  private swell: OscillatorNode | null = null;
  private master: GainNode | null = null;
  private gains: Record<keyof AmbientLevels, GainNode> | null = null;
  private nodes: AudioNode[] = [];
  private teardownTimer: ReturnType<typeof globalThis.setTimeout> | null = null;
  private levels: AmbientLevels = { rain: 0, brown: 0, pink: 0, white: 0 };
  private audible = false;

  get isActive(): boolean {
    return this.master !== null;
  }

  setLevels(
    levels: Partial<AmbientLevels>,
    context: AudioContext | null,
    output: AudioNode | null = null,
  ): void {
    this.levels = {
      rain: levels.rain ?? this.levels.rain,
      brown: levels.brown ?? this.levels.brown,
      pink: levels.pink ?? this.levels.pink,
      white: levels.white ?? this.levels.white,
    };
    this.sync(context, output);
  }

  setAudible(
    audible: boolean,
    context: AudioContext | null,
    output: AudioNode | null = null,
  ): void {
    this.audible = audible;
    this.sync(context, output);
  }

  stop(): void {
    this.cancelTeardown();
    try {
      this.source?.stop();
    } catch {
      // Source may already be stopped or context closed.
    }
    try {
      this.swell?.stop();
    } catch {
      // Oscillator may already be stopped or context closed.
    }
    for (const node of this.nodes) {
      try {
        node.disconnect();
      } catch {
        // Ignore already-disconnected nodes.
      }
    }
    this.nodes = [];
    this.context = null;
    this.output = null;
    this.source = null;
    this.swell = null;
    this.master = null;
    this.gains = null;
  }

  private isWanted(): boolean {
    return (
      this.audible &&
      (this.levels.rain > 0 ||
        this.levels.brown > 0 ||
        this.levels.pink > 0 ||
        this.levels.white > 0)
    );
  }

  private cancelTeardown(): void {
    if (this.teardownTimer !== null) {
      globalThis.clearTimeout(this.teardownTimer);
      this.teardownTimer = null;
    }
  }

  private scheduleTeardown(): void {
    if (this.teardownTimer !== null || !this.master) return;
    this.teardownTimer = globalThis.setTimeout(() => {
      this.teardownTimer = null;
      if (!this.isWanted()) {
        this.stop();
      }
    }, AMBIENT_TEARDOWN_DELAY_MS);
  }

  private sync(context: AudioContext | null, output: AudioNode | null): void {
    const targetOutput = output ?? context?.destination ?? null;
    if ((this.context && this.context !== context) || (this.output && targetOutput && this.output !== targetOutput)) {
      this.stop();
    }
    if (!this.isWanted()) {
      if (this.master && this.context) {
        glide(this.master.gain, 0, this.context);
        this.scheduleTeardown();
      }
      return;
    }
    this.cancelTeardown();
    if (!context || context.state === "closed" || !targetOutput) return;
    if (!this.master) {
      this.build(context, targetOutput);
    }
    if (!this.master || !this.gains) return;
    glide(this.gains.rain.gain, levelGain(this.levels.rain), context);
    glide(this.gains.brown.gain, levelGain(this.levels.brown), context);
    glide(this.gains.pink.gain, levelGain(this.levels.pink), context);
    glide(this.gains.white.gain, levelGain(this.levels.white), context);
    glide(this.master.gain, 1, context);
  }

  private build(context: AudioContext, output: AudioNode): void {
    const nodes: AudioNode[] = [];
    const track = <T extends AudioNode>(node: T): T => {
      nodes.push(node);
      return node;
    };

    const frames = Math.floor(context.sampleRate * NOISE_SECONDS);
    const buffer = context.createBuffer(2, frames, context.sampleRate);
    for (let ch = 0; ch < 2; ch++) {
      const data = buffer.getChannelData(ch);
      for (let i = 0; i < frames; i++) data[i] = Math.random() * 2 - 1;
    }
    const source = track(context.createBufferSource());
    source.buffer = buffer;
    source.loop = true;

    const master = track(context.createGain());
    master.gain.value = 0;
    master.connect(output);

    const makeGain = (): GainNode => {
      const g = track(context.createGain());
      g.gain.value = 0;
      g.connect(master);
      return g;
    };
    const gains = {
      rain: makeGain(),
      brown: makeGain(),
      pink: makeGain(),
      white: makeGain(),
    };

    const white = track(context.createGain());
    white.gain.value = 0.25;
    source.connect(white).connect(gains.white);

    source.connect(track(onePole(context, 0.995, 0.02))).connect(gains.brown);

    const pink = track(context.createGain());
    pink.gain.value = 0.11;
    source.connect(track(onePole(context, 0.99765, 0.099046))).connect(pink);
    source.connect(track(onePole(context, 0.963, 0.2965164))).connect(pink);
    source.connect(track(onePole(context, 0.57, 1.0526913))).connect(pink);
    const direct = track(context.createGain());
    direct.gain.value = 0.1848;
    source.connect(direct).connect(pink);
    pink.connect(gains.pink);

    const hiss = track(context.createBiquadFilter());
    hiss.type = "highpass";
    hiss.frequency.value = 700;
    hiss.Q.value = 0.5;
    const air = track(context.createBiquadFilter());
    air.type = "lowpass";
    air.frequency.value = 3_500;
    const wash = track(context.createBiquadFilter());
    wash.type = "bandpass";
    wash.frequency.value = 450;
    wash.Q.value = 0.6;
    const washLevel = track(context.createGain());
    washLevel.gain.value = 1.6;
    const rain = track(context.createGain());
    rain.gain.value = 0.4;
    source.connect(hiss).connect(air).connect(rain);
    source.connect(wash).connect(washLevel).connect(rain);

    const swell = track(context.createOscillator());
    swell.frequency.value = 0.11;
    const swellDepth = track(context.createGain());
    swellDepth.gain.value = 0.08;
    swell.connect(swellDepth).connect(rain.gain);
    rain.connect(gains.rain);

    source.start();
    swell.start();

    this.nodes = nodes;
    this.context = context;
    this.output = output;
    this.source = source;
    this.swell = swell;
    this.master = master;
    this.gains = gains;
  }
}
