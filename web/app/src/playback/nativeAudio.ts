import { callDesktopAudio } from '@/extension/tauriBridge';

export interface NativeAudioSnapshot {
  deck: number;
  loadId: number;
  status: 'idle' | 'buffering' | 'playing' | 'paused' | 'ended' | 'error';
  currentTime: number;
  duration: number;
  rmsDb: number;
  paused: boolean;
  ended: boolean;
  readyState: number;
  error: string | null;
}

interface NativeDeckBridgeTarget {
  readonly isDesktopAudio: true;
  readonly htmlElement: HTMLAudioElement;
  readonly isNativeActive: boolean;
  setNativeFilters(lowCutHz: number, highCutHz: number): void;
  resetNativeFilters(): void;
  measureNativeRmsDb(): number | null;
}

interface PendingLoadResolver {
  loadId: number;
  minLoadId: number;
  resolve: () => void;
  reject: (err: Error) => void;
}

/**
 * Dual-mode audio deck element for Tauri desktop:
 * - Native mode (`symphonia` + `cpal` in Rust) for all direct HTTP streams
 *   (YouTube VISIONOS, JioSaavn, FLAC addons, offline blobs), completely bypassing
 *   WKWebView `<audio>` / Shaka / MSE stalls.
 * - HTML `<audio>` delegation fallback for SABR or HLS streams when needed.
 */
export class DesktopAudioElement implements NativeDeckBridgeTarget {
  readonly isDesktopAudio = true as const;
  readonly deckIndex: number;
  readonly htmlElement: HTMLAudioElement;

  private emitter = new EventTarget();
  private listeners = new Map<string, Set<EventListenerOrEventListenerObject>>();
  private mode: 'html' | 'native' = 'html';
  private activeLoadId = 0;
  private nativeStatus: NativeAudioSnapshot['status'] = 'idle';
  private nativeBaseTime = 0;
  private nativeBasePerf = 0;
  private nativeDuration = 0;
  private nativePaused = true;
  private nativeEnded = false;
  private nativeReadyState = 0;
  private nativeRmsDb = -100;
  private nativeError: string | null = null;
  private _volume = 1;
  private _playbackRate = 1;
  private rafTick: ReturnType<typeof setInterval> | null = null;
  private loadResolver: PendingLoadResolver | null = null;

  constructor(deckIndex: number) {
    this.deckIndex = deckIndex;
    const html = new Audio();
    html.preload = 'auto';
    html.crossOrigin = 'anonymous';
    this.htmlElement = html;

    for (const type of [
      'playing',
      'play',
      'pause',
      'waiting',
      'stalled',
      'ended',
      'timeupdate',
      'durationchange',
      'ratechange',
      'seeked',
      'canplay',
    ]) {
      html.addEventListener(type, () => {
        if (this.mode === 'html') {
          this.dispatch(type);
        }
      });
    }

    if (typeof window !== 'undefined') {
      window.addEventListener('aura-desktop-event', (e: Event) => {
        const detail = (e as CustomEvent<{ event: string; data: unknown }>).detail;
        if (!detail || detail.event !== 'audio.state') return;
        const snap = detail.data as NativeAudioSnapshot;
        if (!snap || snap.deck !== this.deckIndex) return;
        this.onNativeSnapshot(snap);
      });
    }
  }

  get isNativeActive(): boolean {
    return this.mode === 'native';
  }

  private dispatch(type: string) {
    this.emitter.dispatchEvent(new Event(type));
  }

  private startUiTicker() {
    if (this.rafTick !== null) return;
    // Smooth 100ms timeupdate cadence for lyrics sync and wavy seekbar animation.
    this.rafTick = setInterval(() => {
      if (this.mode === 'native' && !this.nativePaused && !this.nativeEnded) {
        this.dispatch('timeupdate');
      } else {
        this.stopUiTicker();
      }
    }, 100);
  }

  private stopUiTicker() {
    if (this.rafTick !== null) {
      clearInterval(this.rafTick);
      this.rafTick = null;
    }
  }

  private onNativeSnapshot(snap: NativeAudioSnapshot) {
    if (this.mode !== 'native') return;

    if (this.loadResolver) {
      if (this.loadResolver.loadId === 0 && snap.loadId >= this.loadResolver.minLoadId) {
        this.loadResolver.loadId = snap.loadId;
        this.activeLoadId = snap.loadId;
      }
    }

    if (snap.loadId !== 0 && this.activeLoadId !== 0 && snap.loadId !== this.activeLoadId) {
      return;
    }

    const prevStatus = this.nativeStatus;
    const prevPaused = this.nativePaused;
    const prevEnded = this.nativeEnded;
    const prevDur = this.nativeDuration;
    const prevReady = this.nativeReadyState;
    const estNow = this.currentTime;

    this.nativeStatus = snap.status;
    if (
      snap.status === 'playing' &&
      prevStatus === 'playing' &&
      !snap.paused &&
      !prevPaused &&
      Math.abs(snap.currentTime - estNow) < 0.12
    ) {
      // Preserve smooth 60fps local interpolation clock between 150ms Rust snapshots.
    } else {
      this.nativeBaseTime = snap.currentTime;
      this.nativeBasePerf = performance.now();
    }
    if (snap.duration > 0) this.nativeDuration = snap.duration;
    this.nativePaused = snap.paused;
    this.nativeEnded = snap.ended;
    this.nativeReadyState = snap.readyState;
    this.nativeRmsDb = snap.rmsDb;
    this.nativeError = snap.error;

    if (snap.duration > 0 && Math.abs(snap.duration - prevDur) > 0.1) {
      this.dispatch('durationchange');
    }

    if (snap.readyState >= 4 && prevReady < 4) {
      this.dispatch('canplay');
    }

    if (this.loadResolver && (snap.loadId === this.loadResolver.loadId || this.loadResolver.loadId === 0)) {
      if (snap.status === 'error') {
        const err = new Error(snap.error || 'Native audio stream failed');
        const res = this.loadResolver;
        this.loadResolver = null;
        res.reject(err);
      } else if (snap.readyState >= 4 || snap.status === 'playing' || snap.status === 'paused') {
        const res = this.loadResolver;
        this.loadResolver = null;
        res.resolve();
      }
    } else if (snap.status === 'error' && prevStatus !== 'error') {
      this.stopUiTicker();
      this.dispatch('pause');
      this.dispatch('error');
      return;
    }

    if (snap.ended && !prevEnded) {
      this.stopUiTicker();
      this.dispatch('pause');
      this.dispatch('ended');
      return;
    }

    if (snap.status === 'playing' && (prevStatus !== 'playing' || prevPaused)) {
      this.startUiTicker();
      this.dispatch('play');
      this.dispatch('playing');
    } else if (snap.status === 'buffering' && prevStatus !== 'buffering' && !snap.paused) {
      this.dispatch('waiting');
    } else if (snap.status === 'paused' && (!prevPaused || prevStatus === 'playing')) {
      this.stopUiTicker();
      this.dispatch('pause');
    }

    if (snap.status === 'playing') {
      this.dispatch('timeupdate');
    }
  }

  /** Switches deck into HTML `<audio>` mode (used for SABR/HLS Shaka fallback). */
  async useHtmlAudio(): Promise<HTMLAudioElement> {
    if (this.mode === 'native') {
      await this.stopNative();
    }
    this.mode = 'html';
    this.htmlElement.volume = this._volume;
    return this.htmlElement;
  }

  async stopNative(): Promise<void> {
    this.stopUiTicker();
    if (this.loadResolver) {
      const res = this.loadResolver;
      this.loadResolver = null;
      res.reject(new Error('Audio stopped'));
    }
    this.activeLoadId = 0;
    this.nativeStatus = 'idle';
    this.nativeBaseTime = 0;
    this.nativeDuration = 0;
    this.nativePaused = true;
    this.nativeEnded = false;
    this.nativeReadyState = 0;
    this.nativeError = null;
    if (this.mode === 'native') {
      await callDesktopAudio('audio.stop', { deck: this.deckIndex }).catch(() => {});
    }
  }

  async loadNativeUrl(
    url: string,
    mime: string,
    startSec = 0,
    autoplay = true,
    durationHint?: number,
    headers: Record<string, string> = {},
    loudnessDb?: number | null,
  ): Promise<void> {
    return this.startNativeLoad({
      url,
      mime,
      headers,
      startSec,
      autoplay,
      ...(durationHint && Number.isFinite(durationHint) ? { durationHint } : {}),
      ...(loudnessDb != null && Number.isFinite(loudnessDb) ? { loudnessDb } : {}),
    });
  }

  async loadNativeBase64(
    dataBase64: string,
    mime: string,
    startSec = 0,
    autoplay = true,
    durationHint?: number,
  ): Promise<void> {
    return this.startNativeLoad({
      dataBase64,
      mime,
      startSec,
      autoplay,
      ...(durationHint && Number.isFinite(durationHint) ? { durationHint } : {}),
    });
  }

  private async startNativeLoad(params: Record<string, unknown>): Promise<void> {
    // Pause and clear HTML fallback element so Shaka/WKWebView never plays alongside native audio.
    if (!this.htmlElement.paused) this.htmlElement.pause();
    if (this.htmlElement.src) {
      this.htmlElement.removeAttribute('src');
      this.htmlElement.load();
    }
    this.stopUiTicker();
    if (this.loadResolver) {
      const prev = this.loadResolver;
      this.loadResolver = null;
      prev.reject(new Error('Superseded by newer load'));
    }

    this.mode = 'native';
    const minLoadId = this.activeLoadId + 1;
    this.activeLoadId = 0;
    this.nativeStatus = 'buffering';
    this.nativeBaseTime = Number(params.startSec ?? 0);
    this.nativeBasePerf = performance.now();
    this.nativeDuration = Number(params.durationHint ?? 0);
    this.nativePaused = !params.autoplay;
    this.nativeEnded = false;
    this.nativeReadyState = 0;
    this.nativeError = null;

    await callDesktopAudio('audio.setVolume', { deck: this.deckIndex, volume: this._volume }).catch(() => {});

    let resolveLoad!: () => void;
    let rejectLoad!: (err: Error) => void;
    const readyPromise = new Promise<void>((resolve, reject) => {
      resolveLoad = resolve;
      rejectLoad = reject;
    });

    const timer = setTimeout(() => {
      if (this.loadResolver === pendingResolver) {
        this.loadResolver = null;
        rejectLoad(new Error('no audio within 15s'));
      }
    }, 15_000);
    const pendingResolver: PendingLoadResolver = {
      loadId: 0,
      minLoadId,
      resolve: () => {
        clearTimeout(timer);
        resolveLoad();
      },
      reject: (err: Error) => {
        clearTimeout(timer);
        rejectLoad(err);
      },
    };
    this.loadResolver = pendingResolver;

    const res = await callDesktopAudio<{ loadId?: number }>('audio.load', {
      deck: this.deckIndex,
      ...params,
    });
    const loadId = typeof res?.loadId === 'number' ? res.loadId : minLoadId;
    this.activeLoadId = loadId;
    if (pendingResolver.loadId === 0) {
      pendingResolver.loadId = loadId;
    }

    // Re-check state immediately in case audio became ready before IPC returned.
    const currentSnap = await callDesktopAudio<NativeAudioSnapshot>('audio.state', {
      deck: this.deckIndex,
    }).catch(() => null);
    if (currentSnap && currentSnap.loadId === loadId) {
      this.onNativeSnapshot(currentSnap);
    }

    await readyPromise;
  }

  setNativeFilters(lowCutHz: number, highCutHz: number): void {
    if (this.mode !== 'native') return;
    void callDesktopAudio('audio.setFilters', {
      deck: this.deckIndex,
      lowpassHz: highCutHz,
      highpassHz: lowCutHz,
    }).catch(() => {});
  }

  resetNativeFilters(): void {
    this.setNativeFilters(10, 20_000);
  }

  measureNativeRmsDb(): number | null {
    if (this.mode !== 'native') return null;
    return this.nativeRmsDb;
  }

  // ---- HTMLAudioElement-compatible control surface ----------------------------

  get paused(): boolean {
    return this.mode === 'native' ? this.nativePaused : this.htmlElement.paused;
  }

  get ended(): boolean {
    return this.mode === 'native' ? this.nativeEnded : this.htmlElement.ended;
  }

  get readyState(): number {
    return this.mode === 'native' ? this.nativeReadyState : this.htmlElement.readyState;
  }

  get currentTime(): number {
    if (this.mode !== 'native') return this.htmlElement.currentTime;
    if (!this.nativePaused && !this.nativeEnded && this.nativeStatus === 'playing') {
      const dt = (performance.now() - this.nativeBasePerf) / 1000;
      const est = this.nativeBaseTime + Math.max(0, dt) * this._playbackRate;
      return this.nativeDuration > 0 ? Math.min(est, this.nativeDuration) : est;
    }
    return this.nativeBaseTime;
  }

  set currentTime(sec: number) {
    if (this.mode !== 'native') {
      this.htmlElement.currentTime = sec;
      return;
    }
    const clamped = Math.max(0, this.nativeDuration > 0 ? Math.min(sec, this.nativeDuration) : sec);
    this.nativeBaseTime = clamped;
    this.nativeBasePerf = performance.now();
    this.nativeEnded = false;
    this.dispatch('seeked');
    this.dispatch('timeupdate');
    void callDesktopAudio<NativeAudioSnapshot>('audio.seek', {
      deck: this.deckIndex,
      sec: clamped,
    })
      .then((snap) => this.onNativeSnapshot(snap))
      .catch(() => {});
  }

  get duration(): number {
    if (this.mode !== 'native') return this.htmlElement.duration;
    return this.nativeDuration > 0 ? this.nativeDuration : NaN;
  }

  get volume(): number {
    return this.mode === 'native' ? this._volume : this.htmlElement.volume;
  }

  set volume(v: number) {
    const clamped = Math.min(1, Math.max(0, v));
    this._volume = clamped;
    this.htmlElement.volume = clamped;
    if (this.mode === 'native') {
      void callDesktopAudio('audio.setVolume', { deck: this.deckIndex, volume: clamped }).catch(() => {});
    }
  }

  get playbackRate(): number {
    return this.mode === 'native' ? this._playbackRate : this.htmlElement.playbackRate;
  }

  set playbackRate(rate: number) {
    this._playbackRate = rate;
    this.htmlElement.playbackRate = rate;
    if (this.mode === 'native') {
      this.dispatch('ratechange');
    }
  }

  get crossOrigin(): string | null {
    return this.htmlElement.crossOrigin;
  }

  set crossOrigin(val: string | null) {
    this.htmlElement.crossOrigin = val;
  }

  get preload(): string {
    return this.htmlElement.preload;
  }

  set preload(val: '' | 'none' | 'metadata' | 'auto') {
    this.htmlElement.preload = val;
  }

  get src(): string {
    return this.mode === 'native' ? '' : this.htmlElement.src;
  }

  set src(val: string) {
    if (this.mode === 'native' && !val) return;
    void this.useHtmlAudio();
    this.htmlElement.src = val;
  }

  get seekable(): TimeRanges {
    if (this.mode !== 'native') return this.htmlElement.seekable;
    const dur = this.nativeDuration;
    return {
      length: dur > 0 ? 1 : 0,
      start: () => 0,
      end: () => dur,
    };
  }

  get error(): MediaError | null {
    if (this.mode !== 'native') return this.htmlElement.error;
    if (!this.nativeError) return null;
    return { code: 2, message: this.nativeError } as MediaError;
  }

  load(): void {
    if (this.mode !== 'native') this.htmlElement.load();
  }

  removeAttribute(name: string): void {
    this.htmlElement.removeAttribute(name);
  }

  async play(): Promise<void> {
    if (this.mode !== 'native') return this.htmlElement.play();
    this.nativePaused = false;
    this.nativeEnded = false;
    this.nativeBasePerf = performance.now();
    this.startUiTicker();
    const snap = await callDesktopAudio<NativeAudioSnapshot>('audio.play', { deck: this.deckIndex });
    this.onNativeSnapshot(snap);
  }

  pause(): void {
    if (this.mode !== 'native') {
      this.htmlElement.pause();
      return;
    }
    this.nativeBaseTime = this.currentTime;
    this.nativePaused = true;
    this.stopUiTicker();
    void callDesktopAudio<NativeAudioSnapshot>('audio.pause', { deck: this.deckIndex })
      .then((snap) => this.onNativeSnapshot(snap))
      .catch(() => {});
  }

  addEventListener(type: string, listener: EventListenerOrEventListenerObject | null, options?: boolean | AddEventListenerOptions): void {
    if (!listener) return;
    let set = this.listeners.get(type);
    if (!set) {
      set = new Set();
      this.listeners.set(type, set);
    }
    set.add(listener);
    this.emitter.addEventListener(type, listener, options);
  }

  removeEventListener(type: string, listener: EventListenerOrEventListenerObject | null, options?: boolean | EventListenerOptions): void {
    if (!listener) return;
    this.listeners.get(type)?.delete(listener);
    this.emitter.removeEventListener(type, listener, options);
  }
}

export function asDesktopAudio(audio: HTMLAudioElement): DesktopAudioElement | null {
  const candidate = audio as unknown as Partial<DesktopAudioElement>;
  return candidate?.isDesktopAudio === true ? (candidate as DesktopAudioElement) : null;
}
