import { useEffect, useRef, useState } from 'react';
import { getAudio, usePlayer } from '@/state/player';
import { useAppearance } from '@/state/appearance';
import { useControlling, seekRemote } from '@/connect/connect';
import { positionAt } from '@/connect/session';
import { lengthSec } from '@/connect/shown';
import { trackDuration } from './nowPlayingLinks';

export function clock(seconds: number): string {
  if (!Number.isFinite(seconds) || seconds < 0) return '0:00';
  const s = Math.floor(seconds);
  return `${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}`;
}

/**
 * A seek line drawn from the media clock every frame while playing, by writing
 * `--progress` on the bar and the times into their spans: no React state, so
 * nothing re-renders. Pressing or dragging on the scrubber seeks on release.
 * Shared by the LCD and the full-screen player.
 */
export function useScrubber() {
  const bar = useRef<HTMLDivElement>(null);
  const elapsed = useRef<HTMLSpanElement>(null);
  const remaining = useRef<HTMLSpanElement>(null);
  const status = usePlayer((s) => s.status);
  const deck = usePlayer((s) => s.deck);
  const seek = usePlayer((s) => s.seek);
  const remote = useControlling();
  const [dragging, setDragging] = useState<number | null>(null);
  const [resolvedDur, setResolvedDur] = useState<number>(0);

  const trackId = remote?.state?.track?.id;
  const reportedLen = remote?.state?.track?.length;
  const localDuration = usePlayer((s) => s.nowPlaying?.durationSec ?? 0);
  const reportedDur = remote ? lengthSec(reportedLen) : 0;
  const dur = reportedDur > 0 ? reportedDur : (localDuration > 0 ? localDuration : resolvedDur);

  useEffect(() => {
    if (!remote || !trackId) {
      setResolvedDur(0);
      return;
    }
    const reported = lengthSec(reportedLen);
    if (reported > 0) {
      setResolvedDur(reported);
      return;
    }
    if (localDuration > 0) {
      setResolvedDur(localDuration);
      if (remote.state?.track && !remote.state.track.length) {
        remote.state.track.length = clock(localDuration);
      }
      return;
    }
    let cancelled = false;
    trackDuration(trackId).then((durSec) => {
      if (!cancelled && durSec && durSec > 0) {
        setResolvedDur(durSec);
        if (remote.state?.track && !remote.state.track.length) {
          remote.state.track.length = clock(durSec);
        }
      }
    });
    return () => {
      cancelled = true;
    };
  }, [remote, trackId, reportedLen, localDuration]);

  useEffect(() => {
    const element = bar.current;
    if (!element) return;
    let frame = 0;

    if (remote) {
      let lastDrawn = 0;
      const draw = () => {
        if (document.hidden && dragging === null) return;
        const now = performance.now();
        const minMs = dragging === null && useAppearance.getState().performanceMode ? 66 : 0;
        if (now - lastDrawn >= minMs) {
          lastDrawn = now;
          const time = dragging !== null && dur > 0 ? dragging * dur : positionAt(remote, Date.now()) / 1000;
          const fraction = dur > 0 ? Math.min(1, Math.max(0, time / dur)) : 0;
          element.style.setProperty('--progress', String(fraction));
          if (elapsed.current) elapsed.current.textContent = clock(time);
          if (remaining.current) {
            remaining.current.textContent = dur > 0 ? `-${clock(Math.max(0, dur - time))}` : '';
          }
        }
        if ((remote.state?.playing && !document.hidden) || dragging !== null) frame = requestAnimationFrame(draw);
      };
      const onVisibility = () => {
        cancelAnimationFrame(frame);
        if (!document.hidden) {
          lastDrawn = 0;
          draw();
        }
      };
      document.addEventListener('visibilitychange', onVisibility);
      draw();
      return () => {
        cancelAnimationFrame(frame);
        document.removeEventListener('visibilitychange', onVisibility);
      };
    } else {
      const audio = getAudio();
      if (!audio) return;
      let lastDrawn = 0;
      const draw = () => {
        if (document.hidden && dragging === null) return;
        const now = performance.now();
        const minMs = dragging === null && useAppearance.getState().performanceMode ? 66 : 0;
        if (now - lastDrawn >= minMs) {
          lastDrawn = now;
          const rawDur = audio.duration;
          const duration = Number.isFinite(rawDur) && rawDur > 0 ? rawDur : localDuration;
          const time = dragging !== null && duration > 0 ? dragging * duration : audio.currentTime;
          const fraction = duration > 0 ? time / duration : 0;
          element.style.setProperty('--progress', String(Math.min(1, Math.max(0, fraction))));
          if (elapsed.current) elapsed.current.textContent = clock(time);
          if (remaining.current) {
            remaining.current.textContent = duration > 0 ? `-${clock(Math.max(0, duration - time))}` : '-0:00';
          }
        }
        if ((!audio.paused && !document.hidden) || dragging !== null) frame = requestAnimationFrame(draw);
      };
      const sync = () => {
        cancelAnimationFrame(frame);
        lastDrawn = 0;
        draw();
      };
      sync();
      document.addEventListener('visibilitychange', sync);
      const events = ['play', 'playing', 'pause', 'waiting', 'seeked', 'durationchange', 'loadedmetadata', 'timeupdate'] as const;
      for (const ev of events) audio.addEventListener(ev, sync);
      return () => {
        cancelAnimationFrame(frame);
        document.removeEventListener('visibilitychange', sync);
        for (const ev of events) audio.removeEventListener(ev, sync);
      };
    }
  }, [status, deck, dragging, remote, dur, localDuration]);

  const fractionAt = (event: React.PointerEvent<HTMLElement>) => {
    const rect = event.currentTarget.getBoundingClientRect();
    return Math.min(1, Math.max(0, (event.clientX - rect.left) / rect.width));
  };

  const handlers = {
    onPointerDown: (e: React.PointerEvent<HTMLElement>) => {
      if (!getAudio() && !remote) return;
      e.currentTarget.setPointerCapture(e.pointerId);
      setDragging(fractionAt(e));
    },
    onPointerMove: (e: React.PointerEvent<HTMLElement>) => {
      if (dragging !== null) setDragging(fractionAt(e));
    },
    onPointerUp: (e: React.PointerEvent<HTMLElement>) => {
      if (dragging === null) return;
      const frac = fractionAt(e);
      if (remote) {
        const durToUse = dur;
        if (durToUse > 0) seekRemote(frac * durToUse * 1000);
      } else {
        const audio = getAudio();
        const duration = audio && Number.isFinite(audio.duration) && audio.duration > 0 ? audio.duration : localDuration;
        if (audio && duration > 0) seek(frac * duration);
      }
      setDragging(null);
    },
    onPointerCancel: () => setDragging(null),
  };

  return { bar, elapsed, remaining, dragging: dragging !== null, handlers };
}

