import { useEffect, useState } from 'react';
import { isTauriDesktop } from '@/extension/tauriBridge';
import {
  exportDiagnosticBundle,
  getEqConfig,
  listAutoEqPresets,
  listLocalLibrary,
  listOutputDevices,
  lastfmDisconnect,
  lastfmExchangeToken,
  lastfmSetEnabled,
  lastfmState,
  scanLocalLibrary,
  setEqConfig,
  setOutputDevice,
  type AudioOutputDeviceInfo,
  type AutoEqPresetInfo,
  type EqConfig,
  type LastFmState,
  type LocalTrackRow,
} from '@/playback/desktopAudioApi';
import { useDownloads } from '@/data/download/useDownloads';
import { usePlayer } from '@/state/player';
import { Toggle } from './IntegrationSettings';
import { settingsUi } from './settingsStyles';

const BAND_LABELS = ['31', '62', '125', '250', '500', '1k', '2k', '4k', '8k', '16k'];

export function DesktopAudioControls() {
  const [devices, setDevices] = useState<AudioOutputDeviceInfo[]>([]);
  const [activeDevice, setActiveDevice] = useState<string>('');
  const [eq, setEq] = useState<EqConfig | null>(null);
  const [presets, setPresets] = useState<AutoEqPresetInfo[]>([]);
  const [showEq, setShowEq] = useState(false);

  useEffect(() => {
    if (!isTauriDesktop()) return;
    void listOutputDevices().then((r) => {
      setDevices(r.devices);
      setActiveDevice(r.activeDevice);
    }).catch(() => {});
    void getEqConfig().then(setEq).catch(() => {});
    void listAutoEqPresets().then(setPresets).catch(() => {});
  }, []);

  if (!isTauriDesktop()) return null;

  const updateEq = (next: EqConfig) => {
    setEq(next);
    void setEqConfig(next).then(setEq).catch(() => {});
  };

  const applyPreset = (presetId: string) => {
    if (!eq) return;
    const found = presets.find((p) => p.id === presetId);
    if (!found) return;
    updateEq({
      ...eq,
      enabled: presetId !== 'flat' || eq.enabled,
      autoeqPreset: presetId,
      bands: [...found.bands],
    });
  };

  return (
    <>
      {devices.length > 0 && (
        <label className={settingsUi.controlRow}>
          <span className={settingsUi.rowText}>
            <span>Output device</span>
            <span className={settingsUi.rowDetail}>Route native desktop audio directly to speakers or a DAC.</span>
          </span>
          <select
            className={settingsUi.select}
            value={activeDevice}
            onChange={(e) => {
              const id = e.currentTarget.value;
              void setOutputDevice(id).then((r) => setActiveDevice(r.activeDevice)).catch(() => {});
            }}
          >
            {devices.map((d) => (
              <option key={d.id} value={d.id}>
                {d.name}{d.isDefault ? ' (Default)' : ''}
              </option>
            ))}
          </select>
        </label>
      )}

      {eq && (
        <>
          <Toggle
            label="Loudness normalization"
            detail="Level track volume to -14 LUFS using ReplayGain / YouTube loudness metadata."
            checked={eq.loudnessNorm}
            onChange={(checked) => updateEq({ ...eq, loudnessNorm: checked })}
          />
          <Toggle
            label="10-Band Equalizer & AutoEq"
            detail="Real-time Rust biquad EQ with automatic headroom compensation."
            checked={eq.enabled}
            onChange={(checked) => {
              updateEq({ ...eq, enabled: checked });
              if (checked) setShowEq(true);
            }}
          />
          <div className="px-4 pb-3 pt-1">
            <div className="flex flex-wrap items-center justify-between gap-2 mb-2">
              <select
                className={settingsUi.select}
                value={eq.autoeqPreset ?? 'flat'}
                onChange={(e) => applyPreset(e.currentTarget.value)}
              >
                {presets.map((p) => (
                  <option key={p.id} value={p.id}>
                    {p.category}: {p.name}
                  </option>
                ))}
              </select>
              <div className="flex items-center gap-2">
                <button
                  type="button"
                  className={settingsUi.inlineButton}
                  onClick={() => setShowEq((v) => !v)}
                >
                  {showEq ? 'Hide sliders' : 'Tune bands'}
                </button>
                <button
                  type="button"
                  className={settingsUi.inlineButton}
                  onClick={() =>
                    updateEq({ ...eq, autoeqPreset: 'flat', bands: [0, 0, 0, 0, 0, 0, 0, 0, 0, 0] })
                  }
                >
                  Reset
                </button>
              </div>
            </div>

            {showEq && (
              <div className="grid grid-cols-5 sm:grid-cols-10 gap-2 pt-2 border-t border-white/[0.06]">
                {BAND_LABELS.map((label, i) => {
                  const val = eq.bands[i] ?? 0;
                  return (
                    <label key={label} className="flex flex-col items-center gap-1 text-[11px] text-secondary">
                      <span className="tabular-nums text-[10px] text-primary">
                        {val > 0 ? `+${val.toFixed(1)}` : val.toFixed(1)}
                      </span>
                      <input
                        type="range"
                        min={-12}
                        max={12}
                        step={0.5}
                        value={val}
                        onChange={(e) => {
                          const nextBands = [...eq.bands];
                          nextBands[i] = Number(e.currentTarget.value);
                          updateEq({ ...eq, enabled: true, autoeqPreset: null, bands: nextBands });
                        }}
                        className="w-full accent-[#0a84ff] cursor-pointer"
                      />
                      <span>{label}</span>
                    </label>
                  );
                })}
              </div>
            )}
          </div>
        </>
      )}
    </>
  );
}

export function DesktopLocalLibraryAndDiagnostics() {
  const [folders, setFolders] = useState<string[]>([]);
  const [tracks, setTracks] = useState<LocalTrackRow[]>([]);
  const [folderInput, setFolderInput] = useState('');
  const [scanning, setScanning] = useState(false);

  useEffect(() => {
    if (!isTauriDesktop()) return;
    void listLocalLibrary().then((res) => {
      setFolders(res.folders);
      setTracks(res.tracks);
      if (res.folders.length > 0) setFolderInput(res.folders.join(', '));
    }).catch(() => {});
  }, []);

  if (!isTauriDesktop()) return null;

  const runScan = async () => {
    const list = folderInput
      .split(',')
      .map((s) => s.trim())
      .filter(Boolean);
    setScanning(true);
    try {
      const res = await scanLocalLibrary(list);
      setFolders(res.folders);
      setTracks(res.tracks);
      useDownloads.setState({
        notice: { text: `Indexed ${res.tracks.length} local audio track(s).`, at: Date.now() },
      });
    } finally {
      setScanning(false);
    }
  };

  const playLocalTrack = (row: LocalTrackRow) => {
    usePlayer.getState().playTrack(
      {
        videoId: row.id,
        title: row.title,
        artists: [{ id: null, name: row.artist }],
        album: { id: null, name: row.album },
        durationSec: Math.round(row.durationSec),
        explicit: false,
        thumbnail: null,
        index: null,
        plays: null,
      },
      { title: 'Local Music', type: 'other' },
    );
  };

  const exportLogs = async () => {
    try {
      const path = await exportDiagnosticBundle();
      useDownloads.setState({
        notice: { text: `Diagnostic bundle saved to ${path}`, at: Date.now() },
      });
    } catch (e) {
      useDownloads.setState({
        notice: { text: `Export failed: ${e instanceof Error ? e.message : String(e)}`, at: Date.now() },
      });
    }
  };

  return (
    <section className={settingsUi.group}>
      <div className="p-4 flex flex-col gap-2">
        <div className="flex items-center justify-between gap-2">
          <div>
            <div className="text-[14px] font-medium text-primary">Local music folders</div>
            <div className={settingsUi.rowDetail}>
              Scan local FLAC, MP3, M4A, Opus, and WAV folders ({tracks.length} tracks indexed across {folders.length} folder(s)).
            </div>
          </div>
          <button
            type="button"
            disabled={scanning}
            className={settingsUi.inlineButton}
            onClick={() => void runScan()}
          >
            {scanning ? 'Scanning…' : 'Scan'}
          </button>
        </div>
        <input
          type="text"
          value={folderInput}
          onChange={(e) => setFolderInput(e.currentTarget.value)}
          placeholder="/Users/you/Music, /Volumes/FLAC"
          className="w-full rounded-lg bg-white/[0.06] border border-white/[0.08] px-3 py-1.5 text-[13px] text-primary outline-none"
        />
        {tracks.length > 0 && (
          <div className="max-h-36 overflow-y-auto divide-y divide-white/[0.05] mt-1">
            {tracks.slice(0, 20).map((t) => (
              <button
                key={t.id}
                type="button"
                onClick={() => playLocalTrack(t)}
                className="w-full py-1.5 text-left flex items-center justify-between text-[12px] hover:bg-white/[0.04] px-1 rounded"
              >
                <span className="truncate text-primary">{t.title} — <span className="text-secondary">{t.artist}</span></span>
                <span className="text-tertiary tabular-nums ml-2">{t.codec}</span>
              </button>
            ))}
          </div>
        )}
      </div>

      <div className="px-4 py-3 border-t border-white/[0.06] flex items-center justify-between">
        <div>
          <div className="text-[14px] font-medium text-primary">Diagnostic log bundle</div>
          <div className={settingsUi.rowDetail}>Export native audio logs, device info, and playback telemetry as a .zip file.</div>
        </div>
        <button type="button" className={settingsUi.inlineButton} onClick={() => void exportLogs()}>
          Export .zip
        </button>
      </div>
    </section>
  );
}

export function LastFmIntegrationRow() {
  const [state, setState] = useState<LastFmState>({ connected: false, enabled: false, username: null });
  const [openAuth, setOpenAuth] = useState(false);
  const [apiKey, setApiKey] = useState('');
  const [apiSecret, setApiSecret] = useState('');
  const [token, setToken] = useState('');

  useEffect(() => {
    if (!isTauriDesktop()) return;
    void lastfmState().then(setState).catch(() => {});
  }, []);

  if (!isTauriDesktop()) return null;

  const connect = async () => {
    if (!apiKey || !apiSecret || !token) return;
    try {
      const next = await lastfmExchangeToken(apiKey.trim(), apiSecret.trim(), token.trim());
      setState(next);
      setOpenAuth(false);
    } catch (e) {
      useDownloads.setState({
        notice: { text: `Last.fm auth failed: ${e instanceof Error ? e.message : String(e)}`, at: Date.now() },
      });
    }
  };

  return (
    <div className="border-t border-white/[0.06]">
      <div className={settingsUi.integration}>
        <span className={settingsUi.rowText}>
          <span>Last.fm Scrobbling</span>
          <span className={settingsUi.rowDetail}>
            {state.connected ? `Connected as ${state.username ?? 'Last.fm User'}` : 'Scrobble desktop playback directly from Rust.'}
          </span>
        </span>
        <span className={settingsUi.value}>
          {state.connected ? (
            <>
              <button
                type="button"
                className={settingsUi.inlineButton}
                onClick={() => {
                  const next = !state.enabled;
                  setState({ ...state, enabled: next });
                  void lastfmSetEnabled(next);
                }}
              >
                {state.enabled ? 'Pause' : 'Resume'}
              </button>
              <button
                type="button"
                className={settingsUi.inlineButton}
                onClick={() => void lastfmDisconnect().then(() => setState({ connected: false, enabled: false, username: null }))}
              >
                Disconnect
              </button>
            </>
          ) : (
            <button type="button" className={settingsUi.inlineButton} onClick={() => setOpenAuth((v) => !v)}>
              {openAuth ? 'Cancel' : 'Connect'}
            </button>
          )}
        </span>
      </div>
      {openAuth && !state.connected && (
        <div className="px-4 pb-3 flex flex-col gap-2">
          <div className="grid grid-cols-1 sm:grid-cols-3 gap-2">
            <input
              type="text"
              placeholder="API Key"
              value={apiKey}
              onChange={(e) => setApiKey(e.currentTarget.value)}
              className="rounded-lg bg-white/[0.06] border border-white/[0.08] px-2.5 py-1.5 text-[12px] text-primary"
            />
            <input
              type="password"
              placeholder="API Secret"
              value={apiSecret}
              onChange={(e) => setApiSecret(e.currentTarget.value)}
              className="rounded-lg bg-white/[0.06] border border-white/[0.08] px-2.5 py-1.5 text-[12px] text-primary"
            />
            <input
              type="text"
              placeholder="Auth Token"
              value={token}
              onChange={(e) => setToken(e.currentTarget.value)}
              className="rounded-lg bg-white/[0.06] border border-white/[0.08] px-2.5 py-1.5 text-[12px] text-primary"
            />
          </div>
          <div className="flex justify-end">
            <button type="button" className={settingsUi.inlineButton} onClick={() => void connect()}>
              Save Last.fm Session
            </button>
          </div>
        </div>
      )}
    </div>
  );
}
