# SignalField 3D Mesh Graph Reference Archive

- **Archived:** 2026-12-05
- **App baseline version:** `v0.1.20` (bumped automatically during release build)
- **Archived files:**
  - `SignalField-3D-Mesh-Standalone.html` — self-contained runnable HTML standalone demo
  - `SignalField.3d-reference.tsx` — frozen snapshot of `src/components/SignalField.tsx`
  - `telemetry-graph.3d-reference.css` — frozen snapshot of `src/telemetry-graph.css`

## Key Technical Specs
- **Projection & Camera:** Oblique 3/4 sheet (`U_MIN = -0.38 .. U_MAX = 1.38`, `Z_FAR = 2.65 .. Z_NEAR = -1.25`) with precomputed typed arrays (`px`, `py`, `colBaseX/Y`, `rowShiftX/Y`, `rowMist`, `rowFillAero`).
- **Spline Rendering:** Smooth midpoint `quadraticCurveTo()` curves along every longitudinal row, occlusion strip boundary, and curved transverse ribs (`traceRowForward` / `traceRowBackward`).
- **Palette (Y2K Aero Ocean-Teal):** Wire gradient `#dcfcff → #ffffff → #b8fff3 → #8ef5ff → #eaffff`, top atmospheric horizon mist veil (`horizonVeilGrad`), and depth-shaded ocean-teal occlusion strips (zero `backdrop-filter: blur()` over `<canvas>`).
- **Hover Inspection (`O(1)`):** 24px magnetic snap to single real crest vertices (`colCrestRow`) + column-bounded off-crest lookup (`Real crest` `#19A7CE`, `Mesh est.` `#818CF8`, `Live` `#10B981`, `Idle` `#64748B`), plus `← →` / `↑ ↓` keyboard navigation.
- **Density Presets:** Low (`38×68`, DPR ≤ 1.0), Balanced (`48×84`, DPR ≤ 1.5), Ultra (`60×104`, DPR ≤ 2.0).
- **Bundle Exclusion:** Stored solely under `docs/references/3d-mesh-graph/` (not in `public/`, `dist/`, or `src-tauri/tauri.conf.json` `bundle.resources`), adding `0 KB` to production binaries.
