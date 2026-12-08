import { useWindowForeground, useWindowVisible } from "./useWindowVisible";
import { listen } from "@tauri-apps/api/event";
import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { desktop } from "./platform";
import { isYouTubeUrl } from "./youtube";
import type { DownloadPackage } from "./PackageCard";

export const previewBuild =
  import.meta.env.DEV || import.meta.env.MODE === "demo";
export type State =
  | "active"
  | "paused"
  | "quota_paused"
  | "completed"
  | "deleted_threat"
  | "failed"
  | "queued"
  | "verifying"
  | "probing";
export type Options = {
  auto_open: boolean;
  reveal: boolean;
  extract: boolean;
  chime: boolean;
  power: string;
  expected_hash: string;
};
export type Job = {
  id: number;
  queue_hidden?: boolean;
  site_domain?: string | null;
  display_name: string;
  category?: string | null;
  source_url: string;
  destination_path: string;
  status: State;
  downloaded: number;
  youtube_progress?: { percent: number; eta_secs: number | null; muxing: boolean; retrying?: boolean };
  total_bytes: number | null;
  charged_bytes: number;
  interrupted_bytes?: number;
  connections: number;
  auto_connections?:boolean;
  error: string | null;
  budget_bytes: number | null;
  accepts_ranges: boolean;
  connection_mode?: "verified" | "sha256" | "unversioned" | "single" | null;
  av_status?: "scanning"|"clean"|"threat"|"unavailable";
  av_details?: string; av_engine?: string; active_ms?: number; updated_ms?: number; created_ms?: number;
  options: Options;
};
export type Chunk = {
  id: number;
  download_id: number;
  start_byte: number;
  end_byte: number;
  next_byte: number;
  worker: number | null;
  receiving: boolean | null;
};
export type Usage = {
  enabled: boolean;
  limit_bytes: number;
  confirmed: number;
  reserved: number;
  uncertain: number;
  cycle: string;
  warn_first: number;
  warn_second: number;
  speed_bps: number | null;
  session_override: boolean;
};
type Snapshot = {
  packages?: DownloadPackage[];
  items: Job[];
  segments: Chunk[];
  usage: Usage;
  free: number | null;
  free_label?: string | null;
  save_dir?: string | null;
  countdown: { id: number; action: string; deadline: number } | null;
};
export const labels: Record<State, string> = {
  active: "Downloading",
  paused: "Paused",
  quota_paused: "Data limit reached",
  completed: "Completed",
  deleted_threat: "Threat removed",
  failed: "Failed",
  queued: "Queued",
  verifying: "Verifying",
  probing: "Connecting",
};
export function kind(name: string) {
  const ext = name.split(".").pop()?.toLowerCase() || "";
  return (
    Object.entries({
      Archives: ["zip", "gz", "rar", "7z", "iso", "tar"],
      Videos: ["mp4", "mkv", "mov", "webm"],
      Software: ["exe", "msi", "dmg", "pkg", "deb", "appimage"],
      Audio: ["mp3", "flac", "wav", "ogg", "m4a"],
    }).find(([, list]) => list.includes(ext))?.[0] || "Documents"
  );
}
export const fmt = (n: number | null) =>
  n === null
    ? "Unknown"
    : n >= 1e9
      ? (n / 1e9).toFixed(2) + " GB"
      : n >= 1e6
        ? (n / 1e6).toFixed(1) + " MB"
        : n >= 1e3
          ? (n / 1e3).toFixed(1) + " KB"
          : n + " B";
export function fmtDiskFree(bytes: number | null): string {
  if (bytes === null) return "Unavailable";
  if (bytes >= 1099511627776) {
    return (bytes / 1099511627776).toFixed(2) + " TB";
  }
  return (bytes / 1073741824).toFixed(2) + " GB";
}
export type SpeedUnit = "mbps" | "MBps";
export const SPEED_UNIT_KEY = "swiftfetch_speed_unit";

export function parseSpeedUnit(value: string | null): SpeedUnit {
  return value === "MBps" ? "MBps" : "mbps";
}

export function getStoredSpeedUnit(): SpeedUnit {
  try {
    return parseSpeedUnit(localStorage.getItem(SPEED_UNIT_KEY));
  } catch {
    return "mbps";
  }
}

export function setStoredSpeedUnit(unit: SpeedUnit) {
  try {
    localStorage.setItem(SPEED_UNIT_KEY, unit);
  } catch {
    // ignore storage errors
  }
  if (typeof window !== "undefined") {
    window.dispatchEvent(
      new CustomEvent<SpeedUnit>("swiftfetch-speed-unit", { detail: unit }),
    );
  }
}

export function useSpeedUnit(): [SpeedUnit, () => void] {
  const [unit, setUnit] = useState<SpeedUnit>(getStoredSpeedUnit);
  useEffect(() => {
    const onStorage = (e: StorageEvent) => {
      if (e.key === SPEED_UNIT_KEY) setUnit(parseSpeedUnit(e.newValue));
    };
    const onCustom = (e: Event) => {
      const detail = (e as CustomEvent<SpeedUnit>).detail;
      setUnit(detail === "MBps" ? "MBps" : "mbps");
    };
    window.addEventListener("storage", onStorage);
    window.addEventListener("swiftfetch-speed-unit", onCustom);
    return () => {
      window.removeEventListener("storage", onStorage);
      window.removeEventListener("swiftfetch-speed-unit", onCustom);
    };
  }, []);
  const toggle = useCallback(() => {
    const next: SpeedUnit = unit === "mbps" ? "MBps" : "mbps";
    setUnit(next);
    setStoredSpeedUnit(next);
  }, [unit]);
  return [unit, toggle];
}

export function speedUnitLabel(unit: SpeedUnit): string {
  return unit === "mbps" ? "Mbps" : "MB/s";
}

export function bpsToUnit(bps: number, unit: SpeedUnit): number {
  return unit === "mbps" ? (bps * 8) / 1e6 : bps / 1e6;
}

export function formatSpeedValue(
  bps: number,
  unit: SpeedUnit,
  {
    trimWhole = false,
    zeroClamp = 0,
  }: { trimWhole?: boolean; zeroClamp?: number } = {},
): string {
  const v = bpsToUnit(Math.max(0, bps), unit);
  if (zeroClamp > 0 && v < zeroClamp) return trimWhole ? "0" : "0.0";
  if (trimWhole && Math.abs(v - Math.round(v)) < 1e-6) {
    return String(Math.round(v));
  }
  return v.toFixed(1);
}

export const speed = (
  n: number,
  unit: SpeedUnit = getStoredSpeedUnit(),
) => `${formatSpeedValue(n, unit)} ${speedUnitLabel(unit)}`;
export function percent(j: Job) {
  if (j.status === "completed") return 100;
  if (j.youtube_progress) return j.youtube_progress.percent;
  if (!j.total_bytes) return 0;
  const ratio = Math.min(1, j.downloaded / j.total_bytes);
  if (j.site_domain || (j.source_url.includes("youtu") && isYouTubeUrl(j.source_url))) {
    return 95 * ratio;
  }
  return Math.min(100, (100 * j.downloaded) / j.total_bytes);
}
export function eta(j: Job, n: number) {
  if (!j.total_bytes || j.status !== "active") return "—";
  const s = j.youtube_progress
    ? j.youtube_progress.eta_secs
    : n > 0 ? Math.ceil((j.total_bytes - j.downloaded) / n) : null;
  if (s === null) return "—";
  return s > 3600
    ? Math.floor(s / 3600) + "h " + Math.floor((s % 3600) / 60) + "m"
    : s >= 60
      ? Math.floor(s / 60) + "m " + (s % 60) + "s"
      : s + "s";
}
const defaults: Options = {
  auto_open: false,
  reveal: false,
  extract: false,
  chime: false,
  power: "none",
  expected_hash: "",
};
const blank = (): Snapshot => ({
  items: [],
  segments: [],
  usage: {
    enabled: false,
    limit_bytes: 1.5e9,
    confirmed: 0,
    reserved: 0,
    uncertain: 0,
    cycle: "manual",
    warn_first: 80,
    warn_second: 95,
    speed_bps: null,
    session_override: false,
  },
  free: null,
  countdown: null,
});
function example(
  id: number,
  name: string,
  site: string,
  status: State,
  total: number,
  p: number,
  stamp = Date.now(),
): Job {
  return {
    id,
    display_name: name,
    source_url: "https://" + site + "/" + encodeURIComponent(name),
    destination_path: "Downloads/SignalField/" + name,
    status,
    total_bytes: total,
    downloaded: Math.round(total * p),
    charged_bytes: Math.round(total * p),
    connections: 8,
    error: status === "failed" ? "HTTP 403 · Download link expired" : null,
    budget_bytes: null,
    accepts_ranges: true,
    created_ms: stamp,
    updated_ms: stamp,
    options: { ...defaults },
  };
}
function chunks(j: Job): Chunk[] {
  const total = j.total_bytes || 1;
  return Array.from({ length: j.connections }, (_, i) => {
    const a = Math.floor((total * i) / j.connections),
      b = Math.floor((total * (i + 1)) / j.connections);
    const ratio = percent(j) / 100;
    const shift =
      Math.min(ratio, 1 - ratio) *
      0.52 *
      Math.sin((i * 2 * Math.PI) / j.connections);
    return {
      id: j.id * 100 + i,
      download_id: j.id,
      start_byte: a,
      end_byte: b,
      next_byte: a + Math.round((b - a) * (ratio + shift)),
      worker: j.status === "active" ? i : null,
      receiving: j.status === "active",
    };
  });
}
function seeded(): Snapshot {
  const s = blank();
  const base = Date.now();
  s.items = [
    example(
      1,
      "Blender_Studio_Assets.zip",
      "download.blender.org",
      "active",
      6.4e9,
      0.428,
      base - 1000,
    ),
    example(
      2,
      "Alpine_Light_4K.mov",
      "vimeo.com",
      "paused",
      1.72e9,
      0.31,
      base - 2000,
    ),
    example(
      3,
      "Interface_Handbook.pdf",
      "archive.org",
      "completed",
      18.4e6,
      1,
      base - 3000,
    ),
    example(
      4,
      "SignalField-1.0.2-Setup.exe",
      "github.com",
      "completed",
      97.4e6,
      1,
      base - 4000,
    ),
    example(
      5,
      "Night_Drive_Sessions.flac",
      "bandcamp.com",
      "failed",
      318e6,
      0.19,
      base - 5000,
    ),
    example(
      6,
      "Vulkan_SDK_Runtime.tar.gz",
      "lunarg.com",
      "completed",
      412e6,
      1,
      base - 6000,
    ),
  ];
  s.items[2].av_status = "unavailable";
  s.items[2].av_details = "Optional antivirus check not run yet";
  s.items[3].av_status = "clean";
  s.items[5].av_status = "clean";
  s.free = 248e9;
  s.segments = s.items.flatMap(chunks);
  return s;
}
function simulate(s: Snapshot) {
  const active = s.items.filter((j) => j.status === "active").length;
  if (!active) return s;
  let charge = 0;
  const u = s.usage;
  const items = s.items.map((j) => {
    if (j.status !== "active") return j;
    const rate = (15 + 3 * Math.sin(Date.now() / 1600 + j.id)) * 1e6;
    const delta = Math.max(
      0,
      Math.floor(
        Math.min(
          rate,
          u.speed_bps ? u.speed_bps / active : rate,
          (j.total_bytes ?? Infinity) - j.downloaded,
        ),
      ),
    );
    charge += delta;
    const downloaded = j.downloaded + delta;
    const status: State =
      downloaded === j.total_bytes ? "completed" : "active";
    return {
      ...j,
      downloaded,
      status,
      charged_bytes: j.charged_bytes + delta,
      updated_ms: Date.now(),
    };
  });
  return {
    ...s,
    items,
    segments: items.flatMap(chunks),
    free: (s.free ?? 0) - charge,
    usage: { ...u, confirmed: u.confirmed + charge },
  };
}
type Telemetry = {
  id: number;
  protocol: string;
  active: number;
  ips: number;
  stolen: number;
  recycled: number;
  depth: number;
  received: number;
  elapsed_ms: number;
};
const hudParam = desktop ? new URLSearchParams(location.search).get("hud") : null;
const isUnifiedHud = hudParam === "active";
const singleHudId = hudParam !== null && /^\d+$/.test(hudParam) ? Number(hudParam) : null;
const snapshotArgs = singleHudId !== null ? { downloadId: singleHudId } : {};

const SIM_POPUP_PRESETS = [
  {
    name: "Unreal_Engine_5.5_Shaders.pak",
    size: 1.85e9,
    category: "Archives",
    site: "cdn.unrealengine.com",
    speedBps: 34e6,
  },
  {
    name: "Alpine_HDRI_Pack_8K.zip",
    size: 940e6,
    category: "Archives",
    site: "polyhaven.org",
    speedBps: 28e6,
  },
  {
    name: "DaVinci_Resolve_Studio_19.exe",
    size: 3.1e9,
    category: "Software",
    site: "sw.blackmagicdesign.com",
    speedBps: 46e6,
  },
  {
    name: "Blender_4.4_Benchmark.tar.xz",
    size: 1.24e9,
    category: "Archives",
    site: "download.blender.org",
    speedBps: 31e6,
  },
] as const;

function seedSpeedCurve(baseBps: number): number[] {
  return Array.from({ length: 12 }, (_, i) =>
    Math.round(baseBps * (0.88 + 0.16 * Math.sin(i * 0.72 + 0.4))),
  );
}

export function useDesk(speedTestActive = false) {
  const foreground = useWindowForeground();
  const windowVisible = useWindowVisible();
  const visible = isUnifiedHud || singleHudId !== null ? windowVisible : foreground;
  const [speedUnit, toggleSpeedUnit] = useSpeedUnit();
  const [metrics, updateMetrics] = useState<Record<number, Telemetry>>({});

  const [demo, setDemo] = useState(previewBuild && !desktop),
    [data, setData] = useState<Snapshot>(() =>
      previewBuild && !desktop ? seeded() : blank(),
    ),
    [error, alert] = useState(""),
    [history, setHistory] = useState<Record<number, number[]>>(() =>
      previewBuild && !desktop
        ? ({ 1: seedSpeedCurve(14e6) } as Record<number, number[]>)
        : {},
    ),
    [previewHud, setPreviewHudRaw] = useState<number | null>(null),
    [popupOpen, setPopupOpen] = useState(false);
  const setHud = useCallback((id: number | null) => {
    setPreviewHudRaw(id);
    setPopupOpen(id !== null);
  }, []);
  const dataRef = useRef(data);
  dataRef.current = data;
  const simPresetIdx = useRef(0);
  const demoRef = useRef(demo);
  demoRef.current = demo;
  const activeTransfers = data.items.some((j) => j.status === "active");
  const activeRef = useRef(activeTransfers);
  activeRef.current = activeTransfers;
  const speedTestActiveRef = useRef(speedTestActive);
  speedTestActiveRef.current = speedTestActive;
  const pollWakeRef = useRef<(immediate?: boolean) => void>();

  const telemetryWindowsRef = useRef(new Map<number, Telemetry[]>());
  const lastTelemetryAtRef = useRef<Record<number, number>>({});

  useEffect(() => {
    if (!desktop || demo || !visible) return;
    let disposed = false;
    const windows = telemetryWindowsRef.current;
    const registration = listen<Telemetry[]>("engine-telemetry", ({ payload }) => {
      if (disposed) return;
      if (singleHudId !== null) {
        const sample = payload.find(item => item.id === singleHudId);
        if (!sample) return;
        payload = [sample];
      }
      const now = performance.now();
      const rates: Record<number, number> = {};
      for (const sample of payload) {
        lastTelemetryAtRef.current[sample.id] = now;
        let samples = windows.get(sample.id);
        const last = samples?.at(-1);
        if (!samples || (last && (sample.elapsed_ms <= last.elapsed_ms || sample.received < last.received))) {
          samples = [];
          windows.set(sample.id, samples);
        }
        samples.push(sample);
        while (samples.length > 2 && samples[1].elapsed_ms <= sample.elapsed_ms - 2000) samples.shift();
        const first = samples[0];
        const span = sample.elapsed_ms - first.elapsed_ms;
        rates[sample.id] = span > 0 ? 1000 * (sample.received - first.received) / span : 0;
      }
      updateMetrics(old => {
        const next = { ...old };
        for (const sample of payload) next[sample.id] = sample;
        return next;
      });
      if (!activeRef.current) {
        activeRef.current = true;
        pollWakeRef.current?.(true);
      }
      setHistory(old => {
        const next = { ...old };
        for (const sample of payload) {
          const prevRate = old[sample.id]?.at(-1) ?? 0;
          const computed = rates[sample.id] > 0 || (windows.get(sample.id)?.length ?? 0) >= 2
            ? rates[sample.id]
            : prevRate;
          next[sample.id] = [...(old[sample.id] || []).slice(-35), computed];
        }
        return next;
      });
    }).catch(() => undefined);
    return () => {
      disposed = true;
      void registration.then(unlisten => unlisten?.());
    };
  }, [demo, visible]);
  const [busy, setBusy] = useState(false);
  const locked = useRef(false);
  const previous = useRef<{ at: number; items: Job[] } | null>(null);
  const lastId = useRef(50);
  const read = useCallback(async () => {
    if (desktop && !demo) {
      const s = await invoke<Snapshot>("dashboard", snapshotArgs);
      activeRef.current = s.items.some((j) => j.status === "active");
      setData(s);
    }
  }, [demo]);
  useEffect(() => {
    if (!visible) return;
    let gone = false;
    let timer = 0;
    let inFlight = false;

    const getDelayMs = () => {
      const activeOrTesting =
        activeRef.current || speedTestActiveRef.current;
      if (demo) return activeOrTesting ? 1000 : null;
      if (!activeRef.current) return null;
      if (isUnifiedHud) return 350;
      return singleHudId === null ? 650 : 1400;
    };

    const scheduleNext = (delayMs: number | null) => {
      window.clearTimeout(timer);
      if (!gone && delayMs !== null) {
        timer = window.setTimeout(() => void poll(), delayMs);
      }
    };

    const isWorkingSnapshot = (s: Snapshot) =>
      s.items.some(
        (j) =>
          j.status === "active" ||
          j.status === "probing" ||
          j.status === "verifying" ||
          j.av_status === "scanning",
      ) ||
      (s.packages ?? []).some(
        (p) =>
          p.status === "downloading" ||
          p.status === "queued" ||
          p.status === "extracting",
      ) ||
      s.countdown !== null;

    async function poll() {
      if (gone || inFlight) return;
      inFlight = true;
      try {
        if (demo) {
          if (!gone) setData(simulate);
        } else if (desktop) {
          const s = await invoke<Snapshot>("dashboard", snapshotArgs);
          if (!gone) {
            activeRef.current = isWorkingSnapshot(s);
            setData(s);
          }
        }
      } catch (e) {
        if (!gone) alert(String(e));
      } finally {
        inFlight = false;
        scheduleNext(getDelayMs());
      }
    }

    pollWakeRef.current = (immediate = false) => {
      if (gone) return;
      window.clearTimeout(timer);
      if (immediate) {
        void poll();
      } else {
        scheduleNext(getDelayMs());
      }
    };

    const unlistenChanged =
      desktop && !demo
        ? listen("dashboard-changed", () => {
            if (!gone) void poll();
          }).catch(() => undefined)
        : Promise.resolve(undefined);

    scheduleNext(demo ? 1000 : 0);
    return () => {
      gone = true;
      pollWakeRef.current = undefined;
      window.clearTimeout(timer);
      void unlistenChanged.then((stop) => stop?.());
    };
  }, [demo, visible]);

  const wasBusyRef = useRef(false);
  useEffect(() => {
    const busyNow = activeTransfers || speedTestActive;
    if (busyNow && !wasBusyRef.current) {
      pollWakeRef.current?.(true);
    }
    wasBusyRef.current = busyNow;
  }, [activeTransfers, speedTestActive]);
  useEffect(() => {
    const at = performance.now(),
      p = previous.current;
    previous.current = { at, items: data.items };
    if (!p || at - p.at < 150) return;
    if (desktop && !demo) {
      // Fallback byte-delta rate if active downloads advance before telemetry samples arrive.
      const updates: Record<number, number> = {};
      for (const j of data.items) {
        if (j.status !== "active") continue;
        const last = p.items.find((k) => k.id === j.id);
        if (!last || j.downloaded <= last.downloaded) continue;
        const lastTel = lastTelemetryAtRef.current[j.id] ?? 0;
        if (at - lastTel > 1500) {
          updates[j.id] = ((j.downloaded - last.downloaded) * 1000) / (at - p.at);
        }
      }
      if (Object.keys(updates).length > 0) {
        setHistory((old) => {
          const next = { ...old };
          for (const [idStr, rateBps] of Object.entries(updates)) {
            const id = Number(idStr);
            next[id] = [...(old[id] || []).slice(-35), rateBps];
          }
          return next;
        });
      }
      return;
    }
    setHistory((old) =>
      Object.fromEntries(
        data.items.map((j) => {
          const last = p.items.find((k) => k.id === j.id);
          const n =
            last && j.status === "active"
              ? (Math.max(0, j.downloaded - last.downloaded) * 1000) /
                (at - p.at)
              : 0;
          return [j.id, [...(old[j.id] || []).slice(-35), n]];
        }),
      ),
    );
  }, [data, demo]);
  function preview(on: boolean) {
    if (!previewBuild) return;
    demoRef.current = on;
    setDemo(on);
    setData(on ? seeded() : blank());
    previous.current = null;
    setHistory(on ? { 1: seedSpeedCurve(14e6) } : {});
    setHud(null);
  }
  function mutate(id: number, fn: (j: Job) => Job) {
    setData((s) => {
      const items = s.items.map((j) =>
        j.id === id ? { ...fn(j), updated_ms: Date.now() } : j,
      );
      return { ...s, items, segments: items.flatMap(chunks) };
    });
  }
  async function run(fn: () => Promise<void>) {
    if (locked.current) return false;
    locked.current = true;
    setBusy(true);
    alert("");
    try {
      await fn();
      await read();
      return true;
    } catch (e) {
      alert(String(e));
      return false;
    } finally {
      locked.current = false;
      setBusy(false);
    }
  }
  async function hud(id: number) {
    if (demo || !desktop) {
      setHud(id);
      return;
    }
    await invoke(data.items.find(j=>j.id===id)?.status==="completed"?"open_completion":"open_hud", { id });
  }
  async function action(
    j: Job,
    a: string,
    value?: string,
    deleteFile?: boolean,
  ) {
    if (demo) {
      if (a === "cancel" || a === "delete") {
        setData((s) => ({
          ...s,
          items: s.items.filter((k) => k.id !== j.id),
          segments: s.segments.filter((k) => k.download_id !== j.id),
        }));
        if (previewHud === j.id) setPreviewHudRaw(null);
      } else if (a === "refresh") {
        mutate(j.id, (k) => ({
          ...k,
          status: "paused",
          source_url: value!,
          error: null,
        }));
      } else
        mutate(j.id, (k) => ({
          ...k,
          status: a === "pause" ? "paused" : "active",
          error: null,
        }));
      return;
    }
    if (a === "cancel" || a === "delete") {
      if (j.status === "completed" || j.status === "deleted_threat") {
        await invoke("remove_transfer", {
          id: j.id,
          deleteFile: !!deleteFile,
        });
      } else {
        await invoke("cancel_transfer", { id: j.id });
      }
    } else
      await invoke("transfer_action", {
        id: j.id,
        action: a,
        url: value ?? null,
        budget: null,
      });
  }
  async function add(
    url: string,
    queued: boolean,
    connections: number,
    details?: {
      name: string;
      folder: string;
      category: string;
      size: number;
      replace?: number | null;
    },
  ) {
    const parsed = new URL(url);
    if (!["http:", "https:"].includes(parsed.protocol))
      throw Error("Enter an HTTP or HTTPS URL.");
    if (!demoRef.current) {
      await invoke("start_download", {
        url,
        name: null,
        connections,
        budget: null,
        queued,
      });
      return;
    }
    const id = ++lastId.current,
      j = {
        ...example(
          id,
          details?.name ??
            decodeURIComponent(parsed.pathname.split("/").pop() || "download"),
          parsed.host,
          queued ? "queued" : "active",
          details?.size ?? 1.8e9,
          0,
        ),
        ...(details
          ? {
              category: details.category,
              destination_path: details.folder + "/" + details.name,
            }
          : {}),
        source_url: url,
        connections,
      };
    setData((s) => ({
      ...s,
      items: [j, ...s.items.filter((k) => k.id !== details?.replace)],
      segments: [
        ...chunks(j),
        ...s.segments.filter((k) => k.download_id !== details?.replace),
      ],
    }));
    if (!queued) setHud(id);
  }
  async function quota(patch: Partial<Usage> = {}) {
    const nextSpeed =
      "speed_bps" in patch ? (patch.speed_bps ?? null) : data.usage.speed_bps;
    if (demo) {
      setData((s) => ({
        ...s,
        usage: { ...s.usage, speed_bps: nextSpeed },
      }));
      return;
    }
    await invoke("set_speed", { bps: nextSpeed });
    setData((s) => ({
      ...s,
      usage: { ...s.usage, speed_bps: nextSpeed },
    }));
  }
  async function avScan(j: Job) {
    if (j.status !== "completed" || j.av_status === "scanning") return;
    mutate(j.id, (k) => ({
      ...k,
      av_status: "scanning",
      av_engine: "Antivirus",
    }));
    if (demo) {
      await new Promise((r) => setTimeout(r, 650));
      mutate(j.id, (k) => ({
        ...k,
        av_status: "clean",
        av_engine: "Antivirus",
        av_details: "No threats found (on-demand scan).",
      }));
      return;
    }
    try {
      await invoke<string>("scan_downloaded_file", {
        path: j.destination_path,
      });
    } catch (e) {
      alert(String(e));
      const snap = await invoke<Snapshot>("dashboard", snapshotArgs);
      setData(snap);
    }
  }
  async function tune(
    j: Job,
    connections: number,
    budget: number | null,
    folder: string,
  ) {
    if (demo) {
      mutate(j.id, (k) => ({
        ...k,
        connections,
        budget_bytes: budget,
        destination_path: folder
          ? folder + "/" + k.display_name
          : k.destination_path,
      }));
      return;
    }
    await invoke("tune", { id: j.id, connections, budget, folder });
  }
  async function options(j: Job, o: Options) {
    if (demo) {
      mutate(j.id, (k) => ({ ...k, options: o }));
      return;
    }
    await invoke("save_options", { id: j.id, options: o });
  }
  async function file(j: Job, folder: boolean) {
    if (demo) {
      alert("Simulated file · " + j.destination_path);
      return;
    }
    await invoke("finished_file", { id: j.id, folder });
  }
  function stage(j: Job, status: State) {
    if (!previewBuild || !demo) return;
    mutate(j.id, (k) => ({
      ...k,
      status,
      downloaded:
        status === "completed"
          ? k.total_bytes || 0
          : k.downloaded === k.total_bytes
            ? 0
            : k.downloaded,
      error: status === "failed" ? "HTTP 403 · Download link expired" : null,
    }));
  }
  function rate(id: number) {
    if (desktop && !demo) return history[id]?.at(-1) ?? 0;
    const a = (history[id] || []).slice(-3);
    return a.length ? a.reduce((a, b) => a + b, 0) / a.length : 0;
  }
  async function clearQueue() {
    if (desktop && !demo) {
      await invoke("clear_queue");
      return;
    }
    setData(snapshot => ({
      ...snapshot,
      items: snapshot.items.map(job => ({ ...job, queue_hidden: true })),
      packages: snapshot.packages?.map(job => ({ ...job, queue_hidden: true })),
    }));
  }
  function simOpenSinglePopup() {
    if (!demoRef.current) return;
    const snap = dataRef.current;
    const partIds = new Set(
      (snap.packages ?? []).flatMap((p) => p.parts.map((pt) => pt.download_id)),
    );
    const activeSingles = snap.items
      .filter((j) => !partIds.has(j.id) && j.status === "active")
      .sort((a, b) => (a.created_ms ?? 0) - (b.created_ms ?? 0) || a.id - b.id);

    if (activeSingles.length > 1) {
      const keepId = activeSingles[0].id;
      const pauseIds = new Set(activeSingles.slice(1).map((j) => j.id));
      setData((s) => {
        const items = s.items.map((j) =>
          pauseIds.has(j.id)
            ? { ...j, status: "paused" as State, updated_ms: Date.now() }
            : j,
        );
        return { ...s, items, segments: items.flatMap(chunks) };
      });
      setHistory((old) =>
        old[keepId]?.length ? old : { ...old, [keepId]: seedSpeedCurve(42e6) },
      );
    } else if (activeSingles.length === 1) {
      const keepId = activeSingles[0].id;
      setHistory((old) =>
        old[keepId]?.length ? old : { ...old, [keepId]: seedSpeedCurve(42e6) },
      );
    } else {
      const id = ++lastId.current;
      const stamp = Date.now();
      const job: Job = {
        ...example(
          id,
          "SignalField_Studio_4K_Master.mov",
          "cdn.signalfield.app",
          "active",
          2.4e9,
          0.18,
          stamp,
        ),
        category: "Videos",
        connections: 8,
      };
      setData((s) => {
        const items = [job, ...s.items];
        return { ...s, items, segments: items.flatMap(chunks) };
      });
      setHistory((old) => ({ ...old, [id]: seedSpeedCurve(42e6) }));
    }
    setPreviewHudRaw(null);
    setPopupOpen(true);
  }

  function simAddPopupDownload() {
    if (!demoRef.current) return;
    const preset =
      SIM_POPUP_PRESETS[simPresetIdx.current % SIM_POPUP_PRESETS.length];
    simPresetIdx.current += 1;
    const id = ++lastId.current;
    const maxCreated = dataRef.current.items.reduce(
      (max, item) => Math.max(max, item.created_ms ?? 0),
      0,
    );
    const stamp = Math.max(Date.now(), maxCreated + 10);
    const job: Job = {
      ...example(
        id,
        preset.name,
        preset.site,
        "active",
        preset.size,
        0.04,
        stamp,
      ),
      category: preset.category,
      connections: 8,
    };
    setData((s) => {
      const items = [job, ...s.items];
      return { ...s, items, segments: items.flatMap(chunks) };
    });
    setHistory((old) => ({ ...old, [id]: seedSpeedCurve(preset.speedBps) }));
    setPopupOpen(true);
  }

  function simFinishFirstPopupDownload() {
    if (!demoRef.current) return;
    const snap = dataRef.current;
    const partIds = new Set(
      (snap.packages ?? []).flatMap((p) => p.parts.map((pt) => pt.download_id)),
    );
    const activeSingles = snap.items
      .filter(
        (j) =>
          !partIds.has(j.id) &&
          (j.status === "active" ||
            j.status === "probing" ||
            j.status === "verifying"),
      )
      .sort((a, b) => (a.created_ms ?? 0) - (b.created_ms ?? 0) || a.id - b.id);
    const top = activeSingles[0];
    if (!top) return;

    setData((s) => {
      const items = s.items.map((j) =>
        j.id === top.id
          ? {
              ...j,
              status: "completed" as State,
              downloaded: j.total_bytes ?? j.downloaded,
              charged_bytes: j.total_bytes ?? j.charged_bytes,
              updated_ms: Date.now(),
            }
          : j,
      );
      return { ...s, items, segments: items.flatMap(chunks) };
    });
    if (previewHud === top.id) {
      setPreviewHudRaw(null);
    }
    if (activeSingles.length > 1) {
      setPopupOpen(true);
    }
  }

  return {
    data,
    demo,
    preview,
    previewHud,
    setHud,
    popupOpen,
    setPopupOpen,
    simOpenSinglePopup,
    simAddPopupDownload,
    simFinishFirstPopupDownload,
    error,
    alert,
    busy,
    run,
    clearQueue,
    hud,
    action,
    add,
    quota,
    avScan,
    tune,
    options,
    file,
    stage,
    rate,
    history,
    metrics,
    speedUnit,
    toggleSpeedUnit,
  };
}
export type Desk = ReturnType<typeof useDesk>;
