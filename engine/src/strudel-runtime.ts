/// <reference path="./strudel-packages.d.ts" />

import * as core from "@strudel/core";
import * as mini from "@strudel/mini";
import * as tonal from "@strudel/tonal";
import * as webaudio from "@strudel/webaudio";
import type { StrudelRepl } from "@strudel/core";

export type { StrudelHap, StrudelPattern, StrudelRepl } from "@strudel/core";

export interface InitStrudelOptions {
  audioContext: AudioContext;
  onEvalError: (error: Error) => void;
  prebake: () => Promise<void>;
}

let activeRepl: StrudelRepl | null = null;

export async function initStrudel(
  options: InitStrudelOptions,
): Promise<StrudelRepl> {
  mini.miniAllStrings();
  const repl = webaudio.webaudioRepl({
    audioContext: options.audioContext,
    onEvalError: options.onEvalError,
  });
  activeRepl = repl;
  core.setTime(() => repl.scheduler.now());
  await Promise.all([
    core.evalScope(core.evalScope, core, mini, tonal, webaudio),
    webaudio.registerSynthSounds(),
  ]);
  await options.prebake();
  return repl;
}

export function hush(): void {
  activeRepl?.stop();
}

export function scopeSource() {
  return { ...core, ...mini, ...tonal, ...webaudio, ...core.strudelScope };
}

export const { getCps, getTime, register, signal, silence, xfade } = core;
export const {
  aliasBank,
  getAudioContext,
  getSound,
  getSuperdoughAudioController,
  initAudio,
  registerZZFXSounds,
  resetGlobalEffects,
  samples,
  setAudioContext,
  setSuperdoughAudioController,
  soundAlias,
  soundMap,
} = webaudio;
