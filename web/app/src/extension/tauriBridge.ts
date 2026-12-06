import { BridgeCallError, type Bridge, type CallOptions, type DetectedExtension } from '@aura/shared/bridge';
import type { BridgeEvent, BridgeMethod, ParamsOf, ResultOf } from '@aura/shared/bridge';

interface TauriInternals {
  invoke: <T>(cmd: string, args?: Record<string, unknown>) => Promise<T>;
}

interface RustBridgeResult {
  ok: boolean;
  result?: unknown;
  error?: string;
}

function tauriInternals(): TauriInternals | null {
  if (typeof window === 'undefined') return null;
  const w = window as unknown as { __TAURI_INTERNALS__?: TauriInternals };
  return w.__TAURI_INTERNALS__ ?? null;
}

export function isTauriDesktop(): boolean {
  return tauriInternals() !== null;
}

export function isMacDesktop(): boolean {
  if (!isTauriDesktop() || typeof navigator === 'undefined') return false;
  return /Mac|Darwin/i.test(navigator.platform || navigator.userAgent);
}

let linksWired = false;
function wireExternalLinks(bridge: Bridge): void {
  if (linksWired || typeof document === 'undefined') return;
  linksWired = true;
  document.addEventListener(
    'click',
    (e) => {
      if (e.defaultPrevented) return;
      const target = e.target as Element | null;
      const anchor = target?.closest?.('a[href]') as HTMLAnchorElement | null;
      if (!anchor) return;
      const href = anchor.getAttribute('href') ?? '';
      if (!/^https?:\/\//i.test(href)) return;
      if (anchor.target === '_blank' || !href.startsWith(window.location.origin)) {
        e.preventDefault();
        void bridge.call('shell.open', { url: href });
      }
    },
    true,
  );
  const origOpen = window.open.bind(window);
  window.open = (url?: string | URL, target?: string, features?: string) => {
    const s = url ? String(url) : '';
    if (/^https?:\/\//i.test(s)) {
      void bridge.call('shell.open', { url: s });
      return null;
    }
    return origOpen(url, target, features);
  };
}

let loopbackPort: number | null = null;
let nativeAudioSupported = false;
let bridgeDetectPromise: Promise<DetectedExtension | null> | null = null;

export function getLoopbackPort(): number | null {
  return loopbackPort;
}

export function hasNativeDesktopAudio(): boolean {
  return isTauriDesktop() && nativeAudioSupported;
}

export async function ensureNativeDesktopAudio(): Promise<boolean> {
  if (!isTauriDesktop()) return false;
  if (nativeAudioSupported) return true;
  await detectTauriBridge();
  return nativeAudioSupported;
}

export async function callDesktopAudio<T = Record<string, unknown>>(
  method: string,
  params: Record<string, unknown>,
): Promise<T> {
  const internals = tauriInternals();
  if (!internals) throw new Error('Desktop bridge unavailable');
  const res = await internals.invoke<RustBridgeResult>('bridge_call', {
    call: { method, params },
  });
  if (!res.ok) {
    throw new BridgeCallError('unavailable', res.error ?? `Desktop audio error for ${method}`);
  }
  return (res.result ?? {}) as T;
}

export interface ResolvedDirectAudio {
  videoId: string;
  url: string;
  mime: string;
  itag: number;
  codec: string;
  bitrate: number;
  durationSec: number;
  title: string;
  author: string;
  thumbnails: { url: string; width: number; height: number }[];
  loudnessDb: number | null;
  client: 'VISIONOS';
}

export async function resolveDirectYoutubeAudio(
  videoId: string,
  forceRefresh = false,
): Promise<ResolvedDirectAudio | null> {
  if (!isTauriDesktop()) return null;
  try {
    return await callDesktopAudio<ResolvedDirectAudio>('yt.resolveDirect', {
      videoId,
      forceRefresh,
    });
  } catch {
    return null;
  }
}

export async function registerDesktopStreamProxy(
  url: string,
  headers: Record<string, string> = {},
): Promise<string | null> {
  const internals = tauriInternals();
  if (!internals || loopbackPort == null) return null;
  try {
    const res = await internals.invoke<RustBridgeResult>('bridge_call', {
      call: { method: 'yt.registerProxy', params: { url, headers } },
    });
    if (!res.ok) return null;
    const proxied = (res.result as { url?: string } | undefined)?.url;
    return typeof proxied === 'string' && proxied.startsWith('http://127.0.0.1:') ? proxied : null;
  } catch {
    return null;
  }
}

export function detectTauriBridge(): Promise<DetectedExtension | null> {
  if (bridgeDetectPromise) return bridgeDetectPromise;
  bridgeDetectPromise = detectTauriBridgeOnce().then((res) => {
    if (!res) bridgeDetectPromise = null;
    return res;
  });
  return bridgeDetectPromise;
}

async function detectTauriBridgeOnce(): Promise<DetectedExtension | null> {
  const internals = tauriInternals();
  if (!internals) return null;

  const listeners = new Set<(event: BridgeEvent) => void>();
  if (typeof window !== 'undefined') {
    window.addEventListener('aura-desktop-event', (e: Event) => {
      const detail = (e as CustomEvent<BridgeEvent>).detail;
      if (detail) listeners.forEach((fn) => fn(detail));
    });
  }
  let callSeq = 0;
  const bridge: Bridge = {
    transport: 'external',
    call<M extends BridgeMethod>(method: M, params: ParamsOf<M>, options?: CallOptions): Promise<ResultOf<M>> {
      const signal = options?.signal;
      if (signal?.aborted) {
        return Promise.reject(signal.reason ?? new DOMException('Aborted', 'AbortError'));
      }
      const abortId = method === 'yt.fetch' ? `f-${++callSeq}-${Date.now()}` : null;
      const payloadParams = abortId ? { ...(params as Record<string, unknown>), id: abortId } : params;

      return new Promise<ResultOf<M>>((resolve, reject) => {
        let done = false;
        let timer: ReturnType<typeof setTimeout> | undefined;
        const onAbort = () => {
          if (done) return;
          done = true;
          if (timer !== undefined) clearTimeout(timer);
          if (abortId) {
            void internals.invoke('bridge_call', { call: { method: 'yt.fetchAbort', params: { id: abortId } } }).catch(() => {});
          }
          reject(signal?.reason ?? new DOMException('Aborted', 'AbortError'));
        };
        if (options?.timeoutMs !== undefined) {
          timer = setTimeout(() => {
            if (done) return;
            done = true;
            signal?.removeEventListener('abort', onAbort);
            if (abortId) {
              void internals.invoke('bridge_call', { call: { method: 'yt.fetchAbort', params: { id: abortId } } }).catch(() => {});
            }
            reject(new BridgeCallError('timeout', `Desktop bridge timed out after ${options.timeoutMs} ms for ${method}`));
          }, options.timeoutMs);
        }
        signal?.addEventListener('abort', onAbort, { once: true });

        internals
          .invoke<RustBridgeResult>('bridge_call', {
            call: { method, params: payloadParams },
          })
          .then((res) => {
            if (done) return;
            done = true;
            if (timer !== undefined) clearTimeout(timer);
            signal?.removeEventListener('abort', onAbort);
            if (!res.ok) {
              reject(new BridgeCallError('unavailable', res.error ?? `Desktop bridge error for ${method}`));
            } else {
              resolve(res.result as ResultOf<M>);
            }
          })
          .catch((err) => {
            if (done) return;
            done = true;
            if (timer !== undefined) clearTimeout(timer);
            signal?.removeEventListener('abort', onAbort);
            reject(err);
          });
      });
    },
    subscribe(listener) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
  };

  try {
    wireExternalLinks(bridge);
    const raw = (await bridge.call('ping', {})) as ResultOf<'ping'> & {
      loopbackPort?: number;
      nativeAudio?: boolean;
    };
    if (typeof raw?.loopbackPort === 'number' && raw.loopbackPort > 0) {
      loopbackPort = raw.loopbackPort;
    }
    nativeAudioSupported = raw?.nativeAudio === true;
    const info: ResultOf<'ping'> = {
      version: raw?.version ?? '2.0.0',
      protocol: raw?.protocol ?? 1,
      browser: raw?.browser ?? 'unknown',
      capabilities: Array.isArray(raw?.capabilities) ? raw.capabilities : [],
    };
    return { bridge, info };
  } catch {
    return null;
  }
}
