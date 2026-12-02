import { create } from 'zustand';
import type { Track } from '@/data/music/types';
import {
  clearOfflineTracks,
  deleteOfflineTrack,
  getAllOfflineTracks,
  type OfflineTrackRecord,
} from './offlineStore';
import { downloadTrack } from '@/playback/download';
import { trackLog } from '@/playback/trackLog';

interface DownloadsState {
  downloadedIds: Set<string>;
  downloadingIds: Set<string>;
  playlistProgress: Record<string, { total: number; done: number }>;
  records: OfflineTrackRecord[];
  tracks: Track[];
  totalBytes: number;
  initialized: boolean;
  notice: { text: string; at: number } | null;

  init: () => Promise<void>;
  isDownloaded: (videoId: string) => boolean;
  isDownloading: (videoId: string) => boolean;
  isPlaylistDownloading: (playlistId: string) => boolean;
  isPlaylistDownloaded: (tracks: Track[]) => boolean;
  getPlaylistProgress: (playlistId: string) => { total: number; done: number } | null;
  download: (track: Track) => Promise<void>;
  downloadPlaylist: (playlistId: string, tracks: Track[]) => Promise<void>;
  remove: (videoId: string) => Promise<void>;
  removePlaylist: (tracks: Track[]) => Promise<void>;
  clearAll: () => Promise<void>;
  refresh: () => Promise<void>;
}

export const useDownloads = create<DownloadsState>()((set, get) => ({
  downloadedIds: new Set<string>(),
  downloadingIds: new Set<string>(),
  playlistProgress: {},
  records: [],
  tracks: [],
  totalBytes: 0,
  initialized: false,
  notice: null,

  init: async () => {
    if (get().initialized) return;
    await get().refresh();
    set({ initialized: true });
  },

  refresh: async () => {
    try {
      const records = await getAllOfflineTracks();
      const downloadedIds = new Set(records.map((r) => r.videoId));
      const tracks = records.map((r) => r.track);
      const totalBytes = records.reduce((sum, r) => sum + (r.sizeBytes || 0), 0);
      set({ records, tracks, downloadedIds, totalBytes });
    } catch {
      // Ignore initial IndexedDB error
    }
  },

  isDownloaded: (videoId: string) => {
    return get().downloadedIds.has(videoId);
  },

  isDownloading: (videoId: string) => {
    return get().downloadingIds.has(videoId);
  },

  isPlaylistDownloading: (playlistId: string) => {
    return Boolean(get().playlistProgress[playlistId]);
  },

  isPlaylistDownloaded: (tracks: Track[]) => {
    if (!tracks.length) return false;
    const { downloadedIds } = get();
    return tracks.every((t) => downloadedIds.has(t.videoId));
  },

  getPlaylistProgress: (playlistId: string) => {
    return get().playlistProgress[playlistId] ?? null;
  },

  download: async (track: Track) => {
    if (get().downloadedIds.has(track.videoId) || get().downloadingIds.has(track.videoId)) {
      return;
    }

    const nextDownloading = new Set(get().downloadingIds);
    nextDownloading.add(track.videoId);
    set({ downloadingIds: nextDownloading, notice: { text: `Downloading “${track.title}”…`, at: Date.now() } });

    try {
      const record = await downloadTrack(track);
      const nextDownloadingAfter = new Set(get().downloadingIds);
      nextDownloadingAfter.delete(track.videoId);

      const nextDownloaded = new Set(get().downloadedIds);
      nextDownloaded.add(track.videoId);

      const nextRecords = [record, ...get().records.filter((r) => r.videoId !== track.videoId)];
      const nextTracks = nextRecords.map((r) => r.track);
      const totalBytes = nextRecords.reduce((sum, r) => sum + (r.sizeBytes || 0), 0);

      set({
        downloadingIds: nextDownloadingAfter,
        downloadedIds: nextDownloaded,
        records: nextRecords,
        tracks: nextTracks,
        totalBytes,
        notice: { text: `Downloaded “${track.title}”`, at: Date.now() },
      });
    } catch (error) {
      const msg = error instanceof Error ? error.message : String(error);
      trackLog.e(`Offline download failed: ${msg}`, track.videoId);
      const nextDownloadingAfter = new Set(get().downloadingIds);
      nextDownloadingAfter.delete(track.videoId);
      set({
        downloadingIds: nextDownloadingAfter,
        notice: { text: `Download failed: ${msg}`, at: Date.now() },
      });
      throw error;
    }
  },

  downloadPlaylist: async (playlistId: string, tracks: Track[]) => {
    const { downloadedIds } = get();
    const toDownload = tracks.filter((t) => t.videoId && !downloadedIds.has(t.videoId));
    if (toDownload.length === 0) return;

    set((state) => ({
      playlistProgress: {
        ...state.playlistProgress,
        [playlistId]: { total: toDownload.length, done: 0 },
      },
    }));

    for (const track of toDownload) {
      try {
        let timer: ReturnType<typeof setTimeout>;
        const timeoutPromise = new Promise<never>((_, reject) => {
          timer = setTimeout(() => {
            reject(new Error(`Download timed out after 60s for track "${track.title}" (${track.videoId})`));
          }, 60_000);
        });

        await Promise.race([get().download(track), timeoutPromise]).finally(() => {
          clearTimeout(timer!);
        });
      } catch (err) {
        console.warn(`Failed to download ${track.title} in playlist ${playlistId}:`, err);
        // Ensure downloadingIds cleans up so UI doesn't show perpetual spinner for failed track
        set((state) => {
          const next = new Set(state.downloadingIds);
          next.delete(track.videoId);
          return { downloadingIds: next };
        });
      } finally {
        set((state) => {
          const current = state.playlistProgress[playlistId];
          if (!current) return state;
          return {
            playlistProgress: {
              ...state.playlistProgress,
              [playlistId]: { ...current, done: current.done + 1 },
            },
          };
        });
      }
      // Pacing delay (500ms) between downloads to prevent Google / CDN stream throttling
      await new Promise((r) => setTimeout(r, 500));
    }

    setTimeout(() => {
      set((state) => {
        const next = { ...state.playlistProgress };
        delete next[playlistId];
        return { playlistProgress: next };
      });
    }, 1500);
  },

  remove: async (videoId: string) => {
    await deleteOfflineTrack(videoId);
    const nextDownloaded = new Set(get().downloadedIds);
    nextDownloaded.delete(videoId);

    const nextRecords = get().records.filter((r) => r.videoId !== videoId);
    const nextTracks = nextRecords.map((r) => r.track);
    const totalBytes = nextRecords.reduce((sum, r) => sum + (r.sizeBytes || 0), 0);

    set({
      downloadedIds: nextDownloaded,
      records: nextRecords,
      tracks: nextTracks,
      totalBytes,
    });
  },

  removePlaylist: async (tracks: Track[]) => {
    const { downloadedIds } = get();
    for (const track of tracks) {
      if (downloadedIds.has(track.videoId)) {
        await get().remove(track.videoId);
      }
    }
  },

  clearAll: async () => {
    await clearOfflineTracks();
    set({
      downloadedIds: new Set(),
      downloadingIds: new Set(),
      records: [],
      tracks: [],
      totalBytes: 0,
    });
  },
}));

// Initialize store immediately in browser
if (typeof window !== 'undefined') {
  void useDownloads.getState().init();
}
