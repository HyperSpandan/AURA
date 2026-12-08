import { Plus } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import { Navigate, useNavigate, useParams } from 'react-router';
import { PageHeader } from '@/components/PageHeader';
import { CreatePlaylistModal } from '@/components/music/CreatePlaylistModal';
import { CircleLockup, SquareLockup, VideoLockup } from '@/components/music/Lockups';
import { EmptyState, LoadError, LoadMoreError, NeedsExtension } from '@/components/music/States';
import { TrackList } from '@/components/music/TrackList';
import { isLibrarySection, LIBRARY_SECTIONS, LIKED_MUSIC_PLAYLIST } from '@/data/music/library';
import { usePlaylistCovers } from '@/data/music/playlistCovers';
import { useLibrary, useSignedIn, useYouTubeReady } from '@/data/music/queries';
import { LIKED_ID } from '@/data/spotify/api';
import { useSpotifyPlaylists } from '@/data/spotify/queries';
import { useSpotifySignedIn } from '@/extension/useSpotifyAuth';
import { useYtAuth } from '@/extension/useYtAuth';
import { PlainSkeleton } from '@/skeletons/PageSkeletons';
import { seeAllGrid, seeAllTracks } from './pageStyles';

/** Asks for the next page when [target] scrolls into view. */
function useLoadMore(onVisible: (() => void) | null) {
  const target = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const node = target.current;
    if (!node || !onVisible) return;
    const observer = new IntersectionObserver((entries) => entries.some((e) => e.isIntersecting) && onVisible(), {
      rootMargin: '600px 0px',
    });
    observer.observe(node);
    return () => observer.disconnect();
  }, [onVisible]);
  return target;
}

/** A library section (prompt §5.3): Recently Played, Artists, Albums, Songs, Made for You, All Playlists. */
export default function LibraryPage() {
  const section = useParams().section ?? '';
  const { missing } = useYouTubeReady();
  const auth = useYtAuth();
  const signedIn = useSignedIn();
  const spotifySignedIn = useSpotifySignedIn();
  const isPlaylists = section === 'playlists';
  const navigate = useNavigate();
  const [creating, setCreating] = useState(false);
  const customCovers = usePlaylistCovers((s) => s.covers);
  const spotifyPlaylists = useSpotifyPlaylists();
  const library = useLibrary(isLibrarySection(section) ? section : 'playlists');
  const loadMore = useLoadMore(
    library.hasNextPage && !library.isFetchingNextPage && !library.isFetchNextPageError
      ? () => void library.fetchNextPage()
      : null,
  );

  if (!isLibrarySection(section)) return <Navigate to="/home" replace />;
  if (section === 'songs') return <Navigate to={`/playlist/${LIKED_MUSIC_PLAYLIST}`} replace />;
  const title = LIBRARY_SECTIONS[section].title;
  if (missing) return <NeedsExtension what="your library" />;
  if (auth.state === 'ready' && !signedIn) {
    return (
      <>
        <PageHeader title={title} />
        <EmptyState
          title="Sign in to see your library"
          detail="AURA uses the YouTube Music account this browser is signed in to. Sign in on music.youtube.com, then come back."
        />
      </>
    );
  }
  if (library.isError && !library.data) return <LoadError error={library.error} onRetry={() => void library.refetch()} />;
  if (!library.data) return <PlainSkeleton />;

  const ytGrid = library.data.pages
    .flatMap((page) => page.data.grid)
    .map((item) => {
      if (item.kind !== 'playlist') return item;
      const custom = customCovers[item.id.replace(/^VL/, '')];
      return custom ? { ...item, thumbnail: custom } : item;
    });
  const spotifyGrid =
    isPlaylists && spotifySignedIn && spotifyPlaylists.data
      ? spotifyPlaylists.data
          .filter((p) => p.id !== LIKED_ID)
          .map((p) => ({
            kind: 'spotify-playlist' as const,
            id: p.id,
            title: p.name,
            subtitle: p.owner ?? 'Spotify',
            artists: [],
            album: null,
            thumbnail: p.imageUrl,
            wide: false,
            durationSec: null,
            explicit: false,
          }))
      : [];
  const grid = [...ytGrid, ...spotifyGrid];
  const tracks = library.data.pages.flatMap((page) => page.data.tracks);
  return (
    <>
      <PageHeader
        title={title}
        action={
          isPlaylists && signedIn ? (
            <button
              type="button"
              onClick={() => setCreating(true)}
              className="inline-flex items-center gap-1.5 rounded-full bg-(--ot-seed) px-4 py-2 type-callout font-semibold text-white transition-opacity hover:opacity-90"
            >
              <Plus size={16} strokeWidth={2.2} />
              New Playlist
            </button>
          ) : undefined
        }
      />
      <CreatePlaylistModal
        open={creating}
        onClose={() => setCreating(false)}
        onCreated={(playlistId) => navigate(`/playlist/VL${playlistId.replace(/^VL/, '')}`)}
      />
      {!grid.length && !tracks.length && <EmptyState title="Nothing here yet" />}
      {grid.length > 0 && (
        <ul className={seeAllGrid} data-wide={grid.every((i) => i.wide) || undefined}>
          {grid.map((item, i) => (
            <li key={`${item.id}-${i}`}>
              {item.kind === 'artist' ? (
                <CircleLockup item={item} />
              ) : item.wide ? (
                <VideoLockup item={item} />
              ) : (
                <SquareLockup item={item} />
              )}
            </li>
          ))}
        </ul>
      )}
      {tracks.length > 0 && (
        <div className={seeAllTracks}>
          <TrackList
            tracks={tracks}
            variant="playlist"
            source={{ title, type: 'library', id: section }}
            onNearEnd={
              library.hasNextPage && !library.isFetchingNextPage && !library.isFetchNextPageError
                ? () => void library.fetchNextPage()
                : undefined
            }
          />
        </div>
      )}
      {grid.length > 0 && <div ref={loadMore} aria-hidden="true" />}
      {library.isFetchNextPageError && <LoadMoreError onRetry={() => void library.fetchNextPage()} />}
    </>
  );
}
