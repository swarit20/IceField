import { readFileSync } from "node:fs";
import { join, resolve } from "node:path";

export const CHROME_ASSETS_DIR = resolve("store-assets", "chrome");
export const SHOWCASE_DIR = join(CHROME_ASSETS_DIR, "showcase");
export const EXPORTS_DIR = join(CHROME_ASSETS_DIR, "exports");

export const LOGO_URI =
  "data:image/png;base64," +
  readFileSync(join(SHOWCASE_DIR, "sf-logo.png")).toString("base64");

export const BASE_CSS = `
  *, *::before, *::after { box-sizing: border-box; }
  :root {
    --sans: "Segoe UI Variable", "Segoe UI", Inter, system-ui, -apple-system, sans-serif;
    --mono: "Cascadia Mono", "JetBrains Mono", Consolas, monospace;
    --ink: #162328;
    --ink-soft: #436270;
    --ocean-dark: #2f6b80;
    --ocean-light: #59a9bf;
    --lime: #b8e37b;
  }
  html, body {
    margin: 0;
    padding: 0;
    font: 13px/1.42 var(--sans);
    color: var(--ink);
    -webkit-font-smoothing: antialiased;
  }
  .aero-backdrop {
    background:
      radial-gradient(ellipse at 90% 90%, rgba(184, 227, 123, 0.36) 0%, transparent 56%),
      radial-gradient(ellipse at 12% 10%, rgba(144, 218, 240, 0.44) 0%, transparent 52%),
      linear-gradient(150deg, #eaf6fa 0%, #f3fbfd 48%, #d6eef4 100%);
  }

  /* Showcase Header Banner */
  .sc-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 20px;
  }
  .sc-head-left {
    display: flex;
    align-items: center;
    gap: 14px;
    min-width: 0;
  }
  .sc-logo-raw {
    width: 42px;
    height: 42px;
    object-fit: contain;
    display: block;
    flex: none;
  }
  .sc-head h1 {
    margin: 0;
    font-size: 27px;
    font-weight: 760;
    letter-spacing: -0.025em;
    color: #162328;
    line-height: 1.12;
  }
  .sc-head p {
    margin: 3px 0 0;
    font-size: 14px;
    font-weight: 500;
    color: #365c6b;
  }
  .sc-pills {
    display: flex;
    gap: 8px;
    flex: none;
  }
  .sc-pill {
    padding: 7px 14px;
    border-radius: 999px;
    font-size: 12px;
    font-weight: 640;
    color: #184a5c;
    background: linear-gradient(180deg, rgba(255,255,255,0.96), rgba(226,246,253,0.90));
    border: 1px solid rgba(89, 169, 191, 0.48);
    box-shadow: inset 0 1px 0 #fff, 0 4px 12px rgba(47, 107, 128, 0.08);
  }
  .sc-pill.is-lime {
    color: #18411f;
    border-color: rgba(114, 174, 70, 0.56);
    background: linear-gradient(180deg, #f7ffe7 0%, #daf5b0 50%, #b8e37b 53%, #dcf6b4 100%);
  }

  /* ── Shared Desktop Window Chrome ── */
  .sf-app {
    border-radius: 20px;
    overflow: hidden;
    display: flex;
    flex-direction: column;
    background:
      radial-gradient(ellipse at 92% 96%, rgba(184, 227, 123, 0.28) 0%, transparent 58%),
      linear-gradient(155deg, #f3fafd 0%, #f9fdfe 52%, #edf8f2 100%);
    border: 1.5px solid rgba(255, 255, 255, 0.94);
    box-shadow: inset 0 1.5px 0 #fff, 0 26px 58px rgba(22, 35, 40, 0.16), 0 6px 18px rgba(47, 107, 128, 0.10);
  }
  .sf-titlebar {
    height: 44px;
    padding: 0 16px;
    display: flex;
    align-items: center;
    justify-content: space-between;
    border-bottom: 1px solid rgba(162, 206, 222, 0.42);
    background: linear-gradient(180deg, rgba(255,255,255,0.84), rgba(236,248,252,0.56));
  }
  .sf-brand {
    display: flex;
    align-items: center;
    gap: 8px;
    font-size: 13.5px;
    font-weight: 700;
    color: #162328;
  }
  .sf-brand img { width: 20px; height: 20px; display: block; object-fit: contain; }
  .sf-title-right { display: flex; align-items: center; gap: 8px; }
  .sf-win-btns { display: flex; gap: 5px; margin-left: 4px; }
  .sf-win-btns span {
    width: 22px; height: 22px; border-radius: 7px;
    display: grid; place-items: center; font-size: 11px; color: #547280;
    background: rgba(255,255,255,0.52); border: 1px solid rgba(180,214,226,0.42);
  }
  .conn-badge {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    padding: 4px 11px;
    border-radius: 999px;
    font-size: 11.2px;
    font-weight: 650;
    color: #194726;
    border: 1px solid rgba(110, 172, 82, 0.62);
    background: linear-gradient(180deg, #f8ffe8 0%, #daf8bc 48%, #b8e37b 52%, #def8c4 100%);
    box-shadow: inset 0 1px 0 #fff, 0 2px 6px rgba(68,132,54,0.12);
  }
  .conn-badge i {
    width: 7px; height: 7px; border-radius: 50%;
    background: radial-gradient(circle at 35% 30%, #d8fff0, #10b981 58%, #047857);
  }

  .sf-body {
    flex: 1;
    display: grid;
    grid-template-columns: 186px minmax(0, 1fr);
    gap: 14px;
    padding: 14px 16px 16px;
    min-height: 0;
  }
  .sf-rail {
    border-radius: 16px;
    padding: 13px 10px;
    background: rgba(255,255,255,0.74);
    border: 1px solid rgba(255,255,255,0.92);
    box-shadow: inset 0 1px 0 #fff, 0 4px 14px rgba(47, 107, 128, 0.05);
    display: flex;
    flex-direction: column;
    justify-content: space-between;
  }
  .rail-cap {
    font-size: 9.5px; font-weight: 700; letter-spacing: 0.09em;
    text-transform: uppercase; color: #567686; padding: 0 10px 7px;
  }
  .rail-list { display: grid; gap: 3px; }
  .rail-row {
    display: flex; align-items: center; justify-content: space-between;
    padding: 6.5px 10px; border-radius: 999px;
    font-size: 12px; font-weight: 560; color: #264857;
  }
  .rail-row.on {
    color: #0f3f52; font-weight: 660;
    background: linear-gradient(180deg, rgba(235,250,255,0.96), rgba(196,236,249,0.84));
    border: 1px solid rgba(89, 169, 191, 0.45);
    box-shadow: inset 0 1px 0 #fff;
  }
  .disk-pill {
    display: flex; align-items: center; gap: 7px;
    padding: 7px 11px; border-radius: 999px;
    font-size: 11px; font-weight: 560; color: #3d6272;
    background: rgba(255,255,255,0.90);
    border: 1px solid rgba(190, 220, 232, 0.85);
    box-shadow: inset 0 1px 0 #fff, 0 2px 6px rgba(22,35,40,0.05);
  }

  .sf-main { display: flex; flex-direction: column; gap: 11px; min-width: 0; }
  .sf-head-bar { display: flex; align-items: center; justify-content: space-between; }
  .sf-head-bar h2 { margin: 0; font-size: 22px; font-weight: 700; letter-spacing: -0.025em; color: #162328; }
  .sf-head-pills { display: flex; gap: 8px; }
  .field-pill {
    padding: 5px 12px; border-radius: 999px; font-size: 11.5px; font-weight: 620;
    color: #124359; border: 1px solid rgba(89, 169, 191, 0.56);
    background: linear-gradient(180deg, #fff 0%, #e0f6fe 48%, #bce8f7 52%, #e4f9ff 100%);
    box-shadow: inset 0 1px 0 #fff, 0 3px 8px rgba(47, 107, 128, 0.12);
    display: inline-flex; align-items: center; gap: 6px;
  }
  .dot-sky {
    width: 7px; height: 7px; border-radius: 50%;
    background: radial-gradient(circle at 35% 30%, #e4ffff, #0ea5e9 60%, #0369a1);
  }
  .dot-eco {
    width: 7px; height: 7px; border-radius: 50%;
    background: radial-gradient(circle at 35% 30%, #eafff4, #35c98c 60%, #137650);
  }

  /* Hero Telemetry Bay */
  .telemetry-bay {
    position: relative;
    height: 204px;
    border-radius: 22px;
    overflow: hidden;
    background:
      radial-gradient(ellipse at 60% 114%, rgba(56, 232, 222, 0.36) 0%, transparent 64%),
      linear-gradient(180deg, #6dbbc9 0%, #3d98ad 28%, #2f6b80 68%, #237c8b 100%);
    border: 1px solid rgba(255, 255, 255, 0.84);
    box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.90), 0 14px 30px rgba(22, 72, 92, 0.18);
  }
  .telemetry-bay .gloss {
    position: absolute; inset: 0; pointer-events: none; z-index: 2;
    background: linear-gradient(180deg, rgba(255,255,255,0.28) 0%, rgba(255,255,255,0.04) 24%, transparent 44%);
  }
  .telemetry-bay canvas { position: absolute; inset: 0; width: 100%; height: 100%; z-index: 1; }
  .tel-stat {
    position: relative; z-index: 4; padding: 15px 20px; color: #fff;
    text-shadow: 0 1px 8px rgba(8, 42, 56, 0.32);
  }
  .tel-stat small { display: block; font-size: 9.5px; font-weight: 700; letter-spacing: 0.08em; opacity: 0.90; }
  .tel-stat strong { font-size: 32px; font-weight: 600; letter-spacing: -0.025em; font-variant-numeric: tabular-nums; }
  .tel-stat em { font-style: normal; font-size: 13px; margin-left: 4px; opacity: 0.92; }
  .tel-top-right {
    position: absolute; top: 14px; right: 16px; z-index: 4;
    display: flex; align-items: center; gap: 7px;
  }
  .tel-glass-btn {
    padding: 5px 12px; border-radius: 999px; font-size: 11px; font-weight: 620; color: #fff;
    background: linear-gradient(180deg, rgba(255,255,255,0.42), rgba(190,242,248,0.24));
    border: 1px solid rgba(255,255,255,0.78);
    box-shadow: inset 0 1px 0 rgba(255,255,255,0.88);
    display: inline-flex; align-items: center; gap: 6px;
  }
  .tel-glass-btn.is-ping::before {
    content: ""; width: 6px; height: 6px; border-radius: 50%; background: #5ef2c8;
    box-shadow: 0 0 7px rgba(94, 242, 200, 0.85);
  }
  .tel-peak-smoked {
    padding: 4px 11px; border-radius: 999px; font: 600 11px var(--mono); color: #f4fbff;
    background: rgba(15, 32, 46, 0.36);
  }

  /* Eco 2D Equalizer Mode Inside Telemetry Bay */
  .eco-grid {
    position: relative; z-index: 4; height: 100%;
    display: grid; grid-template-columns: 280px minmax(0, 1fr); gap: 18px;
    padding: 15px 20px 14px;
  }
  .eco-left { display: flex; flex-direction: column; justify-content: space-between; }
  .eco-pills { display: grid; grid-template-columns: 1fr 1fr; gap: 7px; }
  .eco-stat {
    height: 29px; padding: 0 12px; border-radius: 999px;
    display: flex; align-items: center; justify-content: space-between;
    color: #fff; font-size: 11.5px;
    background: linear-gradient(180deg, rgba(255,255,255,0.40), rgba(180,242,248,0.24));
    border: 1px solid rgba(255,255,255,0.70);
  }
  .eco-stat.wide { grid-column: 1 / -1; }
  .eco-stat small { font: 600 9.5px var(--mono); letter-spacing: 0.4px; opacity: 0.86; }
  .eco-stat b { font-weight: 700; font-variant-numeric: tabular-nums; }
  .eco-right { display: flex; flex-direction: column; justify-content: flex-end; align-items: center; }
  .eco-bars-stage {
    position: relative;
    height: 112px; display: flex; align-items: flex-end; gap: 12px;
    padding: 0 12px 1px; border-bottom: 1.5px solid rgba(226, 254, 255, 0.56);
  }
  .eco-bar {
    width: 24px; border-radius: 3px 3px 1px 1px; position: relative; overflow: hidden;
    background: linear-gradient(to top, #63B69B 0%, #7DD4B1 30%, #79C9CE 52%, #7AB9E4 74%, #9F9CCF 90%, #B6A6D8 100%);
    box-shadow: 0 3px 10px rgba(6, 56, 70, 0.22), inset 0 0 0 1px rgba(255,255,255,0.52);
  }
  .eco-bar::before {
    content: ""; position: absolute; top: 0; left: 1px; right: 1px; height: 2px;
    background: rgba(255,255,255,0.95);
  }
  .eco-axis {
    width: 292px; display: flex; justify-content: space-between;
    font: 600 9px var(--mono); color: rgba(236, 253, 255, 0.82); margin-top: 5px;
  }

  /* Command Strip & Queue Cards */
  .url-bar {
    display: flex; align-items: center; justify-content: space-between; gap: 10px;
    padding: 6px 8px 6px 14px; border-radius: 999px;
    background: rgba(255,255,255,0.92); border: 1px solid rgba(176, 214, 228, 0.68);
  }
  .url-bar span { color: #547484; font-size: 12px; }
  .add-lime {
    padding: 6px 14px; border-radius: 999px; font-size: 12px; font-weight: 650;
    color: #163b14; border: 1px solid rgba(102, 166, 62, 0.68);
    background: linear-gradient(180deg, #f7ffe5 0%, #d8f4ad 48%, #b8e37b 52%, #dcf6b4 100%);
    box-shadow: inset 0 1px 0 #fff, 0 2px 6px rgba(68,132,54,0.14);
  }
  .q-list { display: grid; gap: 8px; }
  .q-card {
    padding: 10px 14px; border-radius: 15px;
    background: rgba(255,255,255,0.90); border: 1px solid rgba(255,255,255,0.96);
    box-shadow: inset 0 1px 0 #fff, 0 4px 12px rgba(22, 35, 40, 0.05);
    display: grid; gap: 6px;
  }
  .q-top { display: flex; justify-content: space-between; align-items: center; gap: 8px; }
  .q-top strong { font-size: 12.4px; color: #162328; }
  .q-top .q-meta { font: 600 11px var(--mono); color: #366478; }
  .q-pills { display: flex; gap: 6px; align-items: center; }
  .q-btn {
    padding: 3px 10px; border-radius: 999px; font-size: 10.5px; font-weight: 620;
    color: #184a5c; background: #f2f9fc; border: 1px solid rgba(164, 208, 224, 0.68);
  }
  .q-btn.lime {
    color: #164015; background: linear-gradient(180deg, #f3ffe2, #b8e37b);
    border-color: rgba(98, 162, 62, 0.56);
  }
  .q-track { height: 6px; border-radius: 999px; background: #dceef5; overflow: hidden; }
  .q-fill { height: 100%; border-radius: 999px; background: linear-gradient(90deg, #2f6b80, #59a9bf, #65cfba); }
  .q-fill.done { background: linear-gradient(90deg, #4cb87a, #8cd965); }

  /* ── Authentic Chrome Extension Popup Component ── */
  .ext-card {
    border-radius: 18px;
    overflow: hidden;
    border: 1.5px solid rgba(255, 255, 255, 0.96);
    background:
      radial-gradient(ellipse at 92% 96%, rgba(184, 227, 123, 0.42) 0%, transparent 62%),
      linear-gradient(155deg, #e5f4fa 0%, #f4fafc 54%, #eaf7ef 100%);
    box-shadow: inset 0 1.5px 0 #fff, 0 24px 52px rgba(22, 35, 40, 0.22), 0 6px 16px rgba(47, 107, 128, 0.12);
    padding: 15px;
    display: grid;
    gap: 11px;
  }
  .ext-top { display: flex; align-items: center; gap: 9px; }
  .ext-top img { width: 32px; height: 32px; object-fit: contain; display: block; }
  .ext-top strong { display: block; font-size: 15.5px; line-height: 1.15; color: #162328; }
  .ext-top small { font-size: 10.5px; color: #526f7d; }
  .ext-tabs { display: flex; align-items: center; justify-content: space-between; }
  .ext-tgrp { display: flex; gap: 5px; }
  .epill {
    padding: 5px 12px; border-radius: 999px; font-size: 11.2px; font-weight: 600;
    border: 1px solid rgba(128,186,208,0.44); background: linear-gradient(180deg, #fff, #e8f6fc); color: #164458;
  }
  .epill.sel {
    color: #0b485e; border-color: rgba(25,162,198,0.68);
    background: linear-gradient(180deg, #f0fdff, #9ae0f6);
  }
  .ecard {
    padding: 11px 12px; border-radius: 13px; background: rgba(255,255,255,0.92);
    border: 1px solid rgba(190,220,232,0.86); display: grid; gap: 9px;
  }
  .etog { display: flex; align-items: center; justify-content: space-between; font-size: 12.2px; font-weight: 620; color: #162328; }
  .etog small { display: block; font-size: 10.5px; font-weight: 400; color: #526f7d; margin-top: 1px; }
  .sw-on, .sw-off {
    width: 34px; height: 19px; border-radius: 999px; position: relative; flex: none;
  }
  .sw-on { background: linear-gradient(180deg, #22b5dd, #0e7490); border: 1px solid #0e7490; }
  .sw-on::after { content: ""; position: absolute; right: 2px; top: 2px; width: 13px; height: 13px; border-radius: 50%; background: #fff; }
  .sw-off { background: linear-gradient(180deg, #c7d6de, #dce7ec); border: 1px solid rgba(14,74,92,0.18); }
  .sw-off::after { content: ""; position: absolute; left: 2px; top: 2px; width: 13px; height: 13px; border-radius: 50%; background: #fff; }
  .echips { display: flex; gap: 4px; }
  .echip {
    flex: 1; text-align: center; padding: 4.5px 0; border-radius: 999px; font-size: 10.4px; font-weight: 600;
    border: 1px solid rgba(128,186,208,0.42); background: #f4fbfe; color: #164458;
  }
  .echip.on { background: linear-gradient(180deg, #e8fbff, #a3e2f7); border-color: rgba(25,162,198,0.68); color: #0a465c; }
`;

export function meshRenderJs(canvasId, { rows = 50, cols = 90, waveAmp = 0.54, seedOffset = 0.6, crestBoost = 0.85, animate = false } = {}) {
  return `
  (() => {
    const canvas = document.getElementById(${JSON.stringify(canvasId)});
    if (!canvas) return;
    const ctx = canvas.getContext("2d");
    const ROWS = ${rows}, COLS = ${cols}, STRIDE = COLS + 1, VERTS = (ROWS + 1) * STRIDE;
    const hA = new Float32Array(VERTS), hB = new Float32Array(VERTS);
    const pX = new Float32Array(VERTS), pY = new Float32Array(VERTS);
    const sX = new Float32Array(VERTS), sY = new Float32Array(VERTS);
    const clamp = (v, lo, hi) => v < lo ? lo : v > hi ? hi : v;
    const smoothstep = (e0, e1, x) => {
      const t = clamp((x - e0) / (e1 - e0 || 1e-6), 0, 1);
      return t * t * (3 - 2 * t);
    };
    const uMin = -0.38, uMax = 1.38, zNear = -1.25, zSpread = 3.90, zFar = zNear + zSpread, obl = 0.14;
    const colU = new Float32Array(STRIDE), colA = new Float32Array(STRIDE), colCrest = new Float32Array(STRIDE);
    const colCosTwist = new Float32Array(STRIDE), colSinTw = new Float32Array(STRIDE), colCosTw = new Float32Array(STRIDE);

    function drawFrame(nowMs) {
      const rect = canvas.getBoundingClientRect();
      const w = Math.max(120, Math.round(rect.width || canvas.width));
      const h = Math.max(80, Math.round(rect.height || canvas.height));
      if (canvas.width !== w || canvas.height !== h) { canvas.width = w; canvas.height = h; }

      const tSec = 68.0 + ${seedOffset} + (${animate ? "nowMs / 1000 * 1.45" : "0"});
      for (let c = 0; c <= COLS; c++) {
        const u = uMin + (c / COLS) * (uMax - uMin);
        colU[c] = u;
        const taper = smoothstep(-0.04, 0.08, u) * (1 - 0.18 * smoothstep(0.95, 1.38, u));
        const spd = 0.42 + 0.34 * Math.sin(u * 3.6 + 1.1 + tSec * 0.25) + 0.18 * Math.cos(u * 6.4 - 0.4 - tSec * 0.18);
        colA[c] = clamp(spd * ${crestBoost}, 0.08, 1.0) * taper;
        const twist = u * 11 + tSec * 0.49;
        colSinTw[c] = Math.sin(twist);
        colCosTw[c] = Math.cos(twist);
        colCrest[c] = 0.48 + 0.18 * colSinTw[c] + 0.075 * Math.sin(u * 19 - tSec * 0.33);
        colCosTwist[c] = 8 + 4 * colCosTw[c];
      }
      for (let r = 0; r <= ROWS; r++) {
        const z = zFar - zSpread * (r / ROWS), ro = r * STRIDE;
        const s5z = Math.sin(5 * z), c5z = Math.cos(5 * z);
        for (let c = 0; c <= COLS; c++) {
          const u = colU[c], dz = z - colCrest[c];
          const warp = dz * (1 + 0.34 * (s5z * colCosTw[c] + c5z * colSinTw[c]));
          const profile = 0.14 + 0.86 * Math.exp(-(warp * warp) * colCosTwist[c]);
          const rip = 0.022 * Math.sin(8 * u + 2.4 * z + tSec * 0.33) * Math.cos(4 * u - 3 * z);
          hA[ro + c] = ${waveAmp} * colA[c] * profile - rip;
        }
      }
      for (let p = 0; p < 4; p++) {
        for (let r = 0; r <= ROWS; r++) {
          const ro = r * STRIDE;
          hB[ro] = hA[ro] * 0.75 + hA[ro + 1] * 0.25;
          for (let c = 1; c < COLS; c++) hB[ro + c] = hA[ro + c - 1] * 0.25 + hA[ro + c] * 0.50 + hA[ro + c + 1] * 0.25;
          hB[ro + COLS] = hA[ro + COLS - 1] * 0.25 + hA[ro + COLS] * 0.75;
        }
        for (let c = 0; c <= COLS; c++) {
          hA[c] = hB[c] * 0.75 + hB[STRIDE + c] * 0.25;
          for (let r = 1; r < ROWS; r++) hA[r * STRIDE + c] = hB[(r - 1) * STRIDE + c] * 0.25 + hB[r * STRIDE + c] * 0.50 + hB[(r + 1) * STRIDE + c] * 0.25;
          hA[ROWS * STRIDE + c] = hB[(ROWS - 1) * STRIDE + c] * 0.25 + hB[ROWS * STRIDE + c] * 0.75;
        }
      }
      for (let r = 0; r <= ROWS; r++) {
        const z = zFar - zSpread * (r / ROWS), ro = r * STRIDE, shX = w * obl * (z - 0.5), shY = h * (-0.37 * z);
        for (let c = 0; c <= COLS; c++) {
          const idx = ro + c, u = colU[c];
          pX[idx] = w * (0.02 + 0.96 * u) + shX + w * 0.02 * colA[c] * Math.sin(6 * z + colSinTw[c]);
          pY[idx] = h * (0.94 + obl * u) + shY - h * hA[idx];
        }
        sX[ro] = pX[ro]; sY[ro] = pY[ro];
        for (let c = 1; c < COLS; c++) {
          const idx = ro + c;
          sX[idx] = 0.25 * pX[idx - 1] + 0.50 * pX[idx] + 0.25 * pX[idx + 1];
          sY[idx] = 0.25 * pY[idx - 1] + 0.50 * pY[idx] + 0.25 * pY[idx + 1];
        }
        sX[ro + COLS] = pX[ro + COLS]; sY[ro + COLS] = pY[ro + COLS];
      }

      const wireGrad = ctx.createLinearGradient(0, 0, w, 0);
      wireGrad.addColorStop(0.0, "#dcfcff"); wireGrad.addColorStop(0.28, "#ffffff");
      wireGrad.addColorStop(0.56, "#b8fff3"); wireGrad.addColorStop(0.82, "#8ef5ff"); wireGrad.addColorStop(1.0, "#eaffff");
      const veil = ctx.createLinearGradient(0, 0, 0, h * 0.40);
      veil.addColorStop(0.0, "rgba(109, 187, 201, 0.92)"); veil.addColorStop(0.45, "rgba(61, 152, 173, 0.50)"); veil.addColorStop(1.0, "rgba(47, 107, 128, 0.0)");

      ctx.clearRect(0, 0, w, h);
      ctx.lineJoin = "round"; ctx.lineCap = "round";
      const bottomY = h + 4;
      for (let r = 0; r <= ROWS; r++) {
        const rf = r / ROWS, z = zFar - zSpread * rf, zm = z - 0.34;
        const mist = 0.14 + 0.86 * Math.exp(-0.72 * zm * zm), ro = r * STRIDE;
        if (r > 0) {
          const po = (r - 1) * STRIDE;
          ctx.beginPath();
          for (let c = 0; c <= COLS; c += 2) { ctx.moveTo(sX[po + c], sY[po + c]); ctx.lineTo(sX[ro + c], sY[ro + c]); }
          ctx.globalAlpha = 0.24 * mist; ctx.strokeStyle = wireGrad; ctx.lineWidth = 0.82; ctx.stroke(); ctx.globalAlpha = 1;
        }
        const fr = Math.round(52 - 34 * rf), fg = Math.round(138 + (rf > 0.58 ? (rf - 0.58) * 52 : -4 * rf)), fb = Math.round(154 + (rf > 0.58 ? (rf - 0.58) * 32 : -2 * rf));
        ctx.beginPath(); ctx.moveTo(sX[ro], sY[ro]);
        for (let c = 1; c <= COLS; c++) ctx.lineTo(sX[ro + c], sY[ro + c]);
        ctx.lineTo(sX[ro + COLS], bottomY); ctx.lineTo(sX[ro], bottomY); ctx.closePath();
        ctx.fillStyle = "rgb(" + fr + "," + fg + "," + fb + ")"; ctx.fill();
        ctx.beginPath(); ctx.moveTo(sX[ro], sY[ro]);
        for (let c = 1; c <= COLS; c++) ctx.lineTo(sX[ro + c], sY[ro + c]);
        ctx.strokeStyle = wireGrad; ctx.globalAlpha = 0.85 * mist; ctx.lineWidth = 0.94; ctx.stroke(); ctx.globalAlpha = 1;
      }
      ctx.fillStyle = veil; ctx.fillRect(0, 0, w, h * 0.40);
      if (${animate}) requestAnimationFrame(drawFrame);
    }
    requestAnimationFrame(drawFrame);
  })();
  `;
}

export function renderSidebar(activeCount = 2, completedCount = 1) {
  const total = activeCount + completedCount;
  return `
  <aside class="sf-rail">
    <div>
      <div class="rail-cap">Library</div>
      <div class="rail-list">
        <div class="rail-row on"><span>All</span><span>${total}</span></div>
        <div class="rail-row"><span>Active</span><span>${activeCount}</span></div>
        <div class="rail-row"><span>Completed</span><span>${completedCount}</span></div>
        <div class="rail-row"><span>Paused</span><span>0</span></div>
        <div class="rail-row"><span>Queued</span><span>0</span></div>
      </div>
    </div>
    <div class="disk-pill">259.38 GB free</div>
  </aside>`;
}

export function renderExtensionPopup() {
  return `
  <div class="ext-card">
    <div class="ext-top">
      <img src="${LOGO_URI}" alt="SignalField" />
      <div><strong>SignalField</strong><small>Browser extension</small></div>
      <span class="conn-badge" style="margin-left:auto;"><i></i>Connected</span>
    </div>
    <div class="ext-tabs">
      <div class="ext-tgrp"><span class="epill sel">Capture</span><span class="epill">Exceptions</span></div>
      <span class="epill" style="font-size:10.5px;color:#526f7d;">v0.5.10</span>
    </div>
    <div class="ecard">
      <div class="etog"><span>Capture downloads<small>Send browser downloads to SignalField</small></span><span class="sw-on"></span></div>
      <div class="etog" style="border-top:1px solid #e2eef2;padding-top:9px;"><span>Start right away<small>Skip confirmation popup</small></span><span class="sw-off"></span></div>
    </div>
    <div class="ecard">
      <div style="font-size:12px;font-weight:640;">Files to catch</div>
      <div class="echips">
        <span class="echip on">All</span><span class="echip">Archives</span><span class="echip">Installers</span><span class="echip">Media</span><span class="echip">Custom</span>
      </div>
      <div style="font-size:12px;font-weight:640;border-top:1px solid #e2eef2;padding-top:8px;">Only files bigger than</div>
      <div class="echips">
        <span class="echip on">Any</span><span class="echip">5 MB</span><span class="echip">25 MB</span><span class="echip">100 MB</span><span class="echip">Custom</span>
      </div>
    </div>
  </div>`;
}
