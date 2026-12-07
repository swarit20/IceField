import fs from 'node:fs';
import path from 'node:path';
import http from 'node:http';
import os from 'node:os';
import net from 'node:net';
import { execFileSync, spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.resolve(__dirname, '../..');
const DIST_DIR = path.join(ROOT, 'dist');
const EXT_DIR = path.join(ROOT, 'extension');
const CAPTURES_DIR = path.join(__dirname, 'showcase/captures');

fs.mkdirSync(CAPTURES_DIR, { recursive: true });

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

function getFreePort() {
  return new Promise((resolve, reject) => {
    const s = net.createServer();
    s.listen(0, '127.0.0.1', () => {
      const port = s.address().port;
      s.close(() => resolve(port));
    });
    s.on('error', reject);
  });
}

function createMimeServer() {
  const mime = {
    '.html': 'text/html; charset=utf-8',
    '.js': 'application/javascript; charset=utf-8',
    '.mjs': 'application/javascript; charset=utf-8',
    '.css': 'text/css; charset=utf-8',
    '.svg': 'image/svg+xml',
    '.png': 'image/png',
    '.jpg': 'image/jpeg',
    '.woff2': 'font/woff2',
    '.json': 'application/json',
  };
  const server = http.createServer((req, res) => {
    const cleanUrl = (req.url || '/').split('?')[0];
    let filePath;
    if (cleanUrl.startsWith('/extension/')) {
      filePath = path.join(EXT_DIR, cleanUrl.slice('/extension/'.length));
    } else if (cleanUrl.startsWith('/store-assets/')) {
      filePath = path.join(ROOT, cleanUrl.slice(1));
    } else {
      const rel = cleanUrl === '/' ? 'index.html' : cleanUrl.slice(1);
      filePath = path.join(DIST_DIR, rel);
      if (!fs.existsSync(filePath) || fs.statSync(filePath).isDirectory()) {
        filePath = path.join(DIST_DIR, 'index.html');
      }
    }
    if (!fs.existsSync(filePath)) {
      res.writeHead(404);
      res.end('Not found: ' + cleanUrl);
      return;
    }
    const ext = path.extname(filePath).toLowerCase();
    res.writeHead(200, { 'Content-Type': mime[ext] || 'application/octet-stream', 'Cache-Control': 'no-store' });
    fs.createReadStream(filePath).pipe(res);
  });
  return new Promise((resolve) => {
    server.listen(0, '127.0.0.1', () => {
      resolve({ server, port: server.address().port });
    });
  });
}

class CDPClient {
  constructor(wsUrl) {
    this.wsUrl = wsUrl;
    this.nextId = 1;
    this.pending = new Map();
    this.events = new Map();
  }
  connect() {
    return new Promise((resolve, reject) => {
      this.ws = new WebSocket(this.wsUrl);
      this.ws.addEventListener('open', () => resolve());
      this.ws.addEventListener('error', (e) => reject(e.error || new Error('WebSocket error')));
      this.ws.addEventListener('message', (evt) => {
        const msg = JSON.parse(String(evt.data));
        if (msg.id) {
          const p = this.pending.get(msg.id);
          if (p) {
            this.pending.delete(msg.id);
            if (msg.error) p.reject(new Error(`${msg.error.message} (${msg.method || ''})`));
            else p.resolve(msg.result);
          }
        } else if (msg.method) {
          const list = this.events.get(msg.method);
          if (list) list.forEach(fn => fn(msg.params, msg.sessionId));
        }
      });
    });
  }
  send(method, params = {}, sessionId = undefined) {
    const id = this.nextId++;
    const payload = { id, method, params };
    if (sessionId) payload.sessionId = sessionId;
    return new Promise((resolve, reject) => {
      this.pending.set(id, { resolve, reject });
      this.ws.send(JSON.stringify(payload));
    });
  }
  on(method, fn) {
    if (!this.events.has(method)) this.events.set(method, []);
    this.events.get(method).push(fn);
  }
  close() {
    try { this.ws.close(); } catch {}
  }
}

async function waitForJsonVersion(debugPort) {
  const deadline = Date.now() + 12000;
  while (Date.now() < deadline) {
    try {
      const r = await fetch(`http://127.0.0.1:${debugPort}/json/version`);
      if (r.ok) return await r.json();
    } catch {}
    await new Promise(r => setTimeout(r, 120));
  }
  throw new Error('Timed out waiting for Chrome DevTools');
}

function makeTauriInitScript(config) {
  return `(() => {
    const CFG = ${JSON.stringify(config)};
    try {
      if (CFG.mode) localStorage.setItem('swiftfetch_signalfield_mode', CFG.mode);
      localStorage.setItem('swiftfetch_speed_unit', 'mbps');
    } catch {}

    const origRaf = window.requestAnimationFrame.bind(window);
    const origCancelRaf = window.cancelAnimationFrame.bind(window);
    let lastRafTime = performance.now();
    let rafQueue = new Map();
    let fakeRafId = 900000;
    let warpActive = false;

    window.requestAnimationFrame = (cb) => {
      if (!warpActive) {
        return origRaf((ts) => {
          lastRafTime = Math.max(lastRafTime, ts);
          cb(lastRafTime);
        });
      }
      const id = ++fakeRafId;
      rafQueue.set(id, cb);
      return id;
    };
    window.cancelAnimationFrame = (id) => {
      rafQueue.delete(id);
      origCancelRaf(id);
    };
    window.__SF_STEP_MESH__ = (steps = 8, stepMs = 42) => {
      warpActive = true;
      for (let i = 0; i < steps; i++) {
        lastRafTime += stepMs;
        const batch = Array.from(rafQueue.entries());
        rafQueue.clear();
        for (const [, fn] of batch) {
          try { fn(lastRafTime); } catch (e) { console.error(e); }
        }
      }
      warpActive = false;
    };

    window.isTauri = true;
    Object.defineProperty(document, 'hidden', { get: () => false, configurable: true });
    Object.defineProperty(document, 'visibilityState', { get: () => 'visible', configurable: true });
    document.hasFocus = () => true;

    let cbSeq = 1;
    let listenerSeq = 1;
    const callbacks = new Map();
    const listeners = new Map(); // eventId -> { event, handlerId }

    function emitEvent(eventName, payload) {
      for (const [id, entry] of listeners.entries()) {
        if (entry.event === eventName) {
          const fn = callbacks.get(entry.handlerId);
          if (fn) {
            try { fn({ event: eventName, id, payload }); } catch (e) { console.error(e); }
          }
        }
      }
    }
    window.__SF_EMIT__ = emitEvent;
    window.__SF_SET_SNAPSHOT__ = (snap) => {
      window.__SF_SNAPSHOT__ = snap;
      emitEvent('dashboard-changed', null);
    };
    window.__SF_SNAPSHOT__ = CFG.snapshot;

    window.__TAURI_EVENT_PLUGIN_INTERNALS__ = {
      unregisterListener(event, eventId) { listeners.delete(eventId); }
    };

    window.__TAURI_INTERNALS__ = {
      metadata: {
        currentWindow: { label: CFG.windowLabel || 'main' },
        currentWebview: { label: CFG.windowLabel || 'main' },
        windows: [{ label: CFG.windowLabel || 'main' }],
        webviews: [{ label: CFG.windowLabel || 'main', windowLabel: CFG.windowLabel || 'main' }]
      },
      transformCallback(callback, once = false) {
        const id = cbSeq++;
        callbacks.set(id, (...args) => {
          if (once) callbacks.delete(id);
          return callback(...args);
        });
        return id;
      },
      unregisterCallback(id) { callbacks.delete(id); },
      convertFileSrc(p) { return p; },
      async invoke(cmd, args = {}) {
        switch (cmd) {
          case 'plugin:event|listen': {
            const id = listenerSeq++;
            listeners.set(id, { event: args.event, handlerId: args.handler });
            return id;
          }
          case 'plugin:event|unlisten':
            listeners.delete(args.eventId);
            return null;
          case 'plugin:event|emit':
          case 'plugin:event|emit_to':
            emitEvent(args.event, args.payload);
            return null;
          case 'plugin:app|version':
            return '0.1.25';
          case 'plugin:window|is_maximized':
          case 'plugin:window|is_fullscreen':
            return false;
          case 'plugin:window|show':
          case 'plugin:window|set_focus':
          case 'plugin:window|set_size':
          case 'plugin:window|minimize':
          case 'plugin:window|toggle_maximize':
          case 'plugin:window|close':
          case 'plugin:window|start_dragging':
            return null;
          case 'browser_connected':
            return ['Chrome'];
          case 'dashboard':
            return window.__SF_SNAPSHOT__;
          case 'quota_usage':
          case 'quota_settings':
            return window.__SF_SNAPSHOT__.usage;
          case 'update_status':
            return { state: 'up_to_date', version: null };
          case 'av_settings':
            return { enabled: true, engine: 'Kaspersky', custom_path: '' };
          case 'queue_power_status':
            return { action: 'none', seconds: null };
          case 'host_rules':
            return [];
          case 'disk_space_warning':
            return null;
          case 'measure_ping':
            return [CFG.pingMs ?? 14, '1.1.1.1 (Cloudflare)'];
          case 'run_speed_test': {
            const targetPeakBps = (CFG.speedTestPeakMbps ?? 325.8) * 1e6 / 8;
            const targetAvgBps = (CFG.speedTestAvgMbps ?? 186.4) * 1e6 / 8;
            const testId = Date.now();
            const curve = [0.22, 0.30, 0.38, 0.44, 0.41, 0.50, 0.62, 0.68, 0.64, 0.74, 0.86, 0.94, 0.99, 0.93, 0.85, 0.80];
            const steps = CFG.speedTestHoldOpen ? 16 : 12;
            const delayMs = CFG.speedTestTickMs ?? 25;
            for (let i = 0; i < steps; i++) {
              await new Promise(r => setTimeout(r, delayMs));
              const factor = curve[i % curve.length];
              const bps = Math.round(targetPeakBps * factor);
              emitEvent('speed-test-tick', {
                test_id: testId,
                bps,
                mbps: (bps * 8) / 1e6,
                avg_bps: targetAvgBps,
                peak_bps: targetPeakBps,
                done: false,
                cancelled: false,
              });
            }
            if (CFG.speedTestHoldOpen) {
              // Hold testing open until screenshot is captured
              await new Promise(r => setTimeout(r, 15000));
            }
            emitEvent('speed-test-tick', {
              test_id: testId,
              bps: 0,
              mbps: 0,
              avg_bps: targetAvgBps,
              peak_bps: targetPeakBps,
              done: true,
              cancelled: false,
            });
            return {
              download_bytes: 120_000_000,
              upload_bytes: 0,
              probe_bytes: 0,
              download_bps: targetAvgBps,
              upload_bps: null,
              latency_ms: CFG.pingMs ?? 14,
              server: 'Cloudflare',
            };
          }
          default:
            return null;
        }
      }
    };
  })();`;
}

const makeExtInitScript = () => `(() => {
  window.chrome = {
    storage: {
      local: {
        async get(defaults) {
          return {
            ...(defaults || {}),
            captureEnabled: true,
            enabled: true,
            silentMode: false,
            minFileSizeMb: 0,
            minMB: 0,
            extensions: '',
            blacklistedDomains: [],
            excludedExtensions: [],
            lastResult: '',
          };
        },
        async set() {},
        async remove() {},
      },
      onChanged: { addListener() {} },
    },
    runtime: {
      async sendMessage(msg) {
        if (msg?.type === 'test-connection') {
          return { ok: true, status: 'ready', desktopReady: true };
        }
        return { ok: true };
      },
    },
  };
})();`;

function makeSnapshot({ items = [], packages = [], free = 259.38e9 } = {}) {
  return {
    items,
    packages,
    segments: items.flatMap(j =>
      Array.from({ length: j.connections || 8 }, (_, i) => {
        const tot = j.total_bytes || 1;
        const a = Math.floor((tot * i) / (j.connections || 8));
        const b = Math.floor((tot * (i + 1)) / (j.connections || 8));
        const r = j.status === 'completed' ? 1 : tot ? j.downloaded / tot : 0;
        return { id: j.id * 100 + i, download_id: j.id, start_byte: a, end_byte: b, next_byte: Math.round(a + (b - a) * r), worker: j.status === 'active' ? i : null, receiving: j.status === 'active' };
      })
    ),
    usage: {
      enabled: false,
      limit_bytes: 1.5e9,
      confirmed: 0,
      reserved: 0,
      uncertain: 0,
      cycle: 'manual',
      warn_first: 80,
      warn_second: 95,
      speed_bps: null,
      session_override: false,
    },
    free,
    countdown: null,
  };
}

const baseOpts = { auto_open: false, reveal: false, extract: false, chime: false, power: 'none', expected_hash: '' };

async function capturePage(client, { url, width, height, scale = 2, initScript, transparent = false, afterLoad, outFile, clipSelector }) {
  const { targetId } = await client.send('Target.createTarget', { url: 'about:blank' });
  const { sessionId } = await client.send('Target.attachToTarget', { targetId, flatten: true });
  client.on('Runtime.exceptionThrown', (params, sid) => {
    if (sid === sessionId) console.error('PAGE EXCEPTION:', JSON.stringify(params.exceptionDetails));
  });
  client.on('Runtime.consoleAPICalled', (params, sid) => {
    if (sid === sessionId && (params.type === 'error' || params.type === 'warning')) {
      console.error('CONSOLE', params.type + ':', params.args.map(a => a.value ?? a.description).join(' '));
    }
  });
  await client.send('Page.enable', {}, sessionId);
  await client.send('Runtime.enable', {}, sessionId);
  await client.send('Emulation.setDeviceMetricsOverride', { width, height, deviceScaleFactor: scale, mobile: false }, sessionId);
  await client.send('Emulation.setFocusEmulationEnabled', { enabled: true }, sessionId);
  if (transparent) {
    await client.send('Emulation.setDefaultBackgroundColorOverride', { color: { r: 0, g: 0, b: 0, a: 0 } }, sessionId);
  }
  await client.send('Page.addScriptToEvaluateOnNewDocument', { source: initScript }, sessionId);

  const loadPromise = new Promise(resolve => {
    const handler = (_, sid) => { if (sid === sessionId) resolve(); };
    client.on('Page.loadEventFired', handler);
  });
  await client.send('Page.navigate', { url }, sessionId);
  await loadPromise;
  await new Promise(r => setTimeout(r, 550));

  if (afterLoad) {
    await afterLoad(async (expr) => {
      const res = await client.send('Runtime.evaluate', { expression: expr, awaitPromise: true, returnByValue: true }, sessionId);
      if (res.exceptionDetails) console.error('Eval error:', res.exceptionDetails.text);
      return res.result?.value;
    });
  }

  let clip;
  if (clipSelector) {
    const rect = await client.send('Runtime.evaluate', {
      expression: `(() => { const el = document.querySelector(${JSON.stringify(clipSelector)}); const r = el.getBoundingClientRect(); return { x: r.left, y: r.top, width: r.width, height: r.height, scale: 1 }; })()`,
      returnByValue: true,
    }, sessionId);
    clip = rect.result?.value;
  }

  const shot = await client.send('Page.captureScreenshot', {
    format: 'png',
    fromSurface: true,
    ...(clip ? { clip } : {}),
  }, sessionId);
  fs.writeFileSync(outFile, Buffer.from(shot.data, 'base64'));
  await client.send('Target.closeTarget', { targetId });
  console.log('Captured:', path.relative(ROOT, outFile));
}

async function emitTelemetryHistory(evalFn, jobsConfig, historyLength = 78, stepDelayMs = 12) {
  await evalFn(`(async () => {
    const jobs = ${JSON.stringify(jobsConfig)};
    for (let step = 0; step < ${historyLength}; step++) {
      const elapsed = (step + 1) * 200;
      const payload = jobs.map((j, idx) => {
        const wave = 0.88 + 0.34 * Math.sin(step * 0.24 + idx * 1.1) + 0.22 * Math.cos(step * 0.56 - idx * 0.6);
        const bytesPerSec = j.bytesPerSec * wave;
        j.acc = (j.acc || 0) + bytesPerSec * 0.2;
        return {
          id: j.id,
          protocol: 'h2',
          active: 8,
          ips: 2,
          stolen: 0,
          recycled: 0,
          depth: 8,
          received: Math.round(j.acc),
          elapsed_ms: elapsed,
        };
      });
      window.__SF_EMIT__('engine-telemetry', payload);
      await new Promise(r => setTimeout(r, ${stepDelayMs}));
      window.__SF_STEP_MESH__(12, 46);
    }
    await new Promise(r => setTimeout(r, 80));
  })()`);
}

async function main() {
  const browserPath = findBrowser();
  const debugPort = await getFreePort();
  const userDataDir = fs.mkdtempSync(path.join(os.tmpdir(), 'sf-cdp-'));
  const { server, port } = await createMimeServer();
  const baseUrl = `http://127.0.0.1:${port}`;

  const chrome = spawn(browserPath, [
    '--headless=new',
    `--remote-debugging-port=${debugPort}`,
    `--user-data-dir=${userDataDir}`,
    '--no-first-run',
    '--no-default-browser-check',
    '--disable-background-timer-throttling',
    '--disable-renderer-backgrounding',
    '--window-size=1280,800',
    'about:blank',
  ], { stdio: 'ignore' });

  let client;
  try {
    const version = await waitForJsonVersion(debugPort);
    client = new CDPClient(version.webSocketDebuggerUrl);
    await client.connect();

    // 1. Real Chrome Extension Popup (1:1 native 356px width)
    await capturePage(client, {
      url: `${baseUrl}/extension/popup.html`,
      width: 356,
      height: 540,
      scale: 1,
      initScript: makeExtInitScript(),
      outFile: path.join(CAPTURES_DIR, 'real-ext.png'),
      clipSelector: 'body',
    });

    // 1b. High-DPI Extension Popup for Marquee tile supersampling
    await capturePage(client, {
      url: `${baseUrl}/extension/popup.html`,
      width: 356,
      height: 540,
      scale: 2,
      initScript: makeExtInitScript(),
      outFile: path.join(CAPTURES_DIR, 'real-ext-2x.png'),
      clipSelector: 'body',
    });

    // 2. Real Main App — Field: Full Active Capture (1:1 exact 844x664 for Screenshot 1)
    const now = Date.now();
    const snap1 = makeSnapshot({
      items: [
        {
          id: 1, display_name: 'Ubuntu-24.04-Desktop.iso', source_url: 'https://releases.ubuntu.com/24.04/ubuntu-24.04-desktop-amd64.iso',
          destination_path: 'C:\\Users\\Alex\\Downloads\\SignalField\\Ubuntu-24.04-Desktop.iso', status: 'active',
          downloaded: 4.45e9, total_bytes: 6.00e9, charged_bytes: 4.45e9, connections: 8, accepts_ranges: true,
          error: null, budget_bytes: null, created_ms: now - 45000, updated_ms: now, options: baseOpts,
        },
        {
          id: 2, display_name: 'Blender-4.3-Studio.zip', source_url: 'https://download.blender.org/release/Blender4.3/Blender-4.3-Studio.zip',
          destination_path: 'C:\\Users\\Alex\\Downloads\\SignalField\\Blender-4.3-Studio.zip', status: 'active',
          downloaded: 181.0e6, total_bytes: 348.2e6, charged_bytes: 181.0e6, connections: 8, accepts_ranges: true,
          error: null, budget_bytes: null, created_ms: now - 25000, updated_ms: now, options: baseOpts,
        },
        {
          id: 3, display_name: 'Project-Assets.part01.rar', source_url: 'https://cdn.example.net/Project-Assets.part01.rar',
          destination_path: 'C:\\Users\\Alex\\Downloads\\SignalField\\Project-Assets.part01.rar', status: 'completed',
          downloaded: 420.0e6, total_bytes: 420.0e6, charged_bytes: 420.0e6, connections: 8, accepts_ranges: true,
          av_status: 'clean', av_engine: 'Windows Defender', active_ms: 19000,
          error: null, budget_bytes: null, created_ms: now - 90000, updated_ms: now - 60000, options: baseOpts,
        },
      ],
    });
    await capturePage(client, {
      url: `${baseUrl}/`,
      width: 844,
      height: 664,
      scale: 1,
      initScript: makeTauriInitScript({ mode: '3d', pingMs: 14, snapshot: snap1 }),
      outFile: path.join(CAPTURES_DIR, 'real-app-full.png'),
      afterLoad: async (evalFn) => {
        await evalFn(`(() => { document.querySelector('.telemetry-ping-btn')?.click(); })()`);
        await emitTelemetryHistory(evalFn, [
          { id: 1, bytesPerSec: 128.4e6 / 8 },
          { id: 2, bytesPerSec: 58.0e6 / 8 },
        ], 78, 12);
      },
    });

    // 3. Real Main App — Field: Eco Speed & Ping Test (1:1 exact 1140x666 for Screenshot 2)
    const snap2Idle = makeSnapshot({
      items: [
        {
          id: 2, display_name: 'Blender-4.3-Studio.zip', source_url: 'https://download.blender.org/release/Blender4.3/Blender-4.3-Studio.zip',
          destination_path: 'C:\\Users\\Alex\\Downloads\\SignalField\\Blender-4.3-Studio.zip', status: 'paused',
          downloaded: 238.5e6, total_bytes: 348.2e6, charged_bytes: 238.5e6, connections: 8, accepts_ranges: true,
          error: null, budget_bytes: null, created_ms: now - 40000, updated_ms: now - 5000, options: baseOpts,
        },
        {
          id: 3, display_name: 'Ubuntu-24.04-Desktop.iso', source_url: 'https://releases.ubuntu.com/24.04/ubuntu-24.04-desktop-amd64.iso',
          destination_path: 'C:\\Users\\Alex\\Downloads\\SignalField\\Ubuntu-24.04-Desktop.iso', status: 'completed',
          downloaded: 6.00e9, total_bytes: 6.00e9, charged_bytes: 6.00e9, connections: 8, accepts_ranges: true,
          av_status: 'clean', av_engine: 'Windows Defender', active_ms: 42000,
          error: null, budget_bytes: null, created_ms: now - 120000, updated_ms: now - 50000, options: baseOpts,
        },
      ],
    });
    await capturePage(client, {
      url: `${baseUrl}/`,
      width: 1140,
      height: 666,
      scale: 1,
      initScript: makeTauriInitScript({
        mode: '2d',
        pingMs: 14,
        speedTestPeakMbps: 267.0,
        speedTestAvgMbps: 142.4,
        speedTestTickMs: 260,
        speedTestHoldOpen: true,
        snapshot: snap2Idle,
      }),
      outFile: path.join(CAPTURES_DIR, 'real-app-eco.png'),
      afterLoad: async (evalFn) => {
        await evalFn(`(async () => {
          document.querySelector('.telemetry-ping-btn')?.click();
          await new Promise(r => setTimeout(r, 80));
          document.querySelector('#sf2dTestBtn')?.click();
          await new Promise(r => setTimeout(r, 4400));
        })()`);
      },
    });

    // 4. Real Main App — Field: Full + Peak 325.8 Mbps + Archive Bundle (1:1 exact 1140x666 for Screenshot 3)
    const snap3Idle = makeSnapshot({ items: [] });
    const snap3Active = makeSnapshot({
      items: [
        {
          id: 11, display_name: 'GameAssets.part01.rar', source_url: 'https://cdn.example.net/GameAssets.part01.rar',
          destination_path: 'C:\\Users\\Alex\\Downloads\\SignalField\\GameAssets.part01.rar', status: 'completed',
          downloaded: 2.1e9, total_bytes: 2.1e9, charged_bytes: 2.1e9, connections: 8, accepts_ranges: true, error: null, budget_bytes: null, options: baseOpts,
        },
        {
          id: 12, display_name: 'GameAssets.part02.rar', source_url: 'https://cdn.example.net/GameAssets.part02.rar',
          destination_path: 'C:\\Users\\Alex\\Downloads\\SignalField\\GameAssets.part02.rar', status: 'active',
          downloaded: 1.51e9, total_bytes: 2.1e9, charged_bytes: 1.51e9, connections: 8, accepts_ranges: true, error: null, budget_bytes: null, options: baseOpts,
        },
        {
          id: 13, display_name: 'GameAssets.part03.rar', source_url: 'https://cdn.example.net/GameAssets.part03.rar',
          destination_path: 'C:\\Users\\Alex\\Downloads\\SignalField\\GameAssets.part03.rar', status: 'queued',
          downloaded: 0, total_bytes: 2.1e9, charged_bytes: 0, connections: 8, accepts_ranges: true, error: null, budget_bytes: null, options: baseOpts,
        },
        {
          id: 14, display_name: 'Ubuntu-24.04-Desktop.iso', source_url: 'https://releases.ubuntu.com/24.04/ubuntu-24.04-desktop-amd64.iso',
          destination_path: 'C:\\Users\\Alex\\Downloads\\SignalField\\Ubuntu-24.04-Desktop.iso', status: 'active',
          downloaded: 2.91e9, total_bytes: 6.00e9, charged_bytes: 2.91e9, connections: 8, accepts_ranges: true,
          error: null, budget_bytes: null, created_ms: now - 35000, updated_ms: now, options: baseOpts,
        },
      ],
      packages: [
        {
          package_id: 901,
          created_ms: now - 60000,
          updated_ms: now,
          display_name: 'GameAssets (part01–03.rar Bundle)',
          save_dir: 'C:\\Users\\Alex\\Downloads\\SignalField',
          total_bytes: 6.30e9,
          downloaded_bytes: 4.04e9,
          aggregate_speed_bps: 138.6e6 / 8,
          status: 'downloading',
          parts: [
            { id: 1, download_id: 11, name: 'GameAssets.part01.rar', size: 2.1e9, downloaded: 2.1e9, status: 'completed', error: null },
            { id: 2, download_id: 12, name: 'GameAssets.part02.rar', size: 2.1e9, downloaded: 1.51e9, status: 'active', error: null },
            { id: 3, download_id: 13, name: 'GameAssets.part03.rar', size: 2.1e9, downloaded: 0, status: 'queued', error: null },
          ],
        },
      ],
    });
    await capturePage(client, {
      url: `${baseUrl}/`,
      width: 1140,
      height: 666,
      scale: 1,
      initScript: makeTauriInitScript({
        mode: '3d',
        pingMs: 14,
        speedTestPeakMbps: 325.8,
        speedTestAvgMbps: 214.8,
        speedTestHoldOpen: false,
        snapshot: snap3Idle,
      }),
      outFile: path.join(CAPTURES_DIR, 'real-app-mesh-peak.png'),
      afterLoad: async (evalFn) => {
        await evalFn(`(async () => {
          document.querySelector('.telemetry-ping-btn')?.click();
          document.querySelector('.speedtest-pill')?.click();
          await new Promise(r => setTimeout(r, 440));
          window.__SF_SET_SNAPSHOT__(${JSON.stringify(snap3Active)});
        })()`);
        await emitTelemetryHistory(evalFn, [
          { id: 14, bytesPerSec: 76.2e6 / 8 },
          { id: 12, bytesPerSec: 138.6e6 / 8 },
        ], 78, 12);
      },
    });

    // 4a-bis. Native Desktop App capture with generic Media Download modal (1140x666 @1x)
    const genericThumbSvg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 640 360"><defs><linearGradient id="sky" x1="0" y1="0" x2="1" y2="1"><stop offset="0%" stop-color="#1a5276"/><stop offset="55%" stop-color="#3498db"/><stop offset="100%" stop-color="#85c1e9"/></linearGradient><linearGradient id="sun" x1="0" y1="0" x2="0" y2="1"><stop offset="0%" stop-color="#fdebd0"/><stop offset="100%" stop-color="#f5b041"/></linearGradient></defs><rect width="640" height="360" fill="url(#sky)"/><circle cx="475" cy="112" r="46" fill="url(#sun)" opacity="0.92"/><path d="M0 250 L145 150 L270 235 L415 130 L560 225 L640 185 L640 360 L0 360 Z" fill="#1b4f72" opacity="0.88"/><path d="M0 295 L195 215 L360 280 L510 205 L640 265 L640 360 L0 360 Z" fill="#0e6251" opacity="0.9"/><rect y="305" width="640" height="55" fill="#154360" opacity="0.72"/></svg>`;
    const mediaModalProbe = {
      url: 'https://media.example.org/watch/alpine-coastline',
      isYoutube: false,
      siteName: 'Stream',
      siteDomain: 'media.example.org',
      title: '4K Alpine Coastline — HDR Aerial Tour',
      uploader: 'CinemaField',
      durationLabel: '14:16',
      thumbnailDataUrl: 'data:image/svg+xml;base64,' + Buffer.from(genericThumbSvg).toString('base64'),
      defaultOutputDir: 'C:\\Users\\Alex\\Downloads\\SignalField',
      videoOptions: [
        { height: 1080, label: '1080p', estimatedBytes: 699100000, mp4Bytes: 699100000, webmBytes: 699100000, mp4Selector: 'v1080+a1', webmSelector: 'v1080w+a2' },
        { height: 720, label: '720p', estimatedBytes: 425500000, mp4Bytes: 425500000, webmBytes: 425500000, mp4Selector: 'v720+a1', webmSelector: 'v720w+a2' },
        { height: 480, label: '480p', estimatedBytes: 152500000, mp4Bytes: 152500000, webmBytes: 152500000, mp4Selector: 'v480+a1', webmSelector: 'v480w+a2' },
      ],
      audioOptions: [
        { format: 'mp3', label: 'MP3', estimatedBytes: 18500000, selector: 'a1' },
        { format: 'm4a', label: 'M4A', estimatedBytes: 14200000, selector: 'a1' },
        { format: 'opus', label: 'OPUS', estimatedBytes: 12100000, selector: 'a1' },
        { format: 'wav', label: 'WAV', estimatedBytes: 148000000, selector: 'a1' },
      ],
      audioOnly: false,
    };
    await capturePage(client, {
      url: `${baseUrl}/`,
      width: 1140,
      height: 666,
      scale: 1,
      initScript: makeTauriInitScript({
        mode: '3d',
        pingMs: 14,
        speedTestPeakMbps: 325.8,
        speedTestAvgMbps: 196.2,
        speedTestHoldOpen: false,
        snapshot: snap3Idle,
      }),
      outFile: path.join(CAPTURES_DIR, 'real-app-video-capture.png'),
      afterLoad: async (evalFn) => {
        await evalFn(`(async () => {
          document.querySelector('.telemetry-ping-btn')?.click();
          document.querySelector('.speedtest-pill')?.click();
          await new Promise(r => setTimeout(r, 440));
          window.__SF_SET_SNAPSHOT__(${JSON.stringify(snap3Active)});
        })()`);
        await emitTelemetryHistory(evalFn, [
          { id: 14, bytesPerSec: 76.2e6 / 8 },
          { id: 12, bytesPerSec: 138.6e6 / 8 },
        ], 78, 12);
        await evalFn(`(async () => {
          window.__SF_EMIT__('yt-open', ${JSON.stringify(JSON.stringify(mediaModalProbe))});
          await new Promise(r => setTimeout(r, 420));
        })()`);
      },
    });

    // 4b. High-DPI compact Desktop App capture for Marquee promo tile (820x510 @2x, single unclipped card)
    const snapMarqueeActive = makeSnapshot({
      items: [
        {
          id: 14, display_name: 'Ubuntu-24.04-Desktop.iso', source_url: 'https://releases.ubuntu.com/24.04/ubuntu-24.04-desktop-amd64.iso',
          destination_path: 'C:\\Users\\Alex\\Downloads\\SignalField\\Ubuntu-24.04-Desktop.iso', status: 'active',
          downloaded: 4.56e9, total_bytes: 6.00e9, charged_bytes: 4.56e9, connections: 8, accepts_ranges: true,
          error: null, budget_bytes: null, created_ms: now - 35000, updated_ms: now, options: baseOpts,
        },
      ],
    });
    await capturePage(client, {
      url: `${baseUrl}/`,
      width: 820,
      height: 510,
      scale: 2,
      initScript: makeTauriInitScript({
        mode: '3d',
        pingMs: 14,
        speedTestPeakMbps: 325.8,
        speedTestAvgMbps: 196.2,
        speedTestHoldOpen: false,
        snapshot: snap3Idle,
      }),
      outFile: path.join(CAPTURES_DIR, 'real-app-marquee-2x.png'),
      afterLoad: async (evalFn) => {
        await evalFn(`(async () => {
          document.querySelector('.telemetry-ping-btn')?.click();
          document.querySelector('.speedtest-pill')?.click();
          await new Promise(r => setTimeout(r, 440));
          window.__SF_SET_SNAPSHOT__(${JSON.stringify(snapMarqueeActive)});
        })()`);
        await emitTelemetryHistory(evalFn, [
          { id: 14, bytesPerSec: 196.2e6 / 8 },
        ], 78, 12);
      },
    });

    // 4c. 1:1 native Desktop App capture for 5th 1280x800 Screenshot (836x640 @1x)
    await capturePage(client, {
      url: `${baseUrl}/`,
      width: 836,
      height: 640,
      scale: 1,
      initScript: makeTauriInitScript({
        mode: '3d',
        pingMs: 14,
        speedTestPeakMbps: 325.8,
        speedTestAvgMbps: 196.2,
        speedTestHoldOpen: false,
        snapshot: snap3Idle,
      }),
      outFile: path.join(CAPTURES_DIR, 'real-app-overview-1x.png'),
      afterLoad: async (evalFn) => {
        await evalFn(`(async () => {
          document.querySelector('.telemetry-ping-btn')?.click();
          document.querySelector('.speedtest-pill')?.click();
          await new Promise(r => setTimeout(r, 440));
          window.__SF_SET_SNAPSHOT__(${JSON.stringify(snapMarqueeActive)});
        })()`);
        await emitTelemetryHistory(evalFn, [
          { id: 14, bytesPerSec: 196.2e6 / 8 },
        ], 78, 12);
      },
    });

    // 5. Real Download Complete Window (1:1 exact 480px wide for Screenshot 4)
    // 348.2 MB in 15.098s -> exact 184.5 Mbps average speed
    const snap4 = makeSnapshot({
      items: [
        {
          id: 2, display_name: 'Blender-4.3-Studio.zip', source_url: 'https://download.blender.org/release/Blender4.3/Blender-4.3-Studio.zip',
          destination_path: 'C:\\Users\\Alex\\Downloads\\SignalField\\Blender-4.3-Studio.zip', status: 'completed',
          downloaded: 348_200_000, total_bytes: 348_200_000, charged_bytes: 348_200_000, connections: 8, accepts_ranges: true,
          av_status: 'clean', av_engine: 'Windows Defender', active_ms: 15098,
          error: null, budget_bytes: null, created_ms: now - 16000, updated_ms: now, options: baseOpts,
        },
      ],
    });
    await capturePage(client, {
      url: `${baseUrl}/?complete=2`,
      width: 480,
      height: 520,
      scale: 1,
      transparent: true,
      initScript: makeTauriInitScript({ snapshot: snap4 }),
      outFile: path.join(CAPTURES_DIR, 'real-complete.png'),
      clipSelector: '.complete-glass',
      afterLoad: async (evalFn) => {
        await evalFn(`(() => new Promise(r => setTimeout(r, 650)))()`);
      },
    });
  } finally {
    client?.close();
    try { chrome.kill(); } catch {}
    server.close();
    try { fs.rmSync(userDataDir, { recursive: true, force: true }); } catch {}
  }
}

main().catch((err) => { console.error(err); process.exit(1); });
