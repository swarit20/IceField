import test from "node:test";
import assert from "node:assert/strict";
import {
  computeMeshAmplitudeNorm,
  DEFAULT_MESH_LAB_SETTINGS,
  MESH_AMPLITUDE_SOFT_CAP,
  MESH_TOP_MARGIN_RATIO,
  MESH_WAVE_AMP,
  softCeiling,
} from "../src/components/fieldSettings.ts";

test("3D mesh amplitude stays flat at 0 B/s and rises monotonically with speed", () => {
  assert.equal(computeMeshAmplitudeNorm(0), 0);
  assert.equal(computeMeshAmplitudeNorm(-5), 0);

  const speeds = [5, 16.5, 50, 106.1, 250, 400, 800, 2000];
  const amps = speeds.map((s) => computeMeshAmplitudeNorm(s));
  for (let i = 1; i < amps.length; i++) {
    assert.ok(
      amps[i] > amps[i - 1],
      `expected monotonic rise from ${speeds[i - 1]} to ${speeds[i]} Mbps`,
    );
  }
  assert.ok(MESH_WAVE_AMP >= 0.6 && MESH_WAVE_AMP <= 0.7, "wave amp boosted ~20% above 0.54");
});

test("3D mesh soft ceiling never hard-clips or exceeds top margin even at extreme spikes", () => {
  const highAmp = computeMeshAmplitudeNorm(10_000, {
    ...DEFAULT_MESH_LAB_SETTINGS,
    verticalGain: 1.5,
  });
  assert.ok(highAmp < MESH_AMPLITUDE_SOFT_CAP);
  assert.ok(highAmp > 0.99 * MESH_AMPLITUDE_SOFT_CAP);

  const softLogAmp = computeMeshAmplitudeNorm(10_000, {
    ...DEFAULT_MESH_LAB_SETTINGS,
    scaleMode: "soft-log",
    verticalGain: 1.5,
  });
  assert.ok(softLogAmp < MESH_AMPLITUDE_SOFT_CAP);

  // Check vertex projection stays strictly below MESH_TOP_MARGIN_RATIO from top edge.
  const baseRatio = 0.94 - 0.37 * 0.74; // worst-case near-left high crest baseline
  const maxPeakH = Math.max(0.06, baseRatio - MESH_TOP_MARGIN_RATIO);
  const clamped = softCeiling(MESH_WAVE_AMP * highAmp * 2.0, maxPeakH, 0.74);
  assert.ok(clamped < maxPeakH);
  assert.ok(baseRatio - clamped >= MESH_TOP_MARGIN_RATIO);
});
