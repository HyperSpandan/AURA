import { create } from 'zustand';

const STORAGE_KEY = 'aura:playlist-covers';

function normalizeId(playlistId: string): string {
  return playlistId.replace(/^VL/, '');
}

function loadCovers(): Record<string, string> {
  try {
    const raw = localStorage.getItem(STORAGE_KEY);
    if (!raw) return {};
    const parsed = JSON.parse(raw);
    return parsed && typeof parsed === 'object' ? parsed : {};
  } catch {
    return {};
  }
}

function saveCovers(covers: Record<string, string>) {
  try {
    localStorage.setItem(STORAGE_KEY, JSON.stringify(covers));
  } catch {
    // Ignore quota errors
  }
}

export const usePlaylistCovers = create<{
  covers: Record<string, string>;
  setCover: (playlistId: string, url: string | null) => void;
  getCover: (playlistId: string) => string | null;
}>((set, get) => ({
  covers: loadCovers(),
  setCover: (playlistId, url) => {
    const key = normalizeId(playlistId);
    const next = { ...get().covers };
    if (url && url.trim()) next[key] = url.trim();
    else delete next[key];
    saveCovers(next);
    set({ covers: next });
  },
  getCover: (playlistId) => get().covers[normalizeId(playlistId)] ?? null,
}));

/** Center-crops and scales an image file to a compact 400x400 JPEG data URL for local persistence. */
export function compressCoverFile(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onerror = () => reject(new Error('Could not read the selected image'));
    reader.onload = () => {
      const img = new Image();
      img.onerror = () => reject(new Error('Unsupported image format'));
      img.onload = () => {
        const size = 400;
        const canvas = document.createElement('canvas');
        canvas.width = size;
        canvas.height = size;
        const ctx = canvas.getContext('2d');
        if (!ctx) {
          reject(new Error('Canvas unavailable'));
          return;
        }
        const side = Math.min(img.width, img.height);
        const sx = (img.width - side) / 2;
        const sy = (img.height - side) / 2;
        ctx.drawImage(img, sx, sy, side, side, 0, 0, size, size);
        resolve(canvas.toDataURL('image/jpeg', 0.85));
      };
      img.src = String(reader.result);
    };
    reader.readAsDataURL(file);
  });
}
