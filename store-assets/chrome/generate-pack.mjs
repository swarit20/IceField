import fs from 'node:fs';
import path from 'node:path';
import os from 'node:os';
import { execFileSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { BASE_CSS, LOGO_URI, meshRenderJs } from './showcase/templates.mjs';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const SHOWCASE_DIR = path.join(__dirname, 'showcase');
const CAPTURES_DIR = path.join(SHOWCASE_DIR, 'captures');
const EXPORTS_DIR = path.join(__dirname, 'exports');

fs.mkdirSync(EXPORTS_DIR, { recursive: true });

function pngInfo(fileName) {
  const full = path.join(CAPTURES_DIR, fileName);
  if (!fs.existsSync(full)) {
    throw new Error(`Missing real app capture: ${full}. Run capture-real.mjs first.`);
  }
  const buf = fs.readFileSync(full);
  return {
    uri: 'data:image/png;base64,' + buf.toString('base64'),
    width: buf.readUInt32BE(16),
    height: buf.readUInt32BE(20),
  };
}

const EXT_1X = pngInfo('real-ext.png');
const EXT_2X = pngInfo('real-ext-2x.png');
const APP_FULL_1X = pngInfo('real-app-full.png');
const APP_ECO_1X = pngInfo('real-app-eco.png');
const APP_PEAK_1X = pngInfo('real-app-mesh-peak.png');
const APP_VIDEO_1X = pngInfo('real-app-video-capture.png');
const APP_OVERVIEW_1X = pngInfo('real-app-overview-1x.png');
const APP_MARQUEE_2X = pngInfo('real-app-marquee-2x.png');
const COMPLETE_1X = pngInfo('real-complete.png');

function findBrowser() {
  const candidates = [
    process.env.CHROME_PATH,
    'C:/Program Files/Google/Chrome/Application/chrome.exe',
    'C:/Program Files (x86)/Google/Chrome/Application/chrome.exe',
    path.join(process.env.LOCALAPPDATA || '', 'Google/Chrome/Application/chrome.exe'),
    'C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe',
    'C:/Program Files/Microsoft/Edge/Application/msedge.exe',
  ].filter(Boolean);
  for (const p of candidates) {
    if (fs.existsSync(p)) return p;
  }
  throw new Error('Could not find Chrome or Edge binary');
}

const BROWSER_PATH = findBrowser();

const SHARED_FRAME_CSS = `
  .cap-frame {
    display: block;
    border-radius: 16px;
    border: 1px solid rgba(255, 255, 255, 0.92);
    box-shadow:
      0 22px 52px rgba(18, 44, 56, 0.20),
      0 5px 16px rgba(18, 44, 56, 0.08);
  }
  .handoff-pill {
    margin-top: 12px;
    padding: 11px 14px;
    border-radius: 16px;
    background: linear-gradient(155deg, rgba(255,255,255,0.96), rgba(235,249,254,0.92));
    border: 1.5px solid rgba(255,255,255,0.96);
    box-shadow: inset 0 1px 0 #fff, 0 10px 26px rgba(22, 35, 40, 0.10);
    display: flex;
    align-items: center;
    gap: 10px;
  }
  .handoff-arrow {
    width: 30px; height: 30px; flex-shrink: 0; border-radius: 999px;
    display: grid; place-items: center; font-weight: 800; font-size: 14px;
    color: #163b14; border: 1px solid rgba(102, 166, 62, 0.72);
    background: linear-gradient(180deg, #f7ffe5, #b8e37b);
    box-shadow: inset 0 1px 0 #fff, 0 2px 6px rgba(68,132,54,0.18);
  }
  .handoff-pill strong { display: block; font-size: 12px; color: #162328; }
  .handoff-pill small { display: block; font-size: 11px; color: #436270; }
`;

// 1. store-icon-128x128.png (official transparent logo supersampled 2x -> 128x128)
const ICON_HTML = `<!doctype html><html><head><meta charset="utf-8" /><style>
  html, body {
    margin: 0; padding: 0; width: 128px; height: 128px;
    background: transparent; overflow: hidden;
    display: grid; place-items: center;
  }
  img { width: 100px; height: 100px; object-fit: contain; display: block; }
</style></head><body><img src="${LOGO_URI}" alt="SignalField" /></body></html>`;

// 2. screenshot-1-instant-capture-1280x800.png (EXACT 1:1 native pixel placement: 356px Ext + 844px App)
const SHOT1_HTML = `<!doctype html><html><head><meta charset="utf-8" /><style>
  ${BASE_CSS}
  ${SHARED_FRAME_CSS}
  body {
    width: 1280px; height: 800px; overflow: hidden;
    padding: 20px 28px 24px;
    display: flex; flex-direction: column; gap: 16px;
  }
  .s1-stage {
    flex: 1; min-height: 0;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 24px;
  }
  .s1-left { width: ${EXT_1X.width}px; flex-shrink: 0; }
  .s1-ext { width: ${EXT_1X.width}px; height: ${EXT_1X.height}px; border-radius: 16px; }
  .s1-app { width: ${APP_FULL_1X.width}px; height: ${APP_FULL_1X.height}px; border-radius: 16px; flex-shrink: 0; }
</style></head><body class="aero-backdrop">
  <header class="sc-head">
    <div class="sc-head-left">
      <img class="sc-logo-raw" src="${LOGO_URI}" alt="SignalField" />
      <div>
        <h1>Instant Browser Capture</h1>
        <p>Catch downloads automatically with smart file-type &amp; size filters.</p>
      </div>
    </div>
    <div class="sc-pills">
      <span class="sc-pill">Chrome · Edge · Brave</span>
      <span class="sc-pill is-lime">Native Messaging Bridge</span>
    </div>
  </header>
  <div class="s1-stage">
    <div class="s1-left">
      <img class="cap-frame s1-ext" src="${EXT_1X.uri}" alt="SignalField Browser Extension" />
      <div class="handoff-pill">
        <span class="handoff-arrow">→</span>
        <div>
          <strong>Instant Handoff to Desktop Queue</strong>
          <small>Splits downloads across multi-stream connections</small>
        </div>
      </div>
    </div>
    <img class="cap-frame s1-app" src="${APP_FULL_1X.uri}" alt="SignalField Transfers Queue" />
  </div>
</body></html>`;

// 3. screenshot-2-speed-ping-test-1280x800.png (EXACT 1:1 native pixel placement: 1140x666)
const SHOT2_HTML = `<!doctype html><html><head><meta charset="utf-8" /><style>
  ${BASE_CSS}
  ${SHARED_FRAME_CSS}
  body {
    width: 1280px; height: 800px; overflow: hidden;
    padding: 20px 36px 24px;
    display: flex; flex-direction: column; gap: 16px;
  }
  .s-center {
    flex: 1; min-height: 0;
    display: flex; align-items: center; justify-content: center;
  }
  .s2-app {
    width: ${APP_ECO_1X.width}px; height: ${APP_ECO_1X.height}px;
    border-radius: 18px;
  }
</style></head><body class="aero-backdrop">
  <header class="sc-head">
    <div class="sc-head-left">
      <img class="sc-logo-raw" src="${LOGO_URI}" alt="SignalField" />
      <div>
        <h1>Built-in Speed &amp; Ping Test</h1>
        <p>Check your real connection speed and latency right inside your download manager.</p>
      </div>
    </div>
    <div class="sc-pills">
      <span class="sc-pill">Zero External Speed Sites Needed</span>
      <span class="sc-pill is-lime">14 ms Ping · Live Telemetry</span>
    </div>
  </header>
  <div class="s-center">
    <img class="cap-frame s2-app" src="${APP_ECO_1X.uri}" alt="SignalField Built-in Speed and Ping Test" />
  </div>
</body></html>`;

// 4. screenshot-3-video-capture-1280x800.png (EXACT 1:1 native pixel placement: 1140x666)
const SHOT3_HTML = `<!doctype html><html><head><meta charset="utf-8" /><style>
  ${BASE_CSS}
  ${SHARED_FRAME_CSS}
  body {
    width: 1280px; height: 800px; overflow: hidden;
    padding: 20px 36px 24px;
    display: flex; flex-direction: column; gap: 16px;
  }
  .s-center {
    flex: 1; min-height: 0;
    display: flex; align-items: center; justify-content: center;
  }
  .s3-app {
    width: ${APP_VIDEO_1X.width}px; height: ${APP_VIDEO_1X.height}px;
    border-radius: 18px;
  }
</style></head><body class="aero-backdrop">
  <header class="sc-head">
    <div class="sc-head-left">
      <img class="sc-logo-raw" src="${LOGO_URI}" alt="SignalField" />
      <div>
        <h1>Built-In Video &amp; Audio Capture</h1>
        <p>Paste any video link to pick 1080p, 720p, 480p, or audio formats in one click.</p>
      </div>
    </div>
    <div class="sc-pills">
      <span class="sc-pill">Video &amp; Audio Selector</span>
      <span class="sc-pill is-lime">Parallel Stream Engine</span>
    </div>
  </header>
  <div class="s-center">
    <img class="cap-frame s3-app" src="${APP_VIDEO_1X.uri}" alt="SignalField Built-In Video and Audio Capture" />
  </div>
</body></html>`;

// 5. screenshot-4-verified-safe-1280x800.png (EXACT 1:1 native pixel placement: 480px CompletePopup)
const SHOT4_HTML = `<!doctype html><html><head><meta charset="utf-8" /><style>
  ${BASE_CSS}
  ${SHARED_FRAME_CSS}
  body {
    width: 1280px; height: 800px; overflow: hidden;
    padding: 30px 46px 34px;
    display: flex; flex-direction: column; gap: 22px;
  }
  .safety-grid {
    flex: 1; min-height: 0;
    display: grid;
    grid-template-columns: 520px minmax(0, 1fr);
    gap: 34px;
    align-items: center;
  }
  .s4-complete {
    width: ${COMPLETE_1X.width}px; height: ${COMPLETE_1X.height}px;
    display: block; margin: 0 auto;
    border-radius: 22px;
    box-shadow: 0 28px 64px rgba(18, 44, 56, 0.22), 0 6px 18px rgba(18, 44, 56, 0.08);
  }
  .safety-notes { display: grid; gap: 16px; }
  .note-card {
    padding: 18px 20px; border-radius: 18px;
    background: linear-gradient(160deg, rgba(255,255,255,0.95), rgba(242,251,254,0.92));
    border: 1.5px solid rgba(255,255,255,0.96);
    box-shadow: inset 0 1px 0 #fff, 0 12px 28px rgba(22,35,40,0.08);
    display: grid; gap: 6px;
  }
  .note-top { display: flex; align-items: center; justify-content: space-between; gap: 12px; }
  .note-top strong { font-size: 15px; color: #162328; }
  .note-tag {
    padding: 4px 11px; border-radius: 999px; font: 650 11px var(--mono); white-space: nowrap;
    color: #184a5c; background: #e8f7fc; border: 1px solid rgba(89,169,191,0.45);
  }
  .note-tag.green {
    color: #16562e;
    background: linear-gradient(180deg,#f2ffe4,#c9f2a4);
    border-color: rgba(98,162,62,0.52);
  }
  .note-card p { margin: 0; font-size: 13px; color: #416575; line-height: 1.48; }
</style></head><body class="aero-backdrop">
  <header class="sc-head">
    <div class="sc-head-left">
      <img class="sc-logo-raw" src="${LOGO_URI}" alt="SignalField" />
      <div>
        <h1>Automatic Safety Check</h1>
        <p>Every completed download is scanned locally before you open it.</p>
      </div>
    </div>
    <div class="sc-pills">
      <span class="sc-pill">Pre-Flight Disk Space Guard</span>
      <span class="sc-pill is-lime">Local Antivirus Ready</span>
    </div>
  </header>
  <div class="safety-grid">
    <img class="s4-complete" src="${COMPLETE_1X.uri}" alt="SignalField Download Complete Dialog" />
    <div class="safety-notes">
      <div class="note-card">
        <div class="note-top"><strong>Non-Blocking Local Antivirus Scan</strong><span class="note-tag green">Verified clean</span></div>
        <p>Works with Windows Defender and local antivirus scanners without interrupting active downloads in your queue.</p>
      </div>
      <div class="note-card">
        <div class="note-top"><strong>SHA-256 &amp; Pre-Flight Disk Checks</strong><span class="note-tag">Built-in Safety</span></div>
        <p>Checks available storage space before starting and protects against accidental file overwrites.</p>
      </div>
      <div class="note-card">
        <div class="note-top"><strong>Crash-Safe Pause &amp; Resume</strong><span class="note-tag">SQLite WAL</span></div>
        <p>Saves exact multi-stream progress cleanly—even after a sudden Wi-Fi drop or PC restart.</p>
      </div>
    </div>
  </div>
</body></html>`;

// 6. screenshot-5-faster-downloads-1280x800.png (5th 1280x800 screenshot matching CWS "Up to 5" 1280x800 spec)
const SHOT5_HTML = `<!doctype html><html><head><meta charset="utf-8" /><style>
  ${BASE_CSS}
  ${SHARED_FRAME_CSS}
  body {
    width: 1280px; height: 800px; overflow: hidden;
    padding: 22px 32px 26px;
    display: flex; flex-direction: column; gap: 18px;
  }
  .s5-stage {
    flex: 1; min-height: 0;
    display: flex; align-items: center; justify-content: space-between; gap: 22px;
  }
  .s5-app { width: ${APP_OVERVIEW_1X.width}px; height: ${APP_OVERVIEW_1X.height}px; border-radius: 16px; flex-shrink: 0; }
  .s5-right { width: ${EXT_1X.width}px; flex-shrink: 0; display: grid; gap: 12px; }
  .s5-ext { width: ${EXT_1X.width}px; height: ${EXT_1X.height}px; border-radius: 16px; }
  .s5-badges { display: grid; gap: 8px; }
  .s5-badge {
    padding: 10px 14px; border-radius: 14px;
    background: linear-gradient(155deg, rgba(255,255,255,0.96), rgba(235,249,254,0.92));
    border: 1.5px solid rgba(255,255,255,0.96);
    box-shadow: inset 0 1px 0 #fff, 0 8px 22px rgba(22, 35, 40, 0.08);
    display: flex; align-items: center; justify-content: space-between;
  }
  .s5-badge strong { font-size: 12.5px; color: #162328; }
  .s5-badge span {
    padding: 3px 9px; border-radius: 999px; font: 650 10.5px var(--mono);
    color: #16562e; background: linear-gradient(180deg, #f2ffe4, #c9f2a4);
    border: 1px solid rgba(98,162,62,0.52);
  }
</style></head><body class="aero-backdrop">
  <header class="sc-head">
    <div class="sc-head-left">
      <img class="sc-logo-raw" src="${LOGO_URI}" alt="SignalField" />
      <div>
        <h1>Faster, Smarter Browser Downloads</h1>
        <p>Catch downloads in one click, test your real speed, and verify files locally.</p>
      </div>
    </div>
    <div class="sc-pills">
      <span class="sc-pill">Instant Capture</span>
      <span class="sc-pill is-lime">Verified Safe</span>
    </div>
  </header>
  <div class="s5-stage">
    <img class="cap-frame s5-app" src="${APP_OVERVIEW_1X.uri}" alt="SignalField Transfers Dashboard" />
    <div class="s5-right">
      <img class="cap-frame s5-ext" src="${EXT_1X.uri}" alt="SignalField Extension Popup" />
      <div class="s5-badges">
        <div class="s5-badge"><strong>Zero Tracking · 100% Local</strong><span>Private</span></div>
      </div>
    </div>
  </div>
</body></html>`;

// 7. small-promo-tile-440x280.png (rendered @2x then HighQualityBicubic downsampled)
const PROMO_SMALL_HTML = `<!doctype html><html><head><meta charset="utf-8" /><style>
  ${BASE_CSS}
  body {
    width: 440px; height: 280px; overflow: hidden; position: relative;
    background: linear-gradient(155deg, #2f6b80 0%, #247d94 46%, #3f9eb4 82%, #59a9bf 100%);
    display: flex; flex-direction: column; align-items: center; justify-content: center; text-align: center;
  }
  canvas { position: absolute; inset: 0; width: 440px; height: 280px; }
  .sheen { position: absolute; inset: 0; pointer-events: none; background: linear-gradient(180deg, rgba(255,255,255,0.24) 0%, transparent 34%); }
  .promo-inner { position: relative; z-index: 4; display: flex; flex-direction: column; align-items: center; gap: 7px; margin-top: -10px; }
  .promo-logo { width: 78px; height: 78px; object-fit: contain; display: block; filter: drop-shadow(0 5px 14px rgba(10,36,48,0.34)); }
  h1 { margin: 0; font-size: 32px; font-weight: 780; letter-spacing: -0.025em; color: #fff; text-shadow: 0 2px 12px rgba(10,32,44,0.44); }
  p { margin: -2px 0 0; font-size: 14px; font-weight: 600; color: #f0fdff; text-shadow: 0 1px 8px rgba(10,32,44,0.44); }
</style></head><body>
  <canvas id="cPromo"></canvas><div class="sheen"></div>
  <div class="promo-inner">
    <img class="promo-logo" src="${LOGO_URI}" alt="SignalField" />
    <h1>SignalField</h1>
    <p>Fast, Safe Download Capture</p>
  </div>
  <script>${meshRenderJs('cPromo', { rows: 42, cols: 80, waveAmp: 0.34, seedOffset: 1.0, crestBoost: 0.72 })}</script>
</body></html>`;

// 7. marquee-promo-tile-1400x560.png (Flat orthographic crisp 2x captures, zero perspective blur)
const PROMO_MARQUEE_HTML = `<!doctype html><html><head><meta charset="utf-8" /><style>
  ${BASE_CSS}
  ${SHARED_FRAME_CSS}
  body {
    width: 1400px; height: 560px; overflow: hidden; padding: 28px 40px;
    background:
      radial-gradient(ellipse at 92% 94%, rgba(184, 227, 123, 0.44) 0%, transparent 56%),
      radial-gradient(ellipse at 10% 10%, rgba(140, 218, 240, 0.50) 0%, transparent 52%),
      linear-gradient(148deg, #d6eef4 0%, #eaf6fa 48%, #d8f0ea 100%);
    display: grid;
    grid-template-columns: 428px minmax(0, 1fr);
    gap: 24px;
    align-items: center;
  }
  .mq-left { display: grid; gap: 14px; }
  .mq-brand { display: flex; align-items: center; gap: 14px; }
  .mq-brand img { width: 62px; height: 62px; object-fit: contain; display: block; filter: drop-shadow(0 5px 12px rgba(22,35,40,0.16)); }
  .mq-brand span { font-size: 20px; font-weight: 740; color: #184a5c; letter-spacing: -0.02em; }
  .mq-left h1 {
    margin: 0; font-size: 42px; font-weight: 800; line-height: 1.08; letter-spacing: -0.03em; color: #162328;
  }
  .mq-left p { margin: 0; font-size: 15px; color: #365c6b; line-height: 1.48; }
  .mq-pills { display: flex; flex-wrap: wrap; gap: 8px; margin-top: 4px; }
  .mq-pill {
    padding: 7px 14px; border-radius: 999px; font-size: 12.5px; font-weight: 660; color: #164458;
    background: linear-gradient(180deg, rgba(255,255,255,0.98), rgba(224,246,253,0.92));
    border: 1px solid rgba(89, 169, 191, 0.54);
    box-shadow: inset 0 1px 0 #fff, 0 4px 12px rgba(47,107,128,0.10);
  }
  .mq-pill.lime { color: #163b14; border-color: rgba(102,166,62,0.62); background: linear-gradient(180deg, #f7ffe5, #b8e37b); }

  .mq-stage {
    display: flex; align-items: center; justify-content: flex-end; gap: 16px;
  }
  .mq-app-img {
    width: 590px; height: auto; border-radius: 14px;
  }
  .mq-ext-img {
    width: 266px; height: auto; border-radius: 14px;
  }
</style></head><body>
  <div class="mq-left">
    <div class="mq-brand">
      <img src="${LOGO_URI}" alt="SignalField" />
      <span>SignalField</span>
    </div>
    <h1>Faster, Smarter Browser Downloads</h1>
    <p>Catch downloads in one click, check your real connection speed, watch live 3D signal waves, and stay protected with local antivirus checks.</p>
    <div class="mq-pills">
      <span class="mq-pill lime">Instant Capture</span>
      <span class="mq-pill">Built-in Speed &amp; Ping</span>
      <span class="mq-pill">Verified Safe</span>
    </div>
  </div>
  <div class="mq-stage">
    <img class="cap-frame mq-app-img" src="${APP_MARQUEE_2X.uri}" alt="SignalField Transfers and 3D Mesh" />
    <img class="cap-frame mq-ext-img" src="${EXT_2X.uri}" alt="SignalField Extension Popup" />
  </div>
</body></html>`;

// Remove stale marquee from exports/ so exports/ contains strictly the exact CWS upload slots visible
const staleMarquee = path.join(EXPORTS_DIR, 'marquee-promo-tile-1400x560.png');
if (fs.existsSync(staleMarquee)) fs.rmSync(staleMarquee, { force: true });

// Notice: screenshots 1-5 use scale: 1 (pure 1:1 native pixel-exact, ZERO resampling blur);
// icon + promo tiles use scale: 2 + HighQualityBicubic supersampling.
// Notice marquee-promo-tile-1400x560.png goes into store-assets/chrome/ directly (optional CWS marquee slot)
// so store-assets/chrome/exports/ holds strictly the 5x 1280x800 screenshots, 440x280 small promo, and 128x128 icon.
const EXPORTS = [
  { name: 'store-icon-128x128.png', outDir: EXPORTS_DIR, width: 128, height: 128, renderScale: 2, opaque24: false, transparent: true, html: ICON_HTML },
  { name: 'screenshot-1-instant-capture-1280x800.png', outDir: EXPORTS_DIR, width: 1280, height: 800, renderScale: 1, opaque24: true, transparent: false, html: SHOT1_HTML },
  { name: 'screenshot-2-speed-ping-test-1280x800.png', outDir: EXPORTS_DIR, width: 1280, height: 800, renderScale: 1, opaque24: true, transparent: false, html: SHOT2_HTML },
  { name: 'screenshot-3-video-capture-1280x800.png', outDir: EXPORTS_DIR, width: 1280, height: 800, renderScale: 1, opaque24: true, transparent: false, html: SHOT3_HTML },
  { name: 'screenshot-4-verified-safe-1280x800.png', outDir: EXPORTS_DIR, width: 1280, height: 800, renderScale: 1, opaque24: true, transparent: false, html: SHOT4_HTML },
  { name: 'screenshot-5-faster-downloads-1280x800.png', outDir: EXPORTS_DIR, width: 1280, height: 800, renderScale: 1, opaque24: true, transparent: false, html: SHOT5_HTML },
  { name: 'small-promo-tile-440x280.png', outDir: EXPORTS_DIR, width: 440, height: 280, renderScale: 2, opaque24: true, transparent: false, html: PROMO_SMALL_HTML },
  { name: 'marquee-promo-tile-1400x560.png', outDir: __dirname, width: 1400, height: 560, renderScale: 2, opaque24: true, transparent: false, html: PROMO_MARQUEE_HTML },
];

const tempDir = fs.mkdtempSync(path.join(os.tmpdir(), 'sf-cws-pack-'));
const psConversions = [];

try {
  for (const item of EXPORTS) {
    const htmlPath = path.join(tempDir, item.name + '.html');
    const rawPng = path.join(tempDir, item.name + '.raw.png');
    const finalPng = path.join(item.outDir, item.name);
    fs.writeFileSync(htmlPath, item.html, 'utf8');

    const s = item.renderScale;
    const args = [
      '--headless=new',
      '--no-first-run',
      '--no-default-browser-check',
      '--disable-gpu',
      '--hide-scrollbars',
      `--window-size=${item.width},${item.height + 140}`,
      `--force-device-scale-factor=${s}`,
      '--virtual-time-budget=2200',
      `--screenshot=${rawPng}`,
      ...(item.transparent ? ['--default-background-color=00000000'] : []),
      'file:///' + htmlPath.replace(/\\/g, '/'),
    ];
    execFileSync(BROWSER_PATH, args, { stdio: 'ignore' });
    psConversions.push({ rawPng, finalPng, width: item.width, height: item.height, srcWidth: item.width * s, srcHeight: item.height * s, opaque24: item.opaque24, exact: s === 1 });
  }

  const psLines = [
    'Add-Type -AssemblyName System.Drawing',
    ...psConversions.map((c) => {
      const pf = c.opaque24 ? 'Format24bppRgb' : 'Format32bppArgb';
      const interp = c.exact ? 'NearestNeighbor' : 'HighQualityBicubic';
      return [
        `$src = [System.Drawing.Bitmap]::FromFile('${c.rawPng.replace(/'/g, "''")}')`,
        `$bmp = New-Object System.Drawing.Bitmap(${c.width}, ${c.height}, [System.Drawing.Imaging.PixelFormat]::${pf})`,
        `$g = [System.Drawing.Graphics]::FromImage($bmp)`,
        `$g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::${interp}`,
        `$g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::HighQuality`,
        `$g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality`,
        `$g.CompositingQuality = [System.Drawing.Drawing2D.CompositingQuality]::HighQuality`,
        `$g.DrawImage($src, (New-Object System.Drawing.Rectangle(0, 0, ${c.width}, ${c.height})), (New-Object System.Drawing.Rectangle(0, 0, ${c.srcWidth}, ${c.srcHeight})), [System.Drawing.GraphicsUnit]::Pixel)`,
        `$g.Dispose()`,
        `$src.Dispose()`,
        `$bmp.Save('${c.finalPng.replace(/'/g, "''")}', [System.Drawing.Imaging.ImageFormat]::Png)`,
        `$bmp.Dispose()`,
      ].join('; ');
    }),
  ];
  const psScriptPath = path.join(tempDir, 'convert.ps1');
  fs.writeFileSync(psScriptPath, psLines.join('\n'), 'utf8');
  execFileSync('powershell', ['-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', psScriptPath], { windowsHide: true });
} finally {
  fs.rmSync(tempDir, { recursive: true, force: true });
}

const previewHtml = `<!doctype html><html><head><meta charset="utf-8" />
<title>SignalField — Chrome Web Store Exported Assets Preview</title>
<style>
  body { margin: 0; padding: 32px; font-family: system-ui, sans-serif; background: #eaf4f8; color: #162328; display: grid; gap: 28px; }
  h1 { margin: 0; font-size: 24px; }
  .card { background: #fff; padding: 20px; border-radius: 16px; box-shadow: 0 8px 24px rgba(22,35,40,0.08); display: grid; gap: 12px; }
  .meta { font-family: ui-monospace, monospace; font-size: 13px; color: #3d6373; }
  .icon-row { display: flex; gap: 20px; align-items: center; }
  .bg-light { padding: 16px; border-radius: 12px; background: #f8fcfe; border: 1px solid #d5e8ef; }
  .bg-dark { padding: 16px; border-radius: 12px; background: #182329; border: 1px solid #2b3f4a; }
  img.asset { max-width: 100%; height: auto; border-radius: 10px; border: 1px solid #d7e6ec; display: block; }
</style></head><body>
  <h1>SignalField Chrome Web Store Exports (1:1 Pixel-Exact Real App Captures)</h1>
  <div class="card">
    <div class="meta">store-icon-128x128.png · 128 × 128 · Transparent Icon on Light &amp; Dark Store Themes</div>
    <div class="icon-row">
      <div class="bg-light"><img src="exports/store-icon-128x128.png" width="128" height="128" alt="Light theme icon" /></div>
      <div class="bg-dark"><img src="exports/store-icon-128x128.png" width="128" height="128" alt="Dark theme icon" /></div>
    </div>
  </div>
  ${EXPORTS.filter(e => e.outDir === EXPORTS_DIR && e.name !== 'store-icon-128x128.png').map(e => `
  <div class="card">
    <div class="meta">${e.name} · ${e.width} × ${e.height} px · 24-bit Opaque RGB PNG</div>
    <img class="asset" src="exports/${e.name}" alt="${e.name}" />
  </div>`).join('')}
</body></html>`;
fs.writeFileSync(path.join(__dirname, 'exports-preview.html'), previewHtml, 'utf8');

for (const item of EXPORTS) {
  const buf = fs.readFileSync(path.join(item.outDir, item.name));
  const w = buf.readUInt32BE(16);
  const h = buf.readUInt32BE(20);
  const bitDepth = buf[24];
  const colorType = buf[25];
  console.log(`${path.relative(__dirname, path.join(item.outDir, item.name))}: ${w}x${h} bitDepth=${bitDepth} colorType=${colorType}`);
}
