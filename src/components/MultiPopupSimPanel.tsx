import { useState } from "react";
import {
  CheckCircle2,
  ChevronDown,
  Layers,
  Palette,
  Plus,
  Sparkles,
} from "lucide-react";
import type { Desk } from "../useDesk";
import { JellyGlassButton } from "./JellyGlassButton";

export type ThemeId = "aero" | "glacier" | "meadow" | "midnight";

const THEMES: readonly { id: ThemeId; label: string }[] = [
  { id: "aero", label: "Aero" },
  { id: "glacier", label: "Glacier" },
  { id: "meadow", label: "Meadow" },
  { id: "midnight", label: "Midnight" },
];

export interface MultiPopupSimPanelProps {
  d: Desk;
  popupCount: number;
  theme: ThemeId;
  onThemeChange: (next: ThemeId) => void;
}

export function MultiPopupSimPanel({
  d,
  popupCount,
  theme,
  onThemeChange,
}: MultiPopupSimPanelProps) {
  const [open, setOpen] = useState(false);

  return (
    <section
      className="mesh-lab popup-sim-panel glass"
      aria-label="Multi-Download Popup Simulation"
    >
      <button
        type="button"
        className="mesh-lab-head"
        aria-expanded={open}
        onClick={() => setOpen((v) => !v)}
      >
        <span className="mesh-lab-title">
          <Layers size={13} aria-hidden="true" />
          <strong>Multi-Download Popup</strong>
        </span>
        <span className="mesh-lab-summary">
          {d.popupOpen && popupCount > 0
            ? `${popupCount} ${popupCount === 1 ? "card" : "cards"} stacked`
            : "Popup closed"}{" "}
          · Theme: {THEMES.find((t) => t.id === theme)?.label ?? "Aero"}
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
          <div className="popup-sim-body">
            <div
              className="popup-sim-actions"
              role="group"
              aria-label="Multi-download popup controls"
            >
              <JellyGlassButton
                type="button"
                className="popup-sim-btn"
                onClick={() => d.simOpenSinglePopup()}
              >
                <Sparkles size={12} aria-hidden="true" />
                <span>Open 1-File Popup</span>
              </JellyGlassButton>
              <JellyGlassButton
                type="button"
                className="popup-sim-btn"
                onClick={() => d.simAddPopupDownload()}
              >
                <Plus size={12} aria-hidden="true" />
                <span>Add 2nd Download</span>
              </JellyGlassButton>
              <JellyGlassButton
                type="button"
                className="popup-sim-btn"
                onClick={() => d.simAddPopupDownload()}
              >
                <Plus size={12} aria-hidden="true" />
                <span>Add 3rd Download</span>
              </JellyGlassButton>
              <JellyGlassButton
                type="button"
                className="popup-sim-btn"
                disabled={popupCount === 0}
                onClick={() => d.simFinishFirstPopupDownload()}
              >
                <CheckCircle2 size={12} aria-hidden="true" />
                <span>Finish / Remove 1st</span>
              </JellyGlassButton>
            </div>

            <div className="popup-sim-theme-row">
              <span className="popup-sim-theme-label">
                <Palette size={12} aria-hidden="true" />
                <span>Theme</span>
              </span>
              <div
                className="mesh-lab-presets"
                role="group"
                aria-label="SignalField theme presets"
              >
                {THEMES.map((preset) => {
                  const active = theme === preset.id;
                  return (
                    <button
                      key={preset.id}
                      type="button"
                      className={"mesh-lab-pill" + (active ? " is-active" : "")}
                      aria-pressed={active}
                      onClick={() => onThemeChange(preset.id)}
                    >
                      {preset.label}
                    </button>
                  );
                })}
              </div>
            </div>
          </div>
        </div>
      </div>
    </section>
  );
}
