export const SPEED_TEST_MS = 20_000;
export const CAP_PRESETS_BPS: readonly (number | null)[] = [
  null, 5_000_000, 10_000_000, 15_000_000, 22_000_000,
];

export type MeshScaleMode = "anchored" | "soft-log";

export interface MeshLabSettings {
  narrowness: number;
  sharpness: number;
  scaleMode: MeshScaleMode;
  anchorCeilingMBps: number;
  verticalGain: number;
  flowSpeed: number;
}

export const DEFAULT_MESH_LAB_SETTINGS: MeshLabSettings = {
  narrowness: 2.35,
  sharpness: 1.45,
  scaleMode: "anchored",
  anchorCeilingMBps: 50,
  verticalGain: 1.0,
  flowSpeed: 1.55,
};

export const MESH_WAVE_AMP = 0.65;
export const MESH_TOP_MARGIN_RATIO = 0.095;
export const MESH_AMPLITUDE_SOFT_CAP = 1.05;

export function clamp(v: number, lo: number, hi: number): number {
  return v < lo ? lo : v > hi ? hi : v;
}

/**
 * C1-smooth asymptotic soft ceiling: linear identity below `limit * kneeStart`,
 * smoothly approaching (without ever reaching or flat-clipping) `limit`.
 */
export function softCeiling(value: number, limit: number, kneeStart = 0.72): number {
  if (!Number.isFinite(value) || value <= 0 || !Number.isFinite(limit) || limit <= 0) {
    return 0;
  }
  const start = limit * clamp(kneeStart, 0.1, 0.98);
  if (value <= start) return value;
  const headroom = limit - start;
  return start + headroom * Math.tanh((value - start) / headroom);
}

/**
 * Strictly speed-driven normalized wave amplitude before harmonic crest shaping
 * and entry tapering: 0 at 0 Mbps, monotonic across speeds, soft-capped below 1.05.
 */
export function computeMeshAmplitudeNorm(
  speedMbps: number,
  settings: MeshLabSettings = DEFAULT_MESH_LAB_SETTINGS,
): number {
  if (!Number.isFinite(speedMbps) || speedMbps <= 0) return 0;
  let scaled: number;
  if (settings.scaleMode === "soft-log") {
    const k = 48;
    const refMbps = Math.max(80, settings.anchorCeilingMBps * 8);
    scaled = (Math.log1p(speedMbps / k) / Math.log1p(refMbps / k)) * 0.90;
  } else {
    const refMbps = Math.max(40, settings.anchorCeilingMBps * 8);
    const ratio = speedMbps / refMbps;
    scaled =
      ratio <= 1
        ? Math.pow(ratio, 0.80) * 0.84
        : 0.84 + 0.22 * Math.tanh((ratio - 1) * 1.15);
  }
  return softCeiling(scaled * settings.verticalGain, MESH_AMPLITUDE_SOFT_CAP, 0.72);
}
