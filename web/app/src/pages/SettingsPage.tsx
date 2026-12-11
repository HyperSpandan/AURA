import { ArrowUpRight, AudioLines, Bug, ChevronRight, Heart, Info, Keyboard, Mic2, MonitorSmartphone, Palette, Play, Plug, RefreshCw, Smartphone, Star, Tv, Users, Wrench, type LucideIcon } from 'lucide-react';
import { lazy, Suspense, useEffect, useRef, useState, type ComponentType, type ReactNode } from 'react';
import { MdOutlineExtension } from 'react-icons/md';
import { SiApplemusic, SiDiscord, SiGithub, SiSpotify, SiYoutubemusic } from 'react-icons/si';
import { PageHeader } from '@/components/PageHeader';
import { PrefetchLink } from '@/components/PrefetchLink';
import { LogoMark } from '@/components/icons/LogoMark';
import { config } from '@/config';
import { useRemoteConfig } from '@/config/remote';
import { useAddons } from '@/addons/client';
import { useDiscord } from '@/extension/useDiscord';
import { useExtension } from '@/extension/useExtension';
import { isTauriDesktop } from '@/extension/tauriBridge';
import { useYtAuth } from '@/extension/useYtAuth';
import { useRoom } from '@/together/room';
import { useConnect } from '@/connect/connect';
import { useHistorySettings } from '@/playback/historyReporting';
import { CROSSFADE_CHOICES, usePlayer } from '@/state/player';
import { useDownloads } from '@/data/download/useDownloads';
import { useUi } from '@/state/ui';
import { AppleMusicIntegration, AppleMusicToggles, CanvasToggle, LyricSourcesAccess, SpotifyIntegration, Toggle } from './IntegrationSettings';
import { DesktopAudioControls, DesktopLocalLibraryAndDiagnostics, LastFmIntegrationRow } from './DesktopAudioSettings';
import { AppearanceSettings } from './AppearanceSettings';
import { settingsUi } from './settingsStyles';

const LyricsSettings = lazy(() => import('@/shell/LyricsSettings').then((m) => ({ default: m.LyricsSettings })));

/** An integration's coloured glyph, as on the Extension page. */
function Glyph({ Icon, color, ink }: { Icon: ComponentType<{ size?: number }>; color: string; ink?: string }) {
  return (
    <span className={settingsUi.integrationIcon} style={{ backgroundColor: color, ...(ink && { color: ink }) }}>
      <Icon size={15} />
    </span>
  );
}

type UpdateCheckResult = {
  status: 'up_to_date' | 'available' | 'no_releases';
  currentVersion: string;
  latestVersion: string | null;
  canAutoInstall: boolean;
  releaseUrl: string;
};

function DesktopUpdateRows() {
  const [checking, setChecking] = useState(false);
  const [result, setResult] = useState<UpdateCheckResult | null>(null);
  const [autoCheck, setAutoCheck] = useState(() => {
    try { return localStorage.getItem('aura:auto-check-updates') !== 'false'; } catch { return true; }
  });

  const invokeDesktop = async (install = false) => {
    const w = window as unknown as { __TAURI_INTERNALS__?: { invoke: <T>(cmd: string, args?: Record<string, unknown>) => Promise<T> } };
    if (!w.__TAURI_INTERNALS__) return;
    setChecking(true);
    try {
      const res = await w.__TAURI_INTERNALS__.invoke<UpdateCheckResult>('desktop_check_updates', { install });
      setResult(res);
      if (res.status === 'available' && !res.canAutoInstall) {
        window.open(res.releaseUrl, '_blank', 'noopener,noreferrer');
      } else if (res.status === 'up_to_date') {
        useDownloads.setState({ notice: { text: `You have the latest version (${res.currentVersion}).`, at: Date.now() } });
      } else if (res.status === 'no_releases') {
        useDownloads.setState({ notice: { text: 'No desktop releases are published yet.', at: Date.now() } });
      }
    } catch (e) {
      useDownloads.setState({ notice: { text: `Update check failed: ${e instanceof Error ? e.message : String(e)}`, at: Date.now() } });
    } finally {
      setChecking(false);
    }
  };

  const toggleAuto = (on: boolean) => {
    setAutoCheck(on);
    try { localStorage.setItem('aura:auto-check-updates', String(on)); } catch { /* ignore */ }
  };

  const subtitle = checking
    ? 'Checking for updates…'
    : result?.status === 'available'
      ? `AURA ${result.latestVersion} is available — click to ${result.canAutoInstall ? 'install' : 'download'}`
      : result?.status === 'up_to_date'
        ? `Up to date (${result.currentVersion})`
        : 'Current version: 2.0.0';

  return (
    <section className={settingsUi.group}>
      <button
        type="button"
        disabled={checking}
        className={`${settingsUi.integration} w-full text-left cursor-pointer transition-colors hover:bg-white/[0.04] disabled:opacity-60`}
        onClick={() => void invokeDesktop(result?.status === 'available' && result.canAutoInstall)}
      >
        <Glyph Icon={RefreshCw} color="#0a84ff" />
        <span className={settingsUi.rowText}>
          <span>Check for updates</span>
          <span className={settingsUi.rowDetail}>{subtitle}</span>
        </span>
        <span className={settingsUi.value}>
          {result?.status === 'available' && <span className="h-2 w-2 rounded-full bg-[#0a84ff]" />}
          <ChevronRight size={16} className="flex-none text-tertiary" />
        </span>
      </button>
      <Toggle
        label="Check for updates automatically"
        detail="Checks GitHub Releases for a newer version of AURA Desktop."
        checked={autoCheck}
        onChange={toggleAuto}
      />
    </section>
  );
}

/** A row that opens a page of its own. */
function LinkRow({ to, icon, title, value }: { to: string; icon?: ReactNode; title: string; value?: string | null }) {
  return (
    <PrefetchLink to={to} className={`${icon ? settingsUi.integration : settingsUi.integrationPlain} ${settingsUi.linkRow}`}>
      {icon}
      <span className={settingsUi.integrationName}>{title}</span>
      <span className={settingsUi.value}>
        {value && <span>{value}</span>}
        <ChevronRight size={16} className="flex-none text-tertiary" />
      </span>
    </PrefetchLink>
  );
}

/** A row that leaves for another site. */
function ExternalRow({ href, icon, title, value }: { href: string; icon: ReactNode; title: string; value?: string }) {
  return (
    <a href={href} target="_blank" rel="noreferrer" className={`${settingsUi.integration} ${settingsUi.linkRow}`}>
      {icon}
      <span className={settingsUi.integrationName}>{title}</span>
      <span className={settingsUi.value}>
        {value && <span>{value}</span>}
        <ArrowUpRight size={16} className="flex-none text-tertiary" />
      </span>
    </a>
  );
}

/** The page's sections, in order: the side list and the chips are built from this. */
const SECTIONS: { id: string; name: string; icon: LucideIcon; color: string }[] = [
  { id: 'audio', name: 'Audio', icon: AudioLines, color: '#e5483a' },
  { id: 'playback', name: 'Playback', icon: Play, color: '#2fa84f' },
  { id: 'lyrics', name: 'Lyrics', icon: Mic2, color: '#d6337a' },
  { id: 'appearance', name: 'Appearance', icon: Palette, color: '#8e5bd8' },
  { id: 'accounts', name: 'Accounts', icon: Plug, color: '#3478f6' },
  { id: 'devices', name: 'Your Devices', icon: MonitorSmartphone, color: '#5e5ce6' },
  { id: 'together', name: 'Listen Together', icon: Users, color: '#f08a24' },
  { id: 'support', name: 'Support & Credits', icon: Heart, color: '#ff2d55' },
  { id: 'about', name: 'About', icon: Info, color: '#636366' },
];

function Section({ id, title, children }: { id: string; title: string; children: ReactNode }) {
  return (
    <section id={`set-${id}`} className="ot-set-section" aria-labelledby={`set-${id}-title`}>
      <h2 id={`set-${id}-title`} className="ot-set-title">{title}</h2>
      {children}
    </section>
  );
}

/** Which section the reader is in: the last heading to pass the sticky settings navigation. */
function useCurrentSection(): [string, (id: string) => void] {
  const [current, setCurrent] = useState(SECTIONS[0]!.id);
  const selectedByClick = useRef<string | null>(null);
  useEffect(() => {
    const page = document.getElementById('scrollable-page');
    if (!page) return;
    let frame = 0;
    const read = () => {
      frame = 0;
      if (selectedByClick.current) {
        setCurrent(selectedByClick.current);
        return;
      }
      const navOffset = window.matchMedia('(max-width: 483.98px)').matches ? 128 : 88;
      const line = page.getBoundingClientRect().top + navOffset;
      let at = SECTIONS[0]!.id;
      for (const { id } of SECTIONS) {
        const el = document.getElementById(`set-${id}`);
        if (el && el.getBoundingClientRect().top <= line) at = id;
      }
      // At the very bottom the last sections may never reach the line; the last one is current.
      if (page.scrollTop + page.clientHeight >= page.scrollHeight - 4) at = SECTIONS[SECTIONS.length - 1]!.id;
      setCurrent(at);
    };
    const onScroll = () => { frame ||= requestAnimationFrame(read); };
    const onUserScroll = (event: Event) => {
      if (event.type === 'keydown' && !['ArrowDown', 'ArrowUp', 'PageDown', 'PageUp', 'Home', 'End', ' '].includes((event as KeyboardEvent).key)) return;
      if (event.type === 'pointerdown' && event.target !== page) return;
      if (!selectedByClick.current) return;
      selectedByClick.current = null;
      onScroll();
    };
    read();
    page.addEventListener('scroll', onScroll, { passive: true });
    page.addEventListener('wheel', onUserScroll, { passive: true });
    page.addEventListener('touchstart', onUserScroll, { passive: true });
    page.addEventListener('pointerdown', onUserScroll, { passive: true });
    page.addEventListener('keydown', onUserScroll);
    return () => {
      page.removeEventListener('scroll', onScroll);
      page.removeEventListener('wheel', onUserScroll);
      page.removeEventListener('touchstart', onUserScroll);
      page.removeEventListener('pointerdown', onUserScroll);
      page.removeEventListener('keydown', onUserScroll);
      cancelAnimationFrame(frame);
    };
  }, []);
  const selectSection = (id: string) => {
    selectedByClick.current = id;
    setCurrent(id);
    jumpTo(id);
  };
  return [current, selectSection];
}

function jumpTo(id: string) {
  const reduce = window.matchMedia('(prefers-reduced-motion: reduce)').matches || document.documentElement.dataset.motion === 'false';
  document.getElementById(`set-${id}`)?.scrollIntoView({ behavior: reduce ? 'auto' : 'smooth', block: 'start' });
}

/**
 * The sections, twice over: a list beside the page where there's room for one,
 * chips that stick to the top where there isn't. CSS shows one or the other.
 */
function SectionNav({ current, onSelect }: { current: string; onSelect: (id: string) => void }) {
  const chips = useRef<HTMLDivElement>(null);
  // Keeps the current chip in view as the page scrolls past sections.
  useEffect(() => {
    const row = chips.current;
    const chip = row?.querySelector<HTMLElement>('[aria-current="true"]');
    if (!row || !chip || row.offsetParent === null) return;
    const left = chip.offsetLeft - 16;
    const right = chip.offsetLeft + chip.offsetWidth + 40 - row.clientWidth;
    if (row.scrollLeft > left) row.scrollTo({ left, behavior: 'smooth' });
    else if (row.scrollLeft < right) row.scrollTo({ left: right, behavior: 'smooth' });
  }, [current]);
  return (
    <>
      <nav className="ot-set-side" aria-label="Settings sections">
        {SECTIONS.map(({ id, name, icon: Icon, color }) => (
          <button key={id} aria-current={current === id || undefined} onClick={() => onSelect(id)}>
            <span style={{ background: color }}><Icon size={14} strokeWidth={2.4} /></span>
            {name}
          </button>
        ))}
      </nav>
      <div ref={chips} className="ot-set-jump" role="navigation" aria-label="Settings sections">
        {SECTIONS.map(({ id, name }) => (
          <button key={id} aria-current={current === id || undefined} onClick={() => onSelect(id)}>{name}</button>
        ))}
      </div>
    </>
  );
}

function youtubeText(auth: ReturnType<typeof useYtAuth>): string {
  if (auth.state === 'checking') return 'Checking…';
  if (auth.state === 'unavailable') return isTauriDesktop() ? 'Unavailable' : 'Needs the extension';
  const { browserSignedIn, connected, active } = auth.auth;
  if (!browserSignedIn) return 'Not signed in';
  if (!connected) return 'Disconnected';
  return active ? active.name : 'Signed in';
}

/** The extension's state at the top: what works now, and the one thing to do next. */
function ExtensionCard() {
  const extension = useExtension();
  const yt = useYtAuth();
  if (isTauriDesktop()) return null;
  const present = extension.state === 'present';
  return (
    <section className="ot-set-hero" aria-label="AURA Extension">
      <LogoMark size={26} className="ot-set-mark" />
      <div className="ot-set-hero-text">
        <p className="type-title-3-emphasized">{present ? 'Extension connected' : 'AURA on the web'}</p>
        <p className="type-body-tall text-secondary">
          {present
            ? `Version ${extension.extension.info.version} · YouTube Music: ${youtubeText(yt)}`
            : 'Install the extension to play YouTube Music, sign in, and use Spotify and Discord.'}
        </p>
      </div>
      <PrefetchLink to="/extension" className={present ? 'ot-set-hero-button ot-quiet' : 'ot-set-hero-button'}>
        {present ? 'Manage' : 'Get the extension'}
      </PrefetchLink>
    </section>
  );
}

/**
 * Settings (SettingsSheet on the phone): sources and playback first, then
 * how it looks, the accounts it uses, Listen Together, and where AURA
 * lives. One page, grouped rows, a list of the sections beside it.
 */
export default function SettingsPage() {
  const links = useRemoteConfig((s) => s.config.data.links);
  const extension = useExtension();
  const yt = useYtAuth();
  const discord = useDiscord();
  const room = useRoom((s) => s.view);
  const connectView = useConnect((s) => s.view);
  const autoplay = usePlayer((s) => s.autoplay);
  const automix = usePlayer((s) => s.automix);
  const crossfadeSec = usePlayer((s) => s.crossfadeSec);
  const shareHistory = useHistorySettings((s) => s.share);
  const setShareHistory = useHistorySettings((s) => s.setShare);
  const { setAutoplay, setAutomix, setCrossfade } = usePlayer.getState();
  const [lyrics, setLyrics] = useState(false);
  const setSupportOpen = useUi((s) => s.setSupportOpen);
  const lossless = useAddons((st) => st.lossless);
  const setLossless = useAddons((st) => st.setLossless);
  const sources = useAddons((st) => st.sources.filter((a) => a.enabled && !a.ownerOff).length);
  const jioSaavn = useAddons((st) => st.jioSaavn);
  const sourcesText = [sources ? `${sources} add-on${sources === 1 ? '' : 's'}` : 'No add-ons', jioSaavn ? 'JioSaavn' : null].filter(Boolean).join(' · ');
  const present = extension.state === 'present';
  const [current, selectSection] = useCurrentSection();
  const discordText = !present
    ? (isTauriDesktop() ? 'Unavailable' : 'Needs the extension')
    : discord.state === 'ready' && discord.discord.connected
      ? discord.discord.enabled
        ? 'On'
        : 'Off'
      : discord.state === 'ready' && discord.discord.available
        ? 'Not connected'
        : (isTauriDesktop() ? 'Unavailable' : 'Update the extension');

  return (
    <div className="ot-settings">
      <div className="ot-set-frame">
      <PageHeader title="Settings" />
      <div className="ot-set-layout">
        <SectionNav current={current} onSelect={selectSection} />
        <div className="ot-set-content">
          <ExtensionCard />

          <Section id="audio" title="Audio">
            <section className={settingsUi.group}>
              <Toggle
                label="Lossless audio (FLAC)"
                detail="Automatically upgrade playback to lossless FLAC from audio add-ons when available."
                checked={lossless}
                onChange={setLossless}
              />
              <LinkRow to="/settings/addons" icon={<Glyph Icon={AudioLines} color="#e5483a" />} title="Audio sources & priority" value={sourcesText} />
              <DesktopAudioControls />
            </section>
            <p className={settingsUi.footer}>Lossless FLAC from add-ons and 320 kbps from JioSaavn, in the order you choose. YouTube Music is the fallback.</p>
          </Section>

          <Section id="playback" title="Playback">
            <section className={settingsUi.group}>
              <Toggle label="AutoPlay" detail="When the queue ends, keep playing similar music." checked={autoplay} onChange={setAutoplay} />
              <Toggle label="Automix" detail="DJ-style transition with bass swap, treble tame, and silence detection." checked={automix} onChange={setAutomix} />
              <label className={settingsUi.controlRow}>
                <span className={settingsUi.rowText}>
                  <span>Crossfade</span>
                  <span className={settingsUi.rowDetail}>{automix ? 'Handled automatically by Automix.' : 'Blend the end of one song into the next.'}</span>
                </span>
                <select className={settingsUi.select} disabled={automix} value={crossfadeSec} onChange={(e) => setCrossfade(Number(e.currentTarget.value))}>
                  {CROSSFADE_CHOICES.map((seconds) => (
                    <option key={seconds} value={seconds}>
                      {seconds === 0 ? 'Off' : `${seconds} seconds`}
                    </option>
                  ))}
                </select>
              </label>
              <LinkRow
                to="/settings/shortcuts"
                icon={<Glyph Icon={Keyboard} color="#30b0c7" />}
                title="Keyboard shortcuts"
                value="Space, arrows, ?"
              />
            </section>
          </Section>

          <Section id="lyrics" title="Lyrics">
            <section className={settingsUi.group}>
              <button className={`${settingsUi.integrationPlain} ${settingsUi.linkRow}`} onClick={() => setLyrics(true)}>
                <span className={settingsUi.rowText}>
                  <span>Lyric sources</span>
                  <span className={settingsUi.rowDetail}>Order, sources, syllable timing</span>
                </span>
                <ChevronRight size={16} className="text-tertiary" />
              </button>
              {!isTauriDesktop() && (
                <div className={settingsUi.integrationPlain}>
                  <span className={settingsUi.rowText}>
                    <span>Access to lyric sites</span>
                    <span className={settingsUi.rowDetail}>KuGou, Musixmatch, Genius and others answer only the extension.</span>
                  </span>
                  {present ? <LyricSourcesAccess /> : <span className={settingsUi.value}>Needs the extension</span>}
                </div>
              )}
            </section>
          </Section>

          <Section id="appearance" title="Appearance">
            <AppearanceSettings />
          </Section>

          <Section id="accounts" title="Accounts & integrations">
            <section className={settingsUi.group}>
              <div className={settingsUi.integration}>
                <Glyph Icon={SiYoutubemusic} color="#ffffff" ink="#ff0033" />
                <span className={settingsUi.integrationName}>YouTube Music</span>
                <span className={settingsUi.value}><span>{youtubeText(yt)}</span></span>
              </div>
              <div className={settingsUi.integration}>
                <Glyph Icon={SiSpotify} color="#1ed760" ink="#000000" />
                <span className={settingsUi.integrationName}>Spotify</span>
                {present ? <SpotifyIntegration /> : <span className={settingsUi.value}>{isTauriDesktop() ? 'Unavailable' : 'Needs the extension'}</span>}
              </div>
              <LinkRow to="/settings/discord" icon={<Glyph Icon={SiDiscord} color="#5865f2" />} title="Discord" value={discordText} />
              <LastFmIntegrationRow />
              {!isTauriDesktop() && (
                <LinkRow
                  to="/extension"
                  icon={<Glyph Icon={MdOutlineExtension} color="#636366" />}
                  title="AURA Extension"
                  value={present ? `v${extension.extension.info.version}` : 'Not installed'}
                />
              )}
            </section>
            <section className={`${settingsUi.group} mt-3 empty:hidden`}>
              <Toggle
                label="Share listening activity to YouTube"
                detail={
                  !isTauriDesktop() && present && !extension.extension.info.capabilities.includes('yt.stats')
                    ? 'Update the AURA extension to share: this version can’t send plays to YouTube.'
                    : 'Songs you play here go to your YouTube Music history and shape its recommendations.'
                }
                checked={shareHistory}
                onChange={setShareHistory}
              />
              <CanvasToggle />
            </section>
            <h3 className={settingsUi.sectionHeader}>Apple Music</h3>
            <section className={settingsUi.group}>
              {!isTauriDesktop() && (
                <div className={settingsUi.integration}>
                  <Glyph Icon={SiApplemusic} color="#fa2d48" />
                  <span className={settingsUi.integrationName}>Access to Apple Music</span>
                  {present ? <AppleMusicIntegration /> : <span className={settingsUi.value}>Needs the extension</span>}
                </div>
              )}
              <AppleMusicToggles />
            </section>
            <p className={settingsUi.footer}>Animated covers and artist art from Apple Music’s public pages. No Apple Music account needed.</p>
          </Section>

          <Section id="devices" title="Your Devices">
            <section className={settingsUi.group}>
              <LinkRow
                to="/settings/devices"
                icon={<Glyph Icon={MonitorSmartphone} color="#5e5ce6" />}
                title="Phone and computer"
                value={connectView ? (connectView.devices.length ? connectView.devices.map((d) => d.name).join(', ') : 'No other device here now') : 'Play on one, control from the other'}
              />
            </section>
          </Section>

          <Section id="together" title="Listen Together">
            <section className={settingsUi.group}>
              <LinkRow
                to="/settings/listen-together"
                icon={<Glyph Icon={Users} color="#f08a24" />}
                title="Rooms"
                value={room && room.phase !== 'ended' ? (room.hosting ? 'Hosting a room' : `In ${room.hostName ?? 'a'}’s room`) : (isTauriDesktop() ? 'With AURA Desktop, the web player, and the Android app' : 'With the web player and the Android app')}
              />
            </section>
          </Section>

          <Section id="support" title="Support & Credits">
            <section className={settingsUi.group}>
              <button
                type="button"
                className={`${settingsUi.integration} w-full text-left cursor-pointer transition-colors hover:bg-white/[0.04]`}
                onClick={() => setSupportOpen(true)}
              >
                <Glyph Icon={Heart} color="#ff2d55" />
                <span className={settingsUi.integrationName}>Support AURA</span>
                <span className={settingsUi.value}>
                  <span className="text-[#ff375f] font-medium">Contribute</span>
                  <ChevronRight size={16} className="flex-none text-tertiary" />
                </span>
              </button>
              <ExternalRow
                href="https://github.com/HyperSpandan"
                icon={<Glyph Icon={SiGithub} color="#24292f" />}
                title="Developer"
                value="Spandan Dhage (@HyperSpandan)"
              />
            </section>
            <p className={settingsUi.footer}>
              AURA is free, ad-free, and open source. Supporting helps cover server costs and ongoing development.
            </p>
          </Section>

          <Section id="about" title="About">
            {isTauriDesktop() && <DesktopUpdateRows />}
            {isTauriDesktop() && <div className="mt-3"><DesktopLocalLibraryAndDiagnostics /></div>}
            <section className={`${settingsUi.group} ${isTauriDesktop() ? 'mt-3' : ''}`}>
              <ExternalRow href={links.github} icon={<Glyph Icon={Star} color="#eab308" />} title="Star on GitHub" value="Helps others find AURA" />
              <LinkRow to="/debug" icon={<Glyph Icon={Bug} color="#636366" />} title="Diagnostics" value="Logs & playback state" />
              <ExternalRow href={config.androidAppUrl} icon={<Glyph Icon={Smartphone} color="#2fa84f" />} title="AURA for Android" value="Download" />
              <ExternalRow href={links.tv} icon={<Glyph Icon={Tv} color="#3478f6" />} title="AURA on TV" />
              <ExternalRow href="https://hyperspandan.github.io/AURA/addons/" icon={<Glyph Icon={Wrench} color="#e5483a" />} title="Build an add-on" />
              <ExternalRow href={links.github} icon={<Glyph Icon={SiGithub} color="#24292f" />} title="Source code" value="GitHub · GPL v3" />
            </section>
            <p className={settingsUi.footer}>AURA is free, open source, and hosts no media. Third-party audio sources are user-supplied. Not affiliated with Google, YouTube, Spotify, Apple, or Discord.</p>
          </Section>
        </div>
      </div>
      </div>
      {lyrics && (
        <Suspense fallback={null}>
          <LyricsSettings onClose={() => setLyrics(false)} />
        </Suspense>
      )}
    </div>
  );
}
