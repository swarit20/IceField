import { Fragment, useEffect, useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import { useWindowForeground } from "./useWindowVisible";
import {
  AnimatePresence,
  LayoutGroup,
  motion,
  MotionConfig,
} from "framer-motion";
import {
  Activity,
  ArrowUpRight,
  CheckCheck,
  ChevronDown,
  CircleAlert,
  Clock3,
  Film,
  FlaskConical,
  FolderOpen,
  Gauge,
  Globe2,
  HardDrive,
  Inbox,
  Layers,
  Link2,
  LoaderCircle,
  Menu,
  Minus,
  PanelTopOpen,
  Pause,
  Play,
  Plus,
  Radio,
  RotateCw,
  Search,
  ShieldCheck,
  Sliders,
  SlidersHorizontal,
  Square,
  Trash2,
  X,
} from "lucide-react";
import { afterPaint, desktop, isMac, windowAction } from "./platform";
import {
  useDesk,
  previewBuild,
  type Desk,
  type Job,
  type State,
  fmt,
  fmtDiskFree,
  formatSpeedValue,
  speed,
  speedUnitLabel,
  percent,
  eta,
  kind,
  labels,
} from "./useDesk";
import {
  Dialog,
  JobActionDialog,
  Liquid,
  MapBars,
  RefreshLinkButton,
  Spark,
  SpeedControl,
  StatusGlyph,
  Tile,
  typeIcons,
} from "./Controls";
import { Hud } from "./Hud";
import { NewDownload } from "./NewDownload";
import { QueuePages, readQueueSort, type QueueSort } from "./QueuePages";
import { PackageCard } from "./PackageCard";
import { BatchPreview, pastedLinks, isBatchPaste, previewBatch, resolveBatchViaBrowser, startBatch, type BatchPlan } from "./BatchPreview";
import { BandwidthWave, type SignalFieldMode } from "./SignalField";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { BuildVersion } from "./BuildVersion";
import { YouTubeDownloadModal } from "./components/YouTubeDownloadModal";
import {
  extractSingleHttpUrl,
  extractYouTubeUrlFromText,
  isYouTubeUrl,
  shouldBypassMediaProbe,
  SIMULATION_YOUTUBE_SAMPLE,
  type YouTubeProbe,
} from "./youtube";
import { getCurrentWindow } from "@tauri-apps/api/window";
import "./theme.css";
import "./desk.css";
import "./intake.css";
import "./aero.css";
import "./completion.css";
import "./liquid-glass.css";
import "./telemetry-graph.css";
import { LiquidGlassFilter } from "./components/LiquidGlassFilter";
import { CompletePopup } from "./windows/CompletePopup";
import { CompletionSettings } from "./windows/CompletionSettings";
import { BrowserConnection } from "./BrowserConnection";
import { QueueOptions } from "./QueueOptions";
import { JellyGlassButton } from "./components/JellyGlassButton";
import { DropletLens } from "./components/DropletLens";
import {
  DEFAULT_MESH_LAB_SETTINGS,
  type MeshLabSettings,
} from "./components/fieldSettings";
import { MeshLabPanel, type MeshSpeedPreset } from "./components/MeshLabPanel";
import {
  MultiPopupSimPanel,
  type ThemeId,
} from "./components/MultiPopupSimPanel";

const states = [
  ["All", "all", Layers],
  ["Active", "active", Activity],
  ["Completed", "completed", CheckCheck],
  ["Paused", "paused", Pause],
  ["Failed", "failed", CircleAlert],
  ["Queued", "queued", Clock3],
] as const;

function safeHost(raw: string) {
  try {
    return new URL(raw).hostname;
  } catch {
    return raw;
  }
}

function activityTier(s: State) {
  return s === "active" || s === "verifying" || s === "probing" ? 0 : 1;
}

const byName = new Intl.Collator(undefined, { numeric: true, sensitivity: "base" });

function Card({
  d,
  j,
  expanded,
  toggle,
}: {
  d: Desk;
  j: Job;
  expanded: boolean;
  toggle: () => void;
}) {
  const [dialog, ask] = useState<"refresh" | "cancel" | null>(null);
  const [hovered, setHovered] = useState(false);
  const [focused, setFocused] = useState(false);
  const pct = percent(j);
  const rate = d.rate(j.id);
  const showTools = hovered || focused || expanded;
  const completed = j.status === "completed";
  const removedThreat = j.status === "deleted_threat";

  const metaLine =
    j.status === "active"
      ? [
          j.total_bytes !== null ? pct.toFixed(1) + "%" : null,
          `${fmt(j.downloaded)} / ${fmt(j.total_bytes)}`,
          speed(rate, d.speedUnit),
          j.youtube_progress?.retrying ? "Switching engine…"
            : j.youtube_progress?.muxing ? "Finalizing"
            : j.youtube_progress && j.youtube_progress.eta_secs === null ? null
            : j.total_bytes !== null ? eta(j, rate) + " left" : null,
        ]
          .filter(Boolean)
          .join("  •  ")
      : completed
        ? `${fmt(j.total_bytes ?? j.downloaded)}  •  Completed`
        : removedThreat
          ? "Removed from disk"
          : [
              j.total_bytes !== null ? pct.toFixed(1) + "%" : null,
              `${fmt(j.downloaded)} / ${fmt(j.total_bytes)}`,
              labels[j.status],
            ]
              .filter(Boolean)
              .join("  •  ");

  return (
    <motion.article
      layout="position"
      className={"transfer glass " + j.status}
      initial={{ opacity: 0, y: 6 }}
      animate={{
        opacity: 1,
        y: 0,
        x: j.status === "failed" ? [0, -2, 2, 0] : 0,
      }}
      exit={{ opacity: 0, y: -4 }}
      transition={{ duration: 0.24 }}
      onMouseEnter={() => setHovered(true)}
      onMouseLeave={() => setHovered(false)}
      onFocus={() => setFocused(true)}
      onBlur={(e) => {
        if (!e.currentTarget.contains(e.relatedTarget as Node | null)) {
          setFocused(false);
        }
      }}
      onClick={(e) => {
        if (
          !(e.target as Element).closest(
            "button,input,a,label,dialog,.range-accordion",
          )
        ) {
          toggle();
        }
      }}
    >
      <div className="card-main">
        <div className="card-identity">
          <Tile job={j} />
          <div className="card-title-col">
            <strong title={j.display_name}>{j.display_name}</strong>
            <small>
              <Globe2 size={10} />
              <span>{j.site_domain || safeHost(j.source_url)}</span>
            </small>
          </div>
        </div>

        <div className="card-controls">
          <AnimatePresence initial={false}>
            {showTools && (
              <motion.div
                className="row-hover-actions"
                initial={{ opacity: 0, x: 10, scale: 0.92 }}
                animate={{ opacity: 1, x: 0, scale: 1 }}
                exit={{ opacity: 0, x: 8, scale: 0.92 }}
                transition={{ type: "spring", stiffness: 460, damping: 30 }}
              >
                <JellyGlassButton
                  variant="circle"
                  className="glass-icon-pill"
                  disabled={removedThreat}
                  title="Show in folder"
                  aria-label={"Show " + j.display_name + " in folder"}
                  onClick={() => d.run(() => d.file(j, true))}
                >
                  <FolderOpen size={13} />
                </JellyGlassButton>
                {completed && <JellyGlassButton
                  variant="circle"
                  className="glass-icon-pill"
                  title="Download details"
                  aria-label={"Download details for " + j.display_name}
                  onClick={() => d.run(() => d.hud(j.id))}
                >
                  <PanelTopOpen size={13} />
                </JellyGlassButton>}
                <JellyGlassButton
                  variant="circle"
                  className="glass-icon-pill is-danger"
                  title={
                    completed || removedThreat
                      ? "Remove from list"
                      : "Cancel & delete"
                  }
                  aria-label={"Delete " + j.display_name}
                  onClick={() => ask("cancel")}
                >
                  <Trash2 size={13} />
                </JellyGlassButton>
              </motion.div>
            )}
          </AnimatePresence>

          {!completed && !removedThreat && (
            <JellyGlassButton
              variant="circle"
              className="glass-icon-pill reopen-hud"
              title="Open download window"
              aria-label={"Open download window for " + j.display_name}
              onClick={() => d.run(() => d.hud(j.id))}
            >
              <PanelTopOpen size={14} />
            </JellyGlassButton>
          )}

          {removedThreat ? (
            <small className="row-removed">Removed</small>
          ) : completed ? (
            <>
              <JellyGlassButton
                className={
                  "row-scan-btn" +
                  (j.av_status === "clean"
                    ? " is-clean"
                    : j.av_status === "threat"
                      ? " is-threat"
                      : "")
                }
                disabled={d.busy || j.av_status === "scanning"}
                title={
                  j.av_status === "clean"
                    ? "Verified clean · click to scan again"
                    : j.av_status === "threat"
                      ? "Threat flagged · click to re-scan"
                      : "Optional antivirus scan"
                }
                onClick={() => d.run(() => d.avScan(j))}
              >
                {j.av_status === "scanning" ? (
                  <LoaderCircle size={12} className="spin" />
                ) : (
                  <ShieldCheck size={12} />
                )}
                <span>
                  {j.av_status === "scanning"
                    ? "Scanning…"
                    : j.av_status === "clean"
                      ? "Scan again"
                      : "Scan AV"}
                </span>
              </JellyGlassButton>
              <JellyGlassButton
                className="row-primary is-open"
                disabled={j.av_status === "scanning"}
                onClick={() => d.run(() => d.file(j, false))}
              >
                {j.av_status === "threat" ? "Review" : "Open"}
                <ArrowUpRight size={12} />
              </JellyGlassButton>
            </>
          ) : (
            <JellyGlassButton
              className="row-primary"
              disabled={d.busy}
              onClick={() =>
                d.run(async () => {
                  await d.action(
                    j,
                    j.status === "active" ? "pause" : "resume",
                  );
                  if (j.status !== "active") await d.hud(j.id);
                })
              }
            >
              {j.status === "active" ? (
                <Pause size={12} />
              ) : j.status === "failed" ? (
                <RotateCw size={12} />
              ) : (
                <Play size={12} />
              )}
              <span>
                {j.status === "active"
                  ? "Pause"
                  : j.status === "failed"
                    ? "Retry"
                    : j.status === "queued"
                      ? "Start"
                      : "Resume"}
              </span>
            </JellyGlassButton>
          )}

          <button
            type="button"
            className="iconbutton card-chevron"
            title={expanded ? "Hide details" : "Show details"}
            aria-label={"Inspect " + j.display_name}
            aria-expanded={expanded}
            onClick={toggle}
          >
            <ChevronDown className={expanded ? "turn" : ""} size={14} />
          </button>
        </div>
      </div>

      <div className="card-progress-block">
        <Liquid job={j} />
        <div className="card-meta">
          <span>{metaLine}</span>
          <StatusGlyph job={j} onReview={() => d.run(() => d.hud(j.id))} />
        </div>
      </div>

      {(() => {
        const showErrRow =
          j.status === "failed" ||
          (showTools &&
            (j.status === "paused" || (j.status === "active" && rate === 0)));
        return (
          <div
            className={"smooth-reveal-row" + (showErrRow ? " is-open" : "")}
            aria-hidden={!showErrRow}
          >
            <div className="smooth-reveal-inner">
              {showErrRow && (
                <div className="errline">
                  {j.status === "failed" && (
                    <span>{j.error || "Network error"}</span>
                  )}
                  <RefreshLinkButton onClick={() => ask("refresh")} />
                </div>
              )}
            </div>
          </div>
        );
      })()}

      <AnimatePresence initial={false}>
        {expanded && (
          <motion.div
            className="range-accordion"
            initial={{ height: 0, opacity: 0 }}
            animate={{ height: "auto", opacity: 1 }}
            exit={{ height: 0, opacity: 0 }}
            transition={{ type: "spring", stiffness: 340, damping: 30 }}
          >
            <div className="range-inspector">
              <div className="hrow">
                <small>Byte ranges</small>
                <code>
                  {
                    d.data.segments.filter(
                      (p) => p.download_id === j.id && p.worker !== null,
                    ).length
                  }
                  /{j.accepts_ranges ? j.connections : 1} connections
                </code>
              </div>
              <MapBars d={d} j={j} />
              <div className="inline-curve">
                <small>Recent throughput</small>
                <Spark values={d.history[j.id] || []} />
              </div>
              <small className="path">{j.destination_path}</small>
            </div>
          </motion.div>
        )}
      </AnimatePresence>

      {dialog && (
        <JobActionDialog d={d} j={j} mode={dialog} close={() => ask(null)} />
      )}
    </motion.article>
  );
}

const SIGNALFIELD_MODE_KEY = "swiftfetch_signalfield_mode";
const THEME_KEY = "sf-theme";

function parseTheme(value: string | null): ThemeId {
  if (value === "glacier" || value === "meadow" || value === "midnight") {
    return value;
  }
  return "aero";
}

function parseSignalFieldMode(value: string | null): SignalFieldMode {
  if (value === "2d" || value === "3d") return value;
  const memory = (navigator as Navigator & { deviceMemory?: number }).deviceMemory;
  if (navigator.hardwareConcurrency <= 4 || (memory !== undefined && memory <= 4)) return "2d";
  // Let Chromium reject software rendering before allocating a persistent GPU surface.
  const gl = document.createElement("canvas").getContext("webgl", { failIfMajorPerformanceCaveat: true });
  if (!gl) return "2d";
  try {
    const info = gl.getExtension("WEBGL_debug_renderer_info");
    const renderer = String(gl.getParameter(info?.UNMASKED_RENDERER_WEBGL ?? gl.RENDERER));
    return /swiftshader|llvmpipe|software|basic render|\bwarp\b/i.test(renderer) ? "2d" : "3d";
  } finally { gl.getExtension("WEBGL_lose_context")?.loseContext(); }
}

function App() {
  const foreground = useWindowForeground();
  const [testRateBps, setTestRateBps] = useState<number | null>(null);
  const d = useDesk(testRateBps !== null);
  const [confirmClear, setConfirmClear] = useState(false);
  const [batch, setBatch] = useState<BatchPlan | null>(null);
  const [signalFieldMode, setSignalFieldMode] = useState<SignalFieldMode>(() => {
      try {
        return location.search.includes('hud=') ? '2d' : parseSignalFieldMode(localStorage.getItem(SIGNALFIELD_MODE_KEY));
      } catch {
        return parseSignalFieldMode(null);
      }
    }),
    [filter, choose] = useState("all"),
    [typesOpen, setTypesOpen] = useState(false),
    [query, search] = useState(""),
    [url, paste] = useState(""),
    [popup, setPopup] = useState<"add" | "speed" | null>(null),
    [youtubeSample, setYoutubeSample] = useState<YouTubeProbe | null>(() =>
      new URLSearchParams(location.search).has("previewYoutube")
        ? SIMULATION_YOUTUBE_SAMPLE
        : null,
    ),
    [youtubeUrl, setYoutubeUrl] = useState<string | null>(() =>
      new URLSearchParams(location.search).has("previewYoutube")
        ? SIMULATION_YOUTUBE_SAMPLE.url
        : null,
    ),
    [mediaPreload, setMediaPreload] = useState<YouTubeProbe | null>(null),
    [dragUrlOverlay, setDragUrlOverlay] = useState(false),
    [expanded, expand] = useState<number | null>(null),
    [narrow, menu] = useState(false),
    [testHistory, setTestHistory] = useState<number[]>([]),
    [meshTuning, setMeshTuning] = useState<MeshLabSettings>(
      DEFAULT_MESH_LAB_SETTINGS,
    ),
    [meshSpeedPreset, setMeshSpeedPreset] = useState<MeshSpeedPreset>("live"),
    [meshOverrideBps, setMeshOverrideBps] = useState<number | null>(null),
    [meshOverrideHistory, setMeshOverrideHistory] = useState<number[]>([]),
    [showExtraLabs, setShowExtraLabs] = useState(false);

  useEffect(() => {
    if (!d.demo || meshSpeedPreset === "live") {
      setMeshOverrideBps(null);
      setMeshOverrideHistory([]);
      return;
    }
    if (typeof meshSpeedPreset === "number") {
      const bps = Math.max(0, Math.round(meshSpeedPreset * 1_000_000));
      setMeshOverrideBps(bps);
      setMeshOverrideHistory(Array.from({ length: 36 }, () => bps));
      return;
    }
    const sampleBurst = (tSec: number) => {
      const wave =
        0.5 +
        0.34 * Math.sin(tSec * 1.15) +
        0.16 * Math.sin(tSec * 2.75 + 0.8);
      const mbps = 8 + (45 - 8) * Math.max(0, Math.min(1, wave));
      return Math.round(mbps * 1_000_000);
    };
    const nowSec = performance.now() / 1000;
    const seeded = Array.from({ length: 36 }, (_, i) =>
      sampleBurst(nowSec - (35 - i) * 0.25),
    );
    setMeshOverrideBps(seeded[seeded.length - 1]);
    setMeshOverrideHistory(seeded);
    const timer = window.setInterval(() => {
      const next = sampleBurst(performance.now() / 1000);
      setMeshOverrideBps(next);
      setMeshOverrideHistory((prev) => [...prev.slice(-35), next]);
    }, 220);
    return () => window.clearInterval(timer);
  }, [d.demo, meshSpeedPreset]);
  const searchRef = useRef<HTMLInputElement>(null);
  const urlInputRef = useRef<HTMLInputElement>(null);
  const modalOpenRef = useRef(false);
  modalOpenRef.current = Boolean(popup || youtubeUrl || confirmClear || batch);
  const dragDepthRef = useRef(0);
  const [theme, setThemeState] = useState<ThemeId>(() => {
    try {
      return parseTheme(localStorage.getItem(THEME_KEY));
    } catch {
      return "aero";
    }
  });
  const setTheme = (next: ThemeId) => {
    setThemeState(next);
    try {
      localStorage.setItem(THEME_KEY, next);
    } catch {
      // Ignore storage restrictions
    }
  };
  const [sortOrder, setSortOrder] = useState<QueueSort>(readQueueSort);
  const params = new URLSearchParams(location.search);
  const completeId =
    desktop && params.has("complete") ? Number(params.get("complete")) : null;
  const settingsWindow = desktop && params.has("completionSettings");
  const requested = params.get("hud"),
    nativeIntake =
      desktop && new URLSearchParams(location.search).has("intake"),
    nativeHud = desktop && requested !== null,
    singleHudId =
      nativeHud && requested !== null && /^\d+$/.test(requested)
        ? Number(requested)
        : null,
    focusParam = params.get("focus"),
    initialFocusId =
      focusParam !== null && /^\d+$/.test(focusParam)
        ? Number(focusParam)
        : null,
    hadJob = useRef(false);
  const [pinnedIds, setPinnedIds] = useState<number[]>(() =>
    initialFocusId !== null ? [initialFocusId] : [],
  );
  const packageHudId = desktop && params.has("packageHud") ? Number(params.get("packageHud")) : null;
  const isDashboardView =
    completeId === null &&
    !settingsWindow &&
    !nativeHud &&
    !nativeIntake &&
    packageHudId === null;
  const [edgeToEdge, setEdgeToEdge] = useState(false);

  useEffect(() => {
    if (!isDashboardView) return;
    let alive = true;
    const stopYtListen = desktop
      ? listen<string>("yt-open", ({ payload }) => {
          if (!alive) return;
          const raw = (payload || "").trim();
          if (raw.startsWith("{")) {
            try {
              const probe = JSON.parse(raw) as YouTubeProbe;
              if (probe && typeof probe.url === "string" && probe.url.trim()) {
                setPopup(null);
                setYoutubeSample(null);
                setMediaPreload(probe);
                setYoutubeUrl(probe.url.trim());
                return;
              }
            } catch {
              // Fall through to plain URL handling
            }
          }
          const candidate = isYouTubeUrl(raw)
            ? raw
            : extractSingleHttpUrl(raw);
          if (
            candidate &&
            (isYouTubeUrl(candidate) || !shouldBypassMediaProbe(candidate))
          ) {
            setPopup(null);
            setYoutubeSample(null);
            setMediaPreload(null);
            setYoutubeUrl(candidate);
          }
        })
      : undefined;

    const hasLinkPayload = (dt: DataTransfer | null) =>
      Boolean(
        dt &&
          (dt.types.includes("text/uri-list") ||
            dt.types.includes("text/plain")),
      );

    const onGlobalPaste = (event: ClipboardEvent) => {
      const target = event.target as HTMLElement | null;
      if (
        target?.closest("input, textarea, select, [contenteditable='true']")
      ) {
        return;
      }
      if (popup || youtubeUrl || confirmClear || batch) return;
      const text = event.clipboardData?.getData("text") || "";
      const yt = extractYouTubeUrlFromText(text);
      if (yt) {
        event.preventDefault();
        setYoutubeSample(null);
        setYoutubeUrl(yt);
      }
    };

    const onDragEnter = (event: DragEvent) => {
      if (!hasLinkPayload(event.dataTransfer)) return;
      event.preventDefault();
      dragDepthRef.current += 1;
      setDragUrlOverlay(true);
    };

    const onDragOver = (event: DragEvent) => {
      if (!hasLinkPayload(event.dataTransfer)) return;
      event.preventDefault();
      if (event.dataTransfer) {
        event.dataTransfer.dropEffect = "copy";
      }
      setDragUrlOverlay(true);
    };

    const onDragLeave = () => {
      if (dragDepthRef.current <= 0) return;
      dragDepthRef.current -= 1;
      if (dragDepthRef.current === 0) {
        setDragUrlOverlay(false);
      }
    };

    const onDrop = (event: DragEvent) => {
      dragDepthRef.current = 0;
      setDragUrlOverlay(false);
      const dt = event.dataTransfer;
      if (!hasLinkPayload(dt)) return;
      const uriList = dt?.getData("text/uri-list") || "";
      const plain = dt?.getData("text/plain") || "";
      const yt =
        extractYouTubeUrlFromText(uriList) ||
        extractYouTubeUrlFromText(plain);
      if (yt) {
        event.preventDefault();
        setPopup(null);
        setYoutubeSample(null);
        setMediaPreload(null);
        setYoutubeUrl(yt);
        return;
      }
      const otherUrl =
        extractSingleHttpUrl(uriList) || extractSingleHttpUrl(plain);
      if (otherUrl) {
        event.preventDefault();
        if (!shouldBypassMediaProbe(otherUrl)) {
          setPopup(null);
          setYoutubeSample(null);
          setMediaPreload(null);
          setYoutubeUrl(otherUrl);
          return;
        }
        if (desktop && !d.demo) {
          void d.run(() => invoke("open_intake", { url: otherUrl }));
        } else {
          paste(otherUrl);
          setPopup("add");
        }
      }
    };

    const onDragReset = () => {
      dragDepthRef.current = 0;
      setDragUrlOverlay(false);
    };

    window.addEventListener("paste", onGlobalPaste);
    window.addEventListener("dragenter", onDragEnter);
    window.addEventListener("dragover", onDragOver);
    window.addEventListener("dragleave", onDragLeave);
    window.addEventListener("drop", onDrop);
    window.addEventListener("dragend", onDragReset);
    window.addEventListener("blur", onDragReset);
    return () => {
      alive = false;
      window.removeEventListener("paste", onGlobalPaste);
      window.removeEventListener("dragenter", onDragEnter);
      window.removeEventListener("dragover", onDragOver);
      window.removeEventListener("dragleave", onDragLeave);
      window.removeEventListener("drop", onDrop);
      window.removeEventListener("dragend", onDragReset);
      window.removeEventListener("blur", onDragReset);
      void stopYtListen?.then((stop) => stop()).catch(() => {});
    };
  }, [isDashboardView, popup, youtubeUrl, confirmClear, batch, d.demo]);
  useEffect(() => {
    if (!desktop || getCurrentWindow().label !== "main") return;
    const win = getCurrentWindow();
    let sequence = 0;
    const sync = () => {
      const current = ++sequence;
      void Promise.all([win.isMaximized(), win.isFullscreen()]).then(([max, full]) => {
        if (current === sequence) setEdgeToEdge(max || full);
      }).catch(console.error);
    };
    window.addEventListener("resize", sync);
    document.addEventListener("fullscreenchange", sync);
    sync();
    return () => {
      sequence++;
      window.removeEventListener("resize", sync);
      document.removeEventListener("fullscreenchange", sync);
    };
  }, []);
  const jobs = d.data.items,
    u = d.data.usage,
    active = jobs.filter((j) => j.status === "active");
  const resumable = jobs.filter((j) => ["paused", "queued"].includes(j.status));
  const packages = d.data.packages ?? [];
  const hudPackage = packages.find(p => p.package_id === packageHudId);
  const partIds = new Set(packages.flatMap(p => p.parts.map(part => part.download_id)));
  const singleJobs = jobs.filter(job => !partIds.has(job.id));
  const runningPackages = packages.filter(p => p.status === "downloading" || p.status === "queued");
  const pausedPackages = packages.filter(p => p.status === "paused");
  const packageFilter = (status: (typeof packages)[number]["status"]) =>
    status === "downloading" || status === "extracting" ? "active" : status === "error" ? "failed" : status;
  const isWorkingFilter = (key: string) => key === "active" || key === "paused" || key === "queued";
  const hasQueueEntries = singleJobs.some(job => !job.queue_hidden) || packages.some(job => !job.queue_hidden);
  const countPackage = (key: string, job: (typeof packages)[number]) =>
    (!job.queue_hidden || isWorkingFilter(key)) &&
    (key === "all" || key.toLowerCase() === "archives" || key === packageFilter(job.status));
  const visiblePackages = packages.filter(p => countPackage(filter, p) && [p.display_name, ...p.parts.map(part => part.name)].some(name =>
    name.toLowerCase().includes(query.trim().toLowerCase())));

  const rate = active.reduce((sum, job) => partIds.has(job.id) ? sum : sum + d.rate(job.id), 0)
    + packages.reduce((sum, job) => sum + job.aggregate_speed_bps, 0);
  const labRateBps = d.demo && meshOverrideBps !== null ? meshOverrideBps : null;
  const shownRate = testRateBps ?? labRateBps ?? rate;

  useEffect(() => {
    if (!nativeHud || !desktop || singleHudId !== null) return;
    let alive = true;
    void invoke<number[]>("popup_pinned_ids")
      .then((ids) => {
        if (!alive || !Array.isArray(ids)) return;
        setPinnedIds((prev) => Array.from(new Set([...prev, ...ids])));
      })
      .catch(() => {});
    const stopFocus = listen<number>("download-popup-focus", ({ payload }) => {
      if (!alive || typeof payload !== "number") return;
      setPinnedIds((prev) =>
        prev.includes(payload) ? prev : [...prev, payload],
      );
    }).catch(() => undefined);
    return () => {
      alive = false;
      void stopFocus.then((stop) => stop?.());
    };
  }, [nativeHud, singleHudId]);

  const popupJobs: Job[] = (() => {
    if (singleHudId !== null) {
      const found = jobs.find((j) => j.id === singleHudId);
      return found ? [found] : [];
    }
    const pinnedSet = new Set<number>(
      nativeHud ? pinnedIds : d.previewHud !== null ? [d.previewHud] : [],
    );
    return singleJobs
      .filter((j) => {
        if (j.status === "completed" || j.status === "deleted_threat") {
          return false;
        }
        return (
          j.status === "active" ||
          j.status === "probing" ||
          j.status === "verifying" ||
          pinnedSet.has(j.id)
        );
      })
      .sort((a, b) => (a.created_ms ?? 0) - (b.created_ms ?? 0) || a.id - b.id);
  })();

  useEffect(() => {
    const cancel = afterPaint(() => {
      if (desktop && completeId === null && !nativeIntake)
        windowAction("show")
          .then(async () => {
            if (!nativeHud) {
              await windowAction("setFocus");
            }
          })
          .catch((e) => d.alert(String(e)));
    });
    const key = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "k") {
        e.preventDefault();
        searchRef.current?.focus();
      } else if (
        (e.ctrlKey || e.metaKey) &&
        e.key.toLowerCase() === "v" &&
        !modalOpenRef.current &&
        !(e.target as HTMLElement | null)?.closest(
          "input, textarea, select, [contenteditable='true']",
        )
      ) {
        urlInputRef.current?.focus();
      }
    };
    const sync = (e: StorageEvent) => {
      if (e.key === SIGNALFIELD_MODE_KEY)
        setSignalFieldMode(parseSignalFieldMode(e.newValue));
      if (e.key === THEME_KEY) setThemeState(parseTheme(e.newValue));
    };
    window.addEventListener("keydown", key);
    window.addEventListener("storage", sync);
    return () => {
      cancel();
      window.removeEventListener("keydown", key);
      window.removeEventListener("storage", sync);
    };
  }, []);

  useEffect(() => {
    if (popupJobs.length > 0) hadJob.current = true;
    else if (nativeHud && hadJob.current) windowAction("close").catch(() => {});
  }, [popupJobs.length, nativeHud]);


  function toggleSignalFieldMode() {
    setSignalFieldMode((prev) => {
      const next: SignalFieldMode = prev === "3d" ? "2d" : "3d";
      try {
        localStorage.setItem(SIGNALFIELD_MODE_KEY, next);
      } catch {
        // Ignore storage restrictions
      }
      return next;
    });
  }

  function count(key: string, j: Job) {
    if (j.queue_hidden && !isWorkingFilter(key)) return false;
    return (
      key === "all" ||
      key === j.status ||
      (key === "active" && activityTier(j.status) === 0) ||
      (key === "paused" && j.status === "quota_paused") ||
      (key === "completed" && j.status === "deleted_threat") ||
      key === (j.category || kind(j.display_name))
    );
  }

  const visible = singleJobs
    .filter(
      (j) =>
        count(filter, j) &&
        (j.display_name + " " + (j.site_domain || "") + " " + safeHost(j.source_url))
          .toLowerCase()
          .includes(query.toLowerCase()),
    );
  const entries = [
    ...visible.map(job => ({
      id: job.id, name: job.display_name, created: job.created_ms ?? 0,
      updated: job.updated_ms ?? job.created_ms ?? 0, size: job.total_bytes,
      active: activityTier(job.status) === 0,
      card: <Card j={job} d={d} expanded={expanded === job.id}
        toggle={() => expand(expanded === job.id ? null : job.id)} />,
    })),
    ...visiblePackages.map(pkg => ({
      id: -pkg.package_id, name: pkg.display_name, created: pkg.created_ms,
      updated: pkg.updated_ms, size: pkg.total_bytes,
      active: pkg.status === "downloading" || pkg.status === "extracting",
      card: <PackageCard job={pkg} desk={d} />,
    })),
  ].sort((a, b) => {
    let order = 0;
    switch (sortOrder) {
      case "newest": order = b.created - a.created; break;
      case "oldest": order = a.created - b.created; break;
      case "name": order = byName.compare(a.name, b.name); break;
      case "size": order = (b.size ?? -1) - (a.size ?? -1); break;
      case "recent": order = Number(b.active) - Number(a.active) || b.updated - a.updated; break;
    }
    return order || Math.abs(b.id) - Math.abs(a.id) || b.id - a.id;
  });

  function nav(label: string, key: string, Icon: typeof Activity) {
    const selected = filter === key;
    return (
      <button
        key={key}
        className={selected ? "chosen" : ""}
        aria-current={selected ? "page" : undefined}
        onClick={() => {
          choose(key);
          menu(false);
        }}
      >
        {selected && (
          <DropletLens
            layoutId="rail-active-pill"
            className="rail-active-pill"
          />
        )}
        <Icon size={15} />
        <span>{label}</span>
        <b>{singleJobs.filter(j => count(key, j)).length + packages.filter(p => countPackage(key, p)).length}</b>
      </button>
    );
  }

  function recordSpeedTestSample(bps: number | null) {
    if (bps === null) {
      setTestHistory([]);
      return;
    }
    setTestHistory((prev) => [...prev.slice(-35), Math.max(0, bps)]);
  }

  const activeHistory = Array.from({ length: 36 }, (_, i) =>
    active.reduce((n, j) => {
      const h = d.history[j.id] || [];
      return n + (h[i - (36 - h.length)] || 0);
    }, 0),
  );
  const totalHistory =
    active.length === 0 && testHistory.length > 0
      ? Array.from({ length: 36 }, (_, i) => {
          const idx = i - (36 - testHistory.length);
          return idx >= 0 ? testHistory[idx] : 0;
        })
      : activeHistory;

  const headingTitle =
    filter === "all"
      ? "Transfers"
      : states.find(([, k]) => k === filter)?.[0] || filter;

  return (
    <MotionConfig reducedMotion="user">
      <LiquidGlassFilter />
      <div
        data-foreground={foreground}
        data-theme={theme}
        data-platform={isMac ? "macos" : undefined}
        className={
          "shell desk aero" +
          (completeId !== null || settingsWindow
            ? " result-window"
            : nativeHud || packageHudId !== null
              ? " hudwindow"
              : nativeIntake
                ? " intake-window"
                : " dashboard-window" + (edgeToEdge ? " edge-to-edge" : ""))
        }
      >
        <div className="caustics" />
        {completeId !== null ? (
          <CompletePopup
            id={completeId}
            d={d}
            job={jobs.find((j) => j.id === completeId)}
          />
        ) : settingsWindow ? (
          <CompletionSettings />
        ) : nativeIntake ? (
          <NewDownload
            native
            d={d}
            close={() => void windowAction("close")}
          />
        ) : packageHudId !== null ? (
          <div className="hud glass package-hud">
            <header data-tauri-drag-region>
              <strong data-tauri-drag-region>Package download</strong>
              <JellyGlassButton aria-label="Close package HUD" onClick={() => void windowAction("close")}><X size={15} /></JellyGlassButton>
            </header>
            {hudPackage ? <PackageCard job={hudPackage} desk={d} floating /> : <p>{d.data.packages ? "Package is no longer in the queue." : "Loading package…"}</p>}
          </div>
        ) : nativeHud ? (
          popupJobs.length > 0 ? (
            <Hud
              native
              d={d}
              jobs={popupJobs}
              close={() => {
                void invoke("clear_popup_pinned").catch(() => {});
                void windowAction("close");
              }}
            />
          ) : (
            <div className="hud glass hud-loading">
              <p>{d.error || "Loading transfer…"}</p>
              <button className="plain3" onClick={() => windowAction("close")}>Close</button>
            </div>
          )
        ) : (
          <>
            <header
              className="desktitle"
              onDoubleClick={(e) => {
                if (
                  desktop &&
                  !(e.target as Element).closest("button,select,label,input,.devtools")
                )
                  windowAction("toggleMaximize");
              }}
              onMouseDown={(e) => {
                if (
                  desktop &&
                  e.button === 0 &&
                  e.detail === 1 &&
                  !(e.target as Element).closest("button,select,label,input,.devtools")
                )
                  windowAction("startDragging");
              }}
            >
              <div className="brand">
                <span className="brand-wave" aria-hidden="true">
                  <img src="/swiftfetch.png" alt="" />
                </span>
                SignalField
              </div>
              <div className="head-right">
                {previewBuild && d.demo && (
                  <JellyGlassButton
                    className={
                      "sim-toggle-pill" + (showExtraLabs ? " is-active" : "")
                    }
                    aria-pressed={showExtraLabs}
                    title="Open Mesh Lab speed controls and popup simulator"
                    onClick={() => setShowExtraLabs((v) => !v)}
                  >
                    <Sliders size={13} aria-hidden="true" />
                    <span>Mesh Lab</span>
                  </JellyGlassButton>
                )}
                {previewBuild && (
                  <JellyGlassButton
                    className={"sim-toggle-pill" + (d.demo ? " is-active" : "")}
                    aria-pressed={d.demo}
                    title={
                      d.demo
                        ? "Simulation mode active — click to exit"
                        : "Enter Simulation mode"
                    }
                    onClick={() => d.preview(!d.demo)}
                  >
                    <FlaskConical size={13} aria-hidden="true" />
                    <span>Simulation</span>
                  </JellyGlassButton>
                )}
                {desktop && (
                  <JellyGlassButton
                    variant="circle"
                    className="settings-gear"
                    aria-label="Completion settings"
                    title="Completion settings"
                    onClick={() =>
                      d.run(() => invoke("open_completion_settings"))
                    }
                  >
                    <SlidersHorizontal size={15} />
                  </JellyGlassButton>
                )}
                {desktop && <BrowserConnection />}
                {desktop && (
                  <div className="window-controls">
                    {(
                      [
                        ["minimize", Minus],
                        ["toggleMaximize", Square],
                        ["close", X],
                      ] as const
                    ).map(([a, Icon]) => (
                      <button
                        key={a}
                        aria-label={a}
                        title={a === "minimize" ? "Minimize" : a === "close" ? "Close to tray" : undefined}
                        onClick={() => windowAction(a)}
                      >
                        <Icon size={14} />
                      </button>
                    ))}
                  </div>
                )}
              </div>
            </header>

            <div className="desk-layout">
              <aside className={"rail glass " + (narrow ? "rail-open" : "")}>
                <LayoutGroup id="rail-nav">
                  <div>
                    <h2>Library</h2>
                    <nav>
                      {states.map(([label, key, Icon]) =>
                        nav(label, key, Icon),
                      )}
                    </nav>
                    <button
                      type="button"
                      className="rail-accordion"
                      aria-expanded={typesOpen}
                      onClick={() => setTypesOpen((v) => !v)}
                    >
                      <span>File types</span>
                      <ChevronDown
                        size={12}
                        className={typesOpen ? "turn" : ""}
                      />
                    </button>
                    <AnimatePresence initial={false}>
                      {typesOpen && (
                        <motion.nav
                          className="rail-subnav"
                          initial={{ height: 0, opacity: 0 }}
                          animate={{ height: "auto", opacity: 1 }}
                          exit={{ height: 0, opacity: 0 }}
                          transition={{
                            duration: 0.22,
                            ease: [0.22, 1, 0.36, 1],
                          }}
                        >
                          {[
                            "Videos",
                            "Archives",
                            "Software",
                            "Documents",
                            "Audio",
                          ].map((k) => nav(k, k, typeIcons[k]))}
                        </motion.nav>
                      )}
                    </AnimatePresence>
                  </div>
                </LayoutGroup>

                <div className="rail-bottom">
                  <div
                    className="disk-bar"
                    title="Available disk space in downloads folder"
                  >
                    <HardDrive size={12} />
                    <span>
                      {d.data.free_label ??
                        (d.data.free === null
                          ? "Disk space unavailable"
                          : fmtDiskFree(d.data.free) + " free")}
                    </span>
                  </div>
                </div>
              </aside>

              <main className="deskmain">
                <div className="deskheading">
                  <h1>{headingTitle}</h1>
                  <div className="deskheading-actions">
                    <button
                      type="button"
                      className="rail-toggle plain3"
                      aria-label="Toggle library"
                      onClick={() => menu(!narrow)}
                    >
                      <Menu size={15} />
                    </button>
                    <JellyGlassButton
                      id="sfModeToggleBtn"
                      className={
                        "sf-header-switch " +
                        (signalFieldMode === "2d" ? "is-2d" : "is-3d")
                      }
                      aria-pressed={signalFieldMode === "3d"}
                      title={
                        signalFieldMode === "3d"
                          ? "3D visualizer — click for Eco mode"
                          : "Low-resource 2D mode — click for Full"
                      }
                      onClick={toggleSignalFieldMode}
                    >
                      <span className="sf-switch-dot" aria-hidden="true" />
                      <span>
                        Field: {signalFieldMode === "3d" ? "Full" : "Eco"}
                      </span>
                    </JellyGlassButton>
                    <span
                      className={
                        "online" + (active.length > 0 ? " is-live" : "")
                      }
                    >
                      <i />
                      {active.length} active
                    </span>
                  </div>
                </div>

                  <BandwidthWave
                    active={labRateBps !== null ? labRateBps > 0 : active.length > 0}
                    rateBps={labRateBps ?? rate}
                    samples={labRateBps !== null ? meshOverrideHistory : totalHistory}
                    mode={signalFieldMode}
                    capBps={u.speed_bps}
                    onSetCap={(bps) => void d.run(() => d.quota({ speed_bps: bps }))}
                    demoMode={d.demo}
                    onSpeedTestRate={setTestRateBps}
                    onSpeedTestError={d.alert}
                    onSpeedTestSample={recordSpeedTestSample}
                    speedUnit={d.speedUnit}
                    onToggleSpeedUnit={d.toggleSpeedUnit}
                    meshTuning={meshTuning}
                  >
                    {signalFieldMode === "3d" && (
                      <div className="telemetry-overlay">
                        <div className="hero-rate">
                          <small>
                            <Radio size={12} /> Aggregate bandwidth
                          </small>
                          <button
                            type="button"
                            className="hero-rate-toggle"
                            onClick={d.toggleSpeedUnit}
                            title={
                              d.speedUnit === "mbps"
                                ? "Showing Megabits/s (Mbps) — click for Megabytes/s (MB/s)"
                                : "Showing Megabytes/s (MB/s) — click for Megabits/s (Mbps)"
                            }
                          >
                            <strong>
                              {formatSpeedValue(shownRate, d.speedUnit)}{" "}
                              <em>{speedUnitLabel(d.speedUnit)}</em>
                            </strong>
                          </button>
                        </div>
                      </div>
                    )}
                  </BandwidthWave>

                {d.demo && showExtraLabs && (
                  <>
                    <MeshLabPanel
                      settings={meshTuning}
                      onChange={setMeshTuning}
                      speedPreset={meshSpeedPreset}
                      onSpeedPresetChange={setMeshSpeedPreset}
                      liveRateBps={shownRate}
                    />
                    <MultiPopupSimPanel
                      d={d}
                      popupCount={popupJobs.length}
                      theme={theme}
                      onThemeChange={setTheme}
                    />
                  </>
                )}

                <div className="command-strip glass lg-sticky-bar lg-refract-bar">
                  <form
                    className="omnibar-inline"
                    onSubmit={(e) => {
                      e.preventDefault();
                      const trimmed = url.trim();
                      const singleUrl = extractSingleHttpUrl(trimmed);
                      if (
                        !isBatchPaste(trimmed) &&
                        (isYouTubeUrl(trimmed) ||
                          (singleUrl && !shouldBypassMediaProbe(singleUrl)))
                      ) {
                        setPopup(null);
                        setYoutubeSample(null);
                        setMediaPreload(null);
                        setYoutubeUrl(singleUrl ?? trimmed);
                        paste("");
                        return;
                      }
                      if (desktop && !d.demo) {
                        void d.run(async () => {
                          await invoke("open_intake", { url: trimmed });
                          paste("");
                        });
                      } else setPopup("add");
                    }}
                  >
                    <Link2 size={16} />
                    <input
                      ref={urlInputRef}
                      aria-label="Paste download URL"
                      value={url}
                      onChange={(e) => paste(e.target.value)}
                      onPaste={(e) => {
                        const original = e.clipboardData.getData("text");
                        const text = pastedLinks(original);
                        const yt =
                          extractYouTubeUrlFromText(text) ||
                          (isYouTubeUrl(text.trim()) ? text.trim() : null);
                        if (yt) {
                          e.preventDefault();
                          paste("");
                          setYoutubeSample(null);
                          setYoutubeUrl(yt);
                          return;
                        }
                    if (original !== text && !isBatchPaste(text)) {
                      e.preventDefault(); paste(text); return;
                    }
                        if (desktop && !d.demo && isBatchPaste(text)) {
                          e.preventDefault();
                          void d.run(async () => setBatch(await previewBatch(text)));
                        }
                      }}
                      placeholder="Paste a download URL…"
                    />
                    <JellyGlassButton
                      type="submit"
                      variant="primary"
                      className="primary3"
                    >
                      <Plus size={14} />
                      Add download
                    </JellyGlassButton>
                  </form>

                  <div className="command-tools">
                    <JellyGlassButton
                      variant="circle"
                      className="tool-icon"
                      disabled={
                        d.busy || (!active.length && !resumable.length && !runningPackages.length && !pausedPackages.length)
                      }
                      title={
                        active.length > 0 || runningPackages.length > 0
                          ? "Pause all active downloads"
                          : "Resume all paused downloads"
                      }
                      aria-label={
                        active.length > 0 || runningPackages.length > 0 ? "Pause all" : "Resume all"
                      }
                      onClick={() =>
                        d.run(async () => {
                          if (active.length > 0 || runningPackages.length > 0) {
                            for (const p of runningPackages) await invoke("pause_package", { packageId: p.package_id });
                            for (const j of active.filter(j => !partIds.has(j.id))) await d.action(j, "pause");
                          } else {
                            for (const p of pausedPackages) await invoke("resume_package", { packageId: p.package_id });
                            for (const j of resumable.filter(j => !partIds.has(j.id)))
                              await d.action(j, "resume");
                          }
                        })
                      }
                    >
                      {active.length > 0 || runningPackages.length > 0 ? (
                        <Pause size={14} />
                      ) : (
                        <Play size={14} />
                      )}
                    </JellyGlassButton>

                    <JellyGlassButton
                      variant={u.speed_bps ? "clear" : "circle"}
                      refract={u.speed_bps ? "pill" : "circle"}
                      className={
                        "tool-icon" + (u.speed_bps ? " is-capped" : "")
                      }
                      aria-pressed={!!u.speed_bps}
                      title={
                        u.speed_bps
                          ? `Speed cap: ${speed(u.speed_bps, d.speedUnit)}`
                          : "Speed cap"
                      }
                      aria-label="Speed cap"
                      onClick={() => setPopup("speed")}
                    >
                      <Gauge size={14} />
                      {u.speed_bps ? (
                        <span>
                          {formatSpeedValue(u.speed_bps, d.speedUnit, {
                            trimWhole: true,
                          })}
                          {d.speedUnit === "mbps" ? "b" : "M"}
                        </span>
                      ) : null}
                    </JellyGlassButton>

                    <label className="desksearch">
                      <Search size={13} />
                      <input
                        ref={searchRef}
                        aria-label="Search transfers"
                        value={query}
                        onChange={(e) => search(e.target.value)}
                        placeholder="Search…"
                      />
                    </label>
                  </div>
                </div>

                <QueuePages
                  onClear={() => setConfirmClear(true)}
                  clearDisabled={d.busy || !hasQueueEntries}
                  settingsSlot={desktop && <QueueOptions />}
                  ids={entries.map(entry => entry.id)}
                  sort={sortOrder}
                  onSort={order => {
                    setSortOrder(order);
                    try { localStorage.setItem("swiftfetch.queue-sort", order); } catch { /* storage is optional */ }
                  }}
                  filter={filter}
                  expanded={expanded}
                  collapsedMax={4}
                  empty={
                    <section className="deskempty glass">
                      <span>
                        <Inbox size={26} />
                      </span>
                      <h3>
                        {hasQueueEntries
                          ? "No matching transfers"
                          : "Your queue is empty"}
                      </h3>
                      <p>
                        {hasQueueEntries
                          ? "Change the search or library filter."
                          : active.length > 0
                            ? "Ongoing downloads are available under Active."
                            : "Paste a URL to start a download."}
                      </p>
                    </section>
                  }
                >
                  {entries.map(entry => <Fragment key={entry.id}>{entry.card}</Fragment>)}
                </QueuePages>
              </main>
            </div>
            <BuildVersion />

            {confirmClear && (
              <Dialog title="Clear queue?" confirmation close={() => { if (!d.busy) setConfirmClear(false); }}>
                <p>Clear the list. Downloads continue and files stay on disk.</p>
                <div className="confirm-actions">
                  <JellyGlassButton disabled={d.busy} onClick={() => setConfirmClear(false)}>Cancel</JellyGlassButton>
                  <JellyGlassButton className="confirm-danger" disabled={d.busy} onClick={async () => {
                    if (await d.run(d.clearQueue)) {
                      choose("all");
                      expand(null);
                      setConfirmClear(false);
                    }
                  }}>{d.busy ? "Clearing…" : "Clear"}</JellyGlassButton>
                </div>
              </Dialog>
            )}
            {batch && (
              <Dialog title="Add pasted links" close={() => !d.busy && setBatch(null)}>
                <BatchPreview
                  plan={batch}
                  busy={d.busy}
                  onCancel={() => setBatch(null)}
                  onResolveViaBrowser={async options => {
                    let notice: string | null = null;
                    if (await d.run(async () => { notice = await resolveBatchViaBrowser(options); })) {
                      setBatch(null);
                      paste("");
                      if (notice) d.alert(notice);
                    }
                  }}
                  onStart={async options => {
                    let warning: string | null = null;
                    if (await d.run(async () => { warning = await startBatch(options); })) {
                      setBatch(null);
                      paste("");
                      if (warning) d.alert(warning);
                    }
                  }}
                />
                {d.error && <p className="intake-error" role="alert">{d.error}</p>}
              </Dialog>
            )}
            {popup === "speed" && (
              <Dialog title="Global speed limit" close={() => setPopup(null)}>
                <SpeedControl d={d} />
              </Dialog>
            )}
            {popup === "add" && (
              <NewDownload
                d={d}
                initial={url}
                onYouTube={(yt, probe) => {
                  setPopup(null);
                  setYoutubeSample(null);
                  setMediaPreload(probe ?? null);
                  setYoutubeUrl(yt);
                }}
                close={() => {
                  setPopup(null);
                }}
              />
            )}
            {youtubeUrl && (
              <YouTubeDownloadModal
                url={youtubeUrl}
                sampleData={youtubeSample}
                preloadedProbe={mediaPreload}
                onClose={() => {
                  setYoutubeUrl(null);
                  setYoutubeSample(null);
                  setMediaPreload(null);
                }}
                onFallbackToHttp={async (fallbackUrl) => {
                  setYoutubeUrl(null);
                  setYoutubeSample(null);
                  setMediaPreload(null);
                  if (desktop && !d.demo) {
                    await d.run(() =>
                      invoke("open_intake", { url: fallbackUrl }),
                    );
                  } else {
                    paste(fallbackUrl);
                    setPopup("add");
                  }
                }}
                onSimulateEnqueue={async (req) => {
                  if (!d.demo) d.preview(true);
                  const safeName =
                    req.title.replace(/[<>:"/\\|?*\u0000-\u001f]+/g, "_").trim() ||
                    "youtube-media";
                  await d.run(() =>
                    d.add(`${req.url}#${req.format}`, false, 8, {
                      name: `${safeName}.${req.format}`,
                      folder: req.outputDir || "Downloads/SignalField",
                      category: req.mediaType === "audio" ? "Audio" : "Videos",
                      size: req.estimatedBytes ?? 186_000_000,
                    }),
                  );
                }}
              />
            )}
            {dragUrlOverlay && (
              <div className="yt-drop-overlay" aria-live="polite">
                <div className="intake-panel glass lg-refract-bar yt-drop-card">
                  <span className="intake-mark yt-drop-mark" aria-hidden="true">
                    <Film size={26} />
                  </span>
                  <strong>Drop Media or Download Link</strong>
                  <small>Release to choose resolution &amp; format</small>
                </div>
              </div>
            )}
            {!nativeHud && d.popupOpen && popupJobs.length > 0 && (
              <Hud
                d={d}
                jobs={popupJobs}
                close={() => d.setHud(null)}
              />
            )}
            {d.data.countdown && (
              <div className="notice">
                Power action in{" "}
                {d.data.countdown.deadline
                  ? Math.max(
                      0,
                      Math.ceil(
                        (d.data.countdown.deadline - Date.now()) / 1000,
                      ),
                    )
                  : 15}
                s <button onClick={() => invoke("cancel_power")}>Cancel</button>
              </div>
            )}
            {d.error && !(d.popupOpen && popupJobs.length > 0) && !popup && !batch && (
              <div className="notice" role="alert">
                {d.error}
                <button onClick={() => d.alert("")}>Dismiss</button>
              </div>
            )}
          </>
        )}
      </div>
    </MotionConfig>
  );
}

createRoot(document.getElementById("root")!).render(<App />);
