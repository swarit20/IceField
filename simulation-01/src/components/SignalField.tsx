import { defaults, grids, type Tuning } from "./FieldLab";
import {
  useEffect,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
} from "react";
import { AnimatePresence, motion } from "framer-motion";
import { Activity, Gauge, LoaderCircle, X } from "lucide-react";
import { JellyGlassButton } from "./JellyGlassButton";
import { clamp } from "./fieldSettings";
import {
  formatSpeedValue,
  speedUnitLabel,
  type SpeedUnit,
} from "../useDesk";

export type SignalFieldMode = "3d" | "2d";

export const HERO_ROWS = 64;
const HERO_COLS = 112;
const COMPACT_ROWS = 20;
const COMPACT_COLS = 44;

const U_MIN = -0.38;
const U_MAX = 1.38;
const Z_FAR = 2.65;
const Z_NEAR = -1.25;

const VISIBLE_SPREAD = 300;
export const SAMPLE_LEN = VISIBLE_SPREAD * 4 + 3;
const LIVE_EDGE = 0.98;
const SAMPLE_HZ = 5.9;

interface MeshThemePalette {
  wireStops: readonly [string, string, string, string, string];
  horizonStops: readonly [string, string, string, string];
  rowAlphaMult: number;
  transAlphaMult: number;

  aeroStripBase: { r0: number; rSpan: number; g0: number; gMid: number; b0: number; bMid: number };
  peakText: string;
  capFill: readonly [string, string];
  capHalo: string;
  capLine: string;
  capHint: string;
  reticleHaloReal: string;
  reticleHaloEst: string;
  reticleArmsReal: string;
  reticleArmsEst: string;
  reticleRingReal: string;
  pingGood: { stroke: string; dot: string; tip: string };
  pingWarn: { stroke: string; dot: string; tip: string };
  pingBad: { stroke: string; dot: string; tip: string };
}

const AERO_MESH_PALETTE: MeshThemePalette = {
  wireStops: ["#dcfcff", "#ffffff", "#b8fff3", "#8ef5ff", "#eaffff"],
  horizonStops: [
    "rgba(128, 202, 214, 0.96)",
    "rgba(84, 178, 194, 0.72)",
    "rgba(34, 144, 164, 0.20)",
    "rgba(22, 134, 156, 0.0)",
  ],
  rowAlphaMult: 0.78,
  transAlphaMult: 0.28,

  aeroStripBase: { r0: 44, rSpan: 28, g0: 130, gMid: 42, b0: 146, bMid: 24 },
  peakText: "rgba(244, 255, 255, 0.90)",
  capFill: ["rgba(220, 255, 255, 0.20)", "rgba(140, 245, 255, 0.04)"],
  capHalo: "rgba(200, 255, 252, 0.34)",
  capLine: "rgba(232, 255, 255, 0.95)",
  capHint: "rgba(255, 255, 255, 0.44)",
  reticleHaloReal: "rgba(216, 255, 250, 0.24)",
  reticleHaloEst: "rgba(216, 255, 255, 0.16)",
  reticleArmsReal: "rgba(255, 255, 255, 0.94)",
  reticleArmsEst: "rgba(224, 252, 255, 0.78)",
  reticleRingReal: "rgba(164, 255, 244, 0.88)",
  pingGood: { stroke: "rgba(176, 255, 228, 0.92)", dot: "#5ef2c8", tip: "#046c4e" },
  pingWarn: { stroke: "rgba(255, 234, 152, 0.94)", dot: "#fbbf24", tip: "#92400e" },
  pingBad: { stroke: "rgba(255, 174, 190, 0.96)", dot: "#fb7185", tip: "#9f1239" },
};

interface MeshPool {
  px: Float32Array;
  py: Float32Array;
  rowSlope: Float32Array;
  colU: Float32Array;
  colSpeed: Float32Array;
  colPing: Float32Array;
  colA: Float32Array;
  colCrest: Float32Array;
  colCosTwist: Float32Array;
  colCrestRow: Int16Array;
  colBaseX: Float32Array;
  colBaseY: Float32Array;
  colSinTwist: Float32Array;
  colCosTwistRaw: Float32Array;
  colSin8u: Float32Array;
  colCos8u: Float32Array;
  colSin4u: Float32Array;
  colCos4u: Float32Array;
  colSin15u: Float32Array;
  colCos15u: Float32Array;
  rowZ: Float32Array;
  rowFirstCol: Uint16Array;
  rowLastCol: Uint16Array;
  rowMist: Float32Array;
  rowShiftX: Float32Array;
  rowShiftY: Float32Array;
  rowSin5z: Float32Array;
  rowCos5z: Float32Array;
  rowSin6z: Float32Array;
  rowCos6z: Float32Array;
  rowSin24z: Float32Array;
  rowCos24z: Float32Array;
  rowSin3z: Float32Array;
  rowCos3z: Float32Array;
  rowSin31z: Float32Array;
  rowCos31z: Float32Array;
  rowFill: string[];
  samples: Float32Array;
  smoothTmp: Float32Array;
  smoothedSamples: Float32Array;
  pingSamples: Float32Array;
}

function createMeshPool(maxRows: number, maxCols: number): MeshPool {
  const stride = maxCols + 1;
  const maxVerts = (maxRows + 1) * stride;
  return {
    px: new Float32Array(maxVerts),
    py: new Float32Array(maxVerts),
    rowSlope: new Float32Array(maxVerts),
    colU: new Float32Array(stride),
    colSpeed: new Float32Array(stride),
    colPing: new Float32Array(stride),
    colA: new Float32Array(stride),
    colCrest: new Float32Array(stride),
    colCosTwist: new Float32Array(stride),
    colCrestRow: new Int16Array(stride),
    colBaseX: new Float32Array(stride),
    colBaseY: new Float32Array(stride),
    colSinTwist: new Float32Array(stride),
    colCosTwistRaw: new Float32Array(stride),
    colSin8u: new Float32Array(stride),
    colCos8u: new Float32Array(stride),
    colSin4u: new Float32Array(stride),
    colCos4u: new Float32Array(stride),
    colSin15u: new Float32Array(stride),
    colCos15u: new Float32Array(stride),
    rowZ: new Float32Array(maxRows + 1),
    rowFirstCol: new Uint16Array(maxRows + 1),
    rowLastCol: new Uint16Array(maxRows + 1),
    rowMist: new Float32Array(maxRows + 1),
    rowShiftX: new Float32Array(maxRows + 1),
    rowShiftY: new Float32Array(maxRows + 1),
    rowSin5z: new Float32Array(maxRows + 1),
    rowCos5z: new Float32Array(maxRows + 1),
    rowSin6z: new Float32Array(maxRows + 1),
    rowCos6z: new Float32Array(maxRows + 1),
    rowSin24z: new Float32Array(maxRows + 1),
    rowCos24z: new Float32Array(maxRows + 1),
    rowSin3z: new Float32Array(maxRows + 1),
    rowCos3z: new Float32Array(maxRows + 1),
    rowSin31z: new Float32Array(maxRows + 1),
    rowCos31z: new Float32Array(maxRows + 1),
    rowFill: new Array<string>(maxRows + 1).fill("rgba(20,23,54,0.89)"),
    samples: new Float32Array(SAMPLE_LEN),
    smoothTmp: new Float32Array(SAMPLE_LEN),
    smoothedSamples: new Float32Array(SAMPLE_LEN),
    pingSamples: new Float32Array(SAMPLE_LEN),
  };
}


function filterSamples2Pass(pool: MeshPool) {
  const { samples: s, smoothTmp: tmp, smoothedSamples: out } = pool;
  tmp[0] = s[0] * 0.78 + s[1] * 0.22;
  for (let i = 1; i < SAMPLE_LEN - 1; i++) {
    tmp[i] = s[i - 1] * 0.22 + s[i] * 0.56 + s[i + 1] * 0.22;
  }
  tmp[SAMPLE_LEN - 1] = s[SAMPLE_LEN - 2] * 0.22 + s[SAMPLE_LEN - 1] * 0.78;

  out[0] = tmp[0] * 0.78 + tmp[1] * 0.22;
  for (let i = 1; i < SAMPLE_LEN - 1; i++) {
    out[i] = tmp[i - 1] * 0.22 + tmp[i] * 0.56 + tmp[i + 1] * 0.22;
  }
  out[SAMPLE_LEN - 1] = tmp[SAMPLE_LEN - 2] * 0.22 + tmp[SAMPLE_LEN - 1] * 0.78;
}

function getDerivedOffCrestSpeed(
  realMbps: number,
  r: number,
  c: number,
  crestRow: number,
): number {
  if (realMbps <= 0.05) return 0;
  const dist = Math.abs(r - crestRow);
  const distFactor = dist / (dist + 5.0);
  const hash = (((r * 73 + c * 151) & 31) / 31) * 0.25;
  const delta = 1.0 + distFactor * 1.75 + hash;
  return Math.max(0, realMbps - delta);
}


export interface SpeedTestTick {
  test_id?: number;
  bps: number;
  mbps?: number;
  peak_bps: number;
  avg_bps?: number;
  elapsed_ms: number;
  done: boolean;
  cancelled: boolean;
}

export interface BandwidthWaveProps {
  active: boolean;
  rateBps?: number;
  samples?: number[];
  mode?: SignalFieldMode;
  compact?: boolean;
  capBps?: number | null;
  onSetCap?: (bps: number | null) => void;
  demoMode?: boolean;
  onSpeedTestRate?: (bps: number | null) => void;
  onSpeedTestError?: (message: string) => void;
  onSpeedTestSample?: (bps: number | null) => void;
  speedUnit?: SpeedUnit;
  onToggleSpeedUnit?: () => void;
}

export interface SharedTelemetryProps {
  tuning?: Tuning;
  active: boolean;
  rateBps: number;
  samples: number[];
  compact: boolean;
  capBps: number | null;
  onSetCap?: (bps: number | null) => void;
  effectiveActive: boolean;
  effectiveBps: number;
  sessionPeakBps: number;
  onUpdateSessionPeak: (bps: number) => void;
  onResetSessionPeak: () => void;
  pingOn: boolean;
  lastPingMs: number | null;
  pingTitle: string;
  onTogglePing: () => void;
  testing: boolean;
  testBps: number;
  testAvgBps: number;
  testResultPeak: number | null;
  testResultAvg: number | null;
  onStartSpeedTest: () => void;
  onCancelSpeedTest: () => void;
  speedUnit: SpeedUnit;
  onToggleSpeedUnit?: () => void;
}

/**
 * Optimised 60 FPS 3D Oblique Infinite-Fabric Wireframe Quad-Mesh
 * in droplet-free Windows 7 Frutiger Aero × Apple Liquid Glass aesthetics.
 */
export function SignalField3D({
  synthetic = false,
  tuning = defaults,
  active,
  rateBps,
  samples,
  compact,
  capBps,
  onSetCap,
  effectiveActive,
  effectiveBps,
  sessionPeakBps,
  pingOn,
  lastPingMs,
  onTogglePing,
  pingTitle,
  testing,
  testBps,
  testResultPeak,
  testResultAvg,
  onStartSpeedTest,
  onCancelSpeedTest,
  speedUnit,
}: SharedTelemetryProps & { synthetic?: boolean }) {
  const [gridCols,gridRows,dprCap]=grids[tuning.resolution];
  const rows = compact ? COMPACT_ROWS : gridRows;
  const cols = compact ? COMPACT_COLS : gridCols;

  const containerRef = useRef<HTMLDivElement>(null);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const poolRef = useRef<MeshPool | null>(null);
  if (!poolRef.current) {
    poolRef.current = createMeshPool(HERO_ROWS, HERO_COLS);
  }

  // Direct DOM refs for 60 FPS vertex tooltip updates (zero React re-renders!)
  const tipElRef = useRef<HTMLDivElement>(null);
  const tipSpeedRef = useRef<HTMLSpanElement>(null);
  const tipAgeRef = useRef<HTMLSpanElement>(null);
  const readings = useRef<{time:number; mbps:number}[]>([]);

  const tipDotRef = useRef<HTMLSpanElement>(null);
  const tipSourceRef = useRef<HTMLSpanElement>(null);
  const tipVisibleRef = useRef(false);

  const [box, setBox] = useState({ w: compact ? 380 : 800, h: compact ? 92 : 210 });

  useEffect(() => {
    const el = containerRef.current;
    if (!el) return;
    const measure = () => {
      const r = el.getBoundingClientRect();
      if (r.width > 10 && r.height > 10) {
        setBox({ w: Math.round(r.width), h: Math.round(r.height) });
      }
    };
    measure();
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  // Interaction refs read inside rAF (zero per-move React re-renders)
  const hoveredRef = useRef(false);
  const pointerRef = useRef({ active: false, x: 0, y: 0 });
  const kbdRef = useRef({ active: false, row: -1, col: -1, isReal: true });
  const selectionRef = useRef({ row: -1, col: -1, isReal: true });

  // Continuous rolling clock & scale state
  const seededOnceRef = useRef(false);
  const yScaleMbpsRef = useRef<number>(
    Math.max(
      2.4,
      (sessionPeakBps / 1e6) * 1.22,
      capBps !== null ? (capBps / 1e6) * 1.24 : 0,
    ),
  );
  const idleReliefRef = useRef<number>(effectiveActive ? 1 : 0);
  const hoverMixRef = useRef<number>(0);
  const waveClockRef = useRef<number>(68.0);
  const smoothInputMbpsRef = useRef<number>(effectiveActive ? effectiveBps / 1e6 : 0);
  const lastSampleRef = useRef<number>(-SAMPLE_LEN - 2);
  const wakeRef = useRef<() => void>(() => {});

  // Switch telemetry sources without throwing away the canvas or its wave phase.
  useEffect(() => {
    const pool = poolRef.current!;
    pool.samples.fill(0);
    pool.smoothedSamples.fill(0);
    readings.current = [];
    seededOnceRef.current = false;
    smoothInputMbpsRef.current = 0;
    lastSampleRef.current = -SAMPLE_LEN - 2;
  }, [synthetic]);

  useEffect(() => {
    const time = performance.now();
    const recent = readings.current.filter(point => point.time >= time - VISIBLE_SPREAD * 4000 / SAMPLE_HZ);
    recent.push({time, mbps:effectiveActive ? effectiveBps * 8 / 1e6 : 0});
    readings.current = recent.slice(-1536);
  }, [synthetic, samples, effectiveActive, effectiveBps]);

  // Seed rolling buffer smoothly from propsSamples (or fallback initial active/test rate)
  useEffect(() => {
    const pool = poolRef.current;
    if (!pool) return;
    const hasHistory = samples.some((v) => v > 0);
    if (!effectiveActive && !hasHistory) {
      seededOnceRef.current = false;
      return;
    }
    if (seededOnceRef.current) return;

    seededOnceRef.current = true;
    const spanSlots = 144; // ~28.8s at 5 Hz
    if (hasHistory && samples.length > 0) {
      const n = samples.length;
      for (let i = 0; i < SAMPLE_LEN; i++) {
        if (i < SAMPLE_LEN - spanSlots) {
          pool.samples[i] = 0;
        } else {
          const pos =
            ((i - (SAMPLE_LEN - spanSlots)) / Math.max(1, spanSlots - 1)) *
            (n - 1);
          const i0 = Math.floor(pos);
          const i1 = Math.min(n - 1, i0 + 1);
          const f = pos - i0;
          const mbps =
            ((samples[i0] ?? 0) * (1 - f) + (samples[i1] ?? 0) * f) / 1e6;
          pool.samples[i] = Math.max(0, mbps);
        }
      }
      smoothInputMbpsRef.current = pool.samples[SAMPLE_LEN - 1];
    } else if (effectiveBps > 0) {
      const mbps = effectiveBps / 1e6;
      smoothInputMbpsRef.current = mbps;
      for (let i = 0; i < SAMPLE_LEN; i++) {
        if (i < SAMPLE_LEN - spanSlots) {
          pool.samples[i] = 0;
        } else {
          const p = (i - (SAMPLE_LEN - spanSlots)) / Math.max(1, spanSlots - 1);
          pool.samples[i] = mbps * Math.pow(p, 0.7);
        }
      }
    }
    filterSamples2Pass(pool);
  }, [synthetic, effectiveActive, effectiveBps, samples]);

  const stateRef = useRef({
    w: box.w,
    h: box.h,
    rows,
    tuning, dprCap,
    cols,
    compact,
    effectiveActive,
    effectiveBps,
    capBps,
    speedUnit,
  });
  stateRef.current = {
    w: box.w,
    h: box.h,
    rows,
    tuning, dprCap,
    cols,
    compact,
    effectiveActive,
    effectiveBps,
    capBps,
    speedUnit,
  };

  // Cached canvas resources rebuilt strictly on resize or grid change
  const cachedResRef = useRef<{
    w: number;
    h: number;
    rows: number;
    cols: number;
    wireGrad: CanvasGradient | null;
    horizonVeilGrad: CanvasGradient | null;
    capTintGrad: CanvasGradient | null;
    cachedCapY: number;
  }>({
    w: 0,
    h: 0,
    rows: 0,
    cols: 0,
    wireGrad: null,
    horizonVeilGrad: null,
    capTintGrad: null,
    cachedCapY: -1,
  });

  useEffect(() => {
    const canvas = canvasRef.current;
    const pool = poolRef.current;
    if (!canvas || !pool) return;
    const ctx = canvas.getContext("2d", { alpha: true, desynchronized: true });
    if (!ctx) return;

    const motionQuery = matchMedia("(prefers-reduced-motion: reduce)");
    let raf = 0;
    let lastNow = performance.now();

    const rebuildStaticTables = (
      w: number,
      h: number,
      rCount: number,
      cCount: number,
    ) => {
      const pal = AERO_MESH_PALETTE;
      const uSpan = U_MAX - U_MIN;
      for (let c = 0; c <= cCount; c++) {
        const u = U_MIN + (c / cCount) * uSpan;
        pool.colU[c] = u;
        pool.colBaseX[c] = w * (0.02 + 0.96 * u);
        pool.colBaseY[c] = h * (0.94 + 0.14 * u);
      }

      const zSpan = Z_FAR - Z_NEAR;
      for (let r = 0; r <= rCount; r++) {
        const rf = r / rCount;
        const z = Z_FAR - zSpan * rf;
        pool.rowZ[r] = z;

        const zm = z - 0.34;
        pool.rowMist[r] = 0.14 + 0.86 * Math.exp(-0.72 * zm * zm);
        pool.rowShiftX[r] = w * 0.14 * (z - 0.5);
        // Include the maximum horizontal displacement and one cell beyond each edge.
        const startX = pool.colBaseX[0] + pool.rowShiftX[r];
        const spacing = pool.colBaseX[1] - pool.colBaseX[0];
        const margin = w * 0.021 + 2;
        pool.rowFirstCol[r] = clamp(Math.floor((-margin - startX) / spacing) - 1, 0, cCount);
        pool.rowLastCol[r] = clamp(Math.ceil((w + margin - startX) / spacing) + 1, 0, cCount);
        pool.rowShiftY[r] = h * (-0.37 * z);

        pool.rowSin5z[r] = Math.sin(5 * z);
        pool.rowCos5z[r] = Math.cos(5 * z);
        pool.rowSin6z[r] = Math.sin(6 * z);
        pool.rowCos6z[r] = Math.cos(6 * z);
        pool.rowSin24z[r] = Math.sin(2.4 * z);
        pool.rowCos24z[r] = Math.cos(2.4 * z);
        pool.rowSin3z[r] = Math.sin(3 * z);
        pool.rowCos3z[r] = Math.cos(3 * z);
        pool.rowSin31z[r] = Math.sin(3.1 * z);
        pool.rowCos31z[r] = Math.cos(3.1 * z);

        const b = pal.aeroStripBase;
        const fr = Math.round(b.r0 - b.rSpan * rf);
        const fg = Math.round(
          b.g0 + (rf > 0.58 ? (rf - 0.58) * b.gMid : -4 * rf),
        );
        const fb = Math.round(
          b.b0 + (rf > 0.58 ? (rf - 0.58) * b.bMid : -2 * rf),
        );

        pool.rowFill[r] = `rgb(${fr},${fg},${fb})`;
      }

      const wireGrad = ctx.createLinearGradient(0, 0, w, 0);
      wireGrad.addColorStop(0.0, pal.wireStops[0]);
      wireGrad.addColorStop(0.28, pal.wireStops[1]);
      wireGrad.addColorStop(0.56, pal.wireStops[2]);
      wireGrad.addColorStop(0.82, pal.wireStops[3]);
      wireGrad.addColorStop(1.0, pal.wireStops[4]);

      const horizonVeilGrad = ctx.createLinearGradient(0, 0, 0, h * 0.40);
      horizonVeilGrad.addColorStop(0.0, pal.horizonStops[0]);
      horizonVeilGrad.addColorStop(0.38, pal.horizonStops[1]);
      horizonVeilGrad.addColorStop(0.75, pal.horizonStops[2]);
      horizonVeilGrad.addColorStop(1.0, pal.horizonStops[3]);

      cachedResRef.current = {
        w,
        h,
        rows: rCount,
        cols: cCount,
        wireGrad,
        horizonVeilGrad,
        capTintGrad: null,
        cachedCapY: -1,
      };
    };

    const advanceBuffer = (tNow: number, effectiveActiveNow: boolean) => {
      const end = Math.floor(tNow * SAMPLE_HZ);
      if (lastSampleRef.current < -SAMPLE_LEN) {
        lastSampleRef.current = end;
        return;
      }
      const delta = end - lastSampleRef.current;
      if (delta <= 0) return;

      const safeDelta = Math.min(SAMPLE_LEN, delta);
      pool.samples.copyWithin(0, safeDelta);

      const baseMbps = effectiveActiveNow ? smoothInputMbpsRef.current : 0;
      for (let i = 0; i < safeDelta; i++) {
        const idx = SAMPLE_LEN - safeDelta + i;
        const slot = end - safeDelta + 1 + i;
        // After a suspended/idle interval the new rate applies to the current
        // tick only. Filling the entire gap with it makes a wall jump into view.
        if (delta > 2 && slot < end) {
          pool.samples[idx] = 0;
          continue;
        }
        const tS = slot / SAMPLE_HZ;
        // Tiny natural fluid ripple on flat constant-rate flows (0 when idle)
        const micro =
          baseMbps > 0.08
            ? Math.max(0, baseMbps * (0.985 + 0.015 * Math.sin(tS * 2.1)))
            : baseMbps;
        pool.samples[idx] = micro;
      }

      filterSamples2Pass(pool);
      lastSampleRef.current = end;
    };

    const resolveHoverVertex = (
      w: number,
      h: number,
      rCount: number,
      cCount: number,
      isCompact: boolean,
    ) => {
      const sel = selectionRef.current;
      if (isCompact) {
        sel.row = -1;
        sel.col = -1;
        return;
      }

      const stride = cCount + 1;
      const ptr = pointerRef.current;
      const kbd = kbdRef.current;

      if (ptr.active) {
        const mx = ptr.x;
        const my = ptr.y;

        // Fast Pass 1: check ONLY the ~85 pre-projected crest intersections
        let bestCrestD2 = 24 * 24 + 1;
        let bestCrestCol = -1;
        let bestCrestRow = -1;

        for (let c = 0; c <= cCount; c += 2) {
          const r = pool.colCrestRow[c];
          const idx = r * stride + c;
          const vx = pool.px[idx];
          if (vx < 8 || vx > w - 8) continue;
          const vy = pool.py[idx];
          if (vy < 44 || vy > h - 8) continue;
          // Stay clear of top-left HUD readout and top-right pills
          if ((vx < 228 && vy < 96) || (!isCompact && vx > w - 270 && vy < 58)) continue;

          const dx = vx - mx;
          const dy = vy - my;
          const d2 = dx * dx + dy * dy;
          if (d2 < bestCrestD2) {
            bestCrestD2 = d2;
            bestCrestCol = c;
            bestCrestRow = r;
          }
        }

        if (bestCrestCol !== -1) {
          sel.row = bestCrestRow;
          sel.col = bestCrestCol;
          sel.isReal = true;
          return;
        }

        // Fast Pass 2: off-crest search restricted to columns within pointer.x ± 35px
        let bestD2 = 64 * 64;
        let bestR = -1;
        let bestC = -1;
        const lastRowOff = rCount * stride;

        for (let c = 0; c <= cCount; c += 2) {
          const xFar = pool.px[c];
          const xNear = pool.px[lastRowOff + c];
          const cMin = xNear < xFar ? xNear : xFar;
          const cMax = xNear > xFar ? xNear : xFar;
          if (mx < cMin - 35 || mx > cMax + 35) continue;

          for (let r = 3; r <= rCount - 1; r++) {
            const idx = r * stride + c;
            const vx = pool.px[idx];
            const dx = vx - mx;
            if (dx < -35 || dx > 35) continue;
            const vy = pool.py[idx];
            if (vy < 46 || vy > h - 6) continue;
            if ((vx < 228 && vy < 96) || (!isCompact && vx > w - 270 && vy < 58)) continue;
            const dy = vy - my;
            const d2 = dx * dx + dy * dy;
            if (d2 < bestD2) {
              bestD2 = d2;
              bestR = r;
              bestC = c;
            }
          }
        }

        if (bestR !== -1) {
          sel.row = bestR;
          sel.col = bestC;
          sel.isReal = bestR === pool.colCrestRow[bestC];
        } else {
          sel.row = -1;
          sel.col = -1;
        }
      } else if (kbd.active) {
        kbd.col = clamp(kbd.col, 2, cCount - 2);
        if (kbd.isReal) {
          kbd.row = pool.colCrestRow[kbd.col];
        } else {
          kbd.row = clamp(kbd.row, 3, rCount - 2);
          if (kbd.row === pool.colCrestRow[kbd.col]) kbd.isReal = true;
        }
        sel.row = kbd.row;
        sel.col = kbd.col;
        sel.isReal = kbd.isReal;
      } else {
        sel.row = -1;
        sel.col = -1;
      }
    };

    let blurred = !document.hasFocus();
    let lastDrawNow = 0;
    let paintedOnce = false;
    let drawCost = 0;
    let peakExpiryTimer = 0;

    const frame = (now: number) => {
      raf = 0;
      if (document.hidden || blurred || !document.hasFocus()) return;
      const s = stateRef.current;
      let nextPeakExpiry = Infinity;
      const wantFlow = s.effectiveActive;
      const wantOcean = !wantFlow && hoveredRef.current;
      // Adaptive FPS budget: 30 FPS (32ms) during gentle hover idle, 60 FPS (15.8ms) when active
      const minFrameGap = wantFlow ? (drawCost > 10 ? 31 : 15.8) : 32.0;
      if (paintedOnce && lastDrawNow > 0 && now - lastDrawNow < minFrameGap) {
        raf = requestAnimationFrame(frame);
        return;
      }
      const paintStarted = performance.now();
      lastDrawNow = now;
      paintedOnce = true;
      const dt = Math.min(0.05, Math.max(0.001, (now - lastNow) / 1000));
      lastNow = now;

      const w = Math.max(60, s.w);
      const h = Math.max(36, s.h);
      const rCount = s.rows;
      const cCount = s.cols;
      const stride = cCount + 1;
      const dpr = Math.min(window.devicePixelRatio || 1, s.dprCap);

      const targetW = Math.round(w * dpr);
      const targetH = Math.round(h * dpr);
      if (canvas.width !== targetW || canvas.height !== targetH) {
        canvas.width = targetW;
        canvas.height = targetH;
      }
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);

      const cr = cachedResRef.current;
      if (
        cr.w !== w ||
        cr.h !== h ||
        cr.rows !== rCount ||
        cr.cols !== cCount
      ) {
        rebuildStaticTables(w, h, rCount, cCount);
      }

      const pal = AERO_MESH_PALETTE;
      if (wantFlow || idleReliefRef.current > 0.015 || wantOcean || hoverMixRef.current > 0.015) {
        waveClockRef.current += dt * (wantFlow ? 1.18 : 0.83);
      }
      const tSec = waveClockRef.current;

      // Smooth input Mbps continuously between IPC/poll intervals
      const targetInputMbps = wantFlow ? s.effectiveBps / 1e6 : 0;
      smoothInputMbpsRef.current +=
        (targetInputMbps - smoothInputMbpsRef.current) *
        (1 - Math.exp(-dt * (wantFlow ? 7.5 : 3.6)));

      const sampleTime = now / 1000;
      advanceBuffer(sampleTime, wantFlow);

      const wantRelief = wantFlow ? 1.0 : 0.0;
      const reliefRate = wantFlow ? 5.0 : 3.2;
      idleReliefRef.current +=
        (wantRelief - idleReliefRef.current) * (1 - Math.exp(-dt * reliefRate));

      const targetOcean = wantOcean ? 1.0 : 0.0;
      hoverMixRef.current +=
        (targetOcean - hoverMixRef.current) * (1 - Math.exp(-dt * (wantOcean ? 5.2 : 4.6)));
      if (!wantOcean && hoverMixRef.current < 0.01) hoverMixRef.current = 0;

      if (!wantFlow && idleReliefRef.current < 0.03) {
        for (let i = 0; i < SAMPLE_LEN; i++) {
          pool.samples[i] *= 0.86;
          pool.smoothedSamples[i] *= 0.86;
        }
      }

      // Compute smooth Y auto-scale from history + active ceiling
      let maxBufMbps = 0;
      const sm = pool.smoothedSamples;
      for (let i = 0; i < SAMPLE_LEN; i++) {
        if (sm[i] > maxBufMbps) maxBufMbps = sm[i];
      }
      if (
        !wantFlow &&
        idleReliefRef.current < 0.015 &&
        smoothInputMbpsRef.current < 0.015 &&
        maxBufMbps < 0.015
      ) {
        idleReliefRef.current = 0;
        smoothInputMbpsRef.current = 0;
        pool.samples.fill(0);
        pool.smoothedSamples.fill(0);
        maxBufMbps = 0;
      }
      const idleR = motionQuery.matches ? wantRelief : idleReliefRef.current;
      const oceanM = motionQuery.matches ? 0 : hoverMixRef.current;
      const capMbps = s.capBps !== null ? s.capBps / 1e6 : null;
      const desiredScaleMbps = Math.max(
        2.4,
        maxBufMbps * 1.22,
        capMbps !== null ? capMbps * 1.24 : 0,
      );
      yScaleMbpsRef.current +=
        (desiredScaleMbps - yScaleMbpsRef.current) * (1 - Math.exp(-dt * 3.6));
      if (Math.abs(desiredScaleMbps - yScaleMbpsRef.current) < 0.05) {
        yScaleMbpsRef.current = desiredScaleMbps;
      }
      const yScaleMbps = Math.max(2.4, yScaleMbpsRef.current);

      const historySpan = VISIBLE_SPREAD / s.tuning.waveSpeed;
      const timelineSeconds = historySpan / SAMPLE_HZ;
      const phase = sampleTime * SAMPLE_HZ - lastSampleRef.current;
      const invZSpan = rCount / (Z_FAR - Z_NEAR);
      const t049 = tSec * 0.49;
      const t033 = tSec * 0.33;
      const t021 = tSec * 0.21;
      const chop = s.tuning.jigginess / 100;
      const rippleScale = motionQuery.matches ? 0 : chop * (wantFlow ? 0.85 : 0.28 * oceanM);

      // -----------------------------------------------------------------------
      // PASS 1: 1D Column Precomputation (aero_graph_preview.html math + calm hover wake)
      // -----------------------------------------------------------------------
      for (let c = 0; c <= cCount; c++) {
        const u = pool.colU[c];
        const uClamp = clamp(u / LIVE_EDGE, 0, 1);

        const ix = clamp(
          SAMPLE_LEN - 1 - (1 - uClamp) * historySpan + phase,
          0,
          SAMPLE_LEN - 1,
        );
        const idx0 = ix | 0;
        const idx1 = idx0 < SAMPLE_LEN - 1 ? idx0 + 1 : idx0;
        const frac = ix - idx0;

        let spd = (sm[idx0] + (sm[idx1] - sm[idx0]) * frac) * idleR;
        if (capMbps !== null && spd > capMbps) {
          const excess = spd - capMbps;
          spd =
            capMbps +
            Math.tanh(excess / Math.max(1, capMbps * 0.16)) *
              Math.max(0.15, capMbps * 0.025);
        }
        if (spd < 0) spd = 0;

        const activeNorm = Math.min(1.04, spd / yScaleMbps);
        // Subtle, shallow calm ocean ripple when cursor hovers over idle graph
        const oceanNorm =
          oceanM *
          (0.11 +
            0.044 * Math.sin(u * 4.9 + t049 * 2.8) +
            chop * 0.036 * Math.cos(u * 6.2 - t033 * 2.5));
        const a = Math.max(activeNorm, oceanNorm);

        const twist = u * 11 + t049;
        const sinTw = Math.sin(twist);
        const cosTw = Math.cos(twist);
        const crest =
          0.48 + 0.13 * sinTw + chop * 0.06 * Math.sin(u * 16 - t033);

        pool.colSpeed[c] = spd;
        pool.colA[c] = a;
        pool.colCrest[c] = crest;
        pool.colCosTwist[c] = 8 + 4 * cosTw;
        pool.colSinTwist[c] = sinTw;
        pool.colCosTwistRaw[c] = cosTw;

        let cRow = Math.round((Z_FAR - crest) * invZSpan);
        if (cRow < 2) cRow = 2;
        else if (cRow > rCount - 2) cRow = rCount - 2;
        pool.colCrestRow[c] = cRow;

        const a8u = 8 * u + t033;
        const a4u = 4 * u;
        const a15u = 15 * u + t021;
        pool.colSin8u[c] = Math.sin(a8u);
        pool.colCos8u[c] = Math.cos(a8u);
        pool.colSin4u[c] = Math.sin(a4u);
        pool.colCos4u[c] = Math.cos(a4u);
        pool.colSin15u[c] = Math.sin(a15u);
        pool.colCos15u[c] = Math.cos(a15u);
      }

      // -----------------------------------------------------------------------
      // PASS 2: Taut Aero 3D Mesh Projection (aero_graph_preview.html faithful)
      // -----------------------------------------------------------------------
      const wAmpX = w * (wantFlow ? 0.020 : 0.008);
      const hAmpA = h * -0.80;
      const hRippleA = h * 0.022 * rippleScale;
      const hRippleB = h * 0.008 * rippleScale;

      for (let r = 0; r <= rCount; r++) {
        const rowOff = r * stride;
        const z = pool.rowZ[r];
        const sX = pool.rowShiftX[r];
        const sY = pool.rowShiftY[r];

        const s5z = pool.rowSin5z[r],
          c5z = pool.rowCos5z[r];
        const s6z = pool.rowSin6z[r],
          c6z = pool.rowCos6z[r];
        const s24z = pool.rowSin24z[r],
          c24z = pool.rowCos24z[r];
        const s3z = pool.rowSin3z[r],
          c3z = pool.rowCos3z[r];
        const s31z = pool.rowSin31z[r],
          c31z = pool.rowCos31z[r];

        for (let c = 0; c <= cCount; c++) {
          const a = pool.colA[c];
          const sinTw = pool.colSinTwist[c];
          const cosTw = pool.colCosTwistRaw[c];

          const dz = z - pool.colCrest[c];
          const sin5zTw = s5z * cosTw + c5z * sinTw;
          const warp = dz * (1 + chop * 0.40 * sin5zTw);
          const profile =
            0.14 + 0.86 * Math.exp(-(warp * warp) * pool.colCosTwist[c]);

          const sin6zTw = s6z * cosTw + c6z * sinTw;
          const sin8 = pool.colSin8u[c] * c24z + pool.colCos8u[c] * s24z;
          const cos3 = c3z * pool.colCos4u[c] + s3z * pool.colSin4u[c];
          const sin15 =
            pool.colSin15u[c] * c31z - pool.colCos15u[c] * s31z;

          const idx = rowOff + c;
          pool.px[idx] = pool.colBaseX[c] + sX + wAmpX * a * sin6zTw;
          pool.py[idx] =
            pool.colBaseY[c] +
            sY +
            hAmpA * a * profile +
            hRippleA * sin8 * cos3 +
            hRippleB * sin15;
        }
        // A slope-limited interpolant passes through every rib junction and
        // stays inside its cell, including at a sharp crest or sudden ramp.
        const begin = rowOff + pool.rowFirstCol[r];
        const end = rowOff + pool.rowLastCol[r];
        pool.rowSlope[begin] = pool.rowSlope[end] = 0;
        for (let i = begin + 1; i < end; i++) {
          const left = pool.py[i] - pool.py[i - 1];
          const right = pool.py[i + 1] - pool.py[i];
          pool.rowSlope[i] = left * right > 0 ? (2 * left * right) / (left + right) : 0;
        }
      }

      // -----------------------------------------------------------------------
      // PASS 3: Opaque back-to-front strips share their contour with the wires.
      // -----------------------------------------------------------------------
      ctx.clearRect(0, 0, w, h);
      ctx.lineJoin = "round";
      ctx.lineCap = "round";

      const pxs = pool.px;
      const pys = pool.py;

      const traceCell = (i: number, step: 1 | -1) => {
        const j = i + step;
        const dx = (pxs[j] - pxs[i]) / 3;
        ctx.bezierCurveTo(
          pxs[i] + dx, pys[i] + step * pool.rowSlope[i] / 3,
          pxs[j] - dx, pys[j] - step * pool.rowSlope[j] / 3,
          pxs[j], pys[j],
        );
      };
      const traceRow = (r: number, step: 1 | -1) => {
        const first = r * stride + pool.rowFirstCol[r];
        const last = r * stride + pool.rowLastCol[r];
        const stop = step === 1 ? last : first;
        let i = step === 1 ? first : last;
        if (step === 1) ctx.moveTo(pxs[i], pys[i]);
        else ctx.lineTo(pxs[i], pys[i]);
        for (; i !== stop; i += step) {
          traceCell(i, step);
        }
      };

      const res = cachedResRef.current;
      const wireGrad = res.wireGrad!;
      const minVisX = -12;
      const maxVisX = w + 12;

      for (let r = 0; r <= rCount; r++) {
        const currOff = r * stride;
        const mist = pool.rowMist[r];

        if (r > 0) {
          const prevOff = (r - 1) * stride;

          // Closed curved occlusion strip hiding background hills cleanly
          ctx.beginPath();
          traceRow(r - 1, 1);
          traceRow(r, -1);
          ctx.closePath();
          ctx.fillStyle = pool.rowFill[r];
          ctx.fill();

          // As in Wireframe-03, each rib joins two actual vertices of the strip.
          ctx.beginPath();
          for (let c = 0; c <= cCount; c += 2) {
            const x0 = pxs[prevOff + c];
            const x1 = pxs[currOff + c];
            if ((x0 < minVisX && x1 < minVisX) || (x0 > maxVisX && x1 > maxVisX)) {
              continue;
            }
            const y0 = pys[prevOff + c];
            const y1 = pys[currOff + c];
            ctx.moveTo(x0, y0);
            ctx.lineTo(x1, y1);
          }
          ctx.globalAlpha = pal.transAlphaMult * mist;
          ctx.strokeStyle = wireGrad;
          ctx.lineWidth = s.compact ? 0.65 : 0.8;
          ctx.stroke();
          ctx.globalAlpha = 1;
        }

        // Smooth curved longitudinal wireframe row
        ctx.beginPath();
        traceRow(r, 1);
        ctx.strokeStyle = wireGrad;
        ctx.globalAlpha = pal.rowAlphaMult * mist;
        ctx.lineWidth = s.compact ? 0.78 : 0.95;
        ctx.stroke();
        ctx.globalAlpha = 1;
      }

      // -----------------------------------------------------------------------
      // PASS 4: Soft Top Atmospheric Horizon Mist Veil (zero CSS mask overhead)
      // -----------------------------------------------------------------------
      if (!s.compact && res.horizonVeilGrad) {
        ctx.fillStyle = res.horizonVeilGrad;
        ctx.fillRect(0, 0, w, h * 0.40);
      }

      // Skip interactive HUD geometry in compact floating window
      if (!s.compact) {
        // ---------------------------------------------------------------------
        // PASS 5: Session peak readout below the Ping pill
        // ---------------------------------------------------------------------
        let peakMbps = 0;
        const records = readings.current;
        for (let i = records.length - 1; i >= 0; i--) {
          if (records[i].time < now - timelineSeconds * 1000) break;
          peakMbps = Math.max(peakMbps, records[i].mbps);
          if (records[i].mbps >= 0.1 && records[i].mbps === peakMbps) nextPeakExpiry = records[i].time + timelineSeconds * 1000;
        }
        if (peakMbps >= 0.1) {
          const peakY = 66;
          ctx.save();
          ctx.font = '600 10.5px "JetBrains Mono", monospace';
          ctx.textAlign = "right";
          ctx.textBaseline = "middle";
          const label = `Peak ${peakMbps.toFixed(1)} Mbps`;
          const width = ctx.measureText(label).width + 16;
          ctx.beginPath();
          ctx.roundRect(w - width - 12, peakY - 9, width, 18, 9);
          ctx.fillStyle = "rgba(16, 66, 83, 0.34)";
          ctx.fill();
          ctx.fillStyle = pal.peakText;
          ctx.fillText(label, w - 20, peakY);
          ctx.restore();
        }

        // ---------------------------------------------------------------------
        // PASS 6: Localized 1-Cell '+' Intersection Glint & Pointwise Marker
        // ---------------------------------------------------------------------
        resolveHoverVertex(w, h, rCount, cCount, s.compact);

        const sel = selectionRef.current;
        if (sel.row !== -1 && sel.col !== -1) {
          const r = sel.row;
          const c = sel.col;
          const idx = r * stride + c;
          const vx = pool.px[idx];
          const vy = pool.py[idx];
          const isReal = sel.isReal;

          ctx.save();
          // Radial halo (zero shadowBlur!)
          ctx.beginPath();
          ctx.arc(vx, vy, isReal ? 12 : 9.5, 0, Math.PI * 2);
          ctx.fillStyle = isReal ? pal.reticleHaloReal : pal.reticleHaloEst;
          ctx.fill();

          // 1-cell curved '+' crosshair hugging the 4 neighboring curved edges
          ctx.lineCap = "round";
          ctx.lineWidth = isReal ? 2.0 : 1.55;
          ctx.strokeStyle = isReal ? pal.reticleArmsReal : pal.reticleArmsEst;
          ctx.beginPath();
          if (c > 0) {
            ctx.moveTo(vx, vy);
            traceCell(idx, -1);
          }
          if (c < cCount) {
            ctx.moveTo(vx, vy);
            traceCell(idx, 1);
          }
          if (r > 0 && r < rCount) {
            const xUp = pxs[idx - stride];
            const yUp = pys[idx - stride];
            const xDn = pxs[idx + stride];
            const yDn = pys[idx + stride];
            ctx.moveTo((xUp + vx) * 0.5, (yUp + vy) * 0.5);
            ctx.lineTo(vx, vy);
            ctx.lineTo((vx + xDn) * 0.5, (vy + yDn) * 0.5);
          } else if (r > 0) {
            ctx.moveTo(vx, vy);
            ctx.lineTo(pxs[idx - stride], pys[idx - stride]);
          } else if (r < rCount) {
            ctx.moveTo(vx, vy);
            ctx.lineTo(pxs[idx + stride], pys[idx + stride]);
          }
          ctx.stroke();

          // Outer glow ring + crisp center dot
          ctx.beginPath();
          ctx.arc(vx, vy, isReal ? 5.5 : 4.5, 0, Math.PI * 2);
          ctx.strokeStyle = isReal
            ? pal.reticleRingReal
            : "rgba(255, 255, 255, 0.56)";
          ctx.lineWidth = 1.3;
          ctx.stroke();

          ctx.beginPath();
          ctx.arc(vx, vy, isReal ? 3.2 : 2.5, 0, Math.PI * 2);
          ctx.fillStyle = "#ffffff";
          ctx.fill();
          ctx.restore();

          // Update DOM floating tooltip directly (zero React re-renders!)
          const tipEl = tipElRef.current;
          if (tipEl) {
            const age = (1 - clamp(pool.colU[c] / LIVE_EDGE, 0, 1)) * timelineSeconds;
            const time = now - age * 1000;
            const records = readings.current;
            const next = records.findIndex(point => point.time >= time);
            const after = records[next < 0 ? records.length - 1 : next];
            const before = records[next < 0 ? records.length - 1 : Math.max(0,next-1)];
            const nearest = before && after && time-before.time < after.time-time ? before : after;
            const live = age <= 0.15;
            const real = nearest && isReal && Math.abs(time - nearest.time) <= 120;
            const fraction = before && after ? clamp((time-before.time)/Math.max(1,after.time-before.time),0,1) : 0;
            const rate = live ? (records.at(-1)?.mbps ?? 0) : real ? nearest.mbps : before && after && time >= before.time
              ? before.mbps + fraction*(after.mbps-before.mbps) : 0;
            const source = rate < 0.05 ? "Idle" : live ? "Live" : real ? "Real" : "Estimated";
            if (tipSpeedRef.current) tipSpeedRef.current.textContent = `${source === "Estimated" ? "~" : ""}${(source === "Idle" ? 0 : rate).toFixed(1)} Mbps`;
            if (tipAgeRef.current) tipAgeRef.current.textContent = live ? "Now" : `-${age.toFixed(1)}s`;
            if (tipSourceRef.current) tipSourceRef.current.textContent = source;
            if (tipDotRef.current) tipDotRef.current.style.background = source === "Idle" ? "#64748B" : source === "Live" ? "#10B981" : source === "Real" ? "#19A7CE" : "#818CF8";

            let tx = clamp(vx, 78, w - 78);
            let ty = clamp(vy - 10, 56, h - 10);
            if (tx < 236 && ty < 118) {
              if (vy < 90) tx = 248;
              else ty = 122;
            }
            tipEl.style.left = `${tx}px`;
            tipEl.style.top = `${ty}px`;
            if (!tipVisibleRef.current) {
              tipEl.classList.add("is-visible");
              tipVisibleRef.current = true;
            }
          }
        } else if (tipVisibleRef.current && tipElRef.current) {
          tipElRef.current.classList.remove("is-visible");
          tipVisibleRef.current = false;
        }
      }

      drawCost += (performance.now() - paintStarted - drawCost) * 0.08;
      const settledIdle =
        !wantFlow &&
        idleReliefRef.current === 0 &&
        hoverMixRef.current === 0 &&
        smoothInputMbpsRef.current === 0 &&
        !pointerRef.current.active &&
        !kbdRef.current.active &&
        !hoveredRef.current &&
        Math.abs(desiredScaleMbps - yScaleMbpsRef.current) < 0.05;

      if (!document.hidden && !blurred && !settledIdle) {
        raf = requestAnimationFrame(frame);
      } else if (settledIdle && Number.isFinite(nextPeakExpiry)) {
        peakExpiryTimer = window.setTimeout(wake, Math.max(1, nextPeakExpiry - performance.now() + 1));
      }
    };

    const wake = () => {
      window.clearTimeout(peakExpiryTimer);
      if (!raf && !document.hidden && !blurred && document.hasFocus()) {
        lastNow = performance.now();
        lastDrawNow = 0;
        raf = requestAnimationFrame(frame);
      }
    };
    wakeRef.current = wake;

    const pauseRaf = () => {
      window.clearTimeout(peakExpiryTimer);
      if (raf) {
        cancelAnimationFrame(raf);
        raf = 0;
      }
    };

    const onVisibilityChange = () => {
      if (document.hidden) {
        pauseRaf();
      } else {
        wake();
      }
    };

    const onWindowBlur = () => {
      blurred = true;
      pauseRaf();
    };

    const onWindowFocus = () => {
      blurred = false;
      wake();
    };

    document.addEventListener("visibilitychange", onVisibilityChange);
    window.addEventListener("blur", onWindowBlur);
    window.addEventListener("focus", onWindowFocus);
    motionQuery.addEventListener("change", wake);
    wake();
    return () => {
      pauseRaf();
      wakeRef.current = () => {};
      document.removeEventListener("visibilitychange", onVisibilityChange);
      window.removeEventListener("blur", onWindowBlur);
      window.removeEventListener("focus", onWindowFocus);
      motionQuery.removeEventListener("change", wake);
    };
  }, []);

  useEffect(() => {
    kbdRef.current.row = Math.min(kbdRef.current.row, rows - 1);
    kbdRef.current.col = Math.min(kbdRef.current.col, cols - 1);
    wakeRef.current();
  }, [
    tuning, rows, cols, effectiveActive,
    effectiveBps,
    box.w,
    box.h,
    compact,
    capBps,
    speedUnit,
    samples,
  ]);

  function handleCanvasKeyDown(e: ReactKeyboardEvent<HTMLCanvasElement>) {
    if (compact) return;
    const pool = poolRef.current;
    if (!pool) return;
    const kbd = kbdRef.current;

    if (e.key === "ArrowLeft" || e.key === "ArrowRight") {
      e.preventDefault();
      pointerRef.current.active = false;
      if (!kbd.active) {
        kbd.active = true;
        kbd.col = 2 * Math.round(cols * 0.28);
      } else {
        kbd.col = clamp(
          kbd.col + (e.key === "ArrowLeft" ? -2 : 2),
          2,
          cols - 2,
        );
      }
      kbd.isReal = true;
      kbd.row = pool.colCrestRow[kbd.col];
    } else if (e.key === "ArrowUp" || e.key === "ArrowDown") {
      e.preventDefault();
      pointerRef.current.active = false;
      if (!kbd.active) {
        kbd.active = true;
        kbd.col = 2 * Math.round(cols * 0.28);
        kbd.row = pool.colCrestRow[kbd.col];
      }
      kbd.row = clamp(
        kbd.row + (e.key === "ArrowUp" ? -1 : 1),
        3,
        rows - 2,
      );
      kbd.isReal = kbd.row === pool.colCrestRow[kbd.col];
    } else if (e.key === "Escape") {
      kbd.active = false;
    }
    wakeRef.current();
  }

  const pingTone =
    !pingOn || lastPingMs === null
      ? "off"
      : lastPingMs < 50
        ? "good"
        : lastPingMs <= 100
          ? "warn"
          : "bad";

  // Hide Test Speed whenever speed > 0 MB/s (only visible at idle 0 MB/s or while active test/result)
  const showTestSpeedPill =
    !compact &&
    (testing ||
      testResultAvg !== null ||
      testResultPeak !== null ||
      (!active && rateBps < 50_000));

  return (
    <div
      ref={containerRef}
      className={"wave-stage" + (effectiveActive ? " is-active" : " is-idle")}
      data-active={effectiveActive}
      data-preset="aero-quad-mesh"
      onMouseEnter={() => {
        hoveredRef.current = true;
        wakeRef.current();
      }}
      onMouseMove={(e) => {
        if (compact) return;
        const rect = containerRef.current?.getBoundingClientRect();
        if (!rect) return;
        const x = e.clientX - rect.left;
        const y = e.clientY - rect.top;

        const targetEl = e.target as Element | null;
        if (targetEl?.closest(".telemetry-top-right")) {
          pointerRef.current.active = false;
          wakeRef.current();
          return;
        }
        hoveredRef.current = true;
        pointerRef.current.active = true;
        pointerRef.current.x = x;
        pointerRef.current.y = y;
        kbdRef.current.active = false;
        wakeRef.current();
      }}
      onMouseLeave={() => {
        hoveredRef.current = false;
        pointerRef.current.active = false;
        wakeRef.current();
      }}
    >
      <canvas
        ref={canvasRef}
        className="telemetry-canvas"
        tabIndex={compact ? -1 : 0}
        aria-label={
          compact
            ? undefined
            : "3D bandwidth wireframe mesh. Hover or use arrow keys to inspect real crest and grid intersections."
        }
        onKeyDown={handleCanvasKeyDown}
      />

      {!compact && (
        <div className="telemetry-controls-layer">
          {/* Top-Right: Test Speed (only when speed == 0 or testing) + Ping */}
          <div className="telemetry-top-right">
            <AnimatePresence>
              {showTestSpeedPill && (
                <motion.div
                  className="speedtest-topright-wrap"
                  initial={{ opacity: 0, scale: 0.9 }}
                  animate={{ opacity: 1, scale: 1 }}
                  exit={{ opacity: 0, scale: 0.9 }}
                  transition={{ type: "spring", stiffness: 380, damping: 24 }}
                >
                  {testing ? (
                    <>
                      <JellyGlassButton className="speedtest-pill" disabled>
                        <LoaderCircle size={12} className="spin" />
                        <span>
                          Testing… {formatSpeedValue(testBps, speedUnit)}{" "}
                          {speedUnitLabel(speedUnit)}
                        </span>
                      </JellyGlassButton>
                      <JellyGlassButton
                        variant="circle"
                        className="speedtest-cancel-btn"
                        aria-label="Cancel speed test"
                        onClick={onCancelSpeedTest}
                      >
                        <X size={12} />
                      </JellyGlassButton>
                    </>
                  ) : testResultAvg !== null || testResultPeak !== null ? (
                    <motion.div
                      className="speedtest-result-chip"
                      title={
                        testResultPeak !== null
                          ? `Sustained Avg: ${formatSpeedValue(testResultAvg ?? testResultPeak, speedUnit)} ${speedUnitLabel(speedUnit)} · Peak: ${formatSpeedValue(testResultPeak, speedUnit)} ${speedUnitLabel(speedUnit)}`
                          : undefined
                      }
                      initial={{ scale: 0.92, opacity: 0 }}
                      animate={{ scale: 1, opacity: 1 }}
                      exit={{ scale: 0.95, opacity: 0 }}
                    >
                      <Gauge size={12} />
                      Avg{" "}
                      {formatSpeedValue(
                        testResultAvg ?? testResultPeak ?? 0,
                        speedUnit,
                      )}{" "}
                      {speedUnitLabel(speedUnit)}
                    </motion.div>
                  ) : (
                    <JellyGlassButton
                      className="speedtest-pill"
                      onClick={onStartSpeedTest}
                    >
                      <Gauge size={12} />
                      <span>Test Speed</span>
                    </JellyGlassButton>
                  )}
                </motion.div>
              )}
            </AnimatePresence>

            <JellyGlassButton
              className={
                "telemetry-ping-btn" + (pingOn ? " is-active" : "")
              }
              aria-pressed={pingOn}
              title={pingTitle}
              onClick={onTogglePing}
            >
              <span className={`telemetry-ping-dot is-${pingTone}`} />
              <Activity size={12} />
              <span>
                {pingOn
                  ? lastPingMs !== null
                    ? `${lastPingMs} ms`
                    : "Ping…"
                  : "Ping"}
              </span>
            </JellyGlassButton>
          </div>

          {/* Localized Grid-Intersection Floating Tooltip (60 FPS DOM-updated) */}
          <div
            ref={tipElRef}
            className="vertex-tip"
            role="status"
            aria-live="polite"
          >
            <div className="vtip-main">
              <span ref={tipSpeedRef} className="vtip-speed">
                0.0 {speedUnitLabel(speedUnit)}
              </span>
              <span className="vtip-sep">&middot;</span>
              <span ref={tipAgeRef} className="vtip-age">
                Now
              </span>
            </div>
            <div className="vtip-meta">
              <span ref={tipDotRef} className="vtip-badge-dot is-real" />
              <span ref={tipSourceRef}>Real crest</span>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}

export const SignalField = SignalField3D;
