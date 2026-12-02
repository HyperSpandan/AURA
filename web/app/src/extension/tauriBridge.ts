import { BridgeCallError, type Bridge, type DetectedExtension } from '@aura/shared/bridge';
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

export async function detectTauriBridge(): Promise<DetectedExtension | null> {
  const internals = tauriInternals();
  if (!internals) return null;

  const listeners = new Set<(event: BridgeEvent) => void>();
  if (typeof window !== 'undefined') {
    window.addEventListener('aura-desktop-event', (e: Event) => {
      const detail = (e as CustomEvent<BridgeEvent>).detail;
      if (detail) listeners.forEach((fn) => fn(detail));
    });
  }
  const bridge: Bridge = {
    transport: 'external',
    async call<M extends BridgeMethod>(method: M, params: ParamsOf<M>): Promise<ResultOf<M>> {
      const res = await internals.invoke<RustBridgeResult>('bridge_call', {
        call: { method, params },
      });
      if (!res.ok) {
        throw new BridgeCallError('unavailable', res.error ?? `Desktop bridge error for ${method}`);
      }
      return res.result as ResultOf<M>;
    },
    subscribe(listener) {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
  };

  try {
    wireExternalLinks(bridge);
    const raw = await bridge.call('ping', {});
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
