export interface AmbientLevels {
  rain: number;
  brown: number;
  pink: number;
  white: number;
}

const NOISE_SECONDS = 4;
const GLIDE_SECONDS = 0.4;
const LAYER_HEADROOM = 0.5;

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
  private levels: AmbientLevels = { rain: 0, brown: 0, pink: 0, white: 0 };
  private audible = false;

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
    try {
      this.source?.stop();
      this.swell?.stop();
      this.master?.disconnect();
    } catch {
      // Context may already be closed.
    }
    this.context = null;
    this.output = null;
    this.source = null;
    this.swell = null;
    this.master = null;
    this.gains = null;
  }

  private sync(context: AudioContext | null, output: AudioNode | null): void {
    const targetOutput = output ?? context?.destination ?? null;
    if ((this.context && this.context !== context) || (this.output && targetOutput && this.output !== targetOutput)) {
      this.stop();
    }
    const wanted =
      this.audible &&
      (this.levels.rain > 0 ||
        this.levels.brown > 0 ||
        this.levels.pink > 0 ||
        this.levels.white > 0);
    if (!wanted) {
      if (this.master && this.context) {
        glide(this.master.gain, 0, this.context);
      }
      return;
    }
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
    const frames = Math.floor(context.sampleRate * NOISE_SECONDS);
    const buffer = context.createBuffer(2, frames, context.sampleRate);
    for (let ch = 0; ch < 2; ch++) {
      const data = buffer.getChannelData(ch);
      for (let i = 0; i < frames; i++) data[i] = Math.random() * 2 - 1;
    }
    const source = context.createBufferSource();
    source.buffer = buffer;
    source.loop = true;

    const master = context.createGain();
    master.gain.value = 0;
    master.connect(output);

    const makeGain = (): GainNode => {
      const g = context.createGain();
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

    const white = context.createGain();
    white.gain.value = 0.25;
    source.connect(white).connect(gains.white);

    source.connect(onePole(context, 0.995, 0.02)).connect(gains.brown);

    const pink = context.createGain();
    pink.gain.value = 0.11;
    source.connect(onePole(context, 0.99765, 0.099046)).connect(pink);
    source.connect(onePole(context, 0.963, 0.2965164)).connect(pink);
    source.connect(onePole(context, 0.57, 1.0526913)).connect(pink);
    const direct = context.createGain();
    direct.gain.value = 0.1848;
    source.connect(direct).connect(pink);
    pink.connect(gains.pink);

    const hiss = context.createBiquadFilter();
    hiss.type = "highpass";
    hiss.frequency.value = 700;
    hiss.Q.value = 0.5;
    const air = context.createBiquadFilter();
    air.type = "lowpass";
    air.frequency.value = 3_500;
    const wash = context.createBiquadFilter();
    wash.type = "bandpass";
    wash.frequency.value = 450;
    wash.Q.value = 0.6;
    const washLevel = context.createGain();
    washLevel.gain.value = 1.6;
    const rain = context.createGain();
    rain.gain.value = 0.4;
    source.connect(hiss).connect(air).connect(rain);
    source.connect(wash).connect(washLevel).connect(rain);

    const swell = context.createOscillator();
    swell.frequency.value = 0.11;
    const swellDepth = context.createGain();
    swellDepth.gain.value = 0.08;
    swell.connect(swellDepth).connect(rain.gain);
    rain.connect(gains.rain);

    source.start();
    swell.start();

    this.context = context;
    this.output = output;
    this.source = source;
    this.swell = swell;
    this.master = master;
    this.gains = gains;
  }
}
