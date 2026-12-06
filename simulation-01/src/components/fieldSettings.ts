export const SPEED_TEST_MS = 20_000;
export const CAP_PRESETS_BPS: readonly (number | null)[] = [
  null, 5_000_000, 10_000_000, 15_000_000, 22_000_000,
];

export function clamp(v: number, lo: number, hi: number): number {
  return v < lo ? lo : v > hi ? hi : v;
}
