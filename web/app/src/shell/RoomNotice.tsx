import { useEffect, useState } from 'react';
import { GlassCard } from '@/components/liquid-glass/glass-card';
import { useDownloads } from '@/data/download/useDownloads';
import { useRoom } from '@/together/room';

/** Short status messages (room notices and download status/errors) shown briefly over the page. */
export function RoomNotice() {
  const roomNotice = useRoom((s) => s.notice);
  const downloadNotice = useDownloads((s) => s.notice);
  const notice =
    downloadNotice && (!roomNotice || downloadNotice.at >= roomNotice.at)
      ? downloadNotice
      : roomNotice;
  const [shown, setShown] = useState(false);
  useEffect(() => {
    if (!notice) return;
    setShown(true);
    const ms = notice.text.startsWith('Download failed:') ? 8000 : 3500;
    const timer = setTimeout(() => setShown(false), ms);
    return () => clearTimeout(timer);
  }, [notice]);
  if (!notice) return null;
  return (
    <GlassCard key={notice.at} native blur={16} tint={0.65} className="ot-room-notice rounded-[20px]" data-shown={shown || undefined} role="status">
      {notice.text}
    </GlassCard>
  );
}
