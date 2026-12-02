import { lazy, Suspense, useEffect, useLayoutEffect, useRef, useState } from 'react';
import '@/together/room';
import { useDiscordPresence } from '@/playback/discordPresence';
import { startHistoryReporting } from '@/playback/historyReporting';
import { Outlet, useLocation, useNavigate, useNavigationType } from 'react-router';
import { PrefetchLink } from '@/components/PrefetchLink';
import { config } from '@/config';
import { isTauriDesktop } from '@/extension/tauriBridge';
import { useExtension } from '@/extension/useExtension';
import { useRemoteConfig } from '@/config/remote';
import { syncPublished } from '@/addons/client';
import { isMobileBrowser } from '@/lib/platform';
import { useUi } from '@/state/ui';
import { useKeyboardShortcuts } from './useKeyboardShortcuts';
import { Banner, bannerButtonClass } from './Banner';
import { answered, due, usedToday, type Invitation } from './invitations';
import { MobileTopBar } from './MobileTopBar';
import { DesktopTopBar } from './DesktopTopBar';
import { PlayerBar } from './PlayerBar';
import { SidePanel } from './SidePanel';
import { Appearance } from './Appearance';
import { MobileDock } from './MobileDock';
import { RoomNotice } from './RoomNotice';
import { Sidebar } from './Sidebar';
import { AccountSyncAsk } from './AccountSyncAsk';
import { initConnect } from '@/connect/connect';
import { OfflinePage } from '@/components/music/OfflinePage';
import { OpeningIntro } from '@/components/OpeningIntro';
import { useIsOnline } from '@/lib/useIsOnline';
import { usePlayer } from '@/state/player';
import { useDownloads } from '@/data/download/useDownloads';

const FullScreenPlayer = lazy(() => import('./FullScreenPlayer').then((m) => ({ default: m.FullScreenPlayer })));
const SupportModal = lazy(() => import('@/components/SupportModal').then((m) => ({ default: m.SupportModal })));
const KeyboardShortcutsModal = lazy(() => import('@/components/KeyboardShortcutsModal').then((m) => ({ default: m.KeyboardShortcutsModal })));

const mobile = isMobileBrowser();

/**
 * Where the page scrolls on navigation. A new page opens at its top instead of
 * wherever the last one was left; Back and Forward return to the place the
 * page was left at, waiting for content that loads after it to reach it.
 * Typing a search (the same page, a new query) keeps its place, and a link to
 * the page already open glides back up to its top.
 */
function usePageScroll() {
  const location = useLocation();
  const navigation = useNavigationType();
  const places = useRef(new Map<string, number>());
  const shown = useRef(location);

  // Where each history entry was left, kept as it scrolls: by the time the next
  // page renders, the old one's height is gone and its scrollTop with it.
  useEffect(() => {
    const page = document.getElementById('scrollable-page');
    if (!page) return;
    const keep = () => places.current.set(shown.current.key, page.scrollTop);
    page.addEventListener('scroll', keep, { passive: true });
    return () => page.removeEventListener('scroll', keep);
  }, []);

  useLayoutEffect(() => {
    const before = shown.current;
    shown.current = location;
    const page = document.getElementById('scrollable-page');
    if (!page || before.key === location.key) return;
    if (navigation !== 'POP' && before.pathname === location.pathname) {
      // Typing a search changes only the query: keep the place.
      if (before.search !== location.search) return;
      // A link to the page already open (an artist's name on their own page): glide up to its top.
      page.scrollTo({ top: 0, behavior: matchMedia('(prefers-reduced-motion: reduce)').matches ? 'auto' : 'smooth' });
      return;
    }
    const target = navigation === 'POP' ? (places.current.get(location.key) ?? 0) : 0;
    page.scrollTop = target;
    if (page.scrollTop >= target - 1) return;
    // Coming back to a page whose content is still loading: follow it down as it grows,
    // until the place is reachable, the reader scrolls, or a second and a half passes.
    const content = page.firstElementChild;
    if (!content) return;
    const growing = new ResizeObserver(() => {
      page.scrollTop = target;
      if (page.scrollTop >= target - 1) stop();
    });
    const stop = () => {
      growing.disconnect();
      clearTimeout(timer);
      page.removeEventListener('wheel', stop);
      page.removeEventListener('touchstart', stop);
    };
    const timer = setTimeout(stop, 1500);
    page.addEventListener('wheel', stop, { passive: true });
    page.addEventListener('touchstart', stop, { passive: true });
    growing.observe(content);
    return stop;
  }, [location, navigation]);
}

/** Marks the top-edge glass while the page is scrolled down, without re-rendering anything. */
function useScrollEdge() {
  const edge = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (isTauriDesktop()) return;
    const page = document.getElementById('scrollable-page');
    if (!page) return;
    let frame = 0;
    const mark = () => {
      frame = 0;
      if (edge.current) edge.current.dataset.shown = String(page.scrollTop > 8);
    };
    const onScroll = () => { if (!frame) frame = requestAnimationFrame(mark); };
    mark();
    page.addEventListener('scroll', onScroll, { passive: true });
    return () => { page.removeEventListener('scroll', onScroll); cancelAnimationFrame(frame); };
  }, []);
  return edge;
}

/**
 * The app frame (report §1): glass sidebar, the scrolling page, the floating
 * player pill, the side panel, and the bottom band when there is one.
 */
export function AppShell() {
  const runtime = useRemoteConfig(s => s.config.data);
  const supportOpen = useUi((s) => s.supportOpen);
  const shortcutsOpen = useUi((s) => s.shortcutsOpen);
  useKeyboardShortcuts();
  useDiscordPresence();
  usePageScroll();
  const navigate = useNavigate();
  useEffect(() => {
    if (!isTauriDesktop()) return;
    const onDesktopEvent = (e: Event) => {
      const detail = (e as CustomEvent<{ event?: string; data?: { action?: string; message?: string } }>).detail;
      if (detail?.event !== 'desktop.action') return;
      const action = detail.data?.action;
      if (action === 'player.toggle') void usePlayer.getState().togglePlay();
      else if (action === 'player.next') void usePlayer.getState().next();
      else if (action === 'player.prev') void usePlayer.getState().previous();
      else if (action === 'nav.settings') navigate('/settings');
      else if (action === 'notice' && detail.data?.message) {
        useDownloads.setState({ notice: { text: detail.data.message, at: Date.now() } });
      }
    };
    window.addEventListener('aura-desktop-event', onDesktopEvent);
    return () => window.removeEventListener('aura-desktop-event', onDesktopEvent);
  }, [navigate]);
  const edge = useScrollEdge();
  // Plays into the account's YouTube Music history (Settings › Share Listening Activity).
  useEffect(() => startHistoryReporting(), []);
  // Connect: this browser among the person's own devices (Settings › Your devices).
  useEffect(() => initConnect(), []);
  // The sources the owner publishes ("Added by admin"), folded into the listener's list.
  useEffect(() => {
    const refresh = () => { if (document.visibilityState === 'visible') void syncPublished(); };
    refresh(); const timer = setInterval(refresh, 300000);
    document.addEventListener('visibilitychange', refresh);
    return () => { clearInterval(timer); document.removeEventListener('visibilitychange', refresh); };
  }, []);
  const extension = useExtension();
  const bannerDismissed = useUi((s) => s.installBannerDismissed);
  const dismissBanner = useUi((s) => s.dismissInstallBanner);
  const fullScreen = useUi((s) => s.fullScreen);
  // The full player stays up after it's asked to close, until it has folded back into the mini player.
  const [playerUp, setPlayerUp] = useState(fullScreen);
  useEffect(() => {
    if (fullScreen) setPlayerUp(true);
  }, [fullScreen]);
  const { pathname } = useLocation();
  const isOnline = useIsOnline();
  // Once a month each, after some days of use, a GitHub star or Discord invitation;
  // never over the install banners, and not straight after opening.
  const [invitation, setInvitation] = useState<Invitation | null>(null);
  useEffect(() => {
    usedToday();
    const timer = setTimeout(() => {
      const next = due();
      if (next) answered(next, false);
      setInvitation(next);
    }, 45_000);
    return () => clearTimeout(timer);
  }, []);

  let banner = null;
  if (mobile) {
    banner = (
      <Banner
        title="AURA is better in the app."
        detail="Phone browsers can’t run the AURA extension. The Android app has everything."
        action={
          <a className={bannerButtonClass} href={config.androidAppUrl} target="_blank" rel="noreferrer">
            Get the App
          </a>
        }
      />
    );
  } else if (extension.state === 'missing' && !bannerDismissed) {
    banner = (
      <Banner
        title="Play YouTube Music with the AURA extension."
        detail="Playback, YouTube Music sign-in, Spotify and Discord need the extension. Addons and lyrics work without it."
        action={
          <PrefetchLink className={bannerButtonClass} to="/extension">
            Get the Extension
          </PrefetchLink>
        }
        onDismiss={dismissBanner}
      />
    );
  }

  if (!banner && runtime.communityPrompts && invitation) {
    const discord = invitation === 'discord';
    const close = () => setInvitation(null);
    banner = (
      <Banner
        title={discord ? 'Come say hi on Discord.' : 'Made for music. Built together.'}
        detail={
          discord
            ? 'Talk to other listeners, swap add-ons, report bugs and hear about new features first.'
            : 'AURA is free and open source. A star on GitHub helps more listeners find it.'
        }
        action={
          <span className="flex items-center gap-3">
            <button className="type-body-emphasized text-white opacity-85 hover:opacity-100" onClick={() => { answered(invitation, true); close(); }}>
              Don’t show again
            </button>
            <a className={bannerButtonClass} href={discord ? runtime.links.discord : runtime.links.github} target="_blank" rel="noreferrer" onClick={close}>
              {discord ? 'Join the Discord' : 'Star on GitHub'}
            </a>
          </span>
        }
        onDismiss={close}
      />
    );
  }

  return (
    <div className="grid h-full grid-rows-[minmax(0,1fr)_auto]">
      {/* The side panel slides in from beyond the right edge; never let it scroll the page. */}
      <div className="relative min-h-0 overflow-hidden">
        <Appearance />
        <Sidebar />
        <MobileTopBar />
        <DesktopTopBar />
        {/* The page scrolls under the fixed sidebar and the floating player. */}
        <main
          id="scrollable-page"
          className="absolute inset-0 overflow-x-hidden overflow-y-auto pl-(--web-navigation-width) pt-16 [scrollbar-gutter:stable] [transform:translateZ(0)] data-tint:bg-(--page-tint) data-tint:transition-[background-color] data-tint:duration-300 data-tint:ease-in max-sm:pt-(--mobile-top-bar-height) max-sm:pl-0"
        >
          {/* Clears the floating pill: its height, its offset, and some air. */}
          <div className="min-h-full pb-[calc(var(--player-pill-height)+var(--player-bottom-offset)+40px)]">
            {/* Each page rises in as it arrives. */}
            <div key={pathname} className="ot-page">
              {!isOnline && pathname !== '/downloads' && pathname !== '/settings' ? (
                <OfflinePage />
              ) : (
                <Outlet />
              )}
            </div>
          </div>
        </main>
        {/* Frosted glass that gathers along the page's top edge once it scrolls under it (DesktopTopBar handles blur in Tauri). */}
        {!isTauriDesktop() && <div ref={edge} className="ot-scroll-edge" aria-hidden="true" />}
        <PlayerBar />
        <MobileDock />
        <SidePanel />
        <RoomNotice />
        {supportOpen && (
          <Suspense fallback={null}>
            <SupportModal />
          </Suspense>
        )}
        {shortcutsOpen && (
          <Suspense fallback={null}>
            <KeyboardShortcutsModal />
          </Suspense>
        )}
        <AccountSyncAsk />
      </div>
      {banner}
      {(fullScreen || playerUp) && (
        <Suspense fallback={null}>
          <FullScreenPlayer closing={!fullScreen} onClosed={() => setPlayerUp(false)} />
        </Suspense>
      )}
      <OpeningIntro />
    </div>
  );
}

