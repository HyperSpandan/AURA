import { afterEach, describe, expect, it, vi } from 'vitest';
import { DesktopAudioElement } from './nativeAudio';

describe('DesktopAudioElement', () => {
  afterEach(() => {
    vi.unstubAllGlobals();
    vi.restoreAllMocks();
  });

  it('tracks native snapshots, duration, seekable range, and ended transitions', () => {
    vi.stubGlobal('window', new EventTarget());
    vi.stubGlobal(
      'Audio',
      class FakeAudio extends EventTarget {
        preload = '';
        crossOrigin: string | null = null;
        src = '';
        paused = true;
        ended = false;
        readyState = 0;
        currentTime = 0;
        duration = 0;
        volume = 1;
        playbackRate = 1;
        load() {}
        play() { return Promise.resolve(); }
        pause() {}
      },
    );
    const el = new DesktopAudioElement(0);
    const events: string[] = [];
    el.addEventListener('playing', () => events.push('playing'));
    el.addEventListener('pause', () => events.push('pause'));
    el.addEventListener('ended', () => events.push('ended'));
    el.addEventListener('durationchange', () => events.push('durationchange'));
    el.addEventListener('canplay', () => events.push('canplay'));

    // Put element in native mode without IPC side effects by checking fallback vs state dispatch.
    (el as unknown as { mode: 'native' | 'html'; activeLoadId: number }).mode = 'native';
    (el as unknown as { mode: 'native' | 'html'; activeLoadId: number }).activeLoadId = 7;

    const dispatchSnap = (snap: Record<string, unknown>) => {
      window.dispatchEvent(new CustomEvent('aura-desktop-event', { detail: { event: 'audio.state', data: snap } }));
    };

    dispatchSnap({
      deck: 0,
      loadId: 7,
      status: 'playing',
      currentTime: 12.5,
      duration: 217.6,
      rmsDb: -12,
      paused: false,
      ended: false,
      readyState: 4,
      error: null,
    });

    expect(el.paused).toBe(false);
    expect(el.ended).toBe(false);
    expect(el.readyState).toBe(4);
    expect(el.duration).toBeCloseTo(217.6, 1);
    expect(el.seekable.length).toBe(1);
    expect(el.seekable.end(0)).toBeCloseTo(217.6, 1);
    expect(el.currentTime).toBeGreaterThanOrEqual(12.5);
    expect(events).toContain('playing');
    expect(events).toContain('canplay');
    expect(events).toContain('durationchange');

    // Ignore events from another deck or stale loadId.
    dispatchSnap({
      deck: 1,
      loadId: 7,
      status: 'ended',
      currentTime: 0,
      duration: 100,
      rmsDb: -80,
      paused: true,
      ended: true,
      readyState: 4,
      error: null,
    });
    dispatchSnap({
      deck: 0,
      loadId: 6,
      status: 'ended',
      currentTime: 0,
      duration: 100,
      rmsDb: -80,
      paused: true,
      ended: true,
      readyState: 4,
      error: null,
    });
    expect(el.ended).toBe(false);

    dispatchSnap({
      deck: 0,
      loadId: 7,
      status: 'ended',
      currentTime: 217.6,
      duration: 217.6,
      rmsDb: -80,
      paused: true,
      ended: true,
      readyState: 4,
      error: null,
    });
    expect(el.ended).toBe(true);
    expect(el.paused).toBe(true);
    expect(events).toContain('ended');
  });

  it('dispatches pause and error events when a mid-stream native error arrives', () => {
    vi.stubGlobal('window', new EventTarget());
    vi.stubGlobal(
      'Audio',
      class FakeAudio extends EventTarget {
        preload = '';
        crossOrigin: string | null = null;
        src = '';
        paused = true;
        ended = false;
        readyState = 0;
        currentTime = 0;
        duration = 0;
        volume = 1;
        playbackRate = 1;
        load() {}
        play() { return Promise.resolve(); }
        pause() {}
      },
    );
    const el = new DesktopAudioElement(0);
    const events: string[] = [];
    el.addEventListener('pause', () => events.push('pause'));
    el.addEventListener('error', () => events.push('error'));
    (el as unknown as { mode: 'native' | 'html'; activeLoadId: number }).mode = 'native';
    (el as unknown as { mode: 'native' | 'html'; activeLoadId: number }).activeLoadId = 9;

    const dispatchSnap = (snap: Record<string, unknown>) => {
      window.dispatchEvent(new CustomEvent('aura-desktop-event', { detail: { event: 'audio.state', data: snap } }));
    };

    dispatchSnap({
      deck: 0,
      loadId: 9,
      status: 'playing',
      currentTime: 69.0,
      duration: 217.6,
      rmsDb: -12,
      paused: false,
      ended: false,
      readyState: 4,
      error: null,
    });
    dispatchSnap({
      deck: 0,
      loadId: 9,
      status: 'error',
      currentTime: 69.0,
      duration: 217.6,
      rmsDb: -80,
      paused: true,
      ended: false,
      readyState: 4,
      error: 'Audio stream error: connection reset',
    });

    expect(events).toContain('pause');
    expect(events).toContain('error');
    expect(el.error?.message).toContain('connection reset');
  });
});
