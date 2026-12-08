import {
  ArrowUpDown,
  Check,
  ChevronLeft,
  ChevronRight,
  Download,
  Image as ImageIcon,
  ListEnd,
  ListPlus,
  ListStart,
  Loader2,
  MoreHorizontal,
  Pencil,
  Pin,
  Plus,
  Share2,
  Shuffle,
  Trash2,
} from 'lucide-react';
import { useCallback, useState } from 'react';
import { Menu, MenuHeader, MenuItem, type MenuPlacement, MenuSeparator } from '@/components/Menu';
import { CreatePlaylistModal } from '@/components/music/CreatePlaylistModal';
import { useDownloads } from '@/data/download/useDownloads';
import { useAddToPlaylist, useLibraryPlaylists, useSetListSaved, useSignedIn } from '@/data/music/queries';
import type { Track } from '@/data/music/types';
import { usePinnedStore } from '@/data/pinned/pinnedStore';
import { usePlayer } from '@/state/player';
import { shuffleList } from './play';

export interface PlaylistMenuProps {
  id: string;
  title: string;
  kind?: 'album' | 'playlist';
  tracks: Track[];
  thumbnail?: string | null;
  library?: { playlistId: string; saved: boolean } | null;
  className?: string;
  placement?: MenuPlacement;
  onReorder?: () => void;
  onEdit?: () => void;
}

export function PlaylistMenu({
  id,
  title,
  kind = 'playlist',
  tracks,
  thumbnail,
  library,
  className,
  placement,
  onReorder,
  onEdit,
}: PlaylistMenuProps) {
  const [anchor, setAnchor] = useState<HTMLElement | null>(null);
  const [copied, setCopied] = useState(false);
  const [pickingPlaylist, setPickingPlaylist] = useState(false);
  const [creatingPlaylist, setCreatingPlaylist] = useState(false);

  const signedIn = useSignedIn();
  const setSaved = useSetListSaved();
  const playlists = useLibraryPlaylists();
  const addToPlaylist = useAddToPlaylist();
  const playNext = usePlayer((s) => s.playNext);
  const addToQueue = usePlayer((s) => s.addToQueue);

  const downloadedIds = useDownloads((s) => s.downloadedIds);
  const playlistProgress = useDownloads((s) => s.playlistProgress[id]);
  const downloadPlaylist = useDownloads((s) => s.downloadPlaylist);
  const removePlaylist = useDownloads((s) => s.removePlaylist);

  const isPinned = usePinnedStore((s) => s.isPinned(id));
  const togglePin = usePinnedStore((s) => s.togglePin);

  const handleTogglePin = () => {
    togglePin({
      id,
      kind: 'playlist',
      title,
      subtitle: `${tracks.length} songs`,
      thumbnail: thumbnail ?? null,
      artists: [],
      album: null,
      wide: false,
      durationSec: null,
      explicit: false,
    });
    close();
  };

  const isDownloading = Boolean(playlistProgress);
  const downloadedCount = tracks.filter((t) => t.videoId && downloadedIds.has(t.videoId)).length;
  const isAllDownloaded = tracks.length > 0 && downloadedCount === tracks.length;

  const close = useCallback(() => {
    setAnchor(null);
    setPickingPlaylist(false);
  }, []);

  const saveTracksToPlaylist = async (playlistId: string) => {
    const videoIds = tracks.map((t) => t.videoId).filter(Boolean);
    close();
    for (const videoId of videoIds) {
      await addToPlaylist.mutateAsync({ playlistId, videoId }).catch(() => {});
    }
    useDownloads.setState({
      notice: { text: `Added ${videoIds.length} song(s) from "${title}" to playlist.`, at: Date.now() },
    });
  };

  const handleShare = async () => {
    const url = window.location.href;
    if (navigator.share) {
      try {
        await navigator.share({ title: `Listen to ${title} on AURA`, url });
        close();
        return;
      } catch {
        // Fall back to clipboard
      }
    }
    await navigator.clipboard.writeText(url);
    setCopied(true);
    setTimeout(() => {
      setCopied(false);
      close();
    }, 1500);
  };

  const handleDownloadArtwork = async () => {
    if (!thumbnail) return;
    try {
      const res = await fetch(thumbnail);
      const blob = await res.blob();
      const blobUrl = URL.createObjectURL(blob);
      const a = document.createElement('a');
      a.href = blobUrl;
      a.download = `${title} - Artwork.jpg`;
      document.body.appendChild(a);
      a.click();
      document.body.removeChild(a);
      URL.revokeObjectURL(blobUrl);
    } catch {
      window.open(thumbnail, '_blank');
    }
    close();
  };

  const handleToggleDownload = async () => {
    if (isDownloading) return;
    if (isAllDownloaded) {
      await removePlaylist(tracks);
    } else {
      void downloadPlaylist(id, tracks);
    }
    close();
  };

  const handleRemoveDownloaded = async () => {
    await removePlaylist(tracks);
    close();
  };

  return (
    <>
      <button
        className={
          className ??
          'ot-press grid size-10 place-items-center rounded-full border-[0.75px] border-quaternary bg-quinary text-primary backdrop-blur-xl transition-[scale,background-color] disabled:opacity-40 enabled:hover:bg-quaternary'
        }
        aria-label={`More options for ${title}`}
        aria-haspopup="menu"
        aria-expanded={anchor !== null}
        data-open={anchor !== null || undefined}
        onClick={(event) => {
          event.stopPropagation();
          setAnchor(anchor ? null : event.currentTarget);
        }}
        onDoubleClick={(event) => event.stopPropagation()}
        title="More options"
      >
        {isDownloading ? (
          <Loader2 size={18} className="animate-spin text-key" />
        ) : (
          <MoreHorizontal size={18} strokeWidth={2.2} />
        )}
      </button>

      {anchor && (
        <Menu anchor={anchor} placement={placement} onClose={close} label={title}>
          {pickingPlaylist ? (
            <>
              <MenuItem icon={<ChevronLeft size={14} />} onSelect={() => setPickingPlaylist(false)}>
                Back
              </MenuItem>
              <MenuSeparator />
              <MenuHeader>Save {kind === 'album' ? 'Album' : 'Playlist'} to</MenuHeader>
              <MenuItem
                icon={<Plus size={14} />}
                onSelect={() => {
                  close();
                  setCreatingPlaylist(true);
                }}
              >
                New Playlist…
              </MenuItem>
              {(playlists.data ?? [])
                .filter((p) => p.id !== id)
                .map((p) => (
                  <MenuItem
                    key={p.id}
                    icon={<ListPlus size={14} />}
                    onSelect={() => void saveTracksToPlaylist(p.id)}
                  >
                    {p.title}
                  </MenuItem>
                ))}
            </>
          ) : (
            <>
              {tracks.length > 0 && (
                <>
              <MenuItem
                icon={<ListStart size={15} />}
                onSelect={() => {
                  close();
                  playNext(tracks);
                }}
              >
                Play Next
              </MenuItem>
              <MenuItem
                icon={<ListEnd size={15} />}
                onSelect={() => {
                  close();
                  addToQueue(tracks);
                }}
              >
                Add to Queue
              </MenuItem>
              <MenuItem
                icon={<Shuffle size={15} />}
                onSelect={() => {
                  close();
                  shuffleList(tracks, { source: { title, type: 'playlist', id } });
                }}
              >
                Shuffle
              </MenuItem>
              {onReorder && (
                <MenuItem
                  icon={<ArrowUpDown size={15} />}
                  onSelect={() => {
                    close();
                    onReorder();
                  }}
                >
                  Reorder songs
                </MenuItem>
              )}
              <MenuSeparator />
            </>
          )}
          {onEdit && (
            <>
              <MenuItem
                icon={<Pencil size={15} />}
                onSelect={() => {
                  close();
                  onEdit();
                }}
              >
                Edit playlist
              </MenuItem>
              <MenuSeparator />
            </>
          )}

          {/* Download Playlist option */}
          {tracks.length > 0 && (
            <>
              {isDownloading ? (
                <MenuItem
                  icon={<Loader2 size={15} className="animate-spin text-key" />}
                  disabled
                  onSelect={() => {}}
                >
                  Downloading ({playlistProgress.done}/{playlistProgress.total})…
                </MenuItem>
              ) : isAllDownloaded ? (
                <MenuItem
                  icon={<Trash2 size={15} className="text-red-400" />}
                  destructive
                  onSelect={handleToggleDownload}
                >
                  Remove from downloads
                </MenuItem>
              ) : (
                <MenuItem icon={<Download size={15} />} onSelect={handleToggleDownload}>
                  {downloadedCount > 0
                    ? `Download remaining (${tracks.length - downloadedCount} songs)`
                    : `Download ${kind} (${tracks.length} songs)`}
                </MenuItem>
              )}

              {!isAllDownloaded && downloadedCount > 0 && !isDownloading && (
                <MenuItem
                  icon={<Trash2 size={15} className="text-red-400" />}
                  destructive
                  onSelect={handleRemoveDownloaded}
                >
                  Remove downloaded ({downloadedCount})
                </MenuItem>
              )}
              <MenuSeparator />
            </>
          )}

          {/* Save to Playlist */}
          {signedIn && tracks.length > 0 && (
            <MenuItem
              icon={<ListPlus size={15} />}
              onSelect={() => setPickingPlaylist(true)}
            >
              <span className="flex w-full items-center justify-between gap-2">
                <span>Save to Playlist</span>
                <ChevronRight size={14} className="text-tertiary" />
              </span>
            </MenuItem>
          )}

          {/* Library Saving */}
          {signedIn && library && (
            <MenuItem
              icon={
                library.saved ? (
                  <Check size={15} strokeWidth={2.4} />
                ) : (
                  <Plus size={15} strokeWidth={2.4} />
                )
              }
              onSelect={() => {
                setSaved.mutate({ playlistId: library.playlistId, saved: !library.saved });
                close();
              }}
            >
              {library.saved ? 'Remove from Library' : 'Add to Library'}
            </MenuItem>
          )}

          {/* Pin to Listen again */}
          <MenuItem
            icon={<Pin size={15} className={isPinned ? 'text-key fill-key' : ''} />}
            onSelect={handleTogglePin}
          >
            {isPinned ? 'Unpin from Listen again' : 'Pin to Listen again'}
          </MenuItem>

          {/* Share */}
          <MenuItem icon={<Share2 size={15} />} onSelect={handleShare}>
            {copied ? 'Link Copied!' : kind === 'album' ? 'Share Album' : 'Share Playlist'}
          </MenuItem>

          {/* Download Artwork */}
          {thumbnail && (
            <MenuItem icon={<ImageIcon size={15} />} onSelect={handleDownloadArtwork}>
              Download Artwork
            </MenuItem>
          )}
            </>
          )}
        </Menu>
      )}
      <CreatePlaylistModal
        open={creatingPlaylist}
        onClose={() => setCreatingPlaylist(false)}
        onCreated={(newPlaylistId) => {
          setCreatingPlaylist(false);
          if (newPlaylistId) void saveTracksToPlaylist(newPlaylistId);
        }}
      />
    </>
  );
}
