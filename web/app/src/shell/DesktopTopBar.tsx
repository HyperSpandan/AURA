import { ChevronLeft, ChevronRight, Minus, Square, X } from 'lucide-react';
import { useEffect, useState } from 'react';
import { useLocation, useNavigate, useSearchParams } from 'react-router';
import { GlassButtonGroup, GlassButtonGroupItem, GlassButtonGroupSeparator } from '@/components/liquid-glass/glass-button-group';
import { SearchField } from '@/components/music/SearchField';
import { isMacDesktop, isTauriDesktop } from '@/extension/tauriBridge';

function windowControl(action: 'minimize' | 'toggleMaximize' | 'close') {
  const w = window as unknown as { __TAURI_INTERNALS__?: { invoke: (cmd: string, args: Record<string, unknown>) => Promise<void> } };
  void w.__TAURI_INTERNALS__?.invoke('desktop_window_control', { action });
}

export function DesktopTopBar() {
  const navigate = useNavigate();
  const location = useLocation();
  const [searchParams] = useSearchParams();
  const [scrolled, setScrolled] = useState(false);

  const query = location.pathname === '/search' ? (searchParams.get('q') ?? '') : '';

  useEffect(() => {
    const page = document.getElementById('scrollable-page');
    if (!page) return;
    const onScroll = () => setScrolled(page.scrollTop > 8);
    onScroll();
    page.addEventListener('scroll', onScroll, { passive: true });
    return () => page.removeEventListener('scroll', onScroll);
  }, []);

  const handleSearch = (q: string) => {
    if (q.trim()) {
      navigate(`/search?q=${encodeURIComponent(q.trim())}`);
    } else if (location.pathname === '/search') {
      navigate('/search');
    }
  };

  return (
    <header
      {...(isTauriDesktop() ? { 'data-tauri-drag-region': true } : {})}
      className={`fixed top-0 right-0 left-(--web-navigation-width) z-[calc(var(--z-web-chrome)-2)] flex h-16 items-center justify-between px-6 max-sm:hidden transition-[background-color,border-color,backdrop-filter] duration-200 ease-out ${
        scrolled
          ? 'bg-(--systemHeaderMaterialSover) backdrop-blur-2xl border-b border-(--labelDivider)'
          : 'bg-transparent border-b border-transparent'
      }`}
    >
      {/* Left: History navigation buttons */}
      <GlassButtonGroup material="clear" size="sm" aria-label="History navigation">
        <GlassButtonGroupItem
          onClick={() => navigate(-1)}
          aria-label="Back"
          title="Back"
          className="!px-2"
        >
          <ChevronLeft size={17} strokeWidth={2.3} />
        </GlassButtonGroupItem>
        <GlassButtonGroupSeparator />
        <GlassButtonGroupItem
          onClick={() => navigate(1)}
          aria-label="Forward"
          title="Forward"
          className="!px-2"
        >
          <ChevronRight size={17} strokeWidth={2.3} />
        </GlassButtonGroupItem>
      </GlassButtonGroup>

      {/* Center: Search Field */}
      <div
        {...(isTauriDesktop() ? { 'data-tauri-drag-region': true } : {})}
        className="flex-1 flex justify-center px-4 max-w-[560px]"
      >
        <SearchField
          initial={query}
          onSearch={handleSearch}
          className="w-full"
          placeholder="Search songs, albums, artists, lyrics…"
        />
      </div>

      {/* Right: Windows/Linux caption controls or spacer to keep search centered */}
      {isTauriDesktop() && !isMacDesktop() ? (
        <div className="flex items-center gap-1 -mr-3">
          <button
            type="button"
            onClick={() => windowControl('minimize')}
            aria-label="Minimize"
            title="Minimize"
            className="flex h-8 w-9 items-center justify-center rounded-md text-secondary transition-colors hover:bg-(--systemQuinary) hover:text-primary"
          >
            <Minus size={15} strokeWidth={2} />
          </button>
          <button
            type="button"
            onClick={() => windowControl('toggleMaximize')}
            aria-label="Maximize"
            title="Maximize"
            className="flex h-8 w-9 items-center justify-center rounded-md text-secondary transition-colors hover:bg-(--systemQuinary) hover:text-primary"
          >
            <Square size={12} strokeWidth={2} />
          </button>
          <button
            type="button"
            onClick={() => windowControl('close')}
            aria-label="Close"
            title="Close"
            className="flex h-8 w-9 items-center justify-center rounded-md text-secondary transition-colors hover:bg-red-500/85 hover:text-white"
          >
            <X size={15} strokeWidth={2} />
          </button>
        </div>
      ) : (
        <div
          {...(isTauriDesktop() ? { 'data-tauri-drag-region': true } : {})}
          className="w-[72px] h-full"
          aria-hidden="true"
        />
      )}
    </header>
  );
}
