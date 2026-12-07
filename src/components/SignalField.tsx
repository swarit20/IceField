import {
  useEffect,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
} from "react";
import { AnimatePresence, motion } from "framer-motion";
import { Activity, Gauge, LoaderCircle, X } from "lucide-react";
import { JellyGlassButton } from "./JellyGlassButton";
import {
  clamp,
  DEFAULT_MESH_LAB_SETTINGS,
  type MeshLabSettings,
} from "./fieldSettings";
import {
  formatSpeedValue,
  speedUnitLabel,
  type SpeedUnit,
} from "../useDesk";

export type SignalFieldMode = "3d" | "2d";

const MAX_ROWS = 60;
const MAX_COLS = 104;
const MAX_STRIDE = MAX_COLS + 1;
const MAX_VERTS = (MAX_ROWS + 1) * MAX_STRIDE;

const U_MIN = -0.38;
const U_MAX = 1.38;
const Z_FAR = 2.65;
const Z_NEAR = -1.25;

// Tuned artifact-free 3D mesh physics
const MESH_WAVE_AMP = 0.54;
const MESH_INPUT_DAMPING = 0.90;
const MESH_MAX_SLOPE = 0.145;
const MESH_EDGE_TAPER = 0.11;
const MESH_HARMONIC_RIPPLE = 0.70;
const MESH_RIB_OPACITY = 0.26;

export const SAMPLE_LEN = 303;
const VISIBLE_SPREAD = 300;
const SAMPLE_HZ = 5;
const WINDOW_SECONDS = VISIBLE_SPREAD / SAMPLE_HZ;

interface MeshPool {
  heightA: Float32Array;
  heightB: Float32Array;
  projX: Float32Array;
  projY: Float32Array;
  px: Float32Array;
  py: Float32Array;
  colU: Float32Array;
  colSpeed: Float32Array;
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
  rowFillAero: string[];
  samples: Float32Array;
  smoothTmp: Float32Array;
  smoothedSamples: Float32Array;
}

function createMeshPool(): MeshPool {
  return {
    heightA: new Float32Array(MAX_VERTS),
    heightB: new Float32Array(MAX_VERTS),
    projX: new Float32Array(MAX_VERTS),
    projY: new Float32Array(MAX_VERTS),
    px: new Float32Array(MAX_VERTS),
    py: new Float32Array(MAX_VERTS),
    colU: new Float32Array(MAX_STRIDE),
    colSpeed: new Float32Array(MAX_STRIDE),
    colA: new Float32Array(MAX_STRIDE),
    colCrest: new Float32Array(MAX_STRIDE),
    colCosTwist: new Float32Array(MAX_STRIDE),
    colCrestRow: new Int16Array(MAX_STRIDE),
    colBaseX: new Float32Array(MAX_STRIDE),
    colBaseY: new Float32Array(MAX_STRIDE),
    colSinTwist: new Float32Array(MAX_STRIDE),
    colCosTwistRaw: new Float32Array(MAX_STRIDE),
    colSin8u: new Float32Array(MAX_STRIDE),
    colCos8u: new Float32Array(MAX_STRIDE),
    colSin4u: new Float32Array(MAX_STRIDE),
    colCos4u: new Float32Array(MAX_STRIDE),
    colSin15u: new Float32Array(MAX_STRIDE),
    colCos15u: new Float32Array(MAX_STRIDE),
    rowZ: new Float32Array(MAX_ROWS + 1),
    rowMist: new Float32Array(MAX_ROWS + 1),
    rowShiftX: new Float32Array(MAX_ROWS + 1),
    rowShiftY: new Float32Array(MAX_ROWS + 1),
    rowSin5z: new Float32Array(MAX_ROWS + 1),
    rowCos5z: new Float32Array(MAX_ROWS + 1),
    rowSin6z: new Float32Array(MAX_ROWS + 1),
    rowCos6z: new Float32Array(MAX_ROWS + 1),
    rowSin24z: new Float32Array(MAX_ROWS + 1),
    rowCos24z: new Float32Array(MAX_ROWS + 1),
    rowSin3z: new Float32Array(MAX_ROWS + 1),
    rowCos3z: new Float32Array(MAX_ROWS + 1),
    rowSin31z: new Float32Array(MAX_ROWS + 1),
    rowCos31z: new Float32Array(MAX_ROWS + 1),
    rowFillAero: new Array<string>(MAX_ROWS + 1).fill("rgb(34,140,156)"),
    samples: new Float32Array(SAMPLE_LEN),
    smoothTmp: new Float32Array(SAMPLE_LEN),
    smoothedSamples: new Float32Array(SAMPLE_LEN),
  };
}

function smoothstep(edge0: number, edge1: number, x: number): number {
  const t = clamp((x - edge0) / (edge1 - edge0), 0, 1);
  return t * t * (3 - 2 * t);
}

function filterSamplesSmooth(pool: MeshPool) {
  const { samples: s, smoothTmp: tmp, smoothedSamples: out } = pool;
  const pass = (src: Float32Array, dst: Float32Array) => {
    dst[0] = src[0] * 0.75 + src[1] * 0.25;
    for (let i = 1; i < SAMPLE_LEN - 1; i++) {
      dst[i] = src[i - 1] * 0.25 + src[i] * 0.50 + src[i + 1] * 0.25;
    }
    dst[SAMPLE_LEN - 1] = src[SAMPLE_LEN - 2] * 0.25 + src[SAMPLE_LEN - 1] * 0.75;
  };
  pass(s, tmp);
  pass(tmp, out);
  pass(out, tmp);
  pass(tmp, out);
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
  meshTuning?: MeshLabSettings;
}

export interface SharedTelemetryProps {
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
  meshTuning?: MeshLabSettings;
}

/**
 * Exact Y2K Aero 60 FPS Oblique Wireframe Engine ported from wireframe-reference.html,
 * upgraded with zero-allocation midpoint quadraticCurveTo() splines and O(1) crest snapping.
 */
export function SignalField3D({
  samples,
  compact,
  capBps,
  effectiveActive,
  effectiveBps,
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
  meshTuning = DEFAULT_MESH_LAB_SETTINGS,
}: SharedTelemetryProps) {
  const rows = compact ? 20 : 58;
  const cols = compact ? 44 : 99;
  const dprCap = compact ? 1.25 : 1.5;

  const containerRef = useRef<HTMLDivElement>(null);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const poolRef = useRef<MeshPool | null>(null);
  if (!poolRef.current) poolRef.current = createMeshPool();

  const tipElRef = useRef<HTMLDivElement>(null);
  const tipSpeedRef = useRef<HTMLSpanElement>(null);
  const tipAgeRef = useRef<HTMLSpanElement>(null);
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

  const hoveredRef = useRef(false);
  const pointerRef = useRef({ active: false, x: 0, y: 0 });
  const kbdRef = useRef({ active: false, row: -1, col: -1, isReal: true });
  const selectionRef = useRef({ row: -1, col: -1, isReal: true });

  const seededOnceRef = useRef(false);
  const idleReliefRef = useRef(effectiveActive ? 1 : 0);
  const hoverMixRef = useRef(0);
  const waveClockRef = useRef(68.0);
  const smoothInputMbpsRef = useRef(effectiveActive ? (effectiveBps * 8) / 1e6 : 0);
  const springVelRef = useRef(0);
  const lastSampleRef = useRef(-SAMPLE_LEN - 2);
  const wakeRef = useRef<() => void>(() => {});

  useEffect(() => {
    const pool = poolRef.current;
    if (!pool) return;
    const hasHistory = samples.some((v) => v > 0);
    if (!effectiveActive && !hasHistory) {
      seededOnceRef.current = false;
      return;
    }
    if (seededOnceRef.current) return;

    if (hasHistory && samples.length > 0) {
      seededOnceRef.current = true;
      const spanSlots = 144;
      const n = samples.length;
      for (let i = 0; i < SAMPLE_LEN; i++) {
        if (i < SAMPLE_LEN - spanSlots) {
          pool.samples[i] = 0;
        } else {
          const pos = ((i - (SAMPLE_LEN - spanSlots)) / Math.max(1, spanSlots - 1)) * (n - 1);
          const i0 = Math.floor(pos);
          const i1 = Math.min(n - 1, i0 + 1);
          const f = pos - i0;
          pool.samples[i] = Math.max(0, (((samples[i0] ?? 0) * (1 - f) + (samples[i1] ?? 0) * f) * 8) / 1e6);
        }
      }
      smoothInputMbpsRef.current = pool.samples[SAMPLE_LEN - 1];
      filterSamplesSmooth(pool);
    }
  }, [effectiveActive, effectiveBps, samples]);

  const stateRef = useRef({
    w: box.w, h: box.h, rows, cols, dprCap, compact,
    effectiveActive, effectiveBps, capBps, meshTuning,
  });
  stateRef.current = {
    w: box.w, h: box.h, rows, cols, dprCap, compact,
    effectiveActive, effectiveBps, capBps, meshTuning,
  };

  useEffect(() => {
    const canvas = canvasRef.current;
    const pool = poolRef.current;
    if (!canvas || !pool) return;
    const ctx = canvas.getContext("2d", { alpha: true, desynchronized: true });
    if (!ctx) return;

    const motionQuery = matchMedia("(prefers-reduced-motion: reduce)");
    let raf = 0;
    let lastNow = performance.now();
    let lastDrawNow = 0;
    let paintedOnce = false;
    let drawCost = 0;
    let blurred = !document.hasFocus();

    let cached = {
      w: 0, h: 0, rows: 0, cols: 0,
      wireGrad: null as CanvasGradient | null,
      horizonVeilGrad: null as CanvasGradient | null,
    };

    const rebuildStaticTables = (w: number, h: number, rCount: number, cCount: number) => {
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

        // Opaque Y2K Aero strip occlusion fill (100% solid so back ridges never bleed through)
        const fr = Math.round(52 - 36 * rf);
        const fg = Math.round(142 + (rf > 0.58 ? (rf - 0.58) * 52 : -4 * rf));
        const fb = Math.round(158 + (rf > 0.58 ? (rf - 0.58) * 32 : -2 * rf));
        pool.rowFillAero[r] = `rgb(${fr},${fg},${fb})`;
      }

      const wireGrad = ctx.createLinearGradient(0, 0, w, 0);
      wireGrad.addColorStop(0.0, "#dcfcff");
      wireGrad.addColorStop(0.28, "#ffffff");
      wireGrad.addColorStop(0.56, "#b8fff3");
      wireGrad.addColorStop(0.82, "#8ef5ff");
      wireGrad.addColorStop(1.0, "#eaffff");

      const horizonVeilGrad = ctx.createLinearGradient(0, 0, 0, h * 0.40);
      horizonVeilGrad.addColorStop(0.0, "rgba(128, 202, 214, 0.96)");
      horizonVeilGrad.addColorStop(0.36, "rgba(84, 178, 194, 0.72)");
      horizonVeilGrad.addColorStop(0.74, "rgba(34, 144, 164, 0.20)");
      horizonVeilGrad.addColorStop(1.0, "rgba(22, 134, 156, 0.0)");

      cached = { w, h, rows: rCount, cols: cCount, wireGrad, horizonVeilGrad };
    };

    const advanceBuffer = (tNow: number, flow: boolean) => {
      const end = Math.floor(tNow * SAMPLE_HZ);
      if (lastSampleRef.current < -SAMPLE_LEN) {
        lastSampleRef.current = end;
        return;
      }
      const delta = end - lastSampleRef.current;
      if (delta <= 0) return;

      const safeDelta = Math.min(SAMPLE_LEN, delta);
      pool.samples.copyWithin(0, safeDelta);

      const baseMbps = flow ? smoothInputMbpsRef.current : 0;
      for (let i = 0; i < safeDelta; i++) {
        const idx = SAMPLE_LEN - safeDelta + i;
        const tS = (lastSampleRef.current + 1 + i) / SAMPLE_HZ;
        const micro =
          baseMbps > 0.08
            ? Math.max(0, baseMbps * (0.985 + 0.015 * Math.sin(tS * 2.1)))
            : baseMbps;
        pool.samples[idx] = micro;
      }

      filterSamplesSmooth(pool);
      lastSampleRef.current = end;
    };

    const resolveHoverVertex = (w: number, h: number, rCount: number, cCount: number, isCompact: boolean) => {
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

        // Pass 1: O(1) column magnetic snap (24px) to single real crest vertices
        let bestCrestD2 = 24 * 24 + 1;
        let bestCrestCol = -1;
        let bestCrestRow = -1;

        for (let c = 0; c <= cCount; c++) {
          const r = pool.colCrestRow[c];
          const idx = r * stride + c;
          const vx = pool.px[idx];
          if (vx < 8 || vx > w - 8) continue;
          const vy = pool.py[idx];
          if (vy < 44 || vy > h - 8) continue;
          if ((vx < 228 && vy < 96) || (vx > w - 330 && vy < 58)) continue;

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

        // Pass 2: O(1) off-crest search restricted to columns within pointer.x ± 35px
        let bestD2 = 64 * 64;
        let bestR = -1;
        let bestC = -1;
        const lastRowOff = rCount * stride;

        for (let c = 0; c <= cCount; c++) {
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
            if ((vx < 228 && vy < 96) || (vx > w - 330 && vy < 58)) continue;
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
        kbd.col = clamp(kbd.col, 1, cCount - 1);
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

    const frame = (now: number) => {
      raf = 0;
      if (document.hidden || blurred || !document.hasFocus()) return;
      const s = stateRef.current;
      const wantFlow = s.effectiveActive;
      const wantOcean = hoveredRef.current && !wantFlow;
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

      if (cached.w !== w || cached.h !== h || cached.rows !== rCount || cached.cols !== cCount) {
        rebuildStaticTables(w, h, rCount, cCount);
      }

      const tuning = s.meshTuning;
      const reduce = motionQuery.matches;
      if (!reduce && (wantFlow || idleReliefRef.current > 0.015 || wantOcean || hoverMixRef.current > 0.015)) {
        waveClockRef.current += dt * tuning.flowSpeed;
      }
      const tSec = waveClockRef.current;

      const targetInputMbps = wantFlow ? (s.effectiveBps * 8) / 1e6 : 0;
      const omega = 12.0 - MESH_INPUT_DAMPING * 8.5;
      const curSpring = smoothInputMbpsRef.current;
      const accel = (targetInputMbps - curSpring) * (omega * omega) - 2.0 * omega * springVelRef.current;
      springVelRef.current += accel * dt;
      let nextSpring = curSpring + springVelRef.current * dt;
      const maxRise = (180 + (1 - MESH_INPUT_DAMPING) * 420) * dt;
      const maxFall = (120 + (1 - MESH_INPUT_DAMPING) * 280) * dt;
      const springDelta = nextSpring - curSpring;
      if (springDelta > maxRise) {
        nextSpring = curSpring + maxRise;
        springVelRef.current = Math.min(springVelRef.current, maxRise / dt);
      } else if (springDelta < -maxFall) {
        nextSpring = curSpring - maxFall;
        springVelRef.current = Math.max(springVelRef.current, -maxFall / dt);
      }
      if (nextSpring < 0.02 && targetInputMbps < 0.02) {
        nextSpring = 0;
        springVelRef.current = 0;
      }
      smoothInputMbpsRef.current = Math.max(0, nextSpring);

      advanceBuffer(tSec, wantFlow);

      const wantRelief = wantFlow ? 1.0 : 0.0;
      idleReliefRef.current +=
        (wantRelief - idleReliefRef.current) * (1 - Math.exp(-dt * (wantFlow ? 5.0 : 3.2)));

      const targetOcean = wantOcean ? 1.0 : 0.0;
      hoverMixRef.current +=
        (targetOcean - hoverMixRef.current) * (1 - Math.exp(-dt * (wantOcean ? 5.2 : 4.6)));
      if (!wantOcean && hoverMixRef.current < 0.01) hoverMixRef.current = 0;

      const sm = pool.smoothedSamples;
      if (!wantFlow && idleReliefRef.current < 0.03) {
        for (let i = 0; i < SAMPLE_LEN; i++) {
          pool.samples[i] *= 0.86;
          sm[i] *= 0.86;
        }
      }

      let maxBufMbps = 0;
      for (let i = 0; i < SAMPLE_LEN; i++) if (sm[i] > maxBufMbps) maxBufMbps = sm[i];
      if (!wantFlow && idleReliefRef.current < 0.015 && smoothInputMbpsRef.current < 0.015 && maxBufMbps < 0.015) {
        idleReliefRef.current = 0;
        smoothInputMbpsRef.current = 0;
        springVelRef.current = 0;
        pool.samples.fill(0);
        sm.fill(0);
        maxBufMbps = 0;
      }

      const idleR = reduce ? wantRelief : idleReliefRef.current;
      const oceanM = reduce ? 0 : hoverMixRef.current;
      const capMbps = s.capBps !== null ? (s.capBps * 8) / 1e6 : null;

      const phase = tSec * SAMPLE_HZ - lastSampleRef.current;
      const invZSpan = rCount / (Z_FAR - Z_NEAR);
      const t049 = tSec * 0.49;
      const t033 = tSec * 0.33;
      const t021 = tSec * 0.21;
      const jigScale = reduce ? 0 : 1;
      const hasCursorBump = !s.compact && !wantFlow && pointerRef.current.active;
      const cursorU = hasCursorBump ? clamp(pointerRef.current.x / w, 0, 1) : 0.5;

      // -----------------------------------------------------------------------
      // PASS 1: 1D Column Precomputation (tuned artifact-free physics)
      // -----------------------------------------------------------------------
      for (let c = 0; c <= cCount; c++) {
        const u = pool.colU[c];
        const uClamp = u < 0 ? 0 : u > 1 ? 1 : u;

        const ix = clamp(SAMPLE_LEN - (VISIBLE_SPREAD + 2) + uClamp * VISIBLE_SPREAD + phase, 0, SAMPLE_LEN - 1);
        const idx0 = ix | 0;
        const idx1 = idx0 < SAMPLE_LEN - 1 ? idx0 + 1 : idx0;
        const frac = ix - idx0;

        let spd = (sm[idx0] + (sm[idx1] - sm[idx0]) * frac) * idleR;
        if (capMbps !== null && spd > capMbps) {
          spd = capMbps + Math.tanh((spd - capMbps) / Math.max(1, capMbps * 0.16)) * Math.max(0.15, capMbps * 0.025);
        }
        if (spd < 0) spd = 0;

        // Smooth ease-in/ease-out leading-edge taper prevents triangular entry spikes
        const entryTaper =
          smoothstep(-0.04, -0.04 + MESH_EDGE_TAPER, u) *
          (1 - 0.18 * smoothstep(1.0 - MESH_EDGE_TAPER * 0.45, 1.38, u));
        let activeNorm: number;
        if (tuning.scaleMode === "soft-log") {
          const k = 48;
          const refMbps = Math.max(80, tuning.anchorCeilingMBps * 8);
          activeNorm = Math.min(
            1.08,
            (Math.log1p(spd / k) / Math.log1p(refMbps / k)) * 0.88 * tuning.verticalGain * entryTaper,
          );
        } else {
          const refMbps = Math.max(40, tuning.anchorCeilingMBps * 8);
          const ratio = spd / refMbps;
          const scaled =
            ratio <= 1
              ? Math.pow(ratio, 0.82) * 0.82
              : 0.82 + 0.22 * Math.tanh((ratio - 1) * 1.15);
          activeNorm = Math.min(1.08, scaled * tuning.verticalGain * entryTaper);
        }
        const dCur = hasCursorBump ? (u - cursorU) * 4.2 : 0;
        const cursorSwell = hasCursorBump ? 0.065 * Math.exp(-(dCur * dCur)) : 0;
        const oceanNorm =
          oceanM *
          (0.09 +
            0.052 * Math.sin(u * 4.4 + t049 * 1.1) +
            0.030 * Math.cos(u * 7.6 - t033 * 1.2) +
            cursorSwell) *
          entryTaper;
        const a = Math.max(activeNorm, oceanNorm);

        const twist = u * 11 + t049;
        const sinTw = Math.sin(twist);
        const cosTw = Math.cos(twist);
        const crest = 0.48 + 0.18 * sinTw + 0.075 * Math.sin(u * 19 - t033);

        pool.colSpeed[c] = spd;
        pool.colA[c] = a;
        pool.colCrest[c] = crest;
        pool.colCosTwist[c] = (8 + 4 * cosTw) * tuning.narrowness;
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
      // PASS 2: 2D Height Field + 2D Spatial Blur + Slope Clamp + Unified Surface Grid
      // -----------------------------------------------------------------------
      const wAmpX = w * 0.022;
      const speedDrive = clamp(Math.max(maxBufMbps, smoothInputMbpsRef.current) / 12, 0, 1) * idleR;
      const rippleScale = reduce ? 0 : Math.max(0.55 * oceanM, speedDrive) * MESH_HARMONIC_RIPPLE * jigScale;
      const rAmpA = 0.036 * rippleScale;
      const rAmpB = 0.020 * rippleScale;
      const hA = pool.heightA;
      const hB = pool.heightB;

      for (let r = 0; r <= rCount; r++) {
        const rowOff = r * stride;
        const z = pool.rowZ[r];
        const s5z = pool.rowSin5z[r], c5z = pool.rowCos5z[r];
        const s24z = pool.rowSin24z[r], c24z = pool.rowCos24z[r];
        const s3z = pool.rowSin3z[r], c3z = pool.rowCos3z[r];
        const s31z = pool.rowSin31z[r], c31z = pool.rowCos31z[r];

        for (let c = 0; c <= cCount; c++) {
          const dz = z - pool.colCrest[c];
          const sin5zTw = s5z * pool.colCosTwistRaw[c] + c5z * pool.colSinTwist[c];
          const warp = dz * (1 + 0.34 * sin5zTw);
          const rawRidge = Math.exp(-(warp * warp) * pool.colCosTwist[c]);
          const profile = 0.025 + 0.975 * Math.pow(clamp(rawRidge, 0, 1), tuning.sharpness);
          const sin8 = pool.colSin8u[c] * c24z + pool.colCos8u[c] * s24z;
          const cos3 = c3z * pool.colCos4u[c] + s3z * pool.colSin4u[c];
          const sin15 = pool.colSin15u[c] * c31z - pool.colCos15u[c] * s31z;
          hA[rowOff + c] = MESH_WAVE_AMP * pool.colA[c] * profile - (rAmpA * sin8 * cos3 + rAmpB * sin15);
        }
      }

      // Tunable 2D separable [0.25, 0.50, 0.25] spatial blur
      const blurPasses = tuning.sharpness >= 1.25 ? 2 : 3;
      for (let p = 0; p < blurPasses; p++) {
        for (let r = 0; r <= rCount; r++) {
          const ro = r * stride;
          hB[ro] = hA[ro] * 0.75 + hA[ro + 1] * 0.25;
          for (let c = 1; c < cCount; c++) {
            hB[ro + c] = hA[ro + c - 1] * 0.25 + hA[ro + c] * 0.50 + hA[ro + c + 1] * 0.25;
          }
          hB[ro + cCount] = hA[ro + cCount - 1] * 0.25 + hA[ro + cCount] * 0.75;
        }
        for (let c = 0; c <= cCount; c++) {
          hA[c] = hB[c] * 0.75 + hB[stride + c] * 0.25;
          for (let r = 1; r < rCount; r++) {
            hA[r * stride + c] =
              hB[(r - 1) * stride + c] * 0.25 + hB[r * stride + c] * 0.50 + hB[(r + 1) * stride + c] * 0.25;
          }
          hA[rCount * stride + c] = hB[(rCount - 1) * stride + c] * 0.25 + hB[rCount * stride + c] * 0.75;
        }
      }

      // Bidirectional horizontal max-slope clamp (anti-finger)
      const maxSlope = MESH_MAX_SLOPE * Math.max(1, tuning.sharpness * 0.95);
      for (let r = 0; r <= rCount; r++) {
        const ro = r * stride;
        for (let c = 1; c <= cCount; c++) {
          const prev = hA[ro + c - 1];
          const cur = hA[ro + c];
          if (cur - prev > maxSlope) hA[ro + c] = prev + maxSlope;
          else if (prev - cur > maxSlope) hA[ro + c] = prev - maxSlope;
        }
        for (let c = cCount - 1; c >= 0; c--) {
          const next = hA[ro + c + 1];
          const cur = hA[ro + c];
          if (cur - next > maxSlope) hA[ro + c] = next + maxSlope;
          else if (next - cur > maxSlope) hA[ro + c] = next - maxSlope;
        }
      }

      // Unified midpoint-Bezier surface grid stored in pool.px / pool.py
      const projX = pool.projX;
      const projY = pool.projY;
      const pxs = pool.px;
      const pys = pool.py;

      for (let r = 0; r <= rCount; r++) {
        const ro = r * stride;
        const shX = pool.rowShiftX[r];
        const shY = pool.rowShiftY[r];
        const s6z = pool.rowSin6z[r];
        const c6z = pool.rowCos6z[r];
        for (let c = 0; c <= cCount; c++) {
          const idx = ro + c;
          const sin6 = s6z * pool.colCosTwistRaw[c] + c6z * pool.colSinTwist[c];
          projX[idx] = pool.colBaseX[c] + shX + wAmpX * pool.colA[c] * sin6;
          projY[idx] = pool.colBaseY[c] + shY - h * hA[idx];
        }
        pxs[ro] = projX[ro];
        pys[ro] = projY[ro];
        for (let c = 1; c < cCount; c++) {
          const idx = ro + c;
          pxs[idx] = 0.25 * projX[idx - 1] + 0.50 * projX[idx] + 0.25 * projX[idx + 1];
          pys[idx] = 0.25 * projY[idx - 1] + 0.50 * projY[idx] + 0.25 * projY[idx + 1];
        }
        pxs[ro + cCount] = projX[ro + cCount];
        pys[ro + cCount] = projY[ro + cCount];
      }

      // -----------------------------------------------------------------------
      // PASS 3: Strict Back-to-Front Per-Row Painter Occlusion (Unified Surface Grid)
      // -----------------------------------------------------------------------
      ctx.clearRect(0, 0, w, h);
      ctx.lineJoin = "round";
      ctx.lineCap = "round";

      const wireGrad = cached.wireGrad!;
      const minVisX = -14;
      const maxVisX = w + 14;
      const bottomY = h + 4;

      for (let r = 0; r <= rCount; r++) {
        const ro = r * stride;
        const mist = pool.rowMist[r];

        if (r > 0) {
          const po = (r - 1) * stride;
          ctx.beginPath();
          for (let c = 0; c <= cCount; c += 2) {
            const x0 = pxs[po + c];
            const x1 = pxs[ro + c];
            if ((x0 < minVisX && x1 < minVisX) || (x0 > maxVisX && x1 > maxVisX)) continue;
            ctx.moveTo(x0, pys[po + c]);
            ctx.lineTo(x1, pys[ro + c]);
          }
          ctx.globalAlpha = MESH_RIB_OPACITY * mist;
          ctx.strokeStyle = wireGrad;
          ctx.lineWidth = s.compact ? 0.65 : 0.8;
          ctx.stroke();
          ctx.globalAlpha = 1;
        }

        // Solid opaque ridge polygon down to canvas bottom so background never bleeds through
        ctx.beginPath();
        ctx.moveTo(pxs[ro], pys[ro]);
        for (let c = 1; c <= cCount; c++) ctx.lineTo(pxs[ro + c], pys[ro + c]);
        ctx.lineTo(pxs[ro + cCount], bottomY);
        ctx.lineTo(pxs[ro], bottomY);
        ctx.closePath();
        ctx.fillStyle = pool.rowFillAero[r];
        ctx.fill();

        // Bright top rim from exact same unified surface grid
        ctx.beginPath();
        ctx.moveTo(pxs[ro], pys[ro]);
        for (let c = 1; c <= cCount; c++) ctx.lineTo(pxs[ro + c], pys[ro + c]);
        ctx.strokeStyle = wireGrad;
        ctx.globalAlpha = 0.84 * mist;
        ctx.lineWidth = s.compact ? 0.78 : 0.95;
        ctx.stroke();
        ctx.globalAlpha = 1;
      }

      // -----------------------------------------------------------------------
      // PASS 4: Soft Top Atmospheric Horizon Mist Veil (zero CSS mask overhead)
      // -----------------------------------------------------------------------
      if (!s.compact && cached.horizonVeilGrad) {
        ctx.fillStyle = cached.horizonVeilGrad;
        ctx.fillRect(0, 0, w, h * 0.40);
      }

      if (!s.compact) {
        // ---------------------------------------------------------------------
        // PASS 5: O(1) Localized 1-Cell Curved '+' Reticle & Tooltip
        // ---------------------------------------------------------------------
        resolveHoverVertex(w, h, rCount, cCount, s.compact);

        const sel = selectionRef.current;
        if (sel.row !== -1 && sel.col !== -1) {
          const r = sel.row;
          const c = sel.col;
          const idx = r * stride + c;
          const vx = pxs[idx];
          const vy = pys[idx];
          const isReal = sel.isReal;

          ctx.save();
          ctx.beginPath();
          ctx.arc(vx, vy, isReal ? 13 : 10, 0, Math.PI * 2);
          ctx.fillStyle = isReal ? "rgba(216, 255, 250, 0.24)" : "rgba(216, 255, 255, 0.16)";
          ctx.fill();

          ctx.lineCap = "round";
          ctx.lineWidth = isReal ? 2.0 : 1.55;
          ctx.strokeStyle = isReal ? "rgba(255, 255, 255, 0.94)" : "rgba(224, 252, 255, 0.78)";
          ctx.beginPath();
          if (c > 0 && c < cCount) {
            ctx.moveTo((pxs[idx - 1] + vx) * 0.5, (pys[idx - 1] + vy) * 0.5);
            ctx.quadraticCurveTo(vx, vy, (vx + pxs[idx + 1]) * 0.5, (vy + pys[idx + 1]) * 0.5);
          }
          if (r > 0 && r < rCount) {
            ctx.moveTo((pxs[idx - stride] + vx) * 0.5, (pys[idx - stride] + vy) * 0.5);
            ctx.quadraticCurveTo(vx, vy, (vx + pxs[idx + stride]) * 0.5, (vy + pys[idx + stride]) * 0.5);
          }
          ctx.stroke();

          const nodeX = c > 0 && c < cCount ? 0.125 * pxs[idx - 1] + 0.75 * vx + 0.125 * pxs[idx + 1] : vx;
          const nodeY = c > 0 && c < cCount ? 0.125 * pys[idx - 1] + 0.75 * vy + 0.125 * pys[idx + 1] : vy;

          ctx.beginPath();
          ctx.arc(nodeX, nodeY, isReal ? 5.6 : 4.6, 0, Math.PI * 2);
          ctx.strokeStyle = isReal ? "rgba(164, 255, 244, 0.88)" : "rgba(255, 255, 255, 0.56)";
          ctx.lineWidth = 1.3;
          ctx.stroke();

          ctx.beginPath();
          ctx.arc(nodeX, nodeY, isReal ? 3.3 : 2.6, 0, Math.PI * 2);
          ctx.fillStyle = "#ffffff";
          ctx.fill();
          ctx.restore();

          const tipEl = tipElRef.current;
          if (tipEl) {
            const realMbps = pool.colSpeed[c];
            const dispMbps = isReal ? realMbps : getDerivedOffCrestSpeed(realMbps, r, c, pool.colCrestRow[c]);
            const uClamped = clamp(pool.colU[c], 0, 1);
            const ageSec = Math.max(0, (1 - uClamped) * WINDOW_SECONDS);
            const live = ageSec < 0.35;
            const source = dispMbps < 0.05 ? "Idle" : live ? "Live" : isReal ? "Real crest" : "Mesh est.";

            if (tipSpeedRef.current) {
              tipSpeedRef.current.textContent = `${source === "Mesh est." ? "~" : ""}${(source === "Idle" ? 0 : dispMbps).toFixed(1)} Mbps`;
            }
            if (tipAgeRef.current) tipAgeRef.current.textContent = live ? "Now" : `-${ageSec.toFixed(1)}s`;
            if (tipSourceRef.current) tipSourceRef.current.textContent = source;
            if (tipDotRef.current) {
              tipDotRef.current.style.background =
                source === "Idle" ? "#64748B" : source === "Live" ? "#10B981" : source === "Real crest" ? "#19A7CE" : "#818CF8";
            }

            let tx = clamp(vx, 78, w - 78);
            let ty = clamp(vy - 10, 56, h - 10);
            if (tx < 236 && ty < 118) {
              if (vy < 90) tx = 248;
              else ty = 122;
            }
            if (tx > w - 175 && ty < 116) {
              ty = Math.min(h - 10, Math.max(ty, 118));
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
        !hoveredRef.current;

      if (!document.hidden && !blurred && !settledIdle) {
        raf = requestAnimationFrame(frame);
      }
    };

    const wake = () => {
      if (!raf && !document.hidden && !blurred && document.hasFocus()) {
        lastNow = performance.now();
        lastDrawNow = 0;
        raf = requestAnimationFrame(frame);
      }
    };
    wakeRef.current = wake;

    const pauseRaf = () => {
      if (raf) {
        cancelAnimationFrame(raf);
        raf = 0;
      }
    };

    const onVisibilityChange = () => (document.hidden ? pauseRaf() : wake());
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
    wakeRef.current();
  }, [effectiveActive, effectiveBps, box.w, box.h, compact, capBps, speedUnit, samples, meshTuning]);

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
        kbd.col = Math.round(cols * 0.56);
      } else {
        kbd.col = clamp(kbd.col + (e.key === "ArrowLeft" ? -1 : 1), 1, cols - 1);
      }
      kbd.isReal = true;
      kbd.row = pool.colCrestRow[kbd.col];
    } else if (e.key === "ArrowUp" || e.key === "ArrowDown") {
      e.preventDefault();
      pointerRef.current.active = false;
      if (!kbd.active) {
        kbd.active = true;
        kbd.col = Math.round(cols * 0.56);
        kbd.row = pool.colCrestRow[kbd.col];
      }
      kbd.row = clamp(kbd.row + (e.key === "ArrowUp" ? -1 : 1), 3, rows - 2);
      kbd.isReal = kbd.row === pool.colCrestRow[kbd.col];
    } else if (e.key === "Escape") {
      kbd.active = false;
    }
    wakeRef.current();
  }

  const pingTone =
    !pingOn || lastPingMs === null ? "off" : lastPingMs < 50 ? "good" : lastPingMs <= 100 ? "warn" : "bad";
  const showTestSpeedPill =
    !compact && (testing || testResultAvg !== null || testResultPeak !== null || (!effectiveActive && effectiveBps < 50_000));

  return (
    <div
      ref={containerRef}
      className={"wave-stage" + (effectiveActive ? " is-active" : " is-idle")}
      data-active={effectiveActive}
      data-preset="aero-quad-mesh"
      data-resolution={compact ? "low" : "ultra"}
      onMouseEnter={() => {
        hoveredRef.current = true;
        wakeRef.current();
      }}
      onMouseMove={(e) => {
        if (compact) return;
        const rect = containerRef.current?.getBoundingClientRect();
        if (!rect) return;
        if ((e.target as Element | null)?.closest(".telemetry-top-right")) {
          pointerRef.current.active = false;
          wakeRef.current();
          return;
        }
        hoveredRef.current = true;
        pointerRef.current.active = true;
        pointerRef.current.x = e.clientX - rect.left;
        pointerRef.current.y = e.clientY - rect.top;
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
        aria-label={compact ? undefined : "3D bandwidth wireframe mesh. Hover or use arrow keys to inspect real crest and grid intersections."}
        onKeyDown={handleCanvasKeyDown}
      />

      {!compact && (
        <div className="telemetry-controls-layer">
          <div className="telemetry-top-right">
            <AnimatePresence>
              {!testing && testResultPeak !== null && testResultPeak > 0 && (
                <motion.div
                  className="telemetry-peak-pill"
                  initial={{ opacity: 0, scale: 0.92 }}
                  animate={{ opacity: 1, scale: 1 }}
                  exit={{ opacity: 0, scale: 0.94 }}
                  transition={{ duration: 0.25 }}
                >
                  Peak {formatSpeedValue(testResultPeak, speedUnit)} {speedUnitLabel(speedUnit)}
                </motion.div>
              )}
            </AnimatePresence>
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
                          Testing… {formatSpeedValue(testBps, speedUnit)} {speedUnitLabel(speedUnit)}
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
                    <>
                      <motion.div
                        className="speedtest-result-chip"
                        title={
                          testResultPeak !== null
                            ? `Avg (start to end): ${formatSpeedValue(testResultAvg ?? testResultPeak, speedUnit)} ${speedUnitLabel(speedUnit)} · Peak: ${formatSpeedValue(testResultPeak, speedUnit)} ${speedUnitLabel(speedUnit)}`
                            : undefined
                        }
                        initial={{ scale: 0.92, opacity: 0 }}
                        animate={{ scale: 1, opacity: 1 }}
                        exit={{ scale: 0.95, opacity: 0 }}
                      >
                        <Gauge size={12} />
                        Avg {formatSpeedValue(testResultAvg ?? testResultPeak ?? 0, speedUnit)} {speedUnitLabel(speedUnit)}
                      </motion.div>
                      <JellyGlassButton className="speedtest-pill" onClick={onStartSpeedTest}>
                        <span>Retest</span>
                      </JellyGlassButton>
                    </>
                  ) : (
                    <JellyGlassButton className="speedtest-pill" onClick={onStartSpeedTest}>
                      <Gauge size={12} />
                      <span>Test Speed</span>
                    </JellyGlassButton>
                  )}
                </motion.div>
              )}
            </AnimatePresence>

            <JellyGlassButton
              className={"telemetry-ping-btn" + (pingOn ? " is-active" : "")}
              aria-pressed={pingOn}
              title={pingTitle}
              onClick={onTogglePing}
            >
              <span className={`telemetry-ping-dot is-${pingTone}`} />
              <Activity size={12} />
              <span>{pingOn ? (lastPingMs !== null ? `${lastPingMs} ms` : "Ping…") : "Ping"}</span>
            </JellyGlassButton>
          </div>

          <div ref={tipElRef} className="vertex-tip" role="status" aria-live="polite">
            <div className="vtip-main">
              <span ref={tipSpeedRef} className="vtip-speed">0.0 Mbps</span>
              <span className="vtip-sep">&middot;</span>
              <span ref={tipAgeRef} className="vtip-age">Now</span>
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
