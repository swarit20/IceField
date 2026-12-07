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

export function clamp(v: number, lo: number, hi: number): number {
  return v < lo ? lo : v > hi ? hi : v;
}
