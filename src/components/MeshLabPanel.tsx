import { useEffect, useRef, useState } from "react";
import { Check, ChevronDown, Copy, RotateCcw, Sliders } from "lucide-react";
import {
  DEFAULT_MESH_LAB_SETTINGS,
  type MeshLabSettings,
  type MeshScaleMode,
} from "./fieldSettings";
import { JellyGlassButton } from "./JellyGlassButton";

export type MeshSpeedPreset = "live" | "burst" | number;

const SPEED_PRESETS: readonly { id: MeshSpeedPreset; label: string }[] = [
  { id: "live", label: "Live Demo" },
  { id: 2.5, label: "2.5" },
  { id: 10, label: "10" },
  { id: 20, label: "20" },
  { id: 30, label: "30" },
  { id: 60, label: "60" },
  { id: 100, label: "100 MB/s" },
  { id: "burst", label: "Burst / Mixed" },
];

export interface MeshLabPanelProps {
  settings: MeshLabSettings;
  onChange: (next: MeshLabSettings) => void;
  speedPreset: MeshSpeedPreset;
  onSpeedPresetChange: (preset: MeshSpeedPreset) => void;
  liveRateBps: number;
}

export function MeshLabPanel({
  settings,
  onChange,
  speedPreset,
  onSpeedPresetChange,
  liveRateBps,
}: MeshLabPanelProps) {
  const [open, setOpen] = useState(false);
  const [copied, setCopied] = useState(false);
  const copyTimerRef = useRef<number>();

  useEffect(() => {
    return () => window.clearTimeout(copyTimerRef.current);
  }, []);

  const currentMBps =
    typeof speedPreset === "number"
      ? speedPreset
      : Math.max(0, liveRateBps / 1e6);

  function update<K extends keyof MeshLabSettings>(
    key: K,
    value: MeshLabSettings[K],
  ) {
    onChange({ ...settings, [key]: value });
  }

  async function handleCopy() {
    const payload = JSON.stringify(
      {
        narrowness: Number(settings.narrowness.toFixed(2)),
        sharpness: Number(settings.sharpness.toFixed(2)),
        scaleMode: settings.scaleMode,
        anchorCeilingMBps: Math.round(settings.anchorCeilingMBps),
        verticalGain: Number(settings.verticalGain.toFixed(2)),
        flowSpeed: Number(settings.flowSpeed.toFixed(2)),
      },
      null,
      2,
    );
    try {
      await navigator.clipboard.writeText(payload);
    } catch {
      // Clipboard may be unavailable in restricted contexts
    }
    setCopied(true);
    window.clearTimeout(copyTimerRef.current);
    copyTimerRef.current = window.setTimeout(() => setCopied(false), 1600);
  }

  function handleReset() {
    onChange({ ...DEFAULT_MESH_LAB_SETTINGS });
    onSpeedPresetChange("live");
  }

  const speedLabel =
    speedPreset === "live"
      ? `Live (${currentMBps.toFixed(1)} MB/s)`
      : speedPreset === "burst"
        ? `Burst (${currentMBps.toFixed(1)} MB/s)`
        : `${speedPreset.toFixed(speedPreset % 1 === 0 ? 0 : 1)} MB/s`;

  return (
    <section className="mesh-lab glass" aria-label="3D Mesh Lab">
      <button
        type="button"
        className="mesh-lab-head"
        aria-expanded={open}
        onClick={() => setOpen((v) => !v)}
      >
        <span className="mesh-lab-title">
          <Sliders size={13} aria-hidden="true" />
          <strong>3D Mesh Lab</strong>
        </span>
        <span className="mesh-lab-summary">
          W {settings.narrowness.toFixed(2)} · S {settings.sharpness.toFixed(2)} ·{" "}
          {settings.scaleMode === "anchored" ? "Anchored" : "Soft Log"}{" "}
          {Math.round(settings.anchorCeilingMBps)} MB/s · {speedLabel}
        </span>
        <ChevronDown
          size={14}
          className={"mesh-lab-chevron" + (open ? " is-open" : "")}
          aria-hidden="true"
        />
      </button>

      <div
        className={"smooth-reveal-row" + (open ? " is-open" : "")}
        aria-hidden={!open}
      >
        <div className="smooth-reveal-inner">
          <div className="mesh-lab-body">
            <div className="mesh-lab-block">
              <div className="mesh-lab-row-head">
                <span>Speed Override</span>
                <code>{speedLabel}</code>
              </div>
              <div className="mesh-lab-presets" role="group" aria-label="Speed presets">
                {SPEED_PRESETS.map((preset) => {
                  const active = speedPreset === preset.id;
                  return (
                    <button
                      key={String(preset.id)}
                      type="button"
                      className={"mesh-lab-pill" + (active ? " is-active" : "")}
                      aria-pressed={active}
                      onClick={() => onSpeedPresetChange(preset.id)}
                    >
                      {preset.label}
                    </button>
                  );
                })}
              </div>
              <label className="mesh-lab-slider">
                <span>Manual Speed (0–120 MB/s)</span>
                <code>{currentMBps.toFixed(1)} MB/s</code>
                <input
                  type="range"
                  min={0}
                  max={120}
                  step={0.5}
                  value={Math.min(120, Math.max(0, currentMBps))}
                  onChange={(e) => onSpeedPresetChange(Number(e.target.value))}
                />
              </label>
            </div>

            <div className="mesh-lab-grid">
              <label className="mesh-lab-slider">
                <span>Peak Width / Narrowness</span>
                <code>{settings.narrowness.toFixed(2)}</code>
                <input
                  type="range"
                  min={0.8}
                  max={4.2}
                  step={0.05}
                  value={settings.narrowness}
                  onChange={(e) => update("narrowness", Number(e.target.value))}
                />
              </label>

              <label className="mesh-lab-slider">
                <span>Peak Sharpness / Exponent</span>
                <code>{settings.sharpness.toFixed(2)}</code>
                <input
                  type="range"
                  min={0.8}
                  max={2.6}
                  step={0.05}
                  value={settings.sharpness}
                  onChange={(e) => update("sharpness", Number(e.target.value))}
                />
              </label>

              <label className="mesh-lab-slider">
                <span>Vertical Gain</span>
                <code>{settings.verticalGain.toFixed(2)}x</code>
                <input
                  type="range"
                  min={0.45}
                  max={1.5}
                  step={0.05}
                  value={settings.verticalGain}
                  onChange={(e) =>
                    update("verticalGain", Number(e.target.value))
                  }
                />
              </label>

              <label className="mesh-lab-slider">
                <span>Scroll / Wave Speed</span>
                <code>{settings.flowSpeed.toFixed(2)}</code>
                <input
                  type="range"
                  min={0.5}
                  max={3.2}
                  step={0.05}
                  value={settings.flowSpeed}
                  onChange={(e) => update("flowSpeed", Number(e.target.value))}
                />
              </label>

              <div className="mesh-lab-curve-cell">
                <div className="mesh-lab-row-head">
                  <span>Scale Curve</span>
                  <div className="mesh-lab-mode-toggle" role="group" aria-label="Scale curve mode">
                    {(["anchored", "soft-log"] as const satisfies readonly MeshScaleMode[]).map(
                      (mode) => (
                        <button
                          key={mode}
                          type="button"
                          className={
                            "mesh-lab-pill" +
                            (settings.scaleMode === mode ? " is-active" : "")
                          }
                          aria-pressed={settings.scaleMode === mode}
                          onClick={() => update("scaleMode", mode)}
                        >
                          {mode === "anchored" ? "Anchored" : "Soft Log"}
                        </button>
                      ),
                    )}
                  </div>
                </div>
                <label className="mesh-lab-slider">
                  <span>Anchor Ceiling MB/s</span>
                  <code>{Math.round(settings.anchorCeilingMBps)} MB/s</code>
                  <input
                    type="range"
                    min={20}
                    max={120}
                    step={5}
                    value={settings.anchorCeilingMBps}
                    onChange={(e) =>
                      update("anchorCeilingMBps", Number(e.target.value))
                    }
                  />
                </label>
              </div>
            </div>

            <div className="mesh-lab-actions">
              <JellyGlassButton type="button" onClick={() => void handleCopy()}>
                {copied ? <Check size={13} /> : <Copy size={13} />}
                <span>{copied ? "Copied" : "Copy Values"}</span>
              </JellyGlassButton>
              <JellyGlassButton type="button" onClick={handleReset}>
                <RotateCcw size={13} />
                <span>Reset Defaults</span>
              </JellyGlassButton>
            </div>
          </div>
        </div>
      </div>
    </section>
  );
}
