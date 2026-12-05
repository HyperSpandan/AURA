import { Loader2, ListPlus, X } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { useCreatePlaylist } from '@/data/music/queries';

export interface CreatePlaylistModalProps {
  open: boolean;
  initialVideoIds?: string[];
  onClose: () => void;
  onCreated?: (playlistId: string) => void;
}

export function CreatePlaylistModal({ open, initialVideoIds = [], onClose, onCreated }: CreatePlaylistModalProps) {
  const [title, setTitle] = useState('');
  const [description, setDescription] = useState('');
  const inputRef = useRef<HTMLInputElement>(null);
  const create = useCreatePlaylist();

  useEffect(() => {
    if (!open) return;
    setTitle('');
    setDescription('');
    create.reset();
    const id = requestAnimationFrame(() => inputRef.current?.focus());
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape' && !create.isPending) onClose();
    };
    window.addEventListener('keydown', onKeyDown);
    return () => {
      cancelAnimationFrame(id);
      window.removeEventListener('keydown', onKeyDown);
    };
  }, [open]);

  if (!open) return null;

  const trimmed = title.trim();
  const submit = (e: React.FormEvent) => {
    e.preventDefault();
    if (!trimmed || create.isPending) return;
    create.mutate(
      { title: trimmed, videoIds: initialVideoIds, description: description.trim() },
      {
        onSuccess: (playlistId) => {
          onClose();
          onCreated?.(playlistId);
        },
      },
    );
  };

  return createPortal(
    <div
      className="fixed inset-0 z-[1200] flex items-center justify-center bg-black/65 p-4 backdrop-blur-sm"
      role="dialog"
      aria-modal="true"
      aria-labelledby="create-playlist-title"
      onClick={(e) => {
        if (e.target === e.currentTarget && !create.isPending) onClose();
      }}
    >
      <form
        onSubmit={submit}
        className="w-full max-w-md rounded-2xl border border-hairline bg-elevated p-5 shadow-2xl"
      >
        <div className="mb-4 flex items-center justify-between gap-3">
          <div className="flex items-center gap-2.5">
            <span className="flex size-8 items-center justify-center rounded-lg bg-key/15 text-key">
              <ListPlus size={18} />
            </span>
            <h2 id="create-playlist-title" className="type-title-2-emphasized text-primary">
              New Playlist
            </h2>
          </div>
          <button
            type="button"
            onClick={onClose}
            disabled={create.isPending}
            aria-label="Close"
            className="rounded-lg p-1.5 text-secondary transition-colors hover:bg-surface hover:text-primary disabled:opacity-40"
          >
            <X size={18} />
          </button>
        </div>

        <div className="space-y-3">
          <div>
            <label htmlFor="new-playlist-name" className="mb-1.5 block type-footnote text-secondary">
              Name
            </label>
            <input
              ref={inputRef}
              id="new-playlist-name"
              type="text"
              required
              maxLength={150}
              value={title}
              onChange={(e) => setTitle(e.target.value)}
              placeholder="My Playlist"
              className="ot-field w-full"
            />
          </div>
          <div>
            <label htmlFor="new-playlist-desc" className="mb-1.5 block type-footnote text-secondary">
              Description (optional)
            </label>
            <input
              id="new-playlist-desc"
              type="text"
              maxLength={500}
              value={description}
              onChange={(e) => setDescription(e.target.value)}
              placeholder="Add a short note"
              className="ot-field w-full"
            />
          </div>
          {create.isError && (
            <p className="type-footnote text-red-400">
              {create.error instanceof Error ? create.error.message : 'Couldn’t create the playlist. Try again.'}
            </p>
          )}
        </div>

        <div className="mt-5 flex items-center justify-end gap-2.5">
          <button
            type="button"
            onClick={onClose}
            disabled={create.isPending}
            className="rounded-lg px-3.5 py-2 type-callout font-medium text-secondary transition-colors hover:bg-surface hover:text-primary disabled:opacity-40"
          >
            Cancel
          </button>
          <button
            type="submit"
            disabled={!trimmed || create.isPending}
            className="inline-flex items-center gap-2 rounded-lg bg-key px-4 py-2 type-callout font-semibold text-white transition-opacity hover:opacity-90 disabled:opacity-40"
          >
            {create.isPending && <Loader2 size={15} className="animate-spin" />}
            Create
          </button>
        </div>
      </form>
    </div>,
    document.body,
  );
}
