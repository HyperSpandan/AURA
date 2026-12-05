import { Camera, Loader2, Pencil, RotateCcw, X } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { compressCoverFile, usePlaylistCovers } from '@/data/music/playlistCovers';
import { useRenamePlaylist } from '@/data/music/queries';

export interface EditPlaylistModalProps {
  open: boolean;
  playlistId: string;
  currentTitle: string;
  defaultCover: string | null;
  canRename: boolean;
  onClose: () => void;
}

export function EditPlaylistModal({
  open,
  playlistId,
  currentTitle,
  defaultCover,
  canRename,
  onClose,
}: EditPlaylistModalProps) {
  const savedCustomCover = usePlaylistCovers((s) => s.getCover(playlistId));
  const setStoredCover = usePlaylistCovers((s) => s.setCover);
  const rename = useRenamePlaylist();

  const [title, setTitle] = useState(currentTitle);
  const [coverDraft, setCoverDraft] = useState<string | null>(savedCustomCover);
  const [coverUrlInput, setCoverUrlInput] = useState(savedCustomCover?.startsWith('http') ? savedCustomCover : '');
  const [coverError, setCoverError] = useState('');
  const [processingCover, setProcessingCover] = useState(false);

  const titleRef = useRef<HTMLInputElement>(null);
  const fileRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (!open) return;
    setTitle(currentTitle);
    setCoverDraft(savedCustomCover);
    setCoverUrlInput(savedCustomCover?.startsWith('http') ? savedCustomCover : '');
    setCoverError('');
    rename.reset();
    const id = requestAnimationFrame(() => titleRef.current?.focus());
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape' && !rename.isPending) onClose();
    };
    window.addEventListener('keydown', onKeyDown);
    return () => {
      cancelAnimationFrame(id);
      window.removeEventListener('keydown', onKeyDown);
    };
  }, [open, currentTitle, savedCustomCover]);

  if (!open) return null;

  const previewCover = coverDraft ?? defaultCover;
  const trimmedTitle = title.trim();

  const handleFileChange = async (e: React.ChangeEvent<HTMLInputElement>) => {
    const file = e.target.files?.[0];
    e.target.value = '';
    if (!file) return;
    setCoverError('');
    setProcessingCover(true);
    try {
      const dataUrl = await compressCoverFile(file);
      setCoverDraft(dataUrl);
      setCoverUrlInput('');
    } catch (err) {
      setCoverError(err instanceof Error ? err.message : 'Could not load that image');
    } finally {
      setProcessingCover(false);
    }
  };

  const handleUrlChange = (value: string) => {
    setCoverUrlInput(value);
    setCoverError('');
    const trimmed = value.trim();
    if (!trimmed) {
      setCoverDraft(null);
      return;
    }
    if (/^https?:\/\//i.test(trimmed)) {
      setCoverDraft(trimmed);
    }
  };

  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (rename.isPending || processingCover) return;
    const trimmedUrl = coverUrlInput.trim();
    if (trimmedUrl && !/^https?:\/\//i.test(trimmedUrl)) {
      setCoverError('Cover URL must start with http:// or https://');
      return;
    }
    if (canRename && !trimmedTitle) return;

    if (canRename && trimmedTitle !== currentTitle.trim()) {
      try {
        await rename.mutateAsync({ playlistId, title: trimmedTitle });
      } catch {
        return;
      }
    }
    setStoredCover(playlistId, coverDraft);
    onClose();
  };

  return createPortal(
    <div
      className="fixed inset-0 z-[1200] flex items-center justify-center bg-black/65 p-4 backdrop-blur-sm"
      role="dialog"
      aria-modal="true"
      aria-labelledby="edit-playlist-title"
      onClick={(e) => {
        if (e.target === e.currentTarget && !rename.isPending) onClose();
      }}
    >
      <form
        onSubmit={submit}
        className="w-full max-w-md rounded-2xl border border-hairline bg-elevated p-5 shadow-2xl"
      >
        <div className="mb-4 flex items-center justify-between gap-3">
          <div className="flex items-center gap-2.5">
            <span className="flex size-8 items-center justify-center rounded-lg bg-key/15 text-key">
              <Pencil size={17} />
            </span>
            <h2 id="edit-playlist-title" className="type-title-2-emphasized text-primary">
              Edit Playlist
            </h2>
          </div>
          <button
            type="button"
            onClick={onClose}
            disabled={rename.isPending}
            aria-label="Close"
            className="rounded-lg p-1.5 text-secondary transition-colors hover:bg-surface hover:text-primary disabled:opacity-40"
          >
            <X size={18} />
          </button>
        </div>

        <div className="mb-4 flex items-center gap-4">
          <button
            type="button"
            onClick={() => fileRef.current?.click()}
            disabled={processingCover}
            className="group relative size-24 shrink-0 overflow-hidden rounded-xl border border-hairline bg-surface"
            title="Choose cover image"
          >
            {previewCover ? (
              <img src={previewCover} alt={trimmedTitle || 'Playlist cover'} className="size-full object-cover" />
            ) : (
              <div className="flex size-full items-center justify-center text-secondary">
                <Camera size={24} />
              </div>
            )}
            <div className="absolute inset-0 flex items-center justify-center bg-black/50 opacity-0 transition-opacity group-hover:opacity-100">
              {processingCover ? <Loader2 size={20} className="animate-spin text-white" /> : <Camera size={20} className="text-white" />}
            </div>
          </button>

          <div className="min-w-0 flex-1 space-y-2">
            <input
              ref={fileRef}
              type="file"
              accept="image/*"
              onChange={handleFileChange}
              className="hidden"
            />
            <div className="flex flex-wrap items-center gap-2">
              <button
                type="button"
                onClick={() => fileRef.current?.click()}
                disabled={processingCover}
                className="rounded-lg border border-hairline bg-surface px-3 py-1.5 type-footnote font-medium text-primary transition-colors hover:bg-white/10"
              >
                Upload cover
              </button>
              {coverDraft && (
                <button
                  type="button"
                  onClick={() => {
                    setCoverDraft(null);
                    setCoverUrlInput('');
                    setCoverError('');
                  }}
                  className="inline-flex items-center gap-1 rounded-lg px-2.5 py-1.5 type-footnote text-secondary transition-colors hover:bg-surface hover:text-primary"
                >
                  <RotateCcw size={13} />
                  Reset
                </button>
              )}
            </div>
            <input
              type="url"
              value={coverUrlInput}
              onChange={(e) => handleUrlChange(e.target.value)}
              placeholder="Or paste cover image URL…"
              className="ot-field w-full text-xs"
            />
          </div>
        </div>

        {canRename && (
          <div className="space-y-1.5">
            <label htmlFor="edit-playlist-name" className="block type-footnote text-secondary">
              Name
            </label>
            <input
              ref={titleRef}
              id="edit-playlist-name"
              type="text"
              required
              maxLength={150}
              value={title}
              onChange={(e) => setTitle(e.target.value)}
              placeholder="Playlist name"
              className="ot-field w-full"
            />
          </div>
        )}

        {(coverError || rename.isError) && (
          <p className="mt-3 type-footnote text-red-400">
            {coverError || (rename.error instanceof Error ? rename.error.message : 'Couldn’t save playlist changes.')}
          </p>
        )}

        <div className="mt-5 flex items-center justify-end gap-2.5">
          <button
            type="button"
            onClick={onClose}
            disabled={rename.isPending}
            className="rounded-lg px-3.5 py-2 type-callout font-medium text-secondary transition-colors hover:bg-surface hover:text-primary disabled:opacity-40"
          >
            Cancel
          </button>
          <button
            type="submit"
            disabled={(canRename && !trimmedTitle) || rename.isPending || processingCover}
            className="inline-flex items-center gap-2 rounded-lg bg-key px-4 py-2 type-callout font-semibold text-white transition-opacity hover:opacity-90 disabled:opacity-40"
          >
            {rename.isPending && <Loader2 size={15} className="animate-spin" />}
            Save
          </button>
        </div>
      </form>
    </div>,
    document.body,
  );
}
