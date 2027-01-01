import {
  initStrudel,
  hush,
  scopeSource,
  getCps,
  getTime,
  register,
  aliasBank,
  getSound,
  getSuperdoughAudioController,
  initAudio,
  registerZZFXSounds,
  resetGlobalEffects,
  samples,
  setAudioContext,
  setSuperdoughAudioController,
  signal,
  silence,
  soundAlias,
  soundMap,
  xfade,
  type StrudelHap,
  type StrudelPattern,
  type StrudelRepl,
} from "./strudel-runtime";
import {
  createSafeStrudelScope,
  evaluateSafeStrudelExpression,
  isQueryablePattern,
  type SafeStrudelScope,
} from "./safe-strudel";
import {
  evaluateAndAuditPattern,
  orbitKeysFromHaps,
  type AuditPatternResult,
} from "./validation";
import {
  composeTransitionPattern,
  getTransitionStartCycle,
  resolveTransitionCycles,
  type TransitionStyle,
} from "./transitions";
import { createSpectrumSampler } from "./spectrum-levels";
import { AmbientMixer, type AmbientLevels } from "./ambient-layers";
import { clampMasterGain, createMasterBus, type MasterBus } from "./master-bus";
import { loadPinnedSamples } from "./pinned-samples";

declare global {
  interface Window {
    webkit?: {
      messageHandlers?: {
        algorave?: {
          postMessage: (payload: string) => void;
        };
      };
    };
    __algorave?: {
      command: (rawOrMsg: CommandMessage | string) => void;
    };
  }
}

type PlaybackState = "stopped" | "loading" | "playing" | "transitioning" | "error";

export interface CommandMessage {
  id: number;
  cmd: string;
  code?: string;
  style?: TransitionStyle;
  cycles?: number;
  ambient?: Partial<AmbientLevels>;
  gain?: number;
  visible?: boolean;
}

export interface ValidateAndPlayResult {
  ok: boolean;
  valid: boolean;
  problems?: string[];
  error?: string;
  playbackState?: PlaybackState;
  activeCode?: string;
  cycle?: number;
  cps?: number;
}

export interface EngineRuntimeHooks {
  repl?: StrudelRepl;
  safeScope?: SafeStrudelScope;
  evaluate?: (code: string) => StrudelPattern | null;
  hasSound?: (name: string) => boolean;
  availableSounds?: () => readonly string[];
  getTime?: () => number;
  getCps?: () => number;
  hush?: () => void;
  pruneOrbits?: (keep: ReadonlySet<string>) => void;
  post?: (event: Record<string, unknown>) => void;
  disableTimers?: boolean;
}

const VALIDATION_CYCLES = 4;
const SPECTRUM_BARS = 48;
const WAVEFORM_POINTS = 64;
const FRAME_INTERVAL_MS = 50;
const HIGHLIGHT_EVERY_N_FRAMES = 2;
const TRANSITION_POLL_MS = 50;
const WATCHDOG_INTERVAL_MS = 1000;
const WATCHDOG_STALL_TICKS = 3;
const RECOVERY_COOLDOWN_MS = 5000;

async function resumeWithin(ctx: AudioContext, timeoutMs: number): Promise<void> {
  if (ctx.state === "running" || ctx.state === "closed") return;
  let timer: ReturnType<typeof globalThis.setTimeout> | undefined;
  const deadline = new Promise<void>((resolve) => {
    timer = globalThis.setTimeout(resolve, timeoutMs);
  });
  try {
    await Promise.race([ctx.resume(), deadline]);
  } catch {
    // Ignore autoplay or headless audio sink errors; retried on play.
  } finally {
    if (timer !== undefined) globalThis.clearTimeout(timer);
  }
}

export class AlgoraveEngine {
  private readonly hooks: EngineRuntimeHooks;
  private audioCtx: AudioContext | null = null;
  private mediaDest: MediaStreamAudioDestinationNode | null = null;
  private mediaAudio: HTMLAudioElement | null = null;
  private repl: StrudelRepl | null = null;
  private safeScope: SafeStrudelScope | null = null;
  private masterBus: MasterBus | null = null;
  private analyser: AnalyserNode | null = null;
  private activePattern: StrudelPattern | null = null;
  private activeCode = "";
  private playbackState: PlaybackState = "stopped";
  private lastError: string | null = null;
  private masterGain = 0.9;
  private samplesLoaded = false;
  private initPromise: Promise<void> | null = null;
  private operationId = 0;
  private playQueue: Promise<void> = Promise.resolve();
  private cancelCycleWait: (() => void) | null = null;
  private visible = true;
  private frameTimer: ReturnType<typeof globalThis.setInterval> | null = null;
  private frameCounter = 0;
  private lastRanges: [number, number][] = [];
  private watchdogTimer: ReturnType<typeof globalThis.setInterval> | null = null;
  private lastWatchdogTime = -1;
  private stalledTicks = 0;
  private recovering = false;
  private lastRecoveryAt = 0;
  private ambient = new AmbientMixer();

  private bins = new Uint8Array(0);
  private timeData = new Uint8Array(0);
  private sampleSpectrum = createSpectrumSampler(1, SPECTRUM_BARS);
  private sampledBinCount = 1;

  constructor(hooks: EngineRuntimeHooks = {}) {
    this.hooks = hooks;
    if (hooks.repl) this.repl = hooks.repl;
    if (hooks.safeScope) this.safeScope = hooks.safeScope;
  }

  private currentCycle(): number {
    if (this.hooks.getTime) {
      const c = this.hooks.getTime();
      return Number.isFinite(c) ? c : 0;
    }
    if (!this.repl) return 0;
    const c = getTime();
    return Number.isFinite(c) ? c : 0;
  }

  private currentCps(): number {
    if (this.hooks.getCps) {
      const s = this.hooks.getCps();
      return Number.isFinite(s) && s > 0 ? s : 0.5;
    }
    if (!this.repl) return 0.5;
    const s = Number(getCps());
    return Number.isFinite(s) && s > 0 ? s : 0.5;
  }

  post(event: Record<string, unknown>): void {
    if (this.hooks.post) {
      this.hooks.post(event);
      return;
    }
    const handler =
      typeof window !== "undefined" ? window.webkit?.messageHandlers?.algorave : undefined;
    if (handler) {
      handler.postMessage(JSON.stringify(event));
    }
  }

  emitState(): void {
    const cycle = this.currentCycle();
    const cps = this.currentCps();
    this.post({
      type: "state",
      playbackState: this.playbackState,
      activeCode: this.activeCode,
      error: this.lastError,
      cycle,
      cps,
      samplesLoaded: this.samplesLoaded,
    });
  }

  async ensureInitialized(): Promise<void> {
    if (this.hooks.repl && (this.hooks.safeScope || this.hooks.evaluate)) {
      return;
    }
    if (this.repl && this.safeScope && this.audioCtx && this.audioCtx.state !== "closed") {
      await resumeWithin(this.audioCtx, 800);
      return;
    }
    if (this.initPromise) return this.initPromise;

    this.initPromise = (async () => {
      const ctx = new AudioContext();
      this.audioCtx = ctx;
      await resumeWithin(ctx, 500);

      const repl = await initStrudel({
        audioContext: ctx,
        onEvalError: (err) => {
          this.lastError = err.message;
          this.emitState();
        },
        prebake: async () => {
          registerZZFXSounds();
          try {
            const origin =
              window.location.origin && window.location.origin !== "null"
                ? window.location.origin
                : "algorave://app";
            this.samplesLoaded = await loadPinnedSamples(
              { samples, aliasBank },
              origin,
            );
          } catch (err) {
            console.warn("[Algorave] Pinned samples unavailable; synths ready.", err);
            this.samplesLoaded = false;
          }
          // Dirt-Samples uses ho/cp/rm whereas banks and skills use oh/clap/rim.
          soundAlias("ho", "oh");
          soundAlias("cp", "clap");
          soundAlias("rm", "rim");
        },
      });

      register("cpm", (cyclesPerMinute, pattern) => {
        const cpm = Number(cyclesPerMinute);
        const schedulerCps = Number(repl.scheduler.cps);
        if (!Number.isFinite(cpm) || !Number.isFinite(schedulerCps) || schedulerCps <= 0) {
          throw new Error(".cpm() requires a finite tempo and a running scheduler.");
        }
        return pattern._fast(cpm / 60 / schedulerCps);
      });

      await initAudio();

      try {
        const controller = getSuperdoughAudioController();
        let sink: AudioNode = ctx.destination;
        // WebKitGTK + PipeWire DSP sinks can report destination.maxChannelCount === 0,
        // causing AudioDestinationGStreamer to emit silence; route through a
        // MediaStreamAudioDestinationNode -> <audio> element instead so GStreamer's
        // media player pipeline outputs real stereo audio with zero double-playback.
        if (
          ctx.destination.maxChannelCount < 1 &&
          typeof ctx.createMediaStreamDestination === "function" &&
          typeof document !== "undefined"
        ) {
          const mediaDest = ctx.createMediaStreamDestination();
          sink = mediaDest;
          const audioEl = document.createElement("audio");
          audioEl.autoplay = true;
          audioEl.srcObject = mediaDest.stream;
          document.body?.appendChild(audioEl);
          this.mediaDest = mediaDest;
          this.mediaAudio = audioEl;
        }

        let tapNode: AudioNode = controller.output.destinationGain;
        try {
          const masterBus = createMasterBus(ctx, this.masterGain);
          try {
            controller.output.destinationGain.disconnect(ctx.destination);
          } catch {
            // Already disconnected.
          }
          controller.output.destinationGain.gain.value = 1;
          controller.output.destinationGain.connect(masterBus.input);
          masterBus.output.connect(sink);
          this.masterBus = masterBus;
          tapNode = masterBus.output;
        } catch (busErr) {
          console.warn("[Algorave] Master bus unavailable; using direct output:", busErr);
          controller.output.destinationGain.gain.value = this.masterGain;
          if (sink !== ctx.destination) {
            try {
              controller.output.destinationGain.disconnect(ctx.destination);
            } catch {
              // Already disconnected.
            }
            controller.output.destinationGain.connect(sink);
          }
        }

        const analyser = ctx.createAnalyser();
        analyser.fftSize = 2048;
        analyser.smoothingTimeConstant = 0.72;
        tapNode.connect(analyser);
        this.analyser = analyser;
      } catch (err) {
        console.warn("[Algorave] Output routing setup unavailable:", err);
      }

      this.repl = repl;
      this.safeScope = createSafeStrudelScope(scopeSource());

      this.post({
        type: "ready",
        soundsCount: Object.keys(soundMap.get()).length,
        samplesLoaded: this.samplesLoaded,
        audioState: ctx.state,
      });
    })();

    try {
      await this.initPromise;
    } catch (err) {
      this.initPromise = null;
      throw err;
    }
  }

  private interpret(code: string): StrudelPattern | null {
    if (this.hooks.evaluate) {
      return this.hooks.evaluate(code);
    }
    if (!this.safeScope) throw new Error("Audio engine is not initialized.");
    const pattern = evaluateSafeStrudelExpression(code, this.safeScope);
    return isQueryablePattern<StrudelPattern>(pattern) ? pattern : null;
  }

  private evaluateAndAudit(code: string): AuditPatternResult<StrudelPattern> {
    const hasSound = this.hooks.hasSound ?? ((name: string) => getSound(name) != null);
    const availableSounds =
      this.hooks.availableSounds ?? (() => Object.keys(soundMap.get()));
    return evaluateAndAuditPattern(
      code,
      (src) => this.interpret(src),
      hasSound,
      availableSounds,
      VALIDATION_CYCLES,
    );
  }

  async validate(code: string): Promise<{ ok: boolean; problems: string[] }> {
    await this.ensureInitialized();
    const audited = this.evaluateAndAudit(code);
    return audited.ok ? { ok: true, problems: [] } : { ok: false, problems: audited.problems };
  }

  async validateAndPlay(
    code: string,
    style: TransitionStyle = "cut",
    cycles?: number,
  ): Promise<ValidateAndPlayResult> {
    await this.ensureInitialized();
    // Evaluate, audit sounds, and compute active orbit keys in a single pass BEFORE
    // mutating playback state or cancelling any active transition.
    const audited = this.evaluateAndAudit(code);
    if (!audited.ok) {
      return { ok: false, valid: false, problems: audited.problems };
    }
    if (style === "blend" || style === "handoff") {
      try {
        resolveTransitionCycles(style, cycles);
      } catch (err) {
        const message = err instanceof Error ? err.message : String(err);
        return { ok: false, valid: false, problems: [message] };
      }
    }
    const played = await this.runPlayback(code, style, cycles, {
      pattern: audited.pattern,
      orbitKeys: audited.orbitKeys,
    });
    if (!played.ok) {
      return { ok: false, valid: true, error: played.error };
    }
    return {
      ok: true,
      valid: true,
      problems: [],
      playbackState: this.playbackState,
      activeCode: this.activeCode,
      cycle: this.currentCycle(),
      cps: this.currentCps(),
    };
  }

  private waitForTurn(): Promise<() => void> {
    let release = () => {};
    const turn = new Promise<void>((resolve) => {
      release = resolve;
    });
    const prev = this.playQueue;
    this.playQueue = turn;
    return prev.then(() => release);
  }

  private cancelWait(): void {
    this.cancelCycleWait?.();
    this.cancelCycleWait = null;
  }

  private waitForCycle(targetCycle: number, op: number): Promise<boolean> {
    return new Promise((resolve) => {
      let timerId: ReturnType<typeof globalThis.setTimeout> | undefined;
      let deadlineId: ReturnType<typeof globalThis.setTimeout> | undefined;
      let settled = false;

      const finish = (ok: boolean) => {
        if (settled) return;
        settled = true;
        if (timerId !== undefined) globalThis.clearTimeout(timerId);
        if (deadlineId !== undefined) globalThis.clearTimeout(deadlineId);
        if (this.cancelCycleWait === cancel) this.cancelCycleWait = null;
        resolve(ok);
      };

      const cancel = () => finish(false);
      this.cancelCycleWait = cancel;

      const cps = Math.max(0.1, this.currentCps());
      const remaining = Math.max(0, targetCycle - this.currentCycle());
      const expectedMs = (remaining / cps) * 1000;
      // Web/HTML timers use a 32-bit signed integer millisecond delay (2^31 - 1);
      // larger delays overflow to 1 ms in browsers and WebKit.
      const MAX_SETTIMEOUT_MS = 2_147_483_647;
      const deadlineMs = Math.min(MAX_SETTIMEOUT_MS, Math.max(20_000, expectedMs * 2 + 8_000));
      deadlineId = globalThis.setTimeout(() => finish(true), deadlineMs);

      const poll = () => {
        if (op !== this.operationId) {
          finish(false);
          return;
        }
        if (this.currentCycle() >= targetCycle) {
          finish(true);
          return;
        }
        timerId = globalThis.setTimeout(poll, TRANSITION_POLL_MS);
      };
      poll();
    });
  }

  async play(
    code: string,
    style: TransitionStyle = "cut",
    cycles?: number,
  ): Promise<{ ok: boolean; error?: string }> {
    return this.runPlayback(code, style, cycles, null);
  }

  private async runPlayback(
    code: string,
    style: TransitionStyle,
    cycles: number | undefined,
    preAudited: { pattern: StrudelPattern; orbitKeys: Set<string> } | null,
  ): Promise<{ ok: boolean; error?: string }> {
    const op = ++this.operationId;
    this.cancelWait();
    const shouldTransition =
      style !== "cut" &&
      this.playbackState === "playing" &&
      (this.activePattern !== null || this.activeCode.trim().length > 0);
    const fromPattern = this.activePattern;
    const fromCode = this.activeCode;
    this.playbackState = shouldTransition ? "transitioning" : "loading";
    this.lastError = null;
    this.emitState();

    const release = await this.waitForTurn();
    try {
      if (op !== this.operationId) return { ok: false, error: "Cancelled" };
      await this.ensureInitialized();
      if (op !== this.operationId) return { ok: false, error: "Cancelled" };
      if (this.audioCtx && this.audioCtx.state !== "running") {
        await resumeWithin(this.audioCtx, 2_000);
      }
      if (this.mediaAudio && this.mediaAudio.paused) {
        void this.mediaAudio.play().catch(() => {});
      }
      if (!this.repl) {
        return { ok: false, error: "Strudel REPL is not ready." };
      }

      const candidate = preAudited ? preAudited.pattern : this.interpret(code);
      if (!candidate) {
        throw new Error("Pattern did not produce a playable Strudel expression.");
      }
      const orbitKeys = preAudited ? preAudited.orbitKeys : activeOrbitKeys(candidate);

      if (shouldTransition && (style === "blend" || style === "handoff")) {
        const durationCycles = resolveTransitionCycles(style, cycles);
        const startCycle = getTransitionStartCycle(this.currentCycle());
        const transitionPattern = composeTransitionPattern(
          fromPattern,
          fromCode,
          candidate,
          code,
          startCycle,
          durationCycles,
          style,
          { xfade, signal, silence },
          (src) => this.interpret(src),
        );
        if (transitionPattern) {
          await this.repl.setPattern(transitionPattern, true);
          this.activePattern = transitionPattern;
          this.ambient.setAudible(true, this.audioCtx, this.mediaDest);
          this.startTelemetry();
          this.startWatchdog();
          const reached = await this.waitForCycle(startCycle + durationCycles, op);
          if (!reached || op !== this.operationId) {
            return { ok: false, error: "Cancelled" };
          }
        }
      }

      if (!shouldTransition) {
        this.pruneOrbits(orbitKeys);
      }
      await this.repl.setPattern(candidate, true);
      if (op !== this.operationId) return { ok: false, error: "Cancelled" };
      if (shouldTransition) {
        this.pruneOrbits(orbitKeys);
      }
      this.activePattern = candidate;
      this.activeCode = code;
      this.playbackState = "playing";
      this.lastError = null;
      this.ambient.setAudible(true, this.audioCtx, this.mediaDest);
      this.startTelemetry();
      this.startWatchdog();
      this.emitState();
      return { ok: true };
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      if (shouldTransition && (fromPattern !== null || fromCode)) {
        this.activePattern = fromPattern;
        this.playbackState = "playing";
        this.lastError = message;
      } else {
        (this.hooks.hush ?? hush)();
        this.activePattern = null;
        this.playbackState = "error";
        this.lastError = message;
        this.ambient.setAudible(false, this.audioCtx, this.mediaDest);
        this.stopTelemetry();
        this.stopWatchdog();
      }
      this.emitState();
      return { ok: false, error: message };
    } finally {
      release();
    }
  }

  stop(): void {
    ++this.operationId;
    this.cancelWait();
    (this.hooks.hush ?? hush)();
    this.pruneOrbits(new Set());
    this.activePattern = null;
    this.playbackState = "stopped";
    this.lastError = null;
    this.ambient.setAudible(false, this.audioCtx, this.mediaDest);
    // Keep the MediaStream <audio> element live rather than calling pause(), because
    // pausing WebKitGTK's live playbin drifts its clock relative to MediaStreamAudioDestinationNode.
    this.stopTelemetry();
    this.stopWatchdog();
    this.emitState();
  }

  /** Disconnect unused Superdough orbits so ConvolverNode reverb threads never accumulate across long DJ sets. */
  private pruneOrbits(keep: ReadonlySet<string>): void {
    if (this.hooks.pruneOrbits) {
      this.hooks.pruneOrbits(keep);
      return;
    }
    try {
      const controller = getSuperdoughAudioController() as unknown as {
        nodes?: Record<string, { disconnect?: () => void }>;
        buses?: Record<string, { disconnect?: () => void }>;
      };
      if (controller?.nodes) {
        for (const [key, orbit] of Object.entries(controller.nodes)) {
          if (!keep.has(key)) {
            orbit?.disconnect?.();
            delete controller.nodes[key];
          }
        }
      }
      if (keep.size === 0 && controller?.buses) {
        for (const [key, bus] of Object.entries(controller.buses)) {
          bus?.disconnect?.();
          delete controller.buses[key];
        }
      }
    } catch {
      // Controller not initialized yet.
    }
  }

  setAmbient(levels: Partial<AmbientLevels>): void {
    this.ambient.setLevels(levels, this.audioCtx, this.mediaDest);
  }

  setMasterGain(gain: number): void {
    const clamped = clampMasterGain(gain);
    this.masterGain = clamped;
    if (this.masterBus) {
      this.masterBus.setGain(clamped);
      return;
    }
    try {
      const dest = getSuperdoughAudioController().output.destinationGain;
      if (this.audioCtx) {
        dest.gain.setTargetAtTime(clamped, this.audioCtx.currentTime, 0.05);
      } else {
        dest.gain.value = clamped;
      }
    } catch {
      // Engine not initialized yet; applied at init.
    }
  }

  setVisible(visible: boolean): void {
    this.visible = visible;
    if (!visible) {
      this.stopTelemetry();
    } else if (this.playbackState === "playing" || this.playbackState === "transitioning") {
      this.startTelemetry();
    }
  }

  private startTelemetry(): void {
    if (this.hooks.disableTimers || !this.visible || this.frameTimer !== null) return;
    this.frameTimer = globalThis.setInterval(() => this.emitFrame(), FRAME_INTERVAL_MS);
  }

  private stopTelemetry(): void {
    if (this.frameTimer !== null) {
      globalThis.clearInterval(this.frameTimer);
      this.frameTimer = null;
    }
    this.frameCounter = 0;
    this.lastRanges = [];
  }

  private startWatchdog(): void {
    if (this.hooks.disableTimers) return;
    this.lastWatchdogTime = this.audioCtx?.currentTime ?? -1;
    this.stalledTicks = 0;
    if (this.watchdogTimer !== null) return;
    this.watchdogTimer = globalThis.setInterval(() => {
      void this.checkAudioClock();
    }, WATCHDOG_INTERVAL_MS);
  }

  private stopWatchdog(): void {
    if (this.watchdogTimer !== null) {
      globalThis.clearInterval(this.watchdogTimer);
      this.watchdogTimer = null;
    }
    this.lastWatchdogTime = -1;
    this.stalledTicks = 0;
  }

  /** Detect frozen WebKitGTK AudioContext clocks (e.g. after screen lock or DPMS sleep) and self-heal. */
  private async checkAudioClock(): Promise<void> {
    const active =
      this.playbackState === "playing" || this.playbackState === "transitioning";
    if (!active) {
      this.stopWatchdog();
      return;
    }
    if (this.recovering || !this.audioCtx) return;

    const now = this.audioCtx.currentTime;
    const running = this.audioCtx.state === "running";
    if (running && now > this.lastWatchdogTime + 0.001) {
      this.lastWatchdogTime = now;
      this.stalledTicks = 0;
      if (this.mediaAudio && (this.mediaAudio.paused || this.mediaAudio.ended)) {
        if (this.mediaDest) this.mediaAudio.srcObject = this.mediaDest.stream;
        void this.mediaAudio.play().catch(() => {});
      }
      return;
    }

    this.stalledTicks++;
    if (this.stalledTicks === 1) {
      void this.audioCtx.resume().catch(() => {});
      if (this.mediaAudio) {
        if (this.mediaAudio.ended && this.mediaDest) {
          this.mediaAudio.srcObject = this.mediaDest.stream;
        }
        void this.mediaAudio.play().catch(() => {});
      }
      return;
    }

    if (
      this.stalledTicks >= WATCHDOG_STALL_TICKS &&
      Date.now() - this.lastRecoveryAt >= RECOVERY_COOLDOWN_MS
    ) {
      await this.recoverAudioContext();
    }
  }

  private async teardownAudioGraph(): Promise<void> {
    hush();
    this.ambient.stop();
    if (this.mediaAudio) {
      try {
        this.mediaAudio.pause();
        this.mediaAudio.srcObject = null;
        this.mediaAudio.remove();
      } catch {
        // Ignore teardown errors.
      }
      this.mediaAudio = null;
    }
    this.masterBus?.disconnect();
    this.masterBus = null;
    this.mediaDest = null;
    this.analyser = null;
    if (this.audioCtx && this.audioCtx.state !== "closed") {
      await this.audioCtx.close().catch(() => {});
    }
    this.audioCtx = null;
    this.repl = null;
    this.initPromise = null;
    try {
      setSuperdoughAudioController(null);
      setAudioContext(null);
      resetGlobalEffects();
    } catch {
      // Ignore superdough reset errors.
    }
  }

  private async recoverAudioContext(): Promise<void> {
    if (this.recovering) return;
    this.recovering = true;
    this.lastRecoveryAt = Date.now();
    this.stalledTicks = 0;
    const resumeCode = this.activeCode;
    const wasActive =
      this.playbackState === "playing" || this.playbackState === "transitioning";
    try {
      await this.teardownAudioGraph();
      await this.ensureInitialized();
      if (this.audioCtx && this.audioCtx.state !== "running") {
        await resumeWithin(this.audioCtx, 2_000);
      }
      if (this.mediaAudio && this.mediaAudio.paused) {
        void this.mediaAudio.play().catch(() => {});
      }
      if (wasActive && resumeCode.trim() && this.repl) {
        const candidate = this.interpret(resumeCode);
        if (candidate) {
          await this.repl.setPattern(candidate, true);
          this.activePattern = candidate;
          this.playbackState = "playing";
          this.ambient.setAudible(true, this.audioCtx, this.mediaDest);
          this.lastWatchdogTime = this.audioCtx?.currentTime ?? -1;
          this.emitState();
        }
      }
    } catch (err) {
      console.warn("[Algorave] Audio context recovery failed:", err);
    } finally {
      this.recovering = false;
    }
  }

  onVisibilityChange(): void {
    if (typeof document !== "undefined" && !document.hidden) {
      const active =
        this.playbackState === "playing" || this.playbackState === "transitioning";
      if (active) {
        void this.checkAudioClock();
      }
    }
  }

  private emitFrame(): void {
    if (!this.visible || (typeof document !== "undefined" && document.hidden)) return;
    const active =
      this.playbackState === "playing" || this.playbackState === "transitioning";
    if (!active) {
      this.stopTelemetry();
      return;
    }

    let spectrum: number[] = [];
    let waveform: number[] = [];
    let rms = 0;

    if (this.analyser) {
      const binCount = this.analyser.frequencyBinCount;
      if (this.bins.length !== binCount) {
        this.bins = new Uint8Array(binCount);
        this.timeData = new Uint8Array(this.analyser.fftSize);
      }
      if (this.sampledBinCount !== binCount) {
        this.sampledBinCount = binCount;
        this.sampleSpectrum = createSpectrumSampler(binCount, SPECTRUM_BARS);
      }
      this.analyser.getByteFrequencyData(this.bins);
      this.analyser.getByteTimeDomainData(this.timeData);
      spectrum = this.sampleSpectrum(this.bins);

      waveform = new Array<number>(WAVEFORM_POINTS);
      const stride = Math.max(1, Math.floor(this.timeData.length / WAVEFORM_POINTS));
      let sumSq = 0;
      for (let i = 0; i < WAVEFORM_POINTS; i++) {
        const sample = this.timeData[i * stride] ?? 128;
        waveform[i] = sample;
        const centered = (sample - 128) / 128;
        sumSq += centered * centered;
      }
      rms = Math.sqrt(sumSq / WAVEFORM_POINTS);
    }

    const cycle = getTime();
    const cps = Number(getCps()) || 0.5;
    if (this.activePattern && this.playbackState === "playing") {
      if (this.frameCounter % HIGHLIGHT_EVERY_N_FRAMES === 0) {
        try {
          const haps = this.activePattern
            .queryArc(cycle, cycle + 0.005, { _cps: cps, cyclist: "algorave-highlight" })
            .filter((hap) => hap.isActive?.(cycle));
          this.lastRanges = sourceRangesFromHaps(haps);
        } catch {
          this.lastRanges = [];
        }
      }
    } else {
      this.lastRanges = [];
    }
    this.frameCounter++;

    this.post({
      type: "frame",
      spectrum,
      waveform,
      rms,
      cycle,
      cps,
      ranges: this.lastRanges,
    });
  }

  async handleCommand(msg: CommandMessage): Promise<void> {
    const reply = (ok: boolean, data?: unknown, error?: string) => {
      this.post({ type: "reply", id: msg.id, ok, data, error });
    };
    try {
      switch (msg.cmd) {
        case "init":
          await this.ensureInitialized();
          reply(true, {
            soundsCount: Object.keys(soundMap.get()).length,
            samplesLoaded: this.samplesLoaded,
          });
          break;
        case "validate": {
          const result = await this.validate(msg.code ?? "");
          reply(true, result);
          break;
        }
        case "validate_and_play": {
          const result = await this.validateAndPlay(
            msg.code ?? "",
            msg.style ?? "cut",
            msg.cycles,
          );
          if (!result.valid) {
            reply(true, result);
          } else {
            reply(result.ok, result, result.error);
          }
          break;
        }
        case "play": {
          const result = await this.play(
            msg.code ?? "",
            msg.style ?? "cut",
            msg.cycles,
          );
          reply(result.ok, result, result.error);
          break;
        }
        case "stop":
          this.stop();
          reply(true, { stopped: true });
          break;
        case "set_ambient":
          this.setAmbient(msg.ambient ?? {});
          reply(true, { ok: true });
          break;
        case "set_master_gain":
          this.setMasterGain(msg.gain ?? 0.9);
          reply(true, { ok: true });
          break;
        case "set_visible":
          this.setVisible(msg.visible ?? true);
          reply(true, { ok: true });
          break;
        case "list_sounds":
          await this.ensureInitialized();
          reply(true, { sounds: Object.keys(soundMap.get()).sort() });
          break;
        default:
          reply(false, undefined, `Unknown command: ${msg.cmd}`);
      }
    } catch (err) {
      reply(false, undefined, err instanceof Error ? err.message : String(err));
    }
  }
}

function activeOrbitKeys(pattern: StrudelPattern): Set<string> {
  try {
    return orbitKeysFromHaps(pattern.queryArc(0, VALIDATION_CYCLES));
  } catch {
    // Keep all existing orbits if inspection fails.
    return new Set(["0", "1", "2", "3", "4", "5", "6", "7"]);
  }
}

function sourceRangesFromHaps(haps: readonly StrudelHap[]): [number, number][] {
  const seen = new Set<string>();
  const ranges: [number, number][] = [];
  for (const hap of haps) {
    for (const loc of hap.context?.locations ?? []) {
      const key = `${loc.start}:${loc.end}`;
      if (seen.has(key)) continue;
      seen.add(key);
      ranges.push([loc.start, loc.end]);
    }
  }
  return ranges;
}

if (typeof window !== "undefined" && typeof document !== "undefined") {
  const engine = new AlgoraveEngine();

  window.__algorave = {
    command(rawOrMsg: CommandMessage | string) {
      try {
        const msg =
          typeof rawOrMsg === "string"
            ? (JSON.parse(rawOrMsg) as CommandMessage)
            : rawOrMsg;
        void engine.handleCommand(msg);
      } catch (err) {
        engine.post({
          type: "error",
          error: err instanceof Error ? err.message : String(err),
        });
      }
    },
  };

  window.addEventListener("error", (ev) => {
    engine.post({ type: "error", error: ev.message || "Audio engine script error" });
  });
  window.addEventListener("unhandledrejection", (ev) => {
    const reason = ev.reason instanceof Error ? ev.reason.message : String(ev.reason);
    engine.post({ type: "error", error: reason });
  });
  document.addEventListener("visibilitychange", () => {
    engine.onVisibilityChange();
  });

  // Boot audio & sound registry eagerly on page load (media-playback-requires-user-gesture=false).
  void engine.ensureInitialized().catch((err) => {
    engine.post({
      type: "error",
      error: err instanceof Error ? err.message : String(err),
    });
  });
}
