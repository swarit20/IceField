import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";

const OUT_DIR = resolve("store-assets", "chrome");
const INPUTS_DIR = join(OUT_DIR, "real-inputs");
const TMP_DIR = join(OUT_DIR, ".tmp-render");
mkdirSync(OUT_DIR, { recursive: true });
mkdirSync(TMP_DIR, { recursive: true });

const PROGRAM_FILES = process.env.PROGRAMFILES || "";
const PROGRAM_FILES_X86 = process.env["ProgramFiles(x86)"] || "";
const BROWSER_CANDIDATES = [
  join(PROGRAM_FILES, "Google", "Chrome", "Application", "chrome.exe"),
  join(PROGRAM_FILES_X86, "Microsoft", "Edge", "Application", "msedge.exe"),
  join(PROGRAM_FILES, "Microsoft", "Edge", "Application", "msedge.exe"),
  join(PROGRAM_FILES_X86, "Google", "Chrome", "Application", "chrome.exe"),
];
const BROWSER = BROWSER_CANDIDATES.find((p) => existsSync(p));
if (!BROWSER) {
  throw new Error("Could not find chrome.exe or msedge.exe on this machine.");
}

function toDataUri(filename, mime) {
  return `data:${mime};base64,` + readFileSync(join(INPUTS_DIR, filename)).toString("base64");
}

const LOGO_URI = toDataUri("logo.png", "image/png");
const REAL_APP_URI = toDataUri("real-app.jpg", "image/jpeg");
const REAL_POPUP_URI = toDataUri("real-popup.jpg", "image/jpeg");
const REAL_COMPLETE_URI = toDataUri("real-complete.jpg", "image/jpeg");

const COMMON_CSS = `
  *, *::before, *::after { box-sizing: border-box; }
  :root {
    --sans: "Segoe UI Variable", "Segoe UI", Inter, system-ui, -apple-system, sans-serif;
    --mono: "Cascadia Mono", Consolas, "JetBrains Mono", monospace;
    --ink: #0e2e3d;
    --muted: #4b6c7c;
  }
  html, body {
    margin: 0;
    padding: 0;
    overflow: hidden;
    font: 13px/1.4 var(--sans);
    color: var(--ink);
    -webkit-font-smoothing: antialiased;
  }
`;

// Reusable artifact-free 3D mesh script for promo tile backdrop
function meshScript(canvasId, { rows = 42, cols = 82, waveAmp = 0.36, seedOffset = 1.2, ribOpacity = 0.22, crestBoost = 0.72 } = {}) {
  return `
  (() => {
    const canvas = document.getElementById(${JSON.stringify(canvasId)});
    const ctx = canvas.getContext("2d");
    const rect = canvas.getBoundingClientRect();
    const w = rect.width || canvas.width;
    const h = rect.height || canvas.height;
    canvas.width = w;
    canvas.height = h;

    const ROWS = ${rows}, COLS = ${cols}, STRIDE = COLS + 1, VERTS = (ROWS + 1) * STRIDE;
    const hA = new Float32Array(VERTS), hB = new Float32Array(VERTS);
    const pX = new Float32Array(VERTS), pY = new Float32Array(VERTS);
    const sX = new Float32Array(VERTS), sY = new Float32Array(VERTS);

    const clamp = (v, lo, hi) => v < lo ? lo : v > hi ? hi : v;
    const smoothstep = (e0, e1, x) => {
      const t = clamp((x - e0) / (e1 - e0 || 1e-6), 0, 1);
      return t * t * (3 - 2 * t);
    };

    const uMin = -0.38, uMax = 1.38, zNear = -1.25, zSpread = 3.90, zFar = zNear + zSpread;
    const obl = 0.14;
    const tSec = 68.0 + ${seedOffset};

    const colU = new Float32Array(STRIDE);
    const colA = new Float32Array(STRIDE);
    const colCrest = new Float32Array(STRIDE);
    const colCosTwist = new Float32Array(STRIDE);
    const colSinTw = new Float32Array(STRIDE);
    const colCosTw = new Float32Array(STRIDE);

    for (let c = 0; c <= COLS; c++) {
      const u = uMin + (c / COLS) * (uMax - uMin);
      colU[c] = u;
      const taper = smoothstep(-0.04, 0.08, u) * (1 - 0.18 * smoothstep(0.95, 1.38, u));
      const spd = 0.42 + 0.34 * Math.sin(u * 3.6 + 1.1) + 0.18 * Math.cos(u * 6.4 - 0.4);
      colA[c] = clamp(spd * ${crestBoost}, 0.06, 1.0) * taper;
      const twist = u * 11 + tSec * 0.49;
      colSinTw[c] = Math.sin(twist);
      colCosTw[c] = Math.cos(twist);
      colCrest[c] = 0.48 + 0.18 * colSinTw[c] + 0.075 * Math.sin(u * 19 - tSec * 0.33);
      colCosTwist[c] = 8 + 4 * colCosTw[c];
    }

    for (let r = 0; r <= ROWS; r++) {
      const rf = r / ROWS;
      const z = zFar - zSpread * rf;
      const ro = r * STRIDE;
      const s5z = Math.sin(5 * z), c5z = Math.cos(5 * z);
      for (let c = 0; c <= COLS; c++) {
        const u = colU[c];
        const dz = z - colCrest[c];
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
      const rf = r / ROWS;
      const z = zFar - zSpread * rf;
      const ro = r * STRIDE;
      const shX = w * obl * (z - 0.5);
      const shY = h * (-0.37 * z);
      for (let c = 0; c <= COLS; c++) {
        const idx = ro + c;
        const u = colU[c];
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
    wireGrad.addColorStop(0.0, "#dcfcff");
    wireGrad.addColorStop(0.28, "#ffffff");
    wireGrad.addColorStop(0.56, "#b8fff3");
    wireGrad.addColorStop(0.82, "#8ef5ff");
    wireGrad.addColorStop(1.0, "#eaffff");

    const veil = ctx.createLinearGradient(0, 0, 0, h * 0.40);
    veil.addColorStop(0.0, "rgba(128, 202, 214, 0.90)");
    veil.addColorStop(0.42, "rgba(74, 174, 190, 0.52)");
    veil.addColorStop(1.0, "rgba(22, 134, 156, 0.0)");

    ctx.lineJoin = "round";
    ctx.lineCap = "round";
    const bottomY = h + 4;

    for (let r = 0; r <= ROWS; r++) {
      const rf = r / ROWS;
      const z = zFar - zSpread * rf;
      const zm = z - 0.34;
      const mist = 0.14 + 0.86 * Math.exp(-0.72 * zm * zm);
      const ro = r * STRIDE;

      if (r > 0) {
        const po = (r - 1) * STRIDE;
        ctx.beginPath();
        for (let c = 0; c <= COLS; c += 2) {
          ctx.moveTo(sX[po + c], sY[po + c]);
          ctx.lineTo(sX[ro + c], sY[ro + c]);
        }
        ctx.globalAlpha = ${ribOpacity} * mist;
        ctx.strokeStyle = wireGrad;
        ctx.lineWidth = 0.85;
        ctx.stroke();
        ctx.globalAlpha = 1;
      }

      const fr = Math.round(52 - 36 * rf);
      const fg = Math.round(142 + (rf > 0.58 ? (rf - 0.58) * 52 : -4 * rf));
      const fb = Math.round(158 + (rf > 0.58 ? (rf - 0.58) * 32 : -2 * rf));
      ctx.beginPath();
      ctx.moveTo(sX[ro], sY[ro]);
      for (let c = 1; c <= COLS; c++) ctx.lineTo(sX[ro + c], sY[ro + c]);
      ctx.lineTo(sX[ro + COLS], bottomY);
      ctx.lineTo(sX[ro], bottomY);
      ctx.closePath();
      ctx.fillStyle = "rgb(" + fr + "," + fg + "," + fb + ")";
      ctx.fill();

      ctx.beginPath();
      ctx.moveTo(sX[ro], sY[ro]);
      for (let c = 1; c <= COLS; c++) ctx.lineTo(sX[ro + c], sY[ro + c]);
      ctx.strokeStyle = wireGrad;
      ctx.globalAlpha = 0.86 * mist;
      ctx.lineWidth = 0.98;
      ctx.stroke();
      ctx.globalAlpha = 1;
    }

    ctx.fillStyle = veil;
    ctx.fillRect(0, 0, w, h * 0.40);
  })();
  `;
}

// 1. store-icon-128x128.png — PURE transparent logo with NO background box added
const ICON_HTML = `<!doctype html>
<html>
<head>
<meta charset="utf-8" />
<style>
  html, body {
    margin: 0; padding: 0;
    width: 128px; height: 128px;
    overflow: hidden;
    background: transparent;
    display: grid;
    place-items: center;
  }
  img {
    width: 100px;
    height: 100px;
    display: block;
    object-fit: contain;
  }
</style>
</head>
<body>
  <img src="${LOGO_URI}" alt="SignalField" />
</body>
</html>`;

// 2. screenshot-1-live-signal-1280x800.png — REAL desktop app + REAL Chrome extension popup
const SHOT1_HTML = `<!doctype html>
<html>
<head>
<meta charset="utf-8" />
<style>
  ${COMMON_CSS}
  body {
    width: 1280px; height: 800px;
    background:
      radial-gradient(ellipse at 90% 92%, rgba(162, 224, 114, 0.34) 0%, transparent 54%),
      radial-gradient(ellipse at 10% 10%, rgba(132, 218, 246, 0.42) 0%, transparent 52%),
      linear-gradient(148deg, #cbe7f2 0%, #e4f4f9 48%, #d4ece2 100%);
    padding: 34px 40px 38px;
    display: flex;
    flex-direction: column;
    gap: 18px;
  }
  .showcase-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
  }
  .showcase-title {
    display: flex;
    align-items: center;
    gap: 12px;
  }
  .showcase-title img { width: 36px; height: 36px; display: block; }
  .showcase-title h1 { margin: 0; font-size: 23px; font-weight: 750; letter-spacing: -0.025em; color: #0a2d3d; }
  .showcase-title span { font-size: 13px; color: #3d677a; font-weight: 550; margin-left: 4px; }
  .pill-row { display: flex; gap: 8px; }
  .top-pill {
    padding: 6px 13px; border-radius: 999px;
    font-size: 12px; font-weight: 650; color: #12485c;
    background: linear-gradient(180deg, rgba(255,255,255,0.96), rgba(226,246,253,0.88));
    border: 1px solid rgba(104, 174, 200, 0.55);
    box-shadow: inset 0 1px 0 #fff, 0 3px 10px rgba(12, 68, 90, 0.08);
  }

  .stage-grid {
    flex: 1;
    display: grid;
    grid-template-columns: 834px 346px;
    gap: 20px;
    align-items: start;
  }

  /* Cleanly cropped real desktop app frame */
  .real-app-frame {
    width: 834px;
    height: 604px;
    border-radius: 18px;
    overflow: hidden;
    border: 1.5px solid rgba(255, 255, 255, 0.92);
    box-shadow: 0 26px 58px rgba(8, 52, 72, 0.22), 0 6px 16px rgba(8, 52, 72, 0.10);
    background: #eef7fb;
    position: relative;
  }
  .real-app-frame img {
    width: 101.8%;
    height: 101.5%;
    object-fit: cover;
    transform: translate(-1.2%, -1.1%);
    display: block;
  }

  /* Right column: real Chrome extension popup + compact callout */
  .right-col {
    display: flex;
    flex-direction: column;
    gap: 16px;
  }
  .real-popup-frame {
    width: 346px;
    height: 394px;
    border-radius: 18px;
    overflow: hidden;
    border: 1.5px solid rgba(255, 255, 255, 0.95);
    box-shadow: 0 24px 52px rgba(7, 46, 64, 0.22), 0 4px 14px rgba(7, 46, 64, 0.10);
    background: #eaf6fa;
  }
  .real-popup-frame img {
    width: 103.6%;
    height: 102.2%;
    object-fit: cover;
    transform: translate(-2.6%, -1.2%);
    display: block;
  }
  .callout-card {
    padding: 16px 18px;
    border-radius: 18px;
    background: linear-gradient(160deg, rgba(255,255,255,0.92), rgba(240,250,254,0.88));
    border: 1.5px solid rgba(255, 255, 255, 0.95);
    box-shadow: inset 0 1px 0 #fff, 0 14px 32px rgba(8, 52, 72, 0.12);
    display: grid;
    gap: 8px;
  }
  .callout-card strong { font-size: 13.5px; color: #0a3446; }
  .callout-card p { margin: 0; font-size: 12px; color: #3c6476; line-height: 1.48; }
  .mini-pills { display: flex; flex-wrap: wrap; gap: 6px; margin-top: 2px; }
  .mini-pill {
    padding: 4px 10px; border-radius: 999px; font-size: 11px; font-weight: 650;
    color: #0e4a60; background: #eef9fd; border: 1px solid rgba(102, 174, 200, 0.46);
  }
</style>
</head>
<body>
  <div class="showcase-head">
    <div class="showcase-title">
      <img src="${LOGO_URI}" alt="" />
      <h1>SignalField for Chrome</h1>
      <span>Live 3D Bandwidth Mesh &amp; Instant Browser Capture</span>
    </div>
    <div class="pill-row">
      <span class="top-pill">Manifest V3 Native Messaging</span>
      <span class="top-pill">0% Idle CPU Footprint</span>
    </div>
  </div>

  <div class="stage-grid">
    <div class="real-app-frame">
      <img src="${REAL_APP_URI}" alt="SignalField Desktop App" />
    </div>
    <div class="right-col">
      <div class="real-popup-frame">
        <img src="${REAL_POPUP_URI}" alt="SignalField Chrome Extension Popup" />
      </div>
      <div class="callout-card">
        <strong>1-Click Browser Handoff</strong>
        <p>Automatically catches large Chrome, Edge &amp; Brave downloads and hands them off to SignalField's multi-stream engine with zero background polling.</p>
        <div class="mini-pills">
          <span class="mini-pill">Multi-Stream Speed</span>
          <span class="mini-pill">Auto-Unpack .rar</span>
          <span class="mini-pill">Safe Resume</span>
        </div>
      </div>
    </div>
  </div>
</body>
</html>`;

// 3. screenshot-2-archive-bundling-1280x800.png — REAL Download Complete + Kaspersky Verified Clean modal
const SHOT2_HTML = `<!doctype html>
<html>
<head>
<meta charset="utf-8" />
<style>
  ${COMMON_CSS}
  body {
    width: 1280px; height: 800px;
    background:
      radial-gradient(ellipse at 90% 90%, rgba(162, 224, 114, 0.34) 0%, transparent 55%),
      radial-gradient(ellipse at 12% 10%, rgba(132, 218, 246, 0.42) 0%, transparent 52%),
      linear-gradient(148deg, #cbe7f2 0%, #e4f4f9 48%, #d4ece2 100%);
    padding: 36px 46px 42px;
    display: flex;
    flex-direction: column;
    gap: 22px;
  }
  .head-row { display: flex; align-items: center; justify-content: space-between; }
  .head-left { display: flex; align-items: center; gap: 12px; }
  .head-left img { width: 36px; height: 36px; display: block; }
  .head-left h1 { margin: 0; font-size: 23px; font-weight: 750; letter-spacing: -0.025em; color: #0a2d3d; }
  .head-left span { font-size: 13px; color: #3d677a; font-weight: 550; }
  .top-pill {
    padding: 6px 13px; border-radius: 999px; font-size: 12px; font-weight: 650; color: #12485c;
    background: linear-gradient(180deg, rgba(255,255,255,0.96), rgba(226,246,253,0.88));
    border: 1px solid rgba(104, 174, 200, 0.55);
  }

  .grid-2 {
    flex: 1;
    display: grid;
    grid-template-columns: 620px minmax(0, 1fr);
    gap: 28px;
    align-items: center;
  }

  /* Cleanly cropped real Download Complete modal */
  .real-complete-frame {
    width: 620px;
    height: 468px;
    border-radius: 22px;
    overflow: hidden;
    border: 1.5px solid rgba(255, 255, 255, 0.96);
    box-shadow: 0 28px 62px rgba(8, 52, 72, 0.22), 0 6px 18px rgba(8, 52, 72, 0.10);
    background: #f5fbfd;
  }
  .real-complete-frame img {
    width: 111.5%;
    height: 107.2%;
    object-fit: cover;
    transform: translate(-3.0%, -1.1%);
    display: block;
  }

  .feature-stack {
    display: grid;
    gap: 14px;
  }
  .feat-card {
    padding: 16px 18px;
    border-radius: 18px;
    background: linear-gradient(160deg, rgba(255,255,255,0.93), rgba(242,251,254,0.88));
    border: 1.5px solid rgba(255, 255, 255, 0.96);
    box-shadow: inset 0 1px 0 #fff, 0 12px 28px rgba(8, 52, 72, 0.10);
    display: grid;
    gap: 5px;
  }
  .feat-top { display: flex; align-items: center; justify-content: space-between; gap: 10px; }
  .feat-card strong { font-size: 14.5px; color: #0a3142; }
  .feat-tag {
    padding: 3px 10px; border-radius: 999px; font: 650 10.5px var(--mono);
    color: #0e5a70; background: #e8f7fc; border: 1px solid rgba(98, 174, 200, 0.45);
  }
  .feat-tag.green {
    color: #16562e; background: linear-gradient(180deg, #f0ffe2, #ccf2a6);
    border-color: rgba(94, 162, 64, 0.50);
  }
  .feat-card p { margin: 0; font-size: 12.2px; color: #3c6475; line-height: 1.46; }
</style>
</head>
<body>
  <div class="head-row">
    <div class="head-left">
      <img src="${LOGO_URI}" alt="" />
      <div>
        <h1>Verified Downloads, Smart Archives &amp; Local Safety</h1>
        <span>Real-time antivirus verification, multi-part archive bundling &amp; native filehost support</span>
      </div>
    </div>
    <span class="top-pill">Crash-Safe SQLite WAL Resume</span>
  </div>

  <div class="grid-2">
    <div class="real-complete-frame">
      <img src="${REAL_COMPLETE_URI}" alt="SignalField Download Complete Verified Clean" />
    </div>

    <div class="feature-stack">
      <div class="feat-card">
        <div class="feat-top">
          <strong>Local Antivirus &amp; Integrity Checks</strong>
          <span class="feat-tag green">Defender / Kaspersky</span>
        </div>
        <p>Verifies free disk space before writing, checks SHA-256 integrity, and runs non-blocking local antivirus scans when downloads finish.</p>
      </div>
      <div class="feat-card">
        <div class="feat-top">
          <strong>Auto-Grouped Split Archives</strong>
          <span class="feat-tag">.part01.rar · .001</span>
        </div>
        <p>Automatically groups multi-part archives into one bundle, tracks all parts together, and verifies &amp; unpacks them once complete.</p>
      </div>
      <div class="feat-card">
        <div class="feat-top">
          <strong>Native Filehost Resolvers</strong>
          <span class="feat-tag">4 Hosts Built-In</span>
        </div>
        <p>Direct high-speed support for Pixeldrain, MediaFire, GoFile, and Dropbox without extra browser clutter or manual link digging.</p>
      </div>
      <div class="feat-card">
        <div class="feat-top">
          <strong>Fast Multi-Stream &amp; Zero Idle Burn</strong>
          <span class="feat-tag">0% Idle · 32 MiB Cap</span>
        </div>
        <p>Saturates your connection with adaptive parallel streams and uses ~0% CPU when idle—resuming safely after Wi-Fi drops or restarts.</p>
      </div>
    </div>
  </div>
</body>
</html>`;

// 4. small-promo-tile-440x280.png — Pure transparent logo directly on ocean-teal wave tile (NO white box!)
const PROMO_HTML = `<!doctype html>
<html>
<head>
<meta charset="utf-8" />
<style>
  ${COMMON_CSS}
  body {
    width: 440px; height: 280px;
    background:
      radial-gradient(ellipse at 50% 10%, rgba(168, 240, 250, 0.36) 0%, transparent 58%),
      linear-gradient(155deg, #1b657d 0%, #1587a0 48%, #1bb2ba 84%, #31cabd 100%);
    position: relative;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    text-align: center;
  }
  canvas {
    position: absolute;
    inset: 0;
    width: 440px;
    height: 280px;
    opacity: 0.92;
  }
  .top-sheen {
    position: absolute; inset: 0; pointer-events: none;
    background: linear-gradient(180deg, rgba(255,255,255,0.22) 0%, transparent 32%);
  }
  .promo-content {
    position: relative;
    z-index: 4;
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 8px;
    margin-top: -10px;
  }
  .raw-logo {
    width: 78px;
    height: 78px;
    display: block;
    object-fit: contain;
    filter: drop-shadow(0 5px 14px rgba(5, 36, 50, 0.36));
  }
  h1 {
    margin: 0;
    font-size: 32px;
    font-weight: 780;
    letter-spacing: -0.025em;
    color: #ffffff;
    text-shadow: 0 2px 14px rgba(4, 34, 48, 0.48);
  }
  p {
    margin: -4px 0 2px;
    font-size: 14px;
    font-weight: 600;
    color: #f0fdff;
    text-shadow: 0 1px 8px rgba(4, 34, 48, 0.45);
  }
  .sub-pill {
    padding: 4px 12px;
    border-radius: 999px;
    font-size: 10.5px;
    font-weight: 650;
    color: #ffffff;
    background: rgba(10, 44, 58, 0.30);
    border: 1px solid rgba(255, 255, 255, 0.42);
  }
</style>
</head>
<body>
  <canvas id="promoCanvas"></canvas>
  <div class="top-sheen"></div>
  <div class="promo-content">
    <img class="raw-logo" src="${LOGO_URI}" alt="SignalField" />
    <h1>SignalField</h1>
    <p>Multi-Stream Download Engine</p>
    <span class="sub-pill">Chrome · Edge · Firefox Capture</span>
  </div>
  <script>${meshScript("promoCanvas")}</script>
</body>
</html>`;

function renderToPng(name, html, width, height, { transparent = false } = {}) {
  const htmlPath = join(TMP_DIR, `${name}.html`);
  const rawPng = join(TMP_DIR, `${name}.raw.png`);
  const outPng = join(OUT_DIR, `${name}.png`);
  writeFileSync(htmlPath, html, "utf8");

  const args = [
    "--headless=new",
    "--disable-gpu",
    "--no-sandbox",
    "--hide-scrollbars",
    "--force-device-scale-factor=1",
    `--window-size=${width},${height + 140}`,
    ...(transparent ? ["--default-background-color=00000000"] : []),
    `--screenshot=${rawPng}`,
    "file:///" + htmlPath.replace(/\\/g, "/"),
  ];
  execFileSync(BROWSER, args, { windowsHide: true, stdio: "ignore" });

  const fmt = transparent ? "Format32bppArgb" : "Format24bppRgb";
  const ps = [
    "Add-Type -AssemblyName System.Drawing;",
    `$src = [System.Drawing.Bitmap]::FromFile('${rawPng}');`,
    `$dst = New-Object System.Drawing.Bitmap(${width}, ${height}, [System.Drawing.Imaging.PixelFormat]::${fmt});`,
    `$g = [System.Drawing.Graphics]::FromImage($dst);`,
    ...(transparent ? [`$g.Clear([System.Drawing.Color]::Transparent);`] : []),
    `$g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic;`,
    `$g.DrawImage($src, (New-Object System.Drawing.Rectangle(0, 0, ${width}, ${height})), (New-Object System.Drawing.Rectangle(0, 0, ${width}, ${height})), [System.Drawing.GraphicsUnit]::Pixel);`,
    `$g.Dispose(); $src.Dispose();`,
    `$dst.Save('${outPng}', [System.Drawing.Imaging.ImageFormat]::Png);`,
    `$dst.Dispose();`,
  ].join(" ");
  execFileSync("powershell", ["-NoProfile", "-Command", ps], { windowsHide: true });
}

function inspectPngHeader(filePath) {
  const buf = readFileSync(filePath);
  const sig = buf.subarray(0, 8).toString("hex");
  if (sig !== "89504e470d0a1a0a") throw new Error(`${filePath} is not a valid PNG`);
  const width = buf.readUInt32BE(16);
  const height = buf.readUInt32BE(20);
  const bitDepth = buf[24];
  const colorType = buf[25];
  const colorName =
    colorType === 2 ? "24-bit RGB (opaque, NO alpha)" :
    colorType === 6 ? "32-bit RGBA (with alpha)" :
    `colorType=${colorType}`;
  return { width, height, bitDepth, colorType, colorName };
}

renderToPng("store-icon-128x128", ICON_HTML, 128, 128, { transparent: true });
renderToPng("screenshot-1-live-signal-1280x800", SHOT1_HTML, 1280, 800, { transparent: false });
renderToPng("screenshot-2-archive-bundling-1280x800", SHOT2_HTML, 1280, 800, { transparent: false });
renderToPng("small-promo-tile-440x280", PROMO_HTML, 440, 280, { transparent: false });

rmSync(TMP_DIR, { recursive: true, force: true });

for (const [file, expW, expH, expColorType] of [
  ["store-icon-128x128.png", 128, 128, null],
  ["screenshot-1-live-signal-1280x800.png", 1280, 800, 2],
  ["screenshot-2-archive-bundling-1280x800.png", 1280, 800, 2],
  ["small-promo-tile-440x280.png", 440, 280, 2],
]) {
  const p = join(OUT_DIR, file);
  const info = inspectPngHeader(p);
  console.log(`${file}: ${info.width}x${info.height} bitDepth=${info.bitDepth} colorType=${info.colorType} (${info.colorName})`);
  if (info.width !== expW || info.height !== expH) {
    throw new Error(`${file} dimension mismatch: got ${info.width}x${info.height}, expected ${expW}x${expH}`);
  }
  if (expColorType !== null && info.colorType !== expColorType) {
    throw new Error(`${file} colorType mismatch: got ${info.colorType}, expected ${expColorType}`);
  }
}
