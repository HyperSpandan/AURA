import { useQuery } from '@tanstack/react-query';
import { ArrowUpRight, Library as LibraryIcon, ListMusic, PanelLeftClose, PanelLeftOpen, Plus, Settings } from 'lucide-react';
import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { useNavigate } from 'react-router';
import { SiSpotify } from 'react-icons/si';
import { PrefetchLink, PrefetchNavLink } from '@/components/PrefetchLink';
import { CreatePlaylistModal } from '@/components/music/CreatePlaylistModal';
import { LogoMark } from '@/components/icons/LogoMark';
import {
  AllPlaylistsIcon,
  HomeIcon,
  NewIcon,
  SearchIcon,
  type NavIconProps,
} from '@/components/icons/NavIcons';
import { GlassButtonGroup, GlassButtonGroupItem } from '@/components/liquid-glass/glass-button-group';
import { GlassCard } from '@/components/liquid-glass/glass-card';
import { hrefFor } from '@/components/music/links';
import { config } from '@/config';
import { LIBRARY_SECTIONS } from '@/data/music/library';
import { useLibraryPlaylists, useSignedIn } from '@/data/music/queries';
import { useSpotifyPlaylists } from '@/data/spotify/queries';
import { useSpotifySignedIn } from '@/extension/useSpotifyAuth';
import { isMacDesktop, isTauriDesktop } from '@/extension/tauriBridge';
import { useUi } from '@/state/ui';
import { useAppearance } from '@/state/appearance';
import { AccountButton } from './AccountButton';

interface NavItem {
  to: string;
  label: string;
  Icon: (props: NavIconProps) => React.ReactNode;
}

const PRIMARY: NavItem[] = [
  { to: '/home', label: 'Home', Icon: HomeIcon },
  { to: '/new', label: 'New', Icon: NewIcon },
  {
    to: '/library',
    label: 'Library',
    Icon: ({ size = 24, className, ...props }: NavIconProps) => (
      <LibraryIcon size={size - 4} strokeWidth={2} className={className} {...props} />
    ),
  },
];

// A sidebar row; NavLink sets aria-current on the page's own row.
const item =
  'ot-nav-item relative group flex h-9 items-center gap-2.5 mb-0.5 px-2.5 py-1 rounded-nav type-body-reduced text-primary transition-colors duration-150 hover:bg-(--tracklistHoverColor) aria-[current=page]:bg-(--navSidebarSelectedState) aria-[current=page]:shadow-[inset_0_1px_0_var(--systemQuaternary)]';
// Apple's glyphs, drawn at 24px (their 24-unit box), which the user preferred to Apple's own 28px.
const icon = 'inline-grid size-6 flex-none place-items-center text-primary group-aria-[current=page]:text-key';
const navLabel = 'ot-side-label min-w-0 truncate';
// "Library", "Playlists" (report §1: 12px/15px 600, secondary, padding 4px 8px).
const sectionHeader = 'ot-side-header mt-4 px-2.5 py-1 type-callout-emphasized text-secondary';
const list = 'flex flex-col';

/** The folded rail names each icon in a tooltip; the open sidebar already shows the names. */
const tip = (label: string) => (useUi.getState().sidebarCollapsed ? label : undefined);

function NavList({ items, onNavigate }: { items: NavItem[]; onNavigate: () => void }) {
  useUi((s) => s.sidebarCollapsed);
  return (
    <ul className={list}>
      {items.map(({ to, label, Icon }) => (
        <li key={to}>
          <PrefetchNavLink to={to} className={item} onClick={onNavigate} title={tip(label)}>
            <Icon size={24} className={icon} />
            <span className={navLabel}>{label}</span>
          </PrefetchNavLink>
        </li>
      ))}
    </ul>
  );
}

type DeviceOs = 'android' | 'ios' | 'windows' | 'macos' | 'linux';

function detectDeviceOs(): DeviceOs {
  if (isTauriDesktop()) return 'android';
  const ua = typeof navigator !== 'undefined' ? navigator.userAgent : '';
  const plat = typeof navigator !== 'undefined'
    ? ((navigator as Navigator & { userAgentData?: { platform?: string } }).userAgentData?.platform ?? navigator.platform ?? '')
    : '';
  if (/Android/i.test(ua)) return 'android';
  if (/iPhone|iPad|iPod/i.test(ua) || (/Mac/i.test(plat) && typeof navigator !== 'undefined' && navigator.maxTouchPoints > 1)) {
    return 'ios';
  }
  if (/Win/i.test(plat) || /Windows/i.test(ua)) return 'windows';
  if (/Mac|Darwin/i.test(plat) || /Mac OS/i.test(ua)) return 'macos';
  if (/Linux/i.test(plat) || /Linux/i.test(ua)) return 'linux';
  return 'android';
}

const APP_LINK_LABELS: Record<DeviceOs, string> = {
  android: 'Get the Android app',
  ios: 'Get the iOS app',
  windows: 'Get the Windows app',
  macos: 'Get the macOS app',
  linux: 'Get the Linux app',
};

interface ReleaseAsset {
  name: string;
  browser_download_url: string;
}

function pickAssetUrl(assets: ReleaseAsset[], os: DeviceOs): string | null {
  if (os === 'windows') {
    return (assets.find((a) => /windows.*\.(exe|msi)$/i.test(a.name)) ?? assets.find((a) => /-setup\.exe$/i.test(a.name)))?.browser_download_url ?? null;
  }
  if (os === 'macos') {
    return (assets.find((a) => /macos.*\.dmg$/i.test(a.name)) ?? assets.find((a) => /\.dmg$/i.test(a.name)))?.browser_download_url ?? null;
  }
  if (os === 'linux') {
    return (assets.find((a) => /linux.*\.(AppImage|deb)$/i.test(a.name)) ?? assets.find((a) => /\.AppImage$/i.test(a.name)))?.browser_download_url ?? null;
  }
  if (os === 'android') {
    const apks = assets.filter((a) => /\.apk$/i.test(a.name));
    return (apks.find((a) => /arm64|universal/i.test(a.name)) ?? apks[0])?.browser_download_url ?? null;
  }
  return null;
}

function useAppDownloadLink(): { label: string; href: string } {
  const os = detectDeviceOs();
  const label = APP_LINK_LABELS[os];
  const { data: directUrl } = useQuery({
    queryKey: ['aura', 'latest-release-asset', os],
    enabled: os !== 'ios',
    staleTime: 60 * 60 * 1000,
    retry: false,
    queryFn: async () => {
      const res = await fetch('https://api.github.com/repos/HyperSpandan/AURA/releases/latest');
      if (!res.ok) return null;
      const rel = (await res.json()) as { assets?: ReleaseAsset[] };
      return Array.isArray(rel.assets) ? pickAssetUrl(rel.assets, os) : null;
    },
  });
  if (os === 'ios') return { label, href: 'https://hyperspandan.github.io/AURA/#install' };
  return { label, href: directUrl ?? config.androidAppUrl };
}

/** Playlists (report §1), once YouTube requests are made as the user. */
function PlaylistsNav({ onNavigate }: { onNavigate: () => void }) {
  const playlists = useLibraryPlaylists();
  const navigate = useNavigate();
  const [creating, setCreating] = useState(false);
  return (
    <>
      <h2 className={sectionHeader}>Playlists</h2>
      <ul className={list}>
        <li>
          <PrefetchNavLink to="/library/playlists" className={item} onClick={onNavigate} title={tip(LIBRARY_SECTIONS.playlists.title)}>
            <AllPlaylistsIcon size={24} className={icon} />
            <span className={navLabel}>{LIBRARY_SECTIONS.playlists.title}</span>
          </PrefetchNavLink>
        </li>
        <li className="ot-side-extra">
          <button
            type="button"
            className={`${item} w-full text-left`}
            onClick={() => setCreating(true)}
            title={tip('New Playlist')}
          >
            <span className={icon}>
              <Plus size={17} strokeWidth={2} />
            </span>
            <span className={navLabel}>New Playlist</span>
          </button>
        </li>
        {playlists.data?.map((playlist) => (
          // Each playlist's glyph is the same one, so the folded rail leaves them out.
          <li key={playlist.id} className="ot-side-extra">
            <PrefetchNavLink to={hrefFor(playlist) ?? '/library/playlists'} className={item} onClick={onNavigate}>
              <span className={icon}>
                <ListMusic size={17} strokeWidth={1.8} />
              </span>
              <span className={navLabel}>{playlist.title}</span>
            </PrefetchNavLink>
          </li>
        ))}
      </ul>
      <CreatePlaylistModal
        open={creating}
        onClose={() => setCreating(false)}
        onCreated={(playlistId) => {
          onNavigate();
          navigate(`/playlist/VL${playlistId.replace(/^VL/, '')}`);
        }}
      />
    </>
  );
}

/** Spotify's playlists, once the extension can read them as the user (prompt §7.1). */
function SpotifyNav({ onNavigate }: { onNavigate: () => void }) {
  const playlists = useSpotifyPlaylists();
  return (
    <>
      <h2 className={sectionHeader}>Spotify</h2>
      <ul className={list}>
        <li>
          <PrefetchNavLink to="/spotify" end className={item} onClick={onNavigate} title={tip('All Spotify Playlists')}>
            {/* Spotify's own mark, so it reads apart from All Playlists above it, folded or not. */}
            <span className={icon}>
              <SiSpotify size={20} />
            </span>
            <span className={navLabel}>All Spotify Playlists</span>
          </PrefetchNavLink>
        </li>
        {playlists.data?.map((playlist) => (
          <li key={playlist.id} className="ot-side-extra">
            <PrefetchNavLink to={`/spotify/playlist/${encodeURIComponent(playlist.id)}`} className={item} onClick={onNavigate}>
              <span className={icon}>
                <ListMusic size={17} strokeWidth={1.8} />
              </span>
              <span className={navLabel}>{playlist.name}</span>
            </PrefetchNavLink>
          </li>
        ))}
      </ul>
    </>
  );
}

/** The left glass sidebar (report §1). */
export function Sidebar() {
  const drawerOpen = useUi((s) => s.drawerOpen);
  const setDrawerOpen = useUi((s) => s.setDrawerOpen);
  const signedIn = useSignedIn();
  const spotifySignedIn = useSpotifySignedIn();
  const folded = useUi((s) => s.sidebarCollapsed);
  const toggleSidebar = useUi((s) => s.toggleSidebar);
  const close = () => setDrawerOpen(false);
  const didMount = useRef(false);
  // The page and the player pill take their left edge from --web-navigation-width (tokens.css).
  // Update dataset.sidebar synchronously before paint and FLIP-translate the page content on the GPU
  // so it glides smoothly in sync with the sidebar without per-frame layout reflows.
  useLayoutEffect(() => {
    if (folded) document.documentElement.dataset.sidebar = 'collapsed';
    else delete document.documentElement.dataset.sidebar;

    if (!didMount.current) {
      didMount.current = true;
      return;
    }
    if (window.innerWidth < 484 || !useAppearance.getState().motion) return;
    const pageInner = document.querySelector<HTMLElement>('#scrollable-page > div');
    if (!pageInner) return;
    const dx = folded ? 188 : -188;
    pageInner.style.transition = 'none';
    pageInner.style.translate = `${dx}px 0`;
    pageInner.getBoundingClientRect();
    const frame = requestAnimationFrame(() => {
      pageInner.style.transition = 'translate 420ms cubic-bezier(0.22, 1, 0.36, 1)';
      pageInner.style.translate = '0px 0';
    });
    const timer = window.setTimeout(() => {
      pageInner.style.transition = '';
      pageInner.style.translate = '';
    }, 440);
    return () => {
      cancelAnimationFrame(frame);
      clearTimeout(timer);
    };
  }, [folded]);

  const appLink = useAppDownloadLink();
  return (
    <>
      {isMacDesktop() && <div className="fixed top-0 left-0 w-(--web-navigation-width) z-(--z-web-chrome) h-9" data-tauri-drag-region />}
      {/* Below 484px the sidebar is a drawer opened from the top bar's menu button. */}
      <GlassCard
        role="navigation"
        aria-label="Main"
        native
        blur={28}
        tint={0.36}
        className={`ot-side absolute ${isMacDesktop() ? 'top-9' : 'top-2.5'} bottom-2.5 left-2.5 z-(--z-web-chrome) flex w-[246px] flex-col rounded-[24px] border border-(--labelDivider) bg-(--glassMaterialBackground) shadow-[0_12px_36px_var(--glassMaterialShadowColor)] max-sm:inset-y-0 max-sm:left-0 max-sm:w-[min(300px,82vw)] max-sm:rounded-none max-sm:-translate-x-full max-sm:transition-transform max-sm:duration-(--duration-panel) max-sm:ease-panel max-sm:data-[open=true]:translate-none`}
        data-open={drawerOpen}
        data-folded={folded}
      >
        <div
          className="ot-side-top flex h-14 items-center justify-between pr-3 pl-5"
          {...(isTauriDesktop() ? { 'data-tauri-drag-region': true } : {})}
        >
          <PrefetchLink to="/home" className="ot-side-wordmark inline-flex items-center gap-2 rounded-[6px]" aria-label="AURA, Home" onClick={close}>
            {/* White on dark, as Apple's own wordmark; it follows the label colour so it stays visible in light. */}
            <LogoMark size={22} className="text-primary" />
            <span className="type-[700_19px/24px] tracking-[-0.01em]">AURA</span>
          </PrefetchLink>
          {/* Folds the sidebar to a rail of icons and back. Phones have the drawer instead. */}
          <GlassButtonGroup material="clear" size="sm" className="max-sm:hidden">
            <GlassButtonGroupItem
              onClick={toggleSidebar}
              aria-label={folded ? 'Expand sidebar' : 'Collapse sidebar'}
              aria-expanded={!folded}
              title={`${folded ? 'Expand' : 'Collapse'} sidebar (${navigator.platform.startsWith('Mac') ? '⌘' : 'Ctrl'}+\\)`}
              className="!px-1.5"
            >
              {folded ? <PanelLeftOpen size={16} strokeWidth={1.9} /> : <PanelLeftClose size={16} strokeWidth={1.9} />}
            </GlassButtonGroupItem>
          </GlassButtonGroup>
        </div>
        <div className="ot-side-scroll min-h-0 flex-1 overflow-y-auto px-3 [scrollbar-width:none]">
          <NavList items={PRIMARY} onNavigate={close} />
          {signedIn && <PlaylistsNav onNavigate={close} />}
          {spotifySignedIn && <SpotifyNav onNavigate={close} />}
        </div>
        <div className="ot-side-bottom mx-2.5 mb-2.5 flex flex-col gap-2 rounded-[18px] border border-(--labelDivider) bg-(--systemQuinary) p-2.5">
          <div className="ot-side-full flex flex-col">
            <AccountButton />
          </div>
          <div className="ot-side-compact hidden flex-col">
            <AccountButton compact />
          </div>
          <div className="ot-side-foot flex flex-col gap-1.5 pt-1">
            {isTauriDesktop() ? (
              <div className={`flex items-center ${folded ? 'justify-center' : 'justify-between px-1'}`}>
                {!folded && (
                  <div className="ot-side-full text-[11px] text-tertiary">
                    Crafted by{' '}
                    <a href="https://github.com/HyperSpandan" target="_blank" rel="noreferrer" className="text-secondary hover:text-primary underline transition-colors">
                      Spandan Dhage
                    </a>
                  </div>
                )}
                <PrefetchNavLink
                  to="/settings"
                  className={`grid place-items-center rounded-full text-secondary transition-colors hover:bg-(--systemQuaternary) hover:text-primary aria-[current=page]:bg-(--systemQuaternary) aria-[current=page]:text-primary ${
                    folded ? 'size-9 self-center' : 'size-7'
                  }`}
                  aria-label="Settings"
                  title="Settings"
                  onClick={close}
                >
                  <Settings size={folded ? 19 : 17} strokeWidth={1.9} />
                </PrefetchNavLink>
              </div>
            ) : (
              <>
                <div className={`flex items-center ${folded ? 'justify-center' : 'justify-between'}`}>
                  {!folded && (
                    <a className="ot-side-android inline-flex items-center gap-1 ps-1 type-callout text-primary hover:underline" href={appLink.href} target="_blank" rel="noreferrer">
                      <span>{appLink.label}</span>
                      <ArrowUpRight size={14} strokeWidth={2} />
                    </a>
                  )}
                  <PrefetchNavLink
                    to="/settings"
                    className={`grid place-items-center rounded-full text-secondary transition-colors hover:bg-(--systemQuaternary) hover:text-primary aria-[current=page]:bg-(--systemQuaternary) aria-[current=page]:text-primary ${
                      folded ? 'size-9 self-center' : 'size-7'
                    }`}
                    aria-label="Settings"
                    title="Settings"
                    onClick={close}
                  >
                    <Settings size={folded ? 19 : 17} strokeWidth={1.9} />
                  </PrefetchNavLink>
                </div>
                <div className="ot-side-full px-1 text-[11px] text-tertiary">
                  Crafted by{' '}
                  <a href="https://github.com/HyperSpandan" target="_blank" rel="noreferrer" className="text-secondary hover:text-primary underline transition-colors">
                    Spandan Dhage
                  </a>
                </div>
              </>
            )}
          </div>
        </div>
      </GlassCard>
      {drawerOpen && <div className="absolute inset-0 z-[calc(var(--z-web-chrome)-1)] hidden bg-scrim max-sm:block" onClick={close} aria-hidden="true" />}
    </>
  );
}

