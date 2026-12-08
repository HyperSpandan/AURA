import { callDesktopAudio, isTauriDesktop } from '@/extension/tauriBridge';

export interface AudioOutputDeviceInfo {
  id: string;
  name: string;
  isDefault: boolean;
  sampleRate: number;
  channels: number;
}

export interface EqConfig {
  enabled: boolean;
  preampDb: number;
  bands: number[];
  autoeqPreset: string | null;
  customPeq: { freqHz: number; gainDb: number; q: number; kind: 'peaking' | 'lowShelf' | 'highShelf' }[];
  loudnessNorm: boolean;
  targetLufs: number;
}

export interface AutoEqPresetInfo {
  id: string;
  name: string;
  category: string;
  bands: number[];
}

export interface LastFmState {
  connected: boolean;
  enabled: boolean;
  username: string | null;
}

export interface LocalTrackRow {
  id: string;
  path: string;
  title: string;
  artist: string;
  album: string;
  durationSec: number;
  codec: string;
  bitrate: number;
  sampleRate: number;
  sizeBytes: number;
  modifiedUnix: number;
}

export async function listOutputDevices(): Promise<{ devices: AudioOutputDeviceInfo[]; activeDevice: string }> {
  if (!isTauriDesktop()) return { devices: [], activeDevice: '' };
  return callDesktopAudio('audio.listDevices', {});
}

export async function setOutputDevice(deviceId: string | null): Promise<{ activeDevice: string }> {
  return callDesktopAudio('audio.setDevice', { deviceId: deviceId ?? '' });
}

export async function getEqConfig(): Promise<EqConfig> {
  return callDesktopAudio('audio.getEq', {});
}

export async function setEqConfig(cfg: EqConfig): Promise<EqConfig> {
  return callDesktopAudio('audio.setEq', cfg as unknown as Record<string, unknown>);
}

export async function listAutoEqPresets(): Promise<AutoEqPresetInfo[]> {
  if (!isTauriDesktop()) return [];
  return callDesktopAudio<AutoEqPresetInfo[]>('audio.listAutoEq', {});
}

export async function getSpectrumBands(): Promise<number[]> {
  if (!isTauriDesktop()) return [];
  const res = await callDesktopAudio<{ bands: number[] }>('audio.spectrum', {});
  return res.bands ?? [];
}

export async function updateNativeMediaControls(payload: {
  title: string;
  artist: string;
  album?: string;
  coverUrl?: string;
  durationSec?: number;
  playing?: boolean;
  positionSec?: number;
}): Promise<void> {
  if (!isTauriDesktop()) return;
  await callDesktopAudio('media.update', payload as unknown as Record<string, unknown>).catch(() => {});
}

export async function lastfmState(): Promise<LastFmState> {
  if (!isTauriDesktop()) return { connected: false, enabled: false, username: null };
  return callDesktopAudio('lastfm.state', {});
}

export async function lastfmExchangeToken(apiKey: string, apiSecret: string, token: string): Promise<LastFmState> {
  return callDesktopAudio('lastfm.exchangeToken', { apiKey, apiSecret, token });
}

export async function lastfmSetEnabled(enabled: boolean): Promise<void> {
  await callDesktopAudio('lastfm.setEnabled', { enabled });
}

export async function lastfmDisconnect(): Promise<void> {
  await callDesktopAudio('lastfm.disconnect', {});
}

export async function lastfmNowPlaying(artist: string, track: string, album?: string, durationSec?: number): Promise<void> {
  if (!isTauriDesktop()) return;
  await callDesktopAudio('lastfm.nowPlaying', { artist, track, album, durationSec }).catch(() => {});
}

export async function lastfmScrobble(artist: string, track: string, album?: string, timestamp?: number): Promise<void> {
  if (!isTauriDesktop()) return;
  await callDesktopAudio('lastfm.scrobble', { artist, track, album, timestamp }).catch(() => {});
}

export async function scanLocalLibrary(folders: string[]): Promise<{ tracks: LocalTrackRow[]; folders: string[] }> {
  return callDesktopAudio('library.scanLocal', { folders });
}

export async function listLocalLibrary(): Promise<{ tracks: LocalTrackRow[]; folders: string[] }> {
  if (!isTauriDesktop()) return { tracks: [], folders: [] };
  return callDesktopAudio('library.listLocal', {});
}

export async function getLocalArtwork(path: string): Promise<string | null> {
  if (!isTauriDesktop()) return null;
  const res = await callDesktopAudio<{ dataUrl: string | null }>('library.localArtwork', { path });
  return res.dataUrl ?? null;
}

export async function exportDiagnosticBundle(): Promise<string> {
  const res = await callDesktopAudio<{ path: string }>('diag.exportBundle', {});
  return res.path;
}
