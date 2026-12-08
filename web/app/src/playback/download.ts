import { fetchJson, findLossless, useAddons } from '@/addons/client';
import { findJioSaavn } from '@/addons/jiosaavn';
import {
  deleteOfflineTrack,
  getOfflineTrack,
  saveOfflineTrack,
  saveOfflineTrackFromUrl,
  type OfflineTrackRecord,
} from '@/data/download/offlineStore';
import { getBridge } from '@/extension/bridge';
import { isTauriDesktop, resolveDirectYoutubeAudio } from '@/extension/tauriBridge';
import { ytAuthSnapshot } from '@/extension/useYtAuth';
import type { Track } from '@/data/music/types';
import { lookupLyrics, type LyricsResult } from '@/lyrics/repository';
import { SabrStream } from 'googlevideo/sabr-stream';
import { buildSabrFormat, EnabledTrackTypes } from 'googlevideo/utils';
import { Constants, Utils, YT, type Innertube } from 'youtubei.js/web';
import { bridgeYtFetch, getInnertube, getSignedInnertube } from './youtube/innertube';
import { botguard } from './youtube/botguard';
import { playerRequest, resolvePlayer, UnplayableError, usesWebPo, type PlayerClientName } from './youtube/resolver';
import { trackLog } from './trackLog';

async function downloadViaSabr(
  yt: Innertube,
  videoId: string,
  client: PlayerClientName,
  info: InstanceType<typeof YT.VideoInfo>,
): Promise<{ blob: Blob; mime: string; format: string }> {
  const streaming = info.streaming_data;
  if (!streaming?.server_abr_streaming_url) {
    throw new Error(`No SABR URL (${client})`);
  }
  await botguard.init();
  const poToken = await botguard.mint(videoId);
  const sessionClient = yt.session.context.client;
  const sabr = new SabrStream({
    fetch: async (input, init) => {
      if (!isTauriDesktop()) return fetch(input, init);
      const req = input instanceof Request ? input : null;
      const url = new URL(req ? req.url : String(input));
      const hdrs: Record<string, string> = {};
      new Headers(init?.headers ?? req?.headers).forEach((v, k) => (hdrs[k] = v));
      let body: BodyInit | null | undefined = init?.body;
      if (body === undefined && req && (init?.method ?? req.method) !== 'GET') {
        body = await req.arrayBuffer();
      }
      return bridgeYtFetch(url, init?.method ?? req?.method ?? 'GET', hdrs, body, init?.signal ?? req?.signal, false);
    },
    formats: streaming.adaptive_formats.map(buildSabrFormat),
    serverAbrStreamingUrl: await yt.session.player!.decipher(streaming.server_abr_streaming_url),
    videoPlaybackUstreamerConfig:
      info.player_config?.media_common_config.media_ustreamer_request_config?.video_playback_ustreamer_config,
    clientInfo: {
      osName: sessionClient.osName,
      osVersion: sessionClient.osVersion,
      clientName: parseInt(Constants.CLIENT_NAME_IDS[sessionClient.clientName as keyof typeof Constants.CLIENT_NAME_IDS]),
      clientVersion: sessionClient.clientVersion,
    },
    poToken,
    durationMs: (info.basic_info.duration ?? 0) * 1000,
  });

  sabr.on('reloadPlayerResponse', async (reloadContext) => {
    const response = await playerRequest(yt, videoId, client, reloadContext);
    const reloaded = new YT.VideoInfo([response], yt.actions, Utils.generateRandomString(16));
    const url = await yt.session.player!.decipher(reloaded.streaming_data?.server_abr_streaming_url);
    if (url) sabr.setStreamingURL(url);
    const cfg = (reloaded.player_config ?? info.player_config)?.media_common_config.media_ustreamer_request_config?.video_playback_ustreamer_config;
    if (cfg) sabr.setUstreamerConfig(cfg);
  });

  const { audioStream, selectedFormats } = await sabr.start({
    audioFormat: (formats) => {
      const nonDrc = formats.filter((f) => !f.isDrc);
      const pool = nonDrc.length ? nonDrc : formats;
      return (
        pool.filter((f) => f.mimeType?.includes('mp4')).sort((a, b) => b.bitrate - a.bitrate)[0] ??
        pool.sort((a, b) => b.bitrate - a.bitrate)[0]
      );
    },
    preferMP4: true,
    preferOpus: false,
    enabledTrackTypes: EnabledTrackTypes.AUDIO_ONLY,
  });

  const reader = audioStream.getReader();
  const chunks: Uint8Array[] = [];
  while (true) {
    const { done, value } = await Promise.race([
      reader.read(),
      new Promise<{ done: true; value: undefined }>((_, reject) => setTimeout(() => reject(new Error('SABR chunk timeout')), 30000)),
    ]);
    if (done) break;
    if (value) chunks.push(value);
  }
  const mime = selectedFormats.audioFormat.mimeType?.split(';')[0]?.toLowerCase() ?? 'audio/mp4';
  const blob = new Blob(chunks as BlobPart[], { type: mime });
  if (blob.size === 0) throw new Error('Empty SABR stream received');
  const kbps = Math.round((selectedFormats.audioFormat.bitrate || 128000) / 1000);
  const format = mime.includes('webm') ? `Opus ${kbps}kbps` : `AAC ${kbps}kbps`;
  return { blob, mime, format };
}

async function fetchAudioBlob(url: string, mime: string, timeoutMs = 25000): Promise<Blob | null> {
  if (isTauriDesktop()) {
    const bridge = getBridge();
    if (bridge) {
      try {
        const res = await bridge.call('addon.fetch', { url, method: 'GET' }, { timeoutMs });
        if (res.status >= 200 && res.status < 300) {
          if (res.bodyEncoding === 'base64') {
            const binary = atob(res.body);
            const bytes = new Uint8Array(binary.length);
            for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
            const blob = new Blob([bytes], { type: mime });
            if (blob.size > 0) return blob;
          } else if (res.body) {
            const blob = new Blob([res.body], { type: mime });
            if (blob.size > 0) return blob;
          }
        }
      } catch {
        // Fall through to direct fetch
      }
    }
  }
  const res = await fetch(url, { signal: AbortSignal.timeout(timeoutMs) });
  if (!res.ok) return null;
  const blob = await res.blob();
  return blob.size > 0 ? blob : null;
}

async function fetchArtworkDataUrl(url?: string | null): Promise<string | undefined> {
  if (!url) return undefined;
  try {
    const res = await fetch(url, { signal: AbortSignal.timeout(6000) });
    if (!res.ok) return undefined;
    const blob = await res.blob();
    return await new Promise<string>((resolve) => {
      const reader = new FileReader();
      reader.onloadend = () => resolve(reader.result as string);
      reader.onerror = () => resolve(undefined as unknown as string);
      reader.readAsDataURL(blob);
    });
  } catch {
    return undefined;
  }
}

interface AudioSource {
  url?: string;
  blob?: Blob;
  mime: string;
  format: string;
  source: string;
  ext: string;
}

/**
 * Resolves the highest quality audio source available for a track:
 * 1. Lossless FLAC from add-ons (Monochrome, Internet Archive, Musopen)
 * 2. High-bitrate 320 kbps AAC (M4A) from JioSaavn
 * 3. YouTube adaptive audio stream (Opus / AAC)
 */
async function resolveAudioSource(track: Track, allowUrlOnly: boolean): Promise<AudioSource> {
  const artist = track.artists.map((a) => a.name).join(', ') || 'Unknown Artist';
  const recording = {
    title: track.title,
    artist,
    duration: track.durationSec ?? 0,
  };

  // 1. Try FLAC from lossless sources
  try {
    const lossless = await Promise.race([
      findLossless(recording, true),
      new Promise<never>((_, reject) => setTimeout(() => reject(new Error('Lossless search timeout')), 12000)),
    ]);
    for (const candidate of lossless.ranked) {
      if (!candidate?.url) continue;
      const format = candidate.bits && candidate.rate ? `FLAC ${candidate.bits}-bit ${(candidate.rate / 1000).toFixed(1)} kHz` : 'FLAC Lossless';
      if (allowUrlOnly) {
        try {
          // Verify URL is reachable before committing to it
          const head = await fetchAudioBlob(candidate.url, 'audio/flac', 30000);
          if (head) {
            return { blob: head, url: candidate.url, mime: 'audio/flac', format, source: candidate.provider, ext: 'flac' };
          }
        } catch {
          // Try next candidate
        }
      } else {
        trackLog.i(`Fetching lossless FLAC from ${candidate.provider}`, track.videoId);
        const blob = await fetchAudioBlob(candidate.url, 'audio/flac', 30000);
        if (blob) {
          return { blob, mime: 'audio/flac', format, source: candidate.provider, ext: 'flac' };
        }
      }
    }
  } catch (e) {
    trackLog.d(`Lossless search skipped: ${String(e)}`, track.videoId);
  }

  // 2. Try JioSaavn 320 kbps
  try {
    const saavn = await Promise.race([
      findJioSaavn(
        { ...recording, album: track.album?.name },
        fetchJson,
      ),
      new Promise<null>((r) => setTimeout(() => r(null), 12000)),
    ]);
    if (saavn?.stream?.url) {
      if (allowUrlOnly) {
        return { url: saavn.stream.url, mime: 'audio/mp4', format: 'AAC 320kbps', source: 'JioSaavn', ext: 'm4a' };
      }
      trackLog.i(`Fetching 320 kbps AAC from JioSaavn`, track.videoId);
      const blob = await fetchAudioBlob(saavn.stream.url, 'audio/mp4', 25000);
      if (blob) {
        return { blob, mime: 'audio/mp4', format: 'AAC 320kbps', source: 'JioSaavn', ext: 'm4a' };
      }
    }
  } catch (e) {
    trackLog.d(`JioSaavn search skipped: ${String(e)}`, track.videoId);
  }

  // 3. Fallback to YouTube
  trackLog.i(`Resolving YouTube stream for track`, track.videoId);
  const yt = await getInnertube();
  const resolved = await resolvePlayer(yt, track.videoId);
  let format = resolved.info.chooseFormat({ type: 'audio', quality: 'best' });
  if (!format) {
    format = resolved.info.chooseFormat({ type: 'video+audio', quality: 'best' });
  }
  if (!format) {
    throw new Error('No playable audio format found on YouTube');
  }

  const mime = format.mime_type?.split(';')[0]?.toLowerCase() ?? 'audio/mp4';
  const ext = mime.includes('webm') ? 'webm' : mime.includes('opus') ? 'opus' : 'm4a';
  const formatName = format.quality_label || (ext === 'opus' ? 'Opus 160kbps' : 'AAC 128kbps');

  if (allowUrlOnly) {
    try {
      const decipheredUrl = await Promise.race([
        format.decipher(yt.session.player),
        new Promise<string | undefined>((_, reject) => setTimeout(() => reject(new Error('Decipher timeout')), 10000)),
      ]);
      if (decipheredUrl) {
        return { url: decipheredUrl, mime, format: formatName, source: 'YouTube', ext };
      }
    } catch (decipherErr) {
      trackLog.w(`Direct YouTube decipher failed: ${String(decipherErr)}`, track.videoId);
    }
  }

  try {
    const stream = await Promise.race([
      resolved.info.download({ type: 'audio', quality: 'best' }),
      new Promise<never>((_, reject) => setTimeout(() => reject(new Error('YouTube download request timeout')), 15000)),
    ]);
    const reader = stream.getReader();
    const chunks: Uint8Array[] = [];
    try {
      while (true) {
        const chunkPromise = reader.read();
        const timeoutPromise = new Promise<{ done: true; value: undefined }>((_, reject) =>
          setTimeout(() => reject(new Error('Stream chunk timeout')), 15000),
        );
        const { done, value } = await Promise.race([chunkPromise, timeoutPromise]);
        if (done) break;
        if (value) chunks.push(value);
      }
    } catch (err) {
      try {
        await reader.cancel();
      } catch {
        // ignore
      }
      throw err;
    }
    const blob = new Blob(chunks as BlobPart[], { type: mime });
    if (blob.size === 0) throw new Error('Empty audio stream received');
    return { blob, mime, format: formatName, source: 'YouTube', ext };
  } catch (streamError) {
    trackLog.w(`Stream chunking failed, attempting decipher URL: ${String(streamError)}`, track.videoId);
    try {
      const decipheredUrl = await Promise.race([
        format.decipher(yt.session.player),
        new Promise<string | undefined>((_, reject) => setTimeout(() => reject(new Error('Decipher timeout')), 10000)),
      ]);
      if (decipheredUrl) {
        if (allowUrlOnly) {
          return { url: decipheredUrl, mime, format: formatName, source: 'YouTube', ext };
        }
        const blob = await fetchAudioBlob(decipheredUrl, mime, 25000);
        if (blob) {
          return { blob, mime, format: formatName, source: 'YouTube', ext };
        }
      }
    } catch (decipherErr) {
      trackLog.w(`Decipher fallback failed: ${String(decipherErr)}`, track.videoId);
    }
    throw streamError;
  }
}

/**
 * Downloads a track and saves it inside offline storage (native disk on desktop, IndexedDB on web).
 */
export async function downloadTrack(track: Track): Promise<OfflineTrackRecord> {
  trackLog.i(`Starting in-app offline download`, track.videoId);
  const desktop = isTauriDesktop();
  const artist = track.artists.map((a) => a.name).join(', ') || 'Unknown Artist';
  const recording = {
    title: track.title,
    artist,
    duration: track.durationSec ?? 0,
  };

  // Fetch artwork & lyrics in parallel with a short timeout so downloads start promptly.
  const [artworkDataUrl, lyrics] = await Promise.all([
    fetchArtworkDataUrl(track.thumbnail).catch(() => undefined),
    Promise.race([
      lookupLyrics({
        videoId: track.videoId,
        title: track.title,
        artist,
        durationMs: Math.round((track.durationSec ?? 0) * 1000),
        album: track.album?.name ?? null,
      }),
      new Promise<null>((r) => setTimeout(() => r(null), 4000)),
    ]).catch(() => null),
  ]);

  const storedTrack: Track = {
    ...track,
    thumbnail: artworkDataUrl || track.thumbnail,
  };

  if (desktop) {
    const saveFromUrl = (url: string, mimeType: string, format: string, source: string, ext: string) =>
      saveOfflineTrackFromUrl(
        url,
        {
          videoId: track.videoId,
          track: storedTrack,
          mimeType,
          format,
          source,
          downloadedAt: Date.now(),
          artworkDataUrl,
          lyrics,
        },
        ext,
      );

    // 1. Try FLAC candidates directly via Rust (no JS memory or IPC blob overhead)
    try {
      const lossless = await Promise.race([
        findLossless(recording, true),
        new Promise<never>((_, reject) => setTimeout(() => reject(new Error('Lossless search timeout')), 12000)),
      ]);
      for (const candidate of lossless.ranked) {
        if (!candidate?.url) continue;
        const format = candidate.bits && candidate.rate
          ? `FLAC ${candidate.bits}-bit ${(candidate.rate / 1000).toFixed(1)} kHz`
          : 'FLAC Lossless';
        try {
          const saved = await saveFromUrl(candidate.url, 'audio/flac', format, candidate.provider, 'flac');
          trackLog.i(`Saved track to desktop offline storage (${saved.format}, ${(saved.sizeBytes / (1024 * 1024)).toFixed(1)} MB)`, track.videoId);
          return saved;
        } catch (err) {
          trackLog.w(`FLAC download failed from ${candidate.provider}: ${String(err)}`, track.videoId);
        }
      }
    } catch (e) {
      trackLog.d(`Lossless search skipped: ${String(e)}`, track.videoId);
    }

    // 2. Try JioSaavn 320 kbps directly via Rust (if enabled)
    if (useAddons.getState().jioSaavn) {
      try {
        const saavn = await Promise.race([
          findJioSaavn({ ...recording, album: track.album?.name }, fetchJson),
          new Promise<null>((r) => setTimeout(() => r(null), 12000)),
        ]);
        if (saavn?.stream?.url) {
          try {
            const saved = await saveFromUrl(saavn.stream.url, 'audio/mp4', 'AAC 320kbps', 'JioSaavn', 'm4a');
            trackLog.i(`Saved track to desktop offline storage (${saved.format}, ${(saved.sizeBytes / (1024 * 1024)).toFixed(1)} MB)`, track.videoId);
            return saved;
          } catch (err) {
            trackLog.w(`JioSaavn download failed: ${String(err)}`, track.videoId);
          }
        }
      } catch (e) {
        trackLog.d(`JioSaavn search skipped: ${String(e)}`, track.videoId);
      }
    }

    // 3. Fallback to YouTube: use Rust native VISIONOS resolver + reqwest downloader first
    // (mirrors LastWave-Desktop: no BotGuard/SABR needed, embeds ID3/MP4 tags + artwork via lofty).
    try {
      const directRust = await resolveDirectYoutubeAudio(track.videoId, false);
      if (directRust?.url) {
        const mime = directRust.mime?.split(';')[0]?.toLowerCase() || 'audio/mp4';
        const ext = mime.includes('webm') ? 'webm' : mime.includes('opus') ? 'opus' : 'm4a';
        const kbps = Math.round((directRust.bitrate ?? 128000) / 1000);
        const format = `${directRust.codec.toUpperCase()} ${kbps}kbps`;
        try {
          const saved = await saveFromUrl(directRust.url, mime, format, 'YouTube', ext);
          trackLog.i(`Saved track to desktop offline storage via Rust VISIONOS (${saved.format}, ${(saved.sizeBytes / (1024 * 1024)).toFixed(1)} MB)`, track.videoId);
          return saved;
        } catch (err) {
          trackLog.w(`Rust VISIONOS download failed (${String(err)}), retrying with fresh URL`, track.videoId);
          const refreshed = await resolveDirectYoutubeAudio(track.videoId, true);
          if (refreshed?.url) {
            const saved = await saveFromUrl(refreshed.url, mime, format, 'YouTube', ext);
            trackLog.i(`Saved track to desktop offline storage via refreshed Rust VISIONOS (${saved.format})`, track.videoId);
            return saved;
          }
        }
      }
    } catch (err) {
      trackLog.w(`Rust VISIONOS download resolver failed: ${String(err)}`, track.videoId);
    }

    // 3b. JS Innertube fallback if Rust VISIONOS could not resolve (e.g. age-gated signed-in track).
    trackLog.i(`Resolving YouTube stream via JS fallback for desktop download`, track.videoId);
    let yt = await getInnertube();

    type CandidateInfo = { client: PlayerClientName; info: InstanceType<typeof YT.VideoInfo>; activeYt: Innertube };
    const candidates: CandidateInfo[] = [];
    let visionNote = '';
    try {
      const visionRes = await playerRequest(yt, track.videoId, 'VISIONOS');
      const visionInfo = new YT.VideoInfo([visionRes], yt.actions, Utils.generateRandomString(16));
      if (visionInfo.playability_status?.status === 'OK') {
        candidates.push({ client: 'VISIONOS', info: visionInfo, activeYt: yt });
      } else {
        visionNote = `VISIONOS:${visionInfo.playability_status?.status ?? 'ERR'}`;
      }
    } catch (err) {
      visionNote = `VISIONOS:${err instanceof Error ? err.message : String(err)}`;
      trackLog.d(`Direct VISIONOS player request failed: ${visionNote}`, track.videoId);
    }

    if (candidates.length === 0) {
      const skip = new Set<PlayerClientName>(['VISIONOS']);
      const useSigned = ytAuthSnapshot().signedIn;
      const activeYt = useSigned ? await getSignedInnertube().catch(() => yt) : yt;
      const clientOrder: PlayerClientName[] = useSigned ? ['YTMUSIC', 'WEB'] : ['YTMUSIC', 'WEB', 'MWEB'];
      for (const client of clientOrder) {
        try {
          const resolved = await resolvePlayer(activeYt, track.videoId, skip, useSigned && activeYt !== yt);
          candidates.push({ client: resolved.client, info: resolved.info, activeYt: resolved.yt });
          skip.add(resolved.client);
        } catch {
          skip.add(client);
        }
      }
      if (candidates.length === 0 && activeYt !== yt) {
        try {
          const resolved = await resolvePlayer(yt, track.videoId, new Set(['VISIONOS']));
          candidates.push({ client: resolved.client, info: resolved.info, activeYt: resolved.yt });
        } catch (err) {
          throw err;
        }
      }
    }

    let lastError = visionNote || 'No downloadable YouTube stream found';
    for (const { client, info, activeYt } of candidates) {
      // 3a. If this client uses SABR (YTMUSIC/WEB/MWEB), download cleanly via SabrStream + BotGuard.
      if (info.streaming_data?.server_abr_streaming_url) {
        try {
          const { blob, mime, format } = await downloadViaSabr(activeYt, track.videoId, client, info);
          const record: OfflineTrackRecord = {
            videoId: track.videoId,
            track: storedTrack,
            audioBlob: blob,
            mimeType: mime,
            format,
            source: 'YouTube',
            sizeBytes: blob.size,
            downloadedAt: Date.now(),
            artworkDataUrl,
            lyrics,
          };
          await saveOfflineTrack(record);
          trackLog.i(`Saved track to desktop offline storage (${format} via ${client} SABR, ${(blob.size / (1024 * 1024)).toFixed(1)} MB)`, track.videoId);
          return record;
        } catch (sabrErr) {
          lastError = `[${client} SABR] ${sabrErr instanceof Error ? sabrErr.message : String(sabrErr)}`;
          trackLog.w(`SABR download failed: ${lastError}`, track.videoId);
        }
      }

      // 3b. Direct URL formats (e.g. VISIONOS) via Rust reqwest.
      const adaptive = info.streaming_data?.adaptive_formats ?? [];
      const audioFormats = adaptive
        .filter((f) => f.has_audio && !f.has_video)
        .sort((a, b) => {
          const aMp4 = (a.mime_type ?? '').includes('mp4') ? 1 : 0;
          const bMp4 = (b.mime_type ?? '').includes('mp4') ? 1 : 0;
          if (aMp4 !== bMp4) return bMp4 - aMp4;
          return (b.bitrate ?? 0) - (a.bitrate ?? 0);
        });
      if (audioFormats.length === 0) {
        try {
          const fallbackFmt = info.chooseFormat({ type: 'audio', quality: 'best' }) ?? info.chooseFormat({ type: 'video+audio', quality: 'best' });
          if (fallbackFmt) audioFormats.push(fallbackFmt);
        } catch {
          // ignore
        }
      }

      for (const format of audioFormats) {
        const mime = format.mime_type?.split(';')[0]?.toLowerCase() ?? 'audio/mp4';
        const ext = mime.includes('webm') ? 'webm' : mime.includes('opus') ? 'opus' : 'm4a';
        const formatName = format.quality_label || (ext === 'opus' ? 'Opus 160kbps' : 'AAC 128kbps');
        try {
          const decipheredUrl =
            (await Promise.race([
              format.decipher(activeYt.session.player),
              new Promise<string | undefined>((_, reject) => setTimeout(() => reject(new Error('Decipher timeout')), 10000)),
            ]).catch(() => undefined)) || format.url;
          if (!decipheredUrl) continue;
          const finalUrl = new URL(decipheredUrl);
          if (usesWebPo(client) && !finalUrl.searchParams.has('pot')) {
            await botguard.init().catch(() => {});
            const pot = await botguard.mint(track.videoId).catch(() => undefined);
            if (pot) finalUrl.searchParams.set('pot', pot);
          }
          const saved = await saveFromUrl(finalUrl.toString(), mime, formatName, 'YouTube', ext);
          trackLog.i(`Saved track to desktop offline storage (${saved.format} via ${client}, ${(saved.sizeBytes / (1024 * 1024)).toFixed(1)} MB)`, track.videoId);
          return saved;
        } catch (err) {
          lastError = `[${client}/${format.itag ?? '?'}] ${err instanceof Error ? err.message : String(err)}${visionNote ? ` (${visionNote})` : ''}`;
          trackLog.w(`Desktop URL download failed: ${lastError}`, track.videoId);
        }
      }
    }
    throw new Error(lastError);
  }

  const audio = await resolveAudioSource(track, false);
  const blob = audio.blob!;
  const record: OfflineTrackRecord = {
    videoId: track.videoId,
    track: storedTrack,
    audioBlob: blob,
    mimeType: audio.mime,
    format: audio.format,
    source: audio.source,
    sizeBytes: blob.size,
    downloadedAt: Date.now(),
    artworkDataUrl,
    lyrics,
  };

  await saveOfflineTrack(record);
  trackLog.i(`Saved track to offline storage (${audio.format}, ${(blob.size / (1024 * 1024)).toFixed(1)} MB, lyrics: ${lyrics ? 'yes' : 'no'})`, track.videoId);
  return record;
}

/**
 * Removes a track from offline storage.
 */
export async function removeDownloadedTrack(videoId: string): Promise<void> {
  await deleteOfflineTrack(videoId);
  trackLog.i(`Removed track from offline storage`, videoId);
}
