import { fetchJson, findLossless, reportLoadFailures, useAddons, type LosslessResult } from '@/addons/client';
import { findJioSaavn, type SaavnStream } from '@/addons/jiosaavn';
import { getOfflineTrack } from '@/data/download/offlineStore';
import { asDesktopAudio } from '@/playback/nativeAudio';
import { consumePrewarmedStream, getPrewarmedStream } from '@/playback/losslessPreload';
import { SabrStreamingAdapter } from 'googlevideo/sabr-streaming-adapter';
import { buildSabrFormat } from 'googlevideo/utils';
import shaka from 'shaka-player/dist/shaka-player.compiled';
import { Constants, Utils, YT, type Innertube } from 'youtubei.js/web';
import { timed, trackLog } from '../trackLog';
import { botguard } from './botguard';
import {
  hasNativeDesktopAudio,
  isMacDesktop,
  isTauriDesktop,
  registerDesktopStreamProxy,
  resolveDirectYoutubeAudio,
} from '@/extension/tauriBridge';
import { ytAuthSnapshot } from '@/extension/useYtAuth';
import { bridgeYtFetch, getInnertube, getSignedInnertube } from './innertube';
import { headersToGenericObject, makeResponse } from './shakaHelpers';
import {
  CLIENT_ATTEMPTS,
  usesWebPo,
  excludeClient,
  playerRequest,
  resolvePlayer,
  UnplayableError,
  type PlayerClientName,
  type ResolvedPlayer,
} from './resolver';
import { ShakaPlayerAdapter } from './ShakaPlayerAdapter';

/** How often, and how far apart, a search that only failed on server errors is asked again. */
const LOSSLESS_RETRIES = 3;
const LOSSLESS_RETRY_MS = 12_000;

/** What the engine knows about the track it loaded. */
export interface LoadedTrack {
  videoId: string;
  title: string;
  author: string;
  durationSec: number;
  /** Largest first. */
  thumbnails: { url: string; width: number; height: number }[];
  client: PlayerClientName | 'ADDON' | 'JIOSAAVN' | 'LOCAL';
  /** The audio format actually selected, e.g. "251 opus 140kbps". */
  format: string;
  loudnessDb: number | null;
}

/** A music video's picture: a video-only DASH manifest over the same response's direct URLs. */
export interface VideoStream {
  videoId: string;
  manifest: string;
  /** Width over height of the largest rendition, e.g. 16/9. */
  aspect: number;
}

/**
 * A square picture is YouTube's art track (a song): the album artwork as a
 * still video. Only a wider picture is a music video worth playing.
 */
const MIN_VIDEO_ASPECT = 1.2;

export class SupersededError extends Error {
  override readonly name = 'SupersededError';
}

/** How long to wait before re-asking after the server sent no media (its backoffs measured 0-2s). */
const RETRY_STREAMING_SECONDS = 2;

/** Waiting longer than this for the first audio means the client's stream isn't going to start. */
const FIRST_AUDIO_TIMEOUT_MS = 15_000;

/**
 * YouTube playback in the browser (prompt §5.2): a player request through
 * YouTube.js, then audio only through Shaka, from the response's direct URLs
 * when it has them (VISIONOS does, and that's what plays; see
 * web/docs/youtube-playback.md) and over SABR through googlevideo otherwise.
 *
 * One engine, one `<audio>` element. Loading a new track supersedes whatever
 * was loading before. A client that fails to stream is excluded for the track
 * and the next one in the walk is tried, at the same position.
 */
export class YouTubeEngine {
  readonly audio: HTMLAudioElement;
  private player: shaka.Player | null = null;
  private adapter: SabrStreamingAdapter | null = null;
  private yt: Innertube | null = null;
  private generation = 0;
  private loading = false;
  private current: { videoId: string; client: PlayerClientName; signed: boolean } | null = null;
  /** The response the playing track streams from, when it has direct URLs; the video picture comes from it too. */
  private direct: ResolvedPlayer | null = null;
  private preferredCodecs: string[];
  private addonTrack: LoadedTrack | null = null;
  private stallWatch: ReturnType<typeof setInterval> | null = null;
  private lastProgressAt = 0;
  private lastProgressTime = -1;
  private retriedStallAt = -1;
  private midTrackRefreshes: { videoId: string; count: number; lastAt: number } | null = null;

  /** Raised when a track can't be played at all, after every fallback. */
  onFatal: (videoId: string, message: string, permanent: boolean) => void = () => {};
  /** Raised when the engine moved a track to another client mid-playback. */
  onRecovered: (track: LoadedTrack) => void = () => {};

  constructor(audio: HTMLAudioElement) {
    this.audio = audio;
    // Opus (itag 251) when the browser can decode it in MSE, AAC (140)
    // otherwise; on macOS WKWebView, AAC-LC (mp4a) uses hardware MSE decoding
    // cleanly without WebM/Opus WebKit MSE stalls.
    const opus = typeof MediaSource !== 'undefined' && MediaSource.isTypeSupported('audio/webm; codecs="opus"');
    this.preferredCodecs = isMacDesktop() ? (opus ? ['mp4a', 'opus'] : ['mp4a']) : opus ? ['opus', 'mp4a'] : ['mp4a'];

    const stopWatch = () => {
      if (this.stallWatch !== null) {
        clearInterval(this.stallWatch);
        this.stallWatch = null;
      }
    };
    const markProgress = () => {
      this.lastProgressTime = this.audio.currentTime;
      this.lastProgressAt = performance.now();
    };
    const ensureWatch = () => {
      if (this.audio.paused || this.audio.ended) return;
      if (this.stallWatch !== null) return;
      markProgress();
      this.stallWatch = setInterval(() => {
        if (this.audio.paused || this.audio.ended) {
          stopWatch();
          return;
        }
        if (this.loading || (!this.current && !this.addonTrack)) {
          markProgress();
          return;
        }
        if (Math.abs(this.audio.currentTime - this.lastProgressTime) > 0.15) {
          markProgress();
          return;
        }
        const limit = this.current && Math.abs(this.retriedStallAt - this.audio.currentTime) <= 1 ? 6_000 : 8_000;
        if (performance.now() - this.lastProgressAt >= limit) {
          this.recoverFromStall();
        }
      }, 1_000);
    };
    audio.addEventListener('playing', () => {
      markProgress();
      ensureWatch();
    });
    audio.addEventListener('seeked', () => {
      markProgress();
      ensureWatch();
    });
    audio.addEventListener('waiting', ensureWatch);
    audio.addEventListener('stalled', ensureWatch);
    audio.addEventListener('pause', stopWatch);
    audio.addEventListener('ended', stopWatch);
    audio.addEventListener('timeupdate', () => {
      if (Math.abs(this.audio.currentTime - this.lastProgressTime) > 0.15) {
        markProgress();
      }
      if (!this.audio.paused && !this.audio.ended) ensureWatch();
    });
    audio.addEventListener('error', () => {
      if (!this.loading && asDesktopAudio(this.audio)?.isNativeActive) {
        this.recoverFromStall(true);
      }
    });
  }

  private recoverFromStall(force = false): void {
    if (this.loading || this.audio.ended || (!force && this.audio.paused)) return;
    if (!force && Math.abs(this.audio.currentTime - this.lastProgressTime) > 0.15) {
      this.lastProgressTime = this.audio.currentTime;
      this.lastProgressAt = performance.now();
      return;
    }
    const resumeAt = this.audio.currentTime;
    const current = this.current;
    const native = asDesktopAudio(this.audio);
    if (current) {
      if (this.player && !native?.isNativeActive && Math.abs(this.retriedStallAt - resumeAt) > 1) {
        this.retriedStallAt = resumeAt;
        this.lastProgressAt = performance.now();
        trackLog.w(`Playback stalled at ${resumeAt.toFixed(1)}s; retrying stream`, current.videoId);
        this.player.retryStreaming(RETRY_STREAMING_SECONDS);
        return;
      }
      const canRefreshSameClient =
        native?.isNativeActive &&
        (!this.midTrackRefreshes ||
          this.midTrackRefreshes.videoId !== current.videoId ||
          (this.midTrackRefreshes.count < 3 && resumeAt > this.midTrackRefreshes.lastAt + 10));
      if (canRefreshSameClient) {
        const prevCount = this.midTrackRefreshes?.videoId === current.videoId ? this.midTrackRefreshes.count : 0;
        this.midTrackRefreshes = { videoId: current.videoId, count: prevCount + 1, lastAt: resumeAt };
        this.lastProgressAt = performance.now();
        trackLog.w(`Playback hit error/stall at ${resumeAt.toFixed(1)}s on ${current.client}; refreshing stream URL`, current.videoId);
        this.load(current.videoId, { startSec: resumeAt, autoplay: true, isRecovery: true })
          .then((track) => this.onRecovered(track))
          .catch((failure: unknown) => {
            if (failure instanceof SupersededError) return;
            void this.stop();
            this.onFatal(current.videoId, describe(failure), failure instanceof UnplayableError);
          });
        return;
      }
      trackLog.w(`Playback remained stalled at ${resumeAt.toFixed(1)}s; switching client`, current.videoId);
      this.current = null;
      excludeClient(current.videoId, current.client, 'playback stalled', current.signed);
      this.load(current.videoId, { startSec: resumeAt, autoplay: true, isRecovery: true })
        .then((track) => this.onRecovered(track))
        .catch((failure: unknown) => {
          if (failure instanceof SupersededError) return;
          void this.stop();
          this.onFatal(current.videoId, describe(failure), failure instanceof UnplayableError);
        });
      return;
    }
    const addon = this.addonTrack;
    if (addon) {
      this.addonTrack = null;
      this.lastProgressAt = performance.now();
      trackLog.w(`Playback stalled at ${resumeAt.toFixed(1)}s on ${addon.client}; falling back to YouTube`, addon.videoId);
      this.load(addon.videoId, { startSec: resumeAt, autoplay: true, tryAddons: false })
        .then((track) => this.onRecovered(track))
        .catch((failure: unknown) => {
          if (failure instanceof SupersededError) return;
          void this.stop();
          this.onFatal(addon.videoId, describe(failure), failure instanceof UnplayableError);
        });
    }
  }

  private async ensurePlayer(): Promise<shaka.Player> {
    if (this.player) return this.player;
    shaka.polyfill.installAll();
    if (!shaka.Player.isBrowserSupported()) throw new Error('This browser can’t play YouTube streams (no Media Source Extensions)');
    const player = new shaka.Player();
    player.configure({
      manifest: { disableVideo: true, disableText: true, disableThumbnails: true },
      abr: { enabled: false },
      preferredAudioCodecs: this.preferredCodecs,
      // Based on Kira's streaming settings, with one measured change.
      //
      // The SABR server paces delivery and answers requests past what it's
      // willing to send with no media; Shaka treats those as failures. Kira
      // lets Shaka retry them (8 attempts, exponential backoff), but a Shaka
      // retry re-sends the same request object, and googlevideo builds the
      // SABR body once, in a request filter. So every retry replays a stale
      // body: the old player time and the cold-start PO token minted before
      // the real one was ready (measured: retries a minute later still carried
      // the body built at 0.4s). With no Shaka-level retries, the failure
      // callback restarts streaming instead, which builds a fresh request.
      streaming: {
        bufferingGoal: 120,
        rebufferingGoal: 2,
        bufferBehind: 300,
        retryParameters: { maxAttempts: 1, baseDelay: 1000, backoffFactor: 1, fuzzFactor: 0.5, timeout: 30_000 },
        // A refusal is handled by moving to the next client (onShakaError);
        // retrying it would only collect more 403s.
        failureCallback: (error: shaka.util.Error) => {
          if (!isRefusal(error) && !this.audio.paused) player.retryStreaming(RETRY_STREAMING_SECONDS);
        },
      },
    });
    await player.attach(asDesktopAudio(this.audio)?.htmlElement ?? this.audio);
    player.addEventListener('error', (event) => this.onShakaError((event as unknown as { detail: shaka.util.Error }).detail));
    this.player = player;
    return player;
  }

  /** Pays the cold costs before the first tap (InnerTubeXResolver.warm): the session, the player script, BotGuard. */
  async warm(): Promise<void> {
    this.yt ??= await getInnertube();
    await botguard.init().catch((error: unknown) => trackLog.w(`BotGuard warm-up failed: ${String(error)}`));
  }

  /**
   * Loads [videoId] and starts it at [startSec]. Resolves once audio is
   * actually flowing; rejects with [UnplayableError] for a settled "no",
   * [SupersededError] if another load replaced this one.
   */
  async load(
    videoId: string,
    { startSec = 0, autoplay = true, tryAddons = true, isRecovery = false, hint }: {
      startSec?: number; autoplay?: boolean; tryAddons?: boolean; isRecovery?: boolean;
      /** The YouTube Music names (the queue's): what other catalogs are searched by, not the video's channel. */
      hint?: { title: string; artist: string; album?: string | null };
    } = {},
  ): Promise<LoadedTrack> {
    if (!isRecovery) {
      this.midTrackRefreshes = null;
    }
    useAddons.setState({ checkingVideoId: null });
    const generation = ++this.generation;
    this.loading = true;
    this.addonTrack = null;
    const started = performance.now();
    trackLog.i(`loading at ${startSec.toFixed(1)}s`, videoId);
    try {
      // -1. Check local music library files on desktop
      if (videoId.startsWith('local-') && hasNativeDesktopAudio()) {
        const native = asDesktopAudio(this.audio);
        if (native) {
          const { listLocalLibrary } = await import('@/playback/desktopAudioApi');
          const { tracks } = await listLocalLibrary();
          const local = tracks.find((t) => t.id === videoId);
          if (local) {
            await this.player?.unload().catch(() => {});
            this.adapter?.dispose();
            this.adapter = null;
            this.direct = null;
            this.current = null;
            await native.loadNativeUrl(
              local.path,
              '',
              startSec,
              autoplay,
              local.durationSec || undefined,
            );
            this.checkCurrent(generation);
            return {
              videoId,
              title: local.title,
              author: local.artist,
              durationSec: Math.round(local.durationSec || native.duration || 0),
              thumbnails: [],
              client: 'LOCAL',
              format: `${local.codec} ${local.bitrate}kbps local`,
              loudnessDb: null,
            };
          }
        }
      }

      // 0. Check offline storage for downloaded tracks
      try {
        const offline = await getOfflineTrack(videoId);
        if (offline?.audioBlob) {
          trackLog.i(`starting directly from offline storage: ${offline.format}`, videoId);
          if (this.player) {
            await this.player.unload().catch(() => {});
            await this.player.detach().catch(() => {});
          }
          this.checkCurrent(generation);
          this.audio.crossOrigin = null;
          this.adapter?.dispose();
          this.adapter = null;
          this.direct = null;
          this.current = null;

          const native = asDesktopAudio(this.audio);
          if (native && hasNativeDesktopAudio()) {
            const { blobToBase64 } = await import('@/data/download/offlineStore');
            const b64 = await blobToBase64(offline.audioBlob);
            this.checkCurrent(generation);
            await native.loadNativeBase64(
              b64,
              offline.mimeType,
              startSec,
              autoplay,
              offline.track.durationSec || undefined,
            );
            this.checkCurrent(generation);
          } else {
            const blobUrl = URL.createObjectURL(offline.audioBlob);
            this.audio.src = blobUrl;
            if (startSec > 0) {
              this.audio.currentTime = startSec;
            }
            this.checkCurrent(generation);
            if (autoplay) {
              await this.audio.play().catch((error: unknown) => {
                if (error instanceof DOMException && error.name === 'NotAllowedError') {
                  trackLog.w('autoplay was blocked by the browser; waiting for a tap', videoId);
                } else throw error;
              });
            }
            await this.firstAudio(generation);
            this.checkCurrent(generation);
          }
          const track: LoadedTrack = {
            videoId,
            title: hint?.title || offline.track.title || '',
            author: hint?.artist || offline.track.artists.map((a) => a.name).join(', ') || '',
            durationSec: offline.track.durationSec || Math.round(this.audio.duration || 0),
            thumbnails: offline.track.thumbnail ? [{ url: offline.track.thumbnail, width: 300, height: 300 }] : [],
            client: 'ADDON',
            format: `${offline.format} (Offline)`,
            loudnessDb: null,
          };
          this.addonTrack = track;
          useAddons.setState({ status: `Offline · ${offline.format}` });
          trackLog.i(`playing directly via offline storage ${track.format}, first audio after ${Math.round(performance.now() - started)}ms`, videoId);
          return track;
        }
      } catch (offlineError) {
        if (offlineError instanceof SupersededError) throw offlineError;
        trackLog.w(`offline playback error: ${describe(offlineError)}`, videoId);
        if (typeof navigator !== 'undefined' && !navigator.onLine) {
          throw new UnplayableError(`Offline playback failed: ${describe(offlineError)}`);
        }
      }

      const prewarmed = getPrewarmedStream(videoId);
      if (prewarmed && tryAddons) {
        try {
          trackLog.i(`starting directly with pre-warmed ${prewarmed.format}`, videoId);
          const native = asDesktopAudio(this.audio);
          if (
            native &&
            hasNativeDesktopAudio() &&
            prewarmed.mime !== 'application/dash+xml'
          ) {
            await this.player?.unload().catch(() => {});
            this.checkCurrent(generation);
            this.adapter?.dispose();
            this.adapter = null;
            this.direct = null;
            this.current = null;
            await native.loadNativeUrl(
              prewarmed.url,
              prewarmed.mime,
              startSec,
              autoplay,
              prewarmed.durationSec || undefined,
            );
            this.checkCurrent(generation);
          } else {
            if (native) await native.useHtmlAudio();
            const player = await this.ensurePlayer();
            this.checkCurrent(generation);
            const targetEl = native?.htmlElement ?? this.audio;
            if (player.getMediaElement() !== targetEl) {
              await player.attach(targetEl);
            }
            await player.unload();
            this.checkCurrent(generation);
            this.audio.crossOrigin = prewarmed.cors ? 'anonymous' : null;
            this.adapter?.dispose();
            this.adapter = null;
            this.direct = null;
            this.current = null;
            for (const scheme of ['http', 'https']) {
              shaka.net.NetworkingEngine.registerScheme(
                scheme,
                shaka.net.HttpFetchPlugin.parse,
                shaka.net.NetworkingEngine.PluginPriority.FALLBACK,
              );
            }
            await player.load(prewarmed.url, startSec, prewarmed.mime);
            this.checkCurrent(generation);
            if (startSec === 0 && this.audio.currentTime > 0.5) this.audio.currentTime = 0;
            if (autoplay) {
              await this.audio.play().catch((error: unknown) => {
                if (error instanceof DOMException && error.name === 'NotAllowedError') {
                  trackLog.w('autoplay was blocked by the browser; waiting for a tap', videoId);
                } else throw error;
              });
            }
            await this.firstAudio(generation);
            this.checkCurrent(generation);
          }
          const track: LoadedTrack = {
            videoId,
            title: hint?.title || '',
            author: hint?.artist || '',
            durationSec:
              prewarmed.durationSec ||
              Math.round(this.player?.seekRange().end ?? (Number.isFinite(this.audio.duration) ? this.audio.duration : 0)),
            thumbnails: [],
            client: prewarmed.client,
            format: prewarmed.format,
            loudnessDb: null,
          };
          this.addonTrack = track;
          if (prewarmed.statusNote) useAddons.setState({ status: prewarmed.statusNote });
          consumePrewarmedStream(videoId);
          trackLog.i(`playing directly via pre-warmed ${track.client}, ${track.format}, first audio after ${Math.round(performance.now() - started)}ms`, videoId);
          return track;
        } catch (error) {
          if (error instanceof SupersededError) throw error;
          trackLog.w(`pre-warmed stream failed to load: ${describe(error)}; falling back to YouTube`, videoId);
          consumePrewarmedStream(videoId);
        }
      }

      // Desktop LastWave-style native VISIONOS resolution avoids WKWebView/IndexedDB stale visitorData
      // and avoids Web clients (c=WEB_REMIX/WEB) whose direct URLs 403 past 1 MB.
      const native = asDesktopAudio(this.audio);
      if (native && hasNativeDesktopAudio()) {
        try {
          const directRust = await timed('Rust VISIONOS resolve', videoId, () =>
            resolveDirectYoutubeAudio(videoId, isRecovery),
          );
          this.checkCurrent(generation);
          if (directRust?.url) {
            await this.player?.unload().catch(() => {});
            this.adapter?.dispose();
            this.adapter = null;
            this.direct = null;
            this.current = { videoId, client: 'VISIONOS', signed: false };
            await timed('VISIONOS native load', videoId, () =>
              native.loadNativeUrl(
                directRust.url,
                directRust.mime || 'audio/mp4',
                startSec,
                autoplay,
                directRust.durationSec || undefined,
                {},
                directRust.loudnessDb ?? null,
              ),
            );
            this.checkCurrent(generation);
            const kbps = Math.round((directRust.bitrate ?? 0) / 1000);
            const track: LoadedTrack = {
              videoId,
              title: directRust.title || '',
              author: directRust.author || '',
              durationSec: directRust.durationSec || Math.round(native.duration || 0),
              thumbnails: [...(directRust.thumbnails ?? [])].sort((a, b) => b.width - a.width),
              client: 'VISIONOS',
              format: `${directRust.itag} ${directRust.codec} ${kbps}kbps native`,
              loudnessDb: directRust.loudnessDb ?? null,
            };
            trackLog.i(
              `playing via ${track.client}, ${track.format}, first audio after ${Math.round(performance.now() - started)}ms (t=${this.audio.currentTime.toFixed(1)}s)`,
              videoId,
            );
            const addons = useAddons.getState();
            if (tryAddons && (addons.jioSaavn || addons.sources.some((s) => s.enabled))) {
              void this.upgradeAddon(track, generation, hint);
            }
            return track;
          }
        } catch (error) {
          if (error instanceof SupersededError) throw error;
          trackLog.w(`Rust VISIONOS stream failed: ${describe(error)}; falling back to JS resolver`, videoId);
        }
      }

      const player = await this.ensurePlayer();
      this.yt ??= await timed('InnerTube session', videoId, getInnertube);
      void botguard.init().catch((error: unknown) => trackLog.w(`BotGuard init failed: ${String(error)}`, videoId));

      const skip = new Set<PlayerClientName>();
      let lastError: unknown = null;
      let yt = this.yt;
      let signed = false;
      for (let attempt = 0; attempt < CLIENT_ATTEMPTS; attempt++) {
        let resolved: ResolvedPlayer;
        try {
          resolved = await timed('player request', videoId, () => resolvePlayer(yt, videoId, skip, signed));
        } catch (error) {
          // An age gate is a verdict on the visitor, not the track: ask again
          // as the signed-in user, through the extension (prompt §5.3).
          if (!(error instanceof UnplayableError && error.ageGated) || signed || !ytAuthSnapshot().signedIn) throw error;
          trackLog.i('age-restricted; asking again signed in', videoId);
          yt = await timed('signed-in InnerTube session', videoId, getSignedInnertube);
          signed = true;
          skip.clear();
          attempt = -1;
          continue;
        }
        this.checkCurrent(generation);
        try {
          const track = await this.startStream(player, resolved, startSec, autoplay, generation);
          trackLog.i(
            `playing via ${track.client}, ${track.format}, first audio after ${Math.round(performance.now() - started)}ms (t=${this.audio.currentTime.toFixed(1)}s)`,
            videoId,
          );
          const addons = useAddons.getState();
          if (tryAddons && (addons.jioSaavn || addons.sources.some(s => s.enabled))) void this.upgradeAddon(track, generation, hint);
          return track;
        } catch (error) {
          if (error instanceof SupersededError) throw error;
          lastError = error;
          skip.add(resolved.client);
          excludeClient(videoId, resolved.client, `streaming failed: ${describe(error)}`, resolved.signed);
        }
      }
      throw lastError instanceof Error ? lastError : new Error('No YouTube client could stream this track');
    } catch (error) {
      if (!(error instanceof SupersededError)) {
        trackLog.e(`load failed: ${describe(error)}`, videoId);
      }
      throw error;
    } finally {
      if (generation === this.generation) this.loading = false;
    }
  }

  /**
   * Resolve in the background; normal playback starts immediately. The verified
   * files are tried best first, and a file whose stream won't load gives way to the
   * next; a search that came back empty only because servers erred is asked again
   * a few times while the song plays.
   */
  private async upgradeAddon(track: LoadedTrack, generation: number, hint?: { title: string; artist: string; album?: string | null }): Promise<void> {
    useAddons.setState({ checkingVideoId: track.videoId });
    try { await this.findAndUpgradeAddon(track, generation, hint); }
    finally { if (generation === this.generation) useAddons.setState({ checkingVideoId: null }); }
  }

  /**
   * Moves the playing track onto [url] at the position it's at, the way the
   * FLAC upgrade always has. True once its audio is flowing.
   */
  private async switchTo(track: LoadedTrack, generation: number, url: string, mime: string, client: 'ADDON' | 'JIOSAAVN', format: string, cors = true): Promise<boolean> {
    const at = this.audio.currentTime, playing = !this.audio.paused;
    const native = asDesktopAudio(this.audio);
    if (native && hasNativeDesktopAudio() && mime !== 'application/dash+xml') {
      await this.player?.unload().catch(() => {});
      this.checkCurrent(generation);
      this.adapter?.dispose(); this.adapter = null; this.direct = null; this.current = null;
      await native.loadNativeUrl(url, mime, at, playing, track.durationSec || undefined);
      this.checkCurrent(generation);
      this.addonTrack = { ...track, client, format, loudnessDb: null };
      this.onRecovered(this.addonTrack);
      return true;
    }

    if (native) await native.useHtmlAudio();
    const player = await this.ensurePlayer(); this.checkCurrent(generation);
    const targetEl = native?.htmlElement ?? this.audio;
    if (player.getMediaElement() !== targetEl) {
      await player.attach(targetEl);
    }
    await player.unload(); this.checkCurrent(generation);
    // A file server without CORS still plays in an element that doesn't ask for CORS (nothing here routes audio through Web Audio).
    this.audio.crossOrigin = cors ? 'anonymous' : null;
    this.adapter?.dispose(); this.adapter = null; this.direct = null; this.current = null;
    for (const scheme of ['http', 'https']) shaka.net.NetworkingEngine.registerScheme(scheme, shaka.net.HttpFetchPlugin.parse, shaka.net.NetworkingEngine.PluginPriority.FALLBACK);
    await player.load(url, 0, mime); this.checkCurrent(generation);
    await this.firstAudio(generation); this.checkCurrent(generation);
    // On Tauri WKWebView, seeking a freshly loaded stream to `at` before playback
    // advances audio.currentTime to `at` (~10s) while decoding starts at 0:00, desyncing lyrics.
    const shouldSeek = !isTauriDesktop();
    if (shouldSeek && at > 0.5 && this.audio.seekable.length > 0 && this.audio.seekable.end(this.audio.seekable.length - 1) >= at) {
      this.audio.currentTime = at;
    } else if (!shouldSeek && this.audio.currentTime > 0.5) {
      this.audio.currentTime = 0;
    }
    if (playing) await this.audio.play();
    this.checkCurrent(generation);
    this.addonTrack = { ...track, client, format, loudnessDb: null };
    this.onRecovered(this.addonTrack);
    return true;
  }

  /**
   * JioSaavn and the FLAC search go out together, as on Android. Whichever
   * answers first is acted on: JioSaavn's 320 kbps usually does and plays
   * while the FLAC is still being verified; a verified FLAC then takes over.
   * A FLAC whose stream won't load gives way to the next, then to JioSaavn,
   * and only then back to YouTube.
   */
  private async findAndUpgradeAddon(track: LoadedTrack, generation: number, hint?: { title: string; artist: string; album?: string | null }): Promise<void> {
    const recording = { title: hint?.title || track.title, artist: hint?.artist || track.author.replace(/ - Topic$/, ''), duration: track.durationSec };
    const addons = useAddons.getState();
    const anyFlac = addons.lossless && addons.sources.some(s => s.enabled);
    const flac = anyFlac ? findLossless(recording).catch(() => null) : Promise.resolve(null);
    const saavnSearch: Promise<SaavnStream | null> = addons.jioSaavn
      ? findJioSaavn({ ...recording, album: hint?.album }, fetchJson).then(({ stream, note }) => {
          trackLog.i(note, track.videoId);
          if (!anyFlac) useAddons.setState({ status: note });
          return stream;
        }).catch(() => null)
      : Promise.resolve(null);
    let saavn: SaavnStream | null = null;
    const saavnFormat = 'JioSaavn · AAC 320 kbps';
    const flacFirst = await Promise.race([flac.then((r) => !!r?.ranked.length), saavnSearch.then(() => false)]);
    if (!flacFirst) {
      saavn = await saavnSearch;
      if (saavn && generation === this.generation && track.durationSec - this.audio.currentTime >= 20) {
        this.loading = true;
        try { await this.switchTo(track, generation, saavn.url, 'audio/mp4', 'JIOSAAVN', saavnFormat); }
        catch (error) {
          if (generation !== this.generation) return;
          trackLog.w(`JioSaavn's stream didn't load: ${describe(error)}`, track.videoId);
          saavn = null;
        } finally { if (generation === this.generation) this.loading = false; }
      }
    }
    let search = await flac;
    for (let retry = 0; anyFlac && retry < LOSSLESS_RETRIES && search && !search.ranked.length && search.transient; retry++) {
      await new Promise(resolve => setTimeout(resolve, LOSSLESS_RETRY_MS));
      if (generation !== this.generation || track.durationSec - this.audio.currentTime < 20 + LOSSLESS_RETRY_MS / 1000) return;
      search = await findLossless(recording).catch(() => null);
    }
    const enabled = (source: LosslessResult) => useAddons.getState().sources.some(s => s.id === source.sourceId && s.enabled);
    const candidates = search?.ranked.filter(enabled) ?? [];
    if (!candidates.length || generation !== this.generation) return;
    if (track.durationSec - this.audio.currentTime < 20) return;
    this.loading = true;
    const failures: string[] = [];
    try {
      for (const source of candidates) {
        try {
          const mime = source.manifest === 'hls' ? 'application/x-mpegURL' : source.manifest === 'dash' ? 'application/dash+xml' : 'audio/flac';
          await this.switchTo(track, generation, source.url, mime, 'ADDON', `${source.provider} · FLAC ${source.bits}-bit ${(source.rate / 1000).toFixed(1)} kHz`, source.cors);
          return;
        } catch (error) {
          if (generation !== this.generation) return;
          failures.push(`${source.provider}: ${describe(error)}`);
          trackLog.w(`${source.provider}'s FLAC didn't load: ${describe(error)}`, track.videoId);
        }
      }
      reportLoadFailures(failures);
      // JioSaavn, when it was found, before YouTube.
      saavn ??= await saavnSearch;
      if (saavn) {
        try { await this.switchTo(track, generation, saavn.url, 'audio/mp4', 'JIOSAAVN', saavnFormat); return; }
        catch (error) { if (generation !== this.generation) return; trackLog.w(`JioSaavn's stream didn't load: ${describe(error)}`, track.videoId); }
      }
      const recovered = await this.load(track.videoId, { startSec: this.audio.currentTime, autoplay: !this.audio.paused, tryAddons: false }).catch(() => null);
      if (recovered) this.onRecovered(recovered);
    } finally { if (generation === this.generation) this.loading = false; }
  }

  private checkCurrent(generation: number) {
    if (generation !== this.generation) throw new SupersededError('Replaced by a newer load');
  }

  private async startStream(
    player: shaka.Player,
    resolved: ResolvedPlayer,
    startSec: number,
    autoplay: boolean,
    generation: number,
  ): Promise<LoadedTrack> {
    const { videoId, client, info, signed } = resolved;
    const direct = hasDirectAudio(info);
    const native = asDesktopAudio(this.audio);

    if (direct && native && hasNativeDesktopAudio() && !usesWebPo(client)) {
      const bestFmt = pickBestAudioFormat(info, ['mp4a', 'opus']);
      if (bestFmt) {
        await player.unload().catch(() => {});
        this.adapter?.dispose();
        this.adapter = null;
        this.current = { videoId, client, signed };
        this.direct = resolved;

        let streamUrl = await bestFmt.decipher(resolved.yt.session.player);
        this.checkCurrent(generation);
        if (usesWebPo(client)) {
          const pot = await botguard.mint(videoId);
          this.checkCurrent(generation);
          if (pot) {
            const parsed = new URL(streamUrl);
            parsed.searchParams.set('pot', pot);
            streamUrl = parsed.toString();
          }
        }
        const basic = info.basic_info;
        await timed(`${client} native load`, videoId, () =>
          native.loadNativeUrl(
            streamUrl,
            bestFmt.mime_type ?? 'audio/mp4',
            startSec,
            autoplay,
            basic.duration ?? undefined,
          ),
        );
        this.checkCurrent(generation);
        const codec = (bestFmt.mime_type ?? '').includes('opus') ? 'opus' : 'mp4a';
        const kbps = Math.round((bestFmt.bitrate ?? 0) / 1000);
        return {
          videoId,
          title: basic.title ?? '',
          author: basic.author ?? '',
          durationSec: basic.duration ?? Math.round(native.duration || 0),
          thumbnails: [...(basic.thumbnail ?? [])]
            .map((t) => ({ url: t.url, width: t.width, height: t.height }))
            .sort((a, b) => b.width - a.width),
          client,
          format: `${bestFmt.itag} ${codec} ${kbps}kbps native`,
          loudnessDb: info.player_config?.audio_config?.loudness_db ?? null,
        };
      }
    }

    if (native) await native.useHtmlAudio();
    const targetEl = native?.htmlElement ?? this.audio;
    if (player.getMediaElement() !== targetEl) {
      await player.attach(targetEl);
    }
    await player.unload();
    this.adapter?.dispose();
    this.adapter = null;
    this.current = { videoId, client, signed };
    this.direct = null;

    const manifest = direct ? await this.directManifest(resolved) : await this.sabrManifest(player, resolved);
    this.checkCurrent(generation);
    const mode = direct ? 'direct' : 'SABR';

    this.audio.crossOrigin = 'anonymous';
    await timed(`${client} ${mode} load`, videoId, () =>
      player.load(`data:application/dash+xml;base64,${btoa(manifest)}`, startSec, 'application/dash+xml'),
    );
    this.checkCurrent(generation);
    if (startSec === 0 && this.audio.currentTime > 0.5) this.audio.currentTime = 0;
    const format = `${this.selectAudio(player)} ${mode}`;
    if (direct) this.direct = resolved;

    if (autoplay) {
      await this.audio.play().catch((error: unknown) => {
        // Autoplay without a gesture is refused; the track is loaded and the
        // play button will start it.
        if (error instanceof DOMException && error.name === 'NotAllowedError') {
          trackLog.w('autoplay was blocked by the browser; waiting for a tap', videoId);
        } else throw error;
      });
    }
    await this.firstAudio(generation);
    this.checkCurrent(generation);
    if (startSec === 0 && this.audio.currentTime > 0.5) {
      trackLog.w(`startStream landed at ${this.audio.currentTime.toFixed(2)}s; resetting to 0s`, videoId);
      this.audio.currentTime = 0;
    }

    const basic = info.basic_info;
    return {
      videoId,
      title: basic.title ?? '',
      author: basic.author ?? '',
      durationSec: basic.duration ?? Math.round(player.seekRange().end),
      thumbnails: [...(basic.thumbnail ?? [])]
        .map((t) => ({ url: t.url, width: t.width, height: t.height }))
        .sort((a, b) => b.width - a.width),
      client,
      format,
      loudnessDb: info.player_config?.audio_config?.loudness_db ?? null,
    };
  }

  /**
   * A plain DASH manifest over the response's own audio URLs, which Shaka
   * fetches by byte range. This is how Android plays YouTube: InnerTubeX runs
   * with SABR off and plays the direct URLs a client like VISIONOS returns.
   * YouTube.js deciphers each URL (signature and n parameter) with the player
   * script while rendering the manifest.
   */
  private async directManifest({ videoId, client, info }: ResolvedPlayer): Promise<string> {
    // BotGuard clients attach the streaming token to every media URL, as
    // InnerTubeX does on Android (`pot`, bound to the videoId).
    const pot = usesWebPo(client) ? await botguard.mint(videoId) : undefined;
    const bestItag = pickBestAudioItag(info, this.preferredCodecs);
    const rawManifest = await info.toDash({
      format_filter: (format) => {
        if (format.has_video || !format.has_audio) return true;
        if (bestItag !== null) return format.itag !== bestItag || !!(format as { is_drc?: boolean }).is_drc;
        return false;
      },
      url_transformer: (url) => {
        if (pot) url.searchParams.set('pot', pot);
        return url;
      },
      manifest_options: { include_thumbnails: false },
    });

    let manifest = rawManifest;
    let useDesktopFallbackPlugin = false;
    if (isTauriDesktop()) {
      const rewritten = await rewriteDashBaseUrls(rawManifest);
      manifest = rewritten.manifest;
      useDesktopFallbackPlugin = !rewritten.proxied;
    }

    // The SABR adapter's dispose() unregisters Shaka's http(s) schemes
    // outright; put Shaka's own fetch plugin back before a plain load (routing
    // via our 127.0.0.1 loopback proxy on desktop, or desktopDirectPlugin fallback).
    const schemePlugin: shaka.extern.SchemePlugin = useDesktopFallbackPlugin
      ? desktopDirectPlugin
      : shaka.net.HttpFetchPlugin.parse;
    for (const scheme of ['http', 'https']) {
      shaka.net.NetworkingEngine.registerScheme(
        scheme,
        schemePlugin,
        shaka.net.NetworkingEngine.PluginPriority.FALLBACK,
      );
    }
    return manifest;
  }

  /**
   * The playing track's picture, if it's a music video: its video-only
   * renditions from the same response, as a DASH manifest for a second,
   * muted player. Null for a song (YouTube's square art track), for a track
   * that streams over SABR, and while nothing is loaded.
   */
  async videoStream(): Promise<VideoStream | null> {
    const resolved = this.direct;
    if (!resolved) return null;
    const { videoId, client, info } = resolved;
    const pictures = (info.streaming_data?.adaptive_formats ?? []).filter(
      (f) => f.has_video && !f.has_audio && f.width && f.height && (f.url || f.signature_cipher || f.cipher),
    );
    const largest = pictures.sort((a, b) => b.width! * b.height! - a.width! * a.height!)[0];
    if (!largest || largest.width! / largest.height! < MIN_VIDEO_ASPECT) return null;
    const pot = usesWebPo(client) ? await botguard.mint(videoId) : undefined;
    let manifest = await info.toDash({
      // YouTube.js drops the formats this returns true for.
      format_filter: (format) => !format.has_video || format.has_audio,
      url_transformer: (url) => {
        if (pot) url.searchParams.set('pot', pot);
        return url;
      },
      manifest_options: { include_thumbnails: false },
    });
    if (isTauriDesktop()) {
      manifest = (await rewriteDashBaseUrls(manifest)).manifest;
    }
    return { videoId, manifest, aspect: largest.width! / largest.height! };
  }

  /** The SABR session: googlevideo's adapter in front of Shaka (Kira, googlevideo's example). */
  private async sabrManifest(player: shaka.Player, { videoId, client, info, yt }: ResolvedPlayer): Promise<string> {
    const streaming = info.streaming_data!;
    const sessionClient = yt.session.context.client;
    // Kira and googlevideo's example describe the session's own client here.
    const adapter = new SabrStreamingAdapter({
      playerAdapter: new ShakaPlayerAdapter(),
      clientInfo: {
        osName: sessionClient.osName,
        osVersion: sessionClient.osVersion,
        clientName: parseInt(Constants.CLIENT_NAME_IDS[sessionClient.clientName as keyof typeof Constants.CLIENT_NAME_IDS]),
        clientVersion: sessionClient.clientVersion,
      },
    });

    // The GVS token is bound to the videoId. A cold-start token answers at
    // once and the real one is minted in the background, so a VOD never
    // waits on BotGuard (Kira).
    const coldStart = await botguard.coldStartToken(videoId);
    let webPoToken: string | undefined;
    let minting = false;
    adapter.onMintPoToken(async () => {
      if (!webPoToken && !minting) {
        minting = true;
        void botguard.mint(videoId).then((token) => {
          webPoToken = token;
          minting = false;
        });
      }
      return webPoToken ?? coldStart;
    });

    adapter.onReloadPlayerResponse(async (reloadContext) => {
      trackLog.d(`SABR asked for a fresh player response (${client})`, videoId);
      const response = await playerRequest(yt, videoId, client, reloadContext);
      const reloaded = new YT.VideoInfo([response], yt.actions, Utils.generateRandomString(16));
      adapter.setStreamingURL(await yt.session.player!.decipher(reloaded.streaming_data?.server_abr_streaming_url));
      adapter.setUstreamerConfig(
        (reloaded.player_config ?? info.player_config)?.media_common_config.media_ustreamer_request_config
          ?.video_playback_ustreamer_config,
      );
    });

    adapter.attach(player);
    this.adapter = adapter;

    adapter.setStreamingURL(await yt.session.player!.decipher(streaming.server_abr_streaming_url));
    adapter.setUstreamerConfig(info.player_config?.media_common_config.media_ustreamer_request_config?.video_playback_ustreamer_config);
    adapter.setServerAbrFormats(streaming.adaptive_formats.map(buildSabrFormat));

    return info.toDash({
      manifest_options: { is_sabr: true, captions_format: 'vtt', include_thumbnails: false },
    });
  }

  /** Picks Opus 251 (else AAC 140): the preferred codec's highest bitrate, avoiding DRC renditions. */
  private selectAudio(player: shaka.Player): string {
    const tracks = player.getVariantTracks().filter((t) => !/drc/i.test(t.originalAudioId ?? ''));
    for (const codec of this.preferredCodecs) {
      const best = tracks
        .filter((t) => t.audioCodec?.startsWith(codec))
        .sort((a, b) => (b.audioBandwidth ?? b.bandwidth) - (a.audioBandwidth ?? a.bandwidth))[0];
      if (best) {
        if (!best.active) player.selectVariantTrack(best, true);
        const itag = (best.originalAudioId ?? '').split('-')[0];
        return `${itag} ${codec} ${Math.round((best.audioBandwidth ?? best.bandwidth) / 1000)}kbps`;
      }
    }
    const active = player.getVariantTracks().find((t) => t.active);
    return active ? `${active.originalAudioId} ${active.audioCodec}` : 'unknown';
  }

  /** Resolves once the element has data to play, or rejects after the timeout. */
  private firstAudio(generation: number): Promise<void> {
    const audio = this.audio;
    if (audio.readyState >= HTMLMediaElement.HAVE_FUTURE_DATA) return Promise.resolve();
    return new Promise((resolve, reject) => {
      const done = () => {
        clearTimeout(timer);
        audio.removeEventListener('canplay', done);
        if (generation !== this.generation) reject(new SupersededError('Replaced by a newer load'));
        else resolve();
      };
      const timer = setTimeout(() => {
        audio.removeEventListener('canplay', done);
        reject(new Error(`no audio within ${FIRST_AUDIO_TIMEOUT_MS / 1000}s`));
      }, FIRST_AUDIO_TIMEOUT_MS);
      audio.addEventListener('canplay', done);
    });
  }

  /**
   * After the track started: if googlevideo refused this client (HTTP 401/403,
   * or stream protection saying a token is required), exclude it and pick the
   * track up on the next client where it stopped. Anything else is the
   * server's pacing or a transient failure, which the failure callback retries.
   */
  private onShakaError(error: shaka.util.Error) {
    if (this.addonTrack && !this.loading && error.severity === shaka.util.Error.Severity.CRITICAL) {
      const track = this.addonTrack; this.addonTrack = null;
      void this.load(track.videoId, { startSec: this.audio.currentTime, autoplay: !this.audio.paused, tryAddons: false })
        .then(t => this.onRecovered(t)).catch(() => this.onFatal(track.videoId, 'Audio source failed', false));
      return;
    }
    const current = this.current;
    const line = `Shaka error ${error.code} (severity ${error.severity}): ${describe(error)}`;
    const refusal = isRefusal(error);
    if (!refusal) {
      if (error.severity === shaka.util.Error.Severity.CRITICAL) trackLog.w(line, current?.videoId ?? null);
      else trackLog.d(line, current?.videoId ?? null);
      return;
    }
    trackLog.w(line, current?.videoId ?? null);
    if (this.loading || !current || error.severity !== shaka.util.Error.Severity.CRITICAL) return;
    // Recover once per track and client; later errors from the same stream are echoes.
    this.current = null;
    excludeClient(current.videoId, current.client, `stream error ${error.code}`, current.signed);
    const resumeAt = this.audio.currentTime;
    const wasPlaying = !this.audio.paused;
    this.load(current.videoId, { startSec: resumeAt, autoplay: wasPlaying })
      .then((track) => this.onRecovered(track))
      .catch((failure: unknown) => {
        if (failure instanceof SupersededError) return;
        void this.stop();
        this.onFatal(current.videoId, describe(failure), failure instanceof UnplayableError);
      });
  }

  async stop(): Promise<void> {
    if (this.stallWatch !== null) {
      clearInterval(this.stallWatch);
      this.stallWatch = null;
    }
    this.lastProgressAt = 0;
    this.lastProgressTime = -1;
    this.retriedStallAt = -1;
    this.generation++;
    this.addonTrack = null;
    this.current = null;
    this.direct = null;
    await this.player?.unload();
    await asDesktopAudio(this.audio)?.stopNative();
    this.adapter?.dispose();
    this.adapter = null;
  }
}

const desktopDirectPlugin: shaka.extern.SchemePlugin = (
  uri,
  request,
  requestType,
  progressUpdated,
  headersReceived,
  config,
) => {
  const url = new URL(uri);
  if (!url.hostname.endsWith('.googlevideo.com')) {
    return shaka.net.HttpFetchPlugin.parse(uri, request, requestType, progressUpdated, headersReceived, config);
  }
  const controller = new AbortController();
  const started = performance.now();
  const pending = (async () => {
    const res = await bridgeYtFetch(
      url,
      request.method || 'GET',
      request.headers,
      (request.body ?? undefined) as BodyInit | undefined,
      controller.signal,
      false,
    );
    const headers = headersToGenericObject(res.headers);
    headersReceived(headers);
    const data = await res.arrayBuffer();
    progressUpdated(performance.now() - started, data.byteLength, 0);
    return makeResponse(headers, data, res.status, uri, res.url || uri, request, requestType);
  })();
  return new shaka.util.AbortableOperation(pending, () => {
    controller.abort();
    return Promise.resolve();
  });
};

function pickBestAudioFormat(info: YT.VideoInfo, preferredCodecs: readonly string[]) {
  const candidates = (info.streaming_data?.adaptive_formats ?? []).filter(
    (f) =>
      f.has_audio &&
      !f.has_video &&
      (f.url || f.signature_cipher || f.cipher) &&
      !(f as { is_drc?: boolean }).is_drc,
  );
  for (const codec of preferredCodecs) {
    const matching = candidates
      .filter((f) => (f.mime_type ?? '').includes(codec))
      .sort((a, b) => (b.bitrate ?? 0) - (a.bitrate ?? 0));
    if (matching[0]) return matching[0];
  }
  return candidates[0] ?? null;
}

function pickBestAudioItag(info: YT.VideoInfo, preferredCodecs: readonly string[]): number | null {
  return pickBestAudioFormat(info, preferredCodecs)?.itag ?? null;
}

function unescapeXml(value: string): string {
  return value
    .replace(/&amp;/g, '&')
    .replace(/&lt;/g, '<')
    .replace(/&gt;/g, '>')
    .replace(/&quot;/g, '"')
    .replace(/&apos;/g, "'");
}

function escapeXml(value: string): string {
  return value
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&apos;');
}

async function rewriteDashBaseUrls(manifest: string): Promise<{ manifest: string; proxied: boolean }> {
  const matches = [...manifest.matchAll(/<BaseURL>([^<]+)<\/BaseURL>/g)];
  if (matches.length === 0) return { manifest, proxied: false };
  const replacements = new Map<string, string>();
  let allProxied = true;
  for (const m of matches) {
    const escaped = m[1]!;
    if (replacements.has(escaped)) continue;
    const raw = unescapeXml(escaped);
    let parsed: URL;
    try {
      parsed = new URL(raw);
    } catch {
      allProxied = false;
      continue;
    }
    if (!parsed.hostname.endsWith('.googlevideo.com')) {
      allProxied = false;
      continue;
    }
    const proxiedUrl = await registerDesktopStreamProxy(raw);
    if (!proxiedUrl) {
      allProxied = false;
      continue;
    }
    replacements.set(escaped, escapeXml(proxiedUrl));
  }
  if (replacements.size === 0) return { manifest, proxied: false };
  const rewritten = manifest.replace(/<BaseURL>([^<]+)<\/BaseURL>/g, (full, inner: string) => {
    const mapped = replacements.get(inner);
    return mapped ? `<BaseURL>${mapped}</BaseURL>` : full;
  });
  return { manifest: rewritten, proxied: allProxied };
}

/** Whether the response carries audio URLs to fetch directly (VISIONOS does; the web clients only offer SABR). */
function hasDirectAudio(info: YT.VideoInfo): boolean {
  return !!info.streaming_data?.adaptive_formats.some((f) => f.has_audio && !f.has_video && (f.url || f.signature_cipher || f.cipher));
}

/** googlevideo saying no to this client, as opposed to pacing or a network blip. */
function isRefusal(error: shaka.util.Error): boolean {
  const status = error.data?.[1];
  if (error.code === shaka.util.Error.Code.BAD_HTTP_STATUS && (status === 401 || status === 403)) return true;
  // The adapter's "Server streaming error": stream protection status 3, a token is required.
  return error.code === shaka.util.Error.Code.HTTP_ERROR && error.data?.[0] === 'Server streaming error';
}

function describe(error: unknown): string {
  if (error instanceof shaka.util.Error) {
    const detail = error.data?.[1];
    const status = typeof detail === 'number' ? ` HTTP ${detail}` : detail instanceof Error ? ` (${detail.message})` : '';
    const uri = typeof error.data?.[0] === 'string' ? ` ${error.data[0].slice(0, 80)}` : '';
    return `Shaka ${error.code}${status}${uri}`;
  }
  return error instanceof Error ? error.message : String(error);
}

