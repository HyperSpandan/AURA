import { useCallback, useEffect, useMemo, useState } from 'react';
import { useParams } from 'react-router';
import { DetailHeader } from '@/components/music/DetailHeader';
import { EditPlaylistModal } from '@/components/music/EditPlaylistModal';
import { PlaylistMenu } from '@/components/music/PlaylistMenu';
import { playList, shuffleList } from '@/components/music/play';
import { LoadError, LoadMoreError, NeedsExtension } from '@/components/music/States';
import { TrackList } from '@/components/music/TrackList';
import { LIKED_MUSIC_PLAYLIST } from '@/data/music/library';
import { usePlaylistCovers } from '@/data/music/playlistCovers';
import { useMoveInPlaylist, usePlaylist, useSignedIn, useYouTubeReady } from '@/data/music/queries';
import { LIKED_ID } from '@/data/spotify/api';
import { useSpotifyRows } from '@/data/spotify/queries';
import { useSpotifySignedIn } from '@/extension/useSpotifyAuth';
import { useArtworkColor } from '@/lib/artworkColor';
import { usePageTint } from '@/lib/usePageTint';
import { PlaylistSkeleton } from '@/skeletons/PageSkeletons';
import { detailFooter } from './pageStyles';

/** A playlist (report §14): header, then the artwork track list, loading on as you scroll. */
export default function PlaylistPage() {
  const id = decodeURIComponent(useParams().id ?? '');
  const [reordering, setReordering] = useState(false);
  const [editing, setEditing] = useState(false);
  const signedIn = useSignedIn();
  const customCover = usePlaylistCovers((s) => s.covers[id.replace(/^VL/, '')] ?? null);
  const moveInPlaylist = useMoveInPlaylist();
  const spotifySignedIn = useSpotifySignedIn();
  const { missing } = useYouTubeReady();
  const playlist = usePlaylist(id);
  const header = playlist.data?.pages[0]?.header ?? null;
  const isLikedPage =
    id === LIKED_MUSIC_PLAYLIST ||
    id === `VL${LIKED_MUSIC_PLAYLIST}` ||
    id === 'FEmusic_liked_videos' ||
    (header?.title === 'Liked Music' && !!header?.subtitle?.startsWith('Auto playlist'));
  const spotifyRows = useSpotifyRows(isLikedPage && spotifySignedIn ? LIKED_ID : '');
  usePageTint(useArtworkColor(customCover ?? header?.thumbnail));

  const { hasNextPage, isFetchingNextPage, isFetchNextPageError, fetchNextPage } = playlist;
  useEffect(() => {
    if (isLikedPage && hasNextPage && !isFetchingNextPage && !isFetchNextPageError) {
      void fetchNextPage();
    }
  }, [isLikedPage, hasNextPage, isFetchingNextPage, isFetchNextPageError, fetchNextPage]);
  const onNearEnd = useCallback(() => {
    if (hasNextPage && !isFetchingNextPage && !isFetchNextPageError) void fetchNextPage();
  }, [hasNextPage, isFetchingNextPage, isFetchNextPageError, fetchNextPage]);

  const ytmTracks = playlist.data?.pages.flatMap((page) => page.tracks) ?? [];
  const tracks = useMemo(() => {
    if (!isLikedPage || !spotifySignedIn || !spotifyRows.rows.length) return ytmTracks;
    const spotifyPlayable = spotifyRows.rows.filter((t) => !t.unavailable);
    const seen = new Set(ytmTracks.map((t) => t.videoId));
    const merged = [...ytmTracks];
    for (const t of spotifyPlayable) {
      if (!seen.has(t.videoId)) {
        seen.add(t.videoId);
        merged.push(t);
      }
    }
    return merged;
  }, [isLikedPage, spotifySignedIn, ytmTracks, spotifyRows.rows]);

  const headerInfo = useMemo(() => {
    if (!header) return null;
    const withCover = customCover ? { ...header, thumbnail: customCover } : header;
    if (!isLikedPage || !spotifySignedIn) return withCover;
    return {
      ...withCover,
      meta: `${tracks.length} songs${spotifyRows.matching > 0 ? ` • matching ${spotifyRows.matching} from Spotify…` : ''}`,
    };
  }, [header, customCover, isLikedPage, spotifySignedIn, tracks.length, spotifyRows.matching]);

  if (missing) return <NeedsExtension />;
  if (playlist.isError && !playlist.data) return <LoadError error={playlist.error} onRetry={() => void playlist.refetch()} />;
  if (!playlist.data || !headerInfo) return <PlaylistSkeleton />;

  const canReorder = !isLikedPage && tracks.length > 1;
  const handleMove = (fromIndex: number, toIndex: number) => {
    const moved = ytmTracks[fromIndex];
    if (!moved || fromIndex === toIndex) return;
    // After removing `fromIndex`, the item that will sit right after `moved` at `toIndex`:
    const reordered = [...ytmTracks];
    reordered.splice(fromIndex, 1);
    reordered.splice(toIndex, 0, moved);
    const successor = reordered[toIndex + 1]?.setVideoId ?? null;
    moveInPlaylist.mutate({
      playlistId: id,
      fromIndex,
      toIndex,
      setVideoId: moved.setVideoId ?? null,
      successorSetVideoId: successor,
    });
  };

  const context = { source: { title: headerInfo.title, type: 'playlist' as const, id } };
  return (
    <>
      <DetailHeader
        info={headerInfo}
        canPlay={tracks.length > 0}
        onPlay={() => playList(tracks, 0, context)}
        onShuffle={() => shuffleList(tracks, context)}
        menu={
          <PlaylistMenu
            id={id}
            title={headerInfo.title}
            tracks={tracks}
            thumbnail={headerInfo.thumbnail}
            library={headerInfo.library}
            onReorder={canReorder ? () => setReordering((v) => !v) : undefined}
            onEdit={!isLikedPage ? () => setEditing(true) : undefined}
          />
        }
      />
      <EditPlaylistModal
        open={editing}
        playlistId={id}
        currentTitle={headerInfo.title}
        defaultCover={header?.thumbnail ?? null}
        canRename={!isLikedPage && signedIn}
        onClose={() => setEditing(false)}
      />
      {reordering && canReorder && (
        <div className="mx-(--body-gutter) mb-3 flex items-center justify-between rounded-lg border border-white/10 bg-white/5 px-4 py-2.5 text-sm text-secondary">
          <span>Drag songs or use arrows to reorder</span>
          <button
            type="button"
            onClick={() => setReordering(false)}
            className="rounded-lg bg-key px-3 py-1 text-xs font-semibold text-white transition hover:opacity-90"
          >
            Done
          </button>
        </div>
      )}
      <TrackList
        tracks={tracks}
        variant="playlist"
        onNearEnd={onNearEnd}
        source={context.source}
        reordering={reordering && canReorder}
        onMove={handleMove}
      />
      {isFetchingNextPage && <div className="flex justify-center py-5 type-callout text-secondary">Loading more songs…</div>}
      {playlist.isFetchNextPageError && <LoadMoreError onRetry={() => void fetchNextPage()} />}
      <footer className={detailFooter}>
        <p>{headerInfo.meta}</p>
      </footer>
    </>
  );
}
