import { MonitorSmartphone } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import {
  BackwardIcon,
  ForwardIcon,
  LyricsActiveIcon,
  LyricsIcon,
  PauseIcon,
  PlayIcon,
  RepeatIcon,
  RepeatOneIcon,
  ShuffleIcon,
  UpNextIcon,
  VolumeIcon,
} from '@/components/icons/Transport';
import { FavoriteButton } from '@/components/music/FavoriteButton';
import { TrackMenu } from '@/components/music/TrackMenu';
import type { Track } from '@/data/music/types';
import { useLyrics } from '@/lyrics/useLyrics';
import { usePlayer } from '@/state/player';
import { useUi } from '@/state/ui';
import { GlassCard } from '@/components/liquid-glass/glass-card';
import { Lcd } from './Lcd';
import { useControlling, sendVolume, fromCTrack } from '@/connect/connect';
import { useShownNowPlaying } from '@/connect/shown';
import { RemoteLcd } from '@/connect/RemoteLcd';

const control = 'grid place-items-center rounded-[6px] disabled:opacity-40';
// Shuffle and repeat: secondary, and when on the key colour on a fill of it with a dot under (.ot-toggle).
const toggle = `${control} ot-toggle size-7 text-secondary aria-pressed:text-key`;
const transport = `${control} size-7 text-primary`;
const action = 'grid h-7 w-6 place-items-center rounded-[4px] text-primary aria-pressed:text-key';
// The actions the volume level slides in over: they fade out while it's open.
const fading = `${action} transition-opacity group-data-volume-open/actions:pointer-events-none group-data-volume-open/actions:opacity-0`;

const slider = [
  'absolute top-1/2 right-[30px] mx-0 mb-0 -mt-3.5 block h-7 w-24 cursor-pointer appearance-none bg-transparent',
  'pointer-events-none translate-x-2 opacity-0 transition-[opacity,translate] duration-150',
  'data-open:pointer-events-auto data-open:translate-none data-open:opacity-100',
  '[&::-webkit-slider-runnable-track]:h-1 [&::-webkit-slider-runnable-track]:rounded-[2px] [&::-webkit-slider-runnable-track]:bg-[linear-gradient(to_right,var(--systemPrimary)_var(--fill),var(--systemQuaternary)_var(--fill))]',
  '[&::-moz-range-track]:h-1 [&::-moz-range-track]:rounded-[2px] [&::-moz-range-track]:bg-[linear-gradient(to_right,var(--systemPrimary)_var(--fill),var(--systemQuaternary)_var(--fill))]',
  '[&::-webkit-slider-thumb]:-mt-1 [&::-webkit-slider-thumb]:size-3 [&::-webkit-slider-thumb]:appearance-none [&::-webkit-slider-thumb]:rounded-full [&::-webkit-slider-thumb]:bg-white [&::-webkit-slider-thumb]:shadow-[0_0_2px_#0006]',
  '[&::-moz-range-thumb]:size-3 [&::-moz-range-thumb]:rounded-full [&::-moz-range-thumb]:border-0 [&::-moz-range-thumb]:bg-white [&::-moz-range-thumb]:shadow-[0_0_2px_#0006]',
].join(' ');

/**
 * Apple's volume control: the speaker mutes, and hovering it slides the level
 * in where the other actions were (they fade out while it's open).
 */
function VolumeControl({
  open,
  onOpen,
  onDragChange,
}: {
  open: boolean;
  onOpen: () => void;
  onDragChange: (dragging: boolean) => void;
}) {
  const remote = useControlling();
  const volume = usePlayer((s) => s.volume);
  const muted = usePlayer((s) => s.muted);
  const setVolume = usePlayer((s) => s.setVolume);
  const toggleMute = usePlayer((s) => s.toggleMute);
  const level = remote ? (remote.state?.volume ?? 1) : (muted ? 0 : volume);

  const startDrag = () => {
    onDragChange(true);
    const stop = () => {
      onDragChange(false);
      window.removeEventListener('pointerup', stop);
      window.removeEventListener('pointercancel', stop);
    };
    window.addEventListener('pointerup', stop);
    window.addEventListener('pointercancel', stop);
  };

  return (
    <>
      <input
        className={slider}
        data-open={open || undefined}
        type="range"
        min={0}
        max={1}
        step={0.01}
        value={level}
        aria-label="Volume"
        tabIndex={open ? 0 : -1}
        style={{ '--fill': `${level * 100}%` } as React.CSSProperties}
        onPointerDown={startDrag}
        onChange={(e) => {
          const v = Number(e.currentTarget.value);
          if (remote) {
            sendVolume(v);
          } else {
            setVolume(v);
          }
        }}
      />
      <button
        className={action}
        aria-label={muted ? 'Unmute' : 'Mute'}
        aria-pressed={muted}
        onClick={() => {
          if (remote) {
            sendVolume(level > 0 ? 0 : 1);
          } else {
            toggleMute();
          }
        }}
        onPointerEnter={onOpen}
        onFocus={onOpen}
      >
        <VolumeIcon level={level} size={20} />
      </button>
    </>
  );
}

/** The floating glass player pill (report §1). */
export function PlayerBar() {
  const sidePanel = useUi((s) => s.sidePanel);
  const toggleSidePanel = useUi((s) => s.toggleSidePanel);
  const fullScreen = useUi((s) => s.fullScreen);
  const lyrics = useLyrics();
  const hasLyrics = !!lyrics.data || sidePanel === 'lyrics';
  // Another of the person's devices playing: the bar shows and controls it (see Connect).
  const remote = useControlling();
  const nowPlaying = useShownNowPlaying();
  const hasTrack = !!nowPlaying?.videoId || !!remote?.state?.track?.id;
  const localTrack = usePlayer((s) => {
    const entry = s.queue[s.index]?.track;
    return entry && entry.videoId === s.nowPlaying?.videoId ? entry : null;
  });
  const remoteTrack = remote?.state?.track ? fromCTrack(remote.state.track) : null;
  const currentTrack: Track | null = remoteTrack ?? localTrack ?? (nowPlaying?.videoId ? {
    videoId: nowPlaying.videoId,
    title: nowPlaying.title,
    artists: [{ name: nowPlaying.artist, id: null }],
    album: null,
    durationSec: nowPlaying.durationSec || null,
    explicit: false,
    thumbnail: nowPlaying.artworkUrl,
    index: null,
    plays: null,
  } : null);
  const videoId = nowPlaying?.videoId || null;
  const playingHere = usePlayer((s) => s.status === 'playing' || s.status === 'buffering');
  const playing = remote ? !!remote.state?.playing : playingHere;
  const hasNext = usePlayer((s) => s.index + 1 < s.queue.length || s.repeat !== 'off' || (s.autoplay && s.index >= 0)) || !!remote;
  const localShuffle = usePlayer((s) => s.shuffle);
  const localRepeat = usePlayer((s) => s.repeat);
  const shuffle = remote ? !!remote.state?.shuffle : localShuffle;
  const repeat = remote ? (remote.state?.repeat ?? 'off') : localRepeat;
  const { togglePlay, next, previous, toggleShuffle, cycleRepeat } = usePlayer.getState();
  const [volumeOpen, setVolumeOpen] = useState(false);
  const volumeDragging = useRef(false);
  const volumeHover = useRef(false);
  const closeTimer = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);

  useEffect(() => () => clearTimeout(closeTimer.current), []);

  const openVolume = () => {
    clearTimeout(closeTimer.current);
    setVolumeOpen(true);
  };
  const scheduleCloseVolume = () => {
    clearTimeout(closeTimer.current);
    if (volumeDragging.current) return;
    closeTimer.current = setTimeout(() => {
      if (!volumeDragging.current && !volumeHover.current) setVolumeOpen(false);
    }, 150);
  };

  return (
    // The side panel overlays the page; the pill re-centres in what's left. It slides there
    // (translate, on the compositor) rather than the row's padding growing under it.
    // Kept at opacity: 1 and constant scale so the liquid glass backdrop filter and refraction stay active during animation.
    <div
      className={`ot-player-bar group/bar pointer-events-none absolute right-0 bottom-(--player-bottom-offset) left-(--web-navigation-width) z-[calc(var(--z-web-chrome)-1)] flex justify-center px-5 max-sm:hidden will-change-transform transition-[transform,opacity] duration-300 ease-[cubic-bezier(0.16,1,0.3,1)] ${
        hasTrack ? 'translate-y-0' : ''
      } ${fullScreen ? 'invisible pointer-events-none opacity-0' : ''}`}
      data-empty={!hasTrack || undefined}
      data-panel-open={sidePanel !== null}
    >
      <GlassCard
        native
        blur={24}
        tint={0.62}
        data-player-origin
        className="group/pill pointer-events-auto relative grid h-(--player-pill-height) w-[min(668px,100%)] grid-cols-[184px_minmax(180px,427px)_minmax(57px,auto)] items-center rounded-pill px-4 transition-[translate] duration-(--duration-panel) ease-(--ot-ease-emph) group-data-[panel-open=true]/bar:w-[min(668px,100%-var(--side-panel-width)-20px)] group-data-[panel-open=true]/bar:-translate-x-[calc((var(--side-panel-width)+20px)/2)]"
        role="region"
        aria-label="Player"
      >
        <div className="flex items-center justify-between pr-2">
          <button className={toggle} aria-label="Shuffle" aria-pressed={shuffle} onClick={toggleShuffle}>
            <ShuffleIcon size={28} />
          </button>
          <div className="flex items-center gap-1.5">
            <button className={transport} disabled={!hasTrack} aria-label="Previous" onClick={previous}>
              <BackwardIcon size={26} />
            </button>
            <button className={transport} disabled={!hasTrack} aria-label={playing ? 'Pause' : 'Play'} onClick={togglePlay}>
              {playing ? <PauseIcon size={28} /> : <PlayIcon size={28} />}
            </button>
            <button className={transport} disabled={!hasTrack || !hasNext} aria-label="Next" onClick={next}>
              <ForwardIcon size={26} />
            </button>
          </div>
          <button
            className={toggle}
            aria-label={repeat === 'one' ? 'Repeat one' : repeat === 'all' ? 'Repeat all' : 'Repeat'}
            aria-pressed={repeat !== 'off'}
            onClick={cycleRepeat}
          >
            {repeat === 'one' ? <RepeatOneIcon size={28} /> : <RepeatIcon size={28} />}
          </button>
        </div>

        <div className="h-full min-w-0 px-4">
          {remote ? <RemoteLcd device={remote} /> : <Lcd />}
        </div>

        <div
          className="group/actions relative flex items-center justify-end gap-[9px]"
          data-volume-open={volumeOpen || undefined}
          onPointerEnter={() => {
            volumeHover.current = true;
            clearTimeout(closeTimer.current);
          }}
          onPointerLeave={() => {
            volumeHover.current = false;
            scheduleCloseVolume();
          }}
          onBlur={(e) => {
            if (!e.currentTarget.contains(e.relatedTarget as Node | null) && !volumeDragging.current) {
              setVolumeOpen(false);
            }
          }}
        >
          <FavoriteButton videoId={videoId} className={fading} />
          {currentTrack && (
            <TrackMenu
              track={currentTrack}
              className={fading}
              placement="above-start"
            />
          )}
          {hasLyrics && (
            <button
              className={fading}
              aria-label="Lyrics"
              aria-pressed={sidePanel === 'lyrics'}
              onClick={() => toggleSidePanel('lyrics')}
            >
              {sidePanel === 'lyrics' ? <LyricsActiveIcon size={18} /> : <LyricsIcon size={18} />}
            </button>
          )}
          <button
            className={fading}
            aria-label="Up Next"
            aria-pressed={sidePanel === 'up-next'}
            onClick={() => toggleSidePanel('up-next')}
          >
            <UpNextIcon size={18} />
          </button>
          <button
            className={`${fading} ${remote ? 'text-key' : ''}`}
            aria-label="Devices"
            aria-pressed={sidePanel === 'devices'}
            onClick={() => toggleSidePanel('devices')}
          >
            <MonitorSmartphone size={18} />
          </button>
          <VolumeControl
            open={volumeOpen}
            onOpen={openVolume}
            onDragChange={(dragging) => {
              volumeDragging.current = dragging;
              if (!dragging && !volumeHover.current) scheduleCloseVolume();
            }}
          />
        </div>
      </GlassCard>
    </div>
  );
}

