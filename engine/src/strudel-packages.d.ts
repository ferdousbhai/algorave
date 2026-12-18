declare module "@strudel/core" {
  export interface StrudelLocation {
    start: number;
    end: number;
  }

  export interface StrudelHap {
    context?: {
      locations?: StrudelLocation[];
    };
    isActive?: (time: number) => boolean;
    value?:
      | number
      | string
      | boolean
      | null
      | {
          s?: number | string | null;
          bank?: number | string | null;
          gain?: number;
          orbit?: number | string;
        };
  }

  export interface StrudelQueryControls {
    _cps?: number;
    cyclist?: string;
  }

  export interface StrudelPattern {
    _fast: (factor: number) => StrudelPattern;
    queryArc: (
      begin: number,
      end: number,
      controls?: StrudelQueryControls,
    ) => StrudelHap[];
  }

  export interface StrudelRepl {
    scheduler: { cps: number; now: () => number };
    setPattern: (
      pattern: StrudelPattern,
      autostart?: boolean,
    ) => Promise<StrudelPattern>;
    stop: () => void;
  }

  export function evalScope(...modules: readonly object[]): Promise<void>;
  export function getCps(): number | undefined;
  export function getTime(): number;
  export const silence: StrudelPattern;
  export function signal(fn: (cycle: number) => number): StrudelPattern;
  export function xfade(
    from: StrudelPattern,
    position: StrudelPattern,
    to: StrudelPattern,
  ): StrudelPattern;
  export function register(
    name: "cpm",
    implementation: (
      cyclesPerMinute: number,
      pattern: StrudelPattern,
    ) => StrudelPattern,
  ): void;
  export function setTime(getTime: () => number): void;
  export const strudelScope: object;
}

declare module "@strudel/mini" {
  export function miniAllStrings(): void;
}

declare module "@strudel/tonal" {}

declare module "@strudel/webaudio" {
  import type { StrudelRepl } from "@strudel/core";

  export type StrudelSampleLeaf = string | readonly string[];
  export type StrudelSampleMap = Record<
    string,
    StrudelSampleLeaf | Readonly<Record<string, StrudelSampleLeaf>>
  >;
  export interface RegisteredSound {
    data?: object;
  }
  export interface WebaudioReplOptions {
    audioContext: AudioContext;
    onEvalError: (error: Error) => void;
  }

  export function aliasBank(
    aliases: Record<string, string | readonly string[]>,
  ): Promise<void>;
  export function getAudioContext(): AudioContext;
  export function setAudioContext(context: AudioContext | null): void;
  export function getSound(name: string): RegisteredSound | undefined;
  export function getSuperdoughAudioController(): {
    output: { destinationGain: GainNode };
  };
  export function setSuperdoughAudioController(controller: unknown): void;
  export function resetGlobalEffects(): void;
  export function initAudio(): Promise<void>;
  export function registerSynthSounds(): Promise<void>;
  export function registerZZFXSounds(): void;
  export function samples(
    source: StrudelSampleMap,
    baseUrl?: string,
  ): Promise<void>;
  export function soundAlias(original: string, alias: string): void;
  export const soundMap: { get(): Record<string, RegisteredSound> };
  export function webaudioRepl(options: WebaudioReplOptions): StrudelRepl;
}
