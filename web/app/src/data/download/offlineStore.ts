import type { Track } from '@/data/music/types';
import { isTauriDesktop } from '@/extension/tauriBridge';
import type { LyricsResult } from '@/lyrics/repository';

export interface OfflineTrackRecord {
  videoId: string;
  track: Track;
  audioBlob: Blob;
  mimeType: string;
  format: string;
  source: string;
  sizeBytes: number;
  downloadedAt: number;
  artworkDataUrl?: string;
  lyrics?: LyricsResult | null;
}

const DB_NAME = 'aura_offline_db';
const DB_VERSION = 1;
const STORE_NAME = 'tracks';

let dbPromise: Promise<IDBDatabase> | null = null;

function getDb(): Promise<IDBDatabase> {
  if (dbPromise) return dbPromise;
  if (typeof indexedDB === 'undefined') {
    return Promise.reject(new Error('IndexedDB is not supported in this environment'));
  }

  dbPromise = new Promise((resolve, reject) => {
    const request = indexedDB.open(DB_NAME, DB_VERSION);

    request.onupgradeneeded = (event) => {
      const db = (event.target as IDBOpenDBRequest).result;
      if (!db.objectStoreNames.contains(STORE_NAME)) {
        const store = db.createObjectStore(STORE_NAME, { keyPath: 'videoId' });
        store.createIndex('downloadedAt', 'downloadedAt', { unique: false });
      }
    };

    request.onsuccess = () => resolve(request.result);
    request.onerror = () => {
      dbPromise = null;
      reject(request.error);
    };
  });

  return dbPromise;
}

interface DesktopOfflineMeta {
  videoId: string;
  track: Track;
  mimeType: string;
  format: string;
  source: string;
  sizeBytes: number;
  downloadedAt: number;
  artworkDataUrl?: string;
  lyrics?: LyricsResult | null;
  audioFile: string;
}

function tauriInvoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  const internals = (window as unknown as { __TAURI_INTERNALS__?: { invoke: <R>(c: string, a?: Record<string, unknown>) => Promise<R> } }).__TAURI_INTERNALS__;
  if (!internals) return Promise.reject(new Error('Tauri runtime unavailable'));
  return internals.invoke<T>(cmd, args);
}

export async function blobToBase64(blob: Blob): Promise<string> {
  const bytes = new Uint8Array(await blob.arrayBuffer());
  const chunkSize = 0x8000;
  let binary = '';
  for (let i = 0; i < bytes.length; i += chunkSize) {
    binary += String.fromCharCode(...bytes.subarray(i, i + chunkSize));
  }
  return btoa(binary);
}

function base64ToBlob(base64: string, mimeType: string): Blob {
  const binary = atob(base64);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) {
    bytes[i] = binary.charCodeAt(i);
  }
  return new Blob([bytes], { type: mimeType });
}

function extForMime(mime: string): string {
  const m = mime.toLowerCase();
  if (m.includes('flac')) return 'flac';
  if (m.includes('webm')) return 'webm';
  if (m.includes('opus')) return 'opus';
  return 'm4a';
}

export async function saveOfflineTrackFromUrl(
  url: string,
  record: Omit<OfflineTrackRecord, 'audioBlob' | 'sizeBytes'>,
  ext: string,
): Promise<OfflineTrackRecord> {
  const meta: DesktopOfflineMeta = {
    videoId: record.videoId,
    track: record.track,
    mimeType: record.mimeType,
    format: record.format,
    source: record.source,
    sizeBytes: 0,
    downloadedAt: record.downloadedAt,
    ...(record.artworkDataUrl ? { artworkDataUrl: record.artworkDataUrl } : {}),
    ...(record.lyrics !== undefined ? { lyrics: record.lyrics } : {}),
    audioFile: '',
  };
  const saved = await tauriInvoke<DesktopOfflineMeta>('offline_download_url', { url, meta, ext });
  return {
    ...saved,
    audioBlob: new Blob([], { type: saved.mimeType }),
  };
}

export async function saveOfflineTrack(record: OfflineTrackRecord): Promise<void> {
  if (isTauriDesktop()) {
    const audioBase64 = await blobToBase64(record.audioBlob);
    const ext = extForMime(record.mimeType);
    const meta: DesktopOfflineMeta = {
      videoId: record.videoId,
      track: record.track,
      mimeType: record.mimeType,
      format: record.format,
      source: record.source,
      sizeBytes: record.sizeBytes,
      downloadedAt: record.downloadedAt,
      ...(record.artworkDataUrl ? { artworkDataUrl: record.artworkDataUrl } : {}),
      ...(record.lyrics !== undefined ? { lyrics: record.lyrics } : {}),
      audioFile: '',
    };
    await tauriInvoke('offline_save', { meta, audioBase64, ext });
    return;
  }
  const db = await getDb();
  return new Promise((resolve, reject) => {
    const tx = db.transaction(STORE_NAME, 'readwrite');
    const store = tx.objectStore(STORE_NAME);
    const req = store.put(record);
    req.onsuccess = () => resolve();
    req.onerror = () => reject(req.error);
  });
}

export async function getOfflineTrack(videoId: string): Promise<OfflineTrackRecord | null> {
  if (isTauriDesktop()) {
    try {
      const meta = await tauriInvoke<DesktopOfflineMeta | null>('offline_get_meta', { videoId });
      if (!meta) return null;
      const raw = await tauriInvoke<ArrayBuffer | Uint8Array>('offline_get_bytes', { videoId });
      const buf = raw instanceof Uint8Array ? raw : new Uint8Array(raw);
      return {
        ...meta,
        audioBlob: new Blob([buf.slice()], { type: meta.mimeType }),
      };
    } catch {
      return null;
    }
  }
  try {
    const db = await getDb();
    return new Promise((resolve, reject) => {
      const tx = db.transaction(STORE_NAME, 'readonly');
      const store = tx.objectStore(STORE_NAME);
      const req = store.get(videoId);
      req.onsuccess = () => resolve((req.result as OfflineTrackRecord) || null);
      req.onerror = () => reject(req.error);
    });
  } catch {
    return null;
  }
}

export async function hasOfflineTrack(videoId: string): Promise<boolean> {
  if (isTauriDesktop()) {
    try {
      return await tauriInvoke<boolean>('offline_has', { videoId });
    } catch {
      return false;
    }
  }
  try {
    const db = await getDb();
    return new Promise((resolve, reject) => {
      const tx = db.transaction(STORE_NAME, 'readonly');
      const store = tx.objectStore(STORE_NAME);
      const req = store.count(videoId);
      req.onsuccess = () => resolve(req.result > 0);
      req.onerror = () => reject(req.error);
    });
  } catch {
    return false;
  }
}

export async function getAllOfflineTracks(): Promise<OfflineTrackRecord[]> {
  if (isTauriDesktop()) {
    try {
      const list = await tauriInvoke<DesktopOfflineMeta[]>('offline_list');
      return list.map((meta) => ({
        ...meta,
        audioBlob: new Blob([], { type: meta.mimeType }),
      }));
    } catch {
      return [];
    }
  }
  try {
    const db = await getDb();
    return new Promise((resolve, reject) => {
      const tx = db.transaction(STORE_NAME, 'readonly');
      const store = tx.objectStore(STORE_NAME);
      const req = store.getAll();
      req.onsuccess = () => {
        const list = (req.result as OfflineTrackRecord[]) || [];
        list.sort((a, b) => b.downloadedAt - a.downloadedAt);
        resolve(list);
      };
      req.onerror = () => reject(req.error);
    });
  } catch {
    return [];
  }
}

export async function deleteOfflineTrack(videoId: string): Promise<void> {
  if (isTauriDesktop()) {
    await tauriInvoke('offline_delete', { videoId });
    return;
  }
  const db = await getDb();
  return new Promise((resolve, reject) => {
    const tx = db.transaction(STORE_NAME, 'readwrite');
    const store = tx.objectStore(STORE_NAME);
    const req = store.delete(videoId);
    req.onsuccess = () => resolve();
    req.onerror = () => reject(req.error);
  });
}

export async function clearOfflineTracks(): Promise<void> {
  if (isTauriDesktop()) {
    await tauriInvoke('offline_clear');
    return;
  }
  const db = await getDb();
  return new Promise((resolve, reject) => {
    const tx = db.transaction(STORE_NAME, 'readwrite');
    const store = tx.objectStore(STORE_NAME);
    const req = store.clear();
    req.onsuccess = () => resolve();
    req.onerror = () => reject(req.error);
  });
}

export async function getOfflineStorageUsage(): Promise<{ count: number; totalBytes: number }> {
  const tracks = await getAllOfflineTracks();
  const totalBytes = tracks.reduce((sum, item) => sum + (item.sizeBytes || 0), 0);
  return { count: tracks.length, totalBytes };
}
