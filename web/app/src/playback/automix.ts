/**
 * Web & Desktop Automix DSP curves and Web Audio DJ filter rig.
 *
 * Mirrors AURA Android's MixAnalysis + LastWave's MixCurve/DeckEqStage:
 * - Equal-power blend with summed-amplitude headroom cap (1.4 with bass swap, 1.2 otherwise)
 * - Smoothstep high-pass bass swap (10 Hz <-> 140 Hz)
 * - Smoothstep low-pass treble tame (20 kHz <-> 3.8 kHz)
 * - Real-time RMS silence/fade-out detection via AnalyserNode
 */

export const BASS_OPEN_HZ = 10;
export const BASS_CUT_HZ = 140;
export const TREBLE_OPEN_HZ = 20_000;
export const TREBLE_TAME_HZ = 3_800;

function clamp01(v: number): number {
  return v < 0 ? 0 : v > 1 ? 1 : v;
}

function smoothstep(a: number, b: number, x: number): number {
  const t = clamp01((x - a) / (b - a));
  return t * t * (3 - 2 * t);
}

/** Equal-power gains with summed-amplitude headroom cap to prevent midpoint clipping. */
export function automixGains(progress: number, bassSwap = true): { out: number; inc: number } {
  const t = clamp01(progress);
  const out = Math.cos((t * Math.PI) / 2);
  const inc = Math.sin((t * Math.PI) / 2);
  const cap = bassSwap ? 1.4 : 1.2;
  const sum = out + inc;
  const trim = sum > cap ? cap / sum : 1;
  return { out: out * trim, inc: inc * trim };
}

/** Bass-swap high-pass frequencies (Hz) for outgoing and incoming decks. */
export function automixBassCuts(progress: number, swapAt = 0.5, width = 0.25): { outHz: number; incHz: number } {
  const t = clamp01(progress);
  const w = smoothstep(swapAt - width / 2, swapAt + width / 2, t);
  return {
    outHz: w <= 0.02 ? BASS_OPEN_HZ : BASS_OPEN_HZ + (BASS_CUT_HZ - BASS_OPEN_HZ) * w,
    incHz: w >= 0.98 ? BASS_OPEN_HZ : BASS_OPEN_HZ + (BASS_CUT_HZ - BASS_OPEN_HZ) * (1 - w),
  };
}

/** Gentle treble-tame low-pass frequencies (Hz) so hi-hats and bright vocals don't clash. */
export function automixTrebleCuts(progress: number, swapAt = 0.5, width = 0.5): { outHz: number; incHz: number } {
  const t = clamp01(progress);
  const w = smoothstep(Math.max(0, swapAt - width / 2), Math.min(1, swapAt + width / 2), t);
  return {
    outHz: w <= 0.02 ? TREBLE_OPEN_HZ : TREBLE_OPEN_HZ - (TREBLE_OPEN_HZ - TREBLE_TAME_HZ) * w,
    incHz: w >= 0.98 ? TREBLE_OPEN_HZ : TREBLE_TAME_HZ + (TREBLE_OPEN_HZ - TREBLE_TAME_HZ) * w,
  };
}

interface DeckNodes {
  hp: BiquadFilterNode;
  lp: BiquadFilterNode;
  analyser: AnalyserNode;
  buf: Float32Array<ArrayBuffer>;
}

let sharedCtx: AudioContext | null = null;
const deckNodes = new WeakMap<HTMLAudioElement, DeckNodes>();

function ensureContext(): AudioContext | null {
  if (typeof window === 'undefined') return null;
  const Ctx = window.AudioContext || (window as unknown as { webkitAudioContext?: typeof AudioContext }).webkitAudioContext;
  if (!Ctx) return null;
  if (!sharedCtx) {
    sharedCtx = new Ctx();
  }
  if (sharedCtx.state === 'suspended') {
    void sharedCtx.resume().catch(() => {});
  }
  return sharedCtx;
}

/** Attaches the Web Audio DJ filter chain to [audio] if CORS allows it. */
export function ensureDeckFilters(audio: HTMLAudioElement): DeckNodes | null {
  const existing = deckNodes.get(audio);
  if (existing) {
    if (sharedCtx?.state === 'suspended') void sharedCtx.resume().catch(() => {});
    return existing;
  }
  // Never attach MediaElementAudioSourceNode to non-CORS elements (Web Audio outputs silence).
  if (audio.crossOrigin !== 'anonymous') return null;
  const ctx = ensureContext();
  if (!ctx) return null;
  try {
    const src = ctx.createMediaElementSource(audio);
    const hp = ctx.createBiquadFilter();
    hp.type = 'highpass';
    hp.Q.value = 0.7071;
    hp.frequency.value = BASS_OPEN_HZ;

    const lp = ctx.createBiquadFilter();
    lp.type = 'lowpass';
    lp.Q.value = 0.7071;
    lp.frequency.value = TREBLE_OPEN_HZ;

    const analyser = ctx.createAnalyser();
    analyser.fftSize = 1024;
    const buf = new Float32Array(new ArrayBuffer(analyser.fftSize * 4));

    src.connect(hp);
    hp.connect(lp);
    lp.connect(analyser);
    analyser.connect(ctx.destination);

    const nodes: DeckNodes = { hp, lp, analyser, buf };
    deckNodes.set(audio, nodes);
    return nodes;
  } catch {
    return null;
  }
}

export function setDeckFilters(audio: HTMLAudioElement, lowCutHz: number, highCutHz: number): void {
  const native = audio as unknown as { isDesktopAudio?: boolean; isNativeActive?: boolean; setNativeFilters?: (lp: number, hp: number) => void };
  if (native?.isDesktopAudio && native.isNativeActive) {
    native.setNativeFilters?.(lowCutHz, highCutHz);
    return;
  }
  const nodes = ensureDeckFilters(audio);
  if (!nodes || !sharedCtx) return;
  const now = sharedCtx.currentTime;
  nodes.hp.frequency.setTargetAtTime(Math.max(BASS_OPEN_HZ, Math.min(lowCutHz, 500)), now, 0.03);
  nodes.lp.frequency.setTargetAtTime(Math.max(1_000, Math.min(highCutHz, TREBLE_OPEN_HZ)), now, 0.03);
}

export function resetDeckFilters(audio: HTMLAudioElement): void {
  const native = audio as unknown as { isDesktopAudio?: boolean; isNativeActive?: boolean; resetNativeFilters?: () => void };
  if (native?.isDesktopAudio && native.isNativeActive) {
    native.resetNativeFilters?.();
    return;
  }
  const nodes = deckNodes.get(audio);
  if (!nodes || !sharedCtx) return;
  const now = sharedCtx.currentTime;
  nodes.hp.frequency.setTargetAtTime(BASS_OPEN_HZ, now, 0.02);
  nodes.lp.frequency.setTargetAtTime(TREBLE_OPEN_HZ, now, 0.02);
}

/** Measures current deck RMS level in dBFS (-100..0), or null if Web Audio isn't attached. */
export function measureDeckRmsDb(audio: HTMLAudioElement): number | null {
  const native = audio as unknown as { isDesktopAudio?: boolean; isNativeActive?: boolean; measureNativeRmsDb?: () => number | null };
  if (native?.isDesktopAudio && native.isNativeActive) {
    return native.measureNativeRmsDb?.() ?? null;
  }
  const nodes = deckNodes.get(audio);
  if (!nodes) return null;
  nodes.analyser.getFloatTimeDomainData(nodes.buf);
  let sumSq = 0;
  for (let i = 0; i < nodes.buf.length; i++) {
    const s = nodes.buf[i]!;
    sumSq += s * s;
  }
  const rms = Math.sqrt(sumSq / nodes.buf.length);
  if (rms <= 1e-5) return -100;
  return 20 * Math.log10(rms);
}
