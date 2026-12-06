import { test } from "node:test";
import assert from "node:assert/strict";
import vm from "node:vm";
import { webcrypto, createHash } from "node:crypto";
import { readFileSync } from "node:fs";
const read = (path) => readFileSync(new URL(path, import.meta.url), "utf8");
const script = read("../extension/background.js");
function event() {
  const subs = [];
  return {
    addListener: (f) => subs.push(f),
    emit: (...args) => subs.map((f) => f(...args)),
  };
}
const item = {
  id: 17,
  url: "https://files.example/build.zip",
  filename: "build.zip",
  state: "in_progress",
  danger: "safe",
  startTime: "2026-01-01",
  totalBytes: 2e6,
  mime: "application/zip",
  referrer: "https://origin.example/page?private=one",
};
function setup({ connected = true, settings = {}, change = {}, status = "ready", navigator = { userAgent: "browser" }, fetch } = {}) {
  const d = { ...item, ...change },
    data = { ...settings },
    calls = [];
  let start, decision;
  const logs = [];
  const acknowledgements = [], downloads = [];
  const presence = { ports: [], alarms: [] };
  const offer = new Promise((r) => (start = r));
  const api = {
    contextMenus: {onClicked:event(), create() {}},
    alarms: { onAlarm: event(), create(name) { presence.alarms.push(name); } },
    runtime: {
      id: "swiftfetch",
      onMessage: event(),
      onStartup: event(),
      onInstalled: event(),
      connectNative(host) {
        assert.equal(host, "app.swiftfetch.ice");
        const port = {
          onMessage: event(), onDisconnect: event(), disconnect() { this.closed = true; },
          postMessage(packet) {
            if (packet.action === "presence") {
              presence.ports.push(port);
              presence.browser = packet.browser;
              if (connected) port.onMessage.emit({ok:true,status:"ready"});
              return;
            }
            if (!packet.action) {
              acknowledgements.push(structuredClone(packet));
              return;
            }
            calls.push("offer");
            start(packet);
            if (status) setImmediate(() => decision(status));
          },
        };
        decision = (s) => {
          if (s === "disconnect") {
            api.runtime.lastError = { message: "Specified native messaging host not found." };
            port.onDisconnect.emit();
            delete api.runtime.lastError;
          } else {
            port.onMessage.emit({ version: 1, status: s, ok: s !== "unavailable",
              ...(s === "unavailable" ? { error: "Pipe timeout" } : {}) });
          }
        };
        return port;
      },
    },
    downloads: {
      onCreated: event(),
      onDeterminingFilename: event(),
      onChanged: event(),
      onErased: event(),
      download: async (options) => {
        downloads.push(structuredClone(options));
        return 41;
      },
      search: async () => [{ ...d }],
      pause: async () => {
        calls.push("pause");
        d.paused = true;
      },
      resume: async () => {
        calls.push("resume");
        d.paused = false;
      },
      cancel: async () => {
        calls.push("cancel");
        d.state = "interrupted";
      },
      erase: async () => {
        calls.push("erase");
      },
    },
    storage: {
      onChanged: event(),
      local: {
        get: async (q) =>
          q
            ? Object.fromEntries(
                Object.entries(q).map(([k, v]) => [k, data[k] ?? v]),
              )
            : { ...data },
        set: async (vals) => Object.assign(data, structuredClone(vals)),
        remove: async (k) => {
          delete data[k];
        },
      },
    },
  };
  const ctx = vm.createContext({
    fetch, AbortSignal,
    chrome: api,
    console: {
      info: (...args) => logs.push(args),
      warn: (...args) => logs.push(args),
      error: (...args) => logs.push(args),
    },
    URL,
    TextEncoder,
    crypto: webcrypto,
    navigator,
    setTimeout,
    clearTimeout,
  });
  vm.runInContext(script, ctx);
  return {
    api,
    calls,
    d,
    data,
    offer,
    logs,
    acknowledgements, downloads, presence,
    capture: () => vm.runInContext("intercept", ctx)(d),
    ready: () => vm.runInContext("startup", ctx),
    reply: (status) => decision(status),
  };
}
test("presence follows capture settings and reconnects after native port loss", async () => {
  const env = setup();
  await env.ready();
  const [initial] = env.presence.ports;
  assert.ok(initial);
  initial.onDisconnect.emit();
  assert.deepEqual(env.presence.alarms, ["swiftfetch-presence"]);
  env.api.alarms.onAlarm.emit({ name: "swiftfetch-presence" });
  await new Promise(setImmediate);
  assert.equal(env.presence.ports.length, 2);
  env.data.enabled = false;
  env.api.storage.onChanged.emit({ enabled: { newValue: false } }, "local");
  await new Promise(setImmediate);
  assert.equal(env.presence.ports[1].closed, true);
});
test("presence distinguishes Chrome-compatible browsers before reporting their name", async () => {
  for (const [navigator, expected] of [
    [{ userAgent: "Chrome/145 Edg/145" }, "Edge"],
    [{ userAgent: "Chrome/145 OPR/123" }, "Opera"],
    [{ userAgent: "Firefox/145" }, "Firefox"],
    [{ userAgent: "Chrome/145", brave: { isBrave: async () => true } }, "Brave"],
    [{ userAgent: "Chrome/145", userAgentData: { brands: [{ brand: "Google Chrome" }] } }, "Chrome"],
    [{ userAgent: "Chrome/145", userAgentData: { brands: [{ brand: "Chromium" }] } }, "Unknown"],
  ]) {
    const env = setup({ navigator });
    await new Promise(setImmediate);
    assert.equal(env.presence.browser, expected);
  }
});
test("capture cancels and erases browser download immediately before desktop handoff", async () => {
  const env = setup({ status: null });
  const [created] = env.api.downloads.onCreated.emit(env.d);
  await Promise.all([
    created,
    ...env.api.downloads.onChanged.emit({id:env.d.id, filename:{current:env.d.filename}}),
  ]);
  env.api.downloads.onDeterminingFilename.emit(env.d, () => {
    assert.fail("A filename suggestion would refer to the erased browser download");
  });
  const packet = await env.offer;
  assert.equal(packet.action, "capture");
  assert.equal(packet.passive, false);
  assert.equal(packet.offer.filename, "build.zip");
  assert.equal(packet.offer.referrer, "https://origin.example/");
  assert.deepEqual(env.calls, ["cancel","erase","offer"]);
  env.reply("ready");
  await new Promise(setImmediate);
  assert.match(env.data.lastResult, /opened/);
  env.reply("claimed");
  await new Promise(setImmediate);
  assert.deepEqual(env.calls,["cancel","erase","offer"]);
  assert(env.logs.some((a) => a[1]?.ok === true));
  assert(!JSON.stringify(env.data).includes("example"));
});
test("signed-in fallback uses the original URL once, only on an explicit browser decision", async () => {
  const env = setup({status:null, change:{finalUrl:"https://cdn.example/signed"}});
  await env.capture();
  assert.equal((await env.offer).offer.url, "https://cdn.example/signed");
  env.reply("ready");
  assert.equal(env.downloads.length,0);
  env.reply("browser");
  await new Promise((r) => setTimeout(r, 15));
  env.reply("browser");
  await new Promise((r) => setTimeout(r, 15));
  assert.deepEqual(env.downloads,[{url:"https://files.example/build.zip",conflictAction:"uniquify"}]);
  assert.deepEqual(env.calls,["cancel","erase","offer"]);
  assert(env.acknowledgements.every(r => r.ok && r.status === "claimed"));
  assert.equal(env.acknowledgements.length,2);
  env.reply("claimed");
  await new Promise(setImmediate);
  assert.match(env.data.lastResult,/browser accepted/);
});
for (const accessible of [true, false]) {
  test("Brightspace handoff with an " + (accessible ? "accessible file" : "HTML sign-in response"), async () => {
    const url = "https://school.example/d2l/le/content/42/topics/files/download/273/DirectFileTopicDownload";
    const direct = "https://school.example/d2l/api/le/1.82/42/content/topics/273/file";
    const env = setup({change:{url,filename:"lesson.zip",mime:"application/zip"},fetch:async (input, options) => {
      if (String(input).endsWith("/versions/")) return Response.json({ LatestVersion: "1.82" });
      assert.equal(String(input), direct);
      assert.equal(options.redirect, "error");
      return new Response("sample", {headers:{"content-type":accessible ? "application/pdf" : "text/html"}});
    }});
    await env.capture();
    assert.equal((await env.offer).offer.url, accessible ? direct : url);
    assert.equal(env.downloads.length, 0);
  });
}
test("a rejected browser fallback can be retried from the same window",async () => {
  const env = setup({status:null});
  const download = env.api.downloads.download;
  env.api.downloads.download = async () => {throw Error("Browser refused the download")};
  await env.capture(); await env.offer;
  env.reply("ready"); env.reply("browser"); await new Promise((r) => setTimeout(r, 15));
  assert.equal(env.acknowledgements[0].error,"Browser refused the download");
  assert.equal(env.acknowledgements[0].ok,false);
  env.api.downloads.download = download;
  env.reply("browser"); await new Promise((r) => setTimeout(r, 15));
  assert.equal(env.acknowledgements[1].status,"claimed");
});
for (const status of ["disconnect", "unavailable"])
  test(status + " reports the precise failure clearly without duplicating downloads", async () => {
    const env = setup({ status });
    await env.capture();
    await new Promise(setImmediate);
    await new Promise(setImmediate);
    assert.deepEqual(env.calls, ["cancel","erase","offer"]);
    const reason =
      status === "disconnect"
        ? "Specified native messaging host not found."
        : "Pipe timeout";
    assert(env.data.lastResult.includes(reason));
    assert(
      env.logs.some((a) => a.some((v) => v === reason || v?.error === reason)),
    );
  });
test("settings, private downloads, file filters and protected browser downloads bypass capture", async () => {
  for (const config of [
    { connected:false },
    { settings: { captureEnabled:false, enabled:true } },
    { settings: { blacklistedDomains:["example"] } },
    { settings: { blacklistedDomains:["files.example"] } },
    { settings: { excludedExtensions:[".ZIP"] } },
    { settings: { minFileSizeMb:3 } },
    ...("html htm mhtml pdf svg webp png jpg jpeg gif txt json xml css js ico".split(" ").map(ext=>({change:{filename:"file."+ext}}))),
    { settings: { enabled: false } },
    { settings: { extensions: "pdf,7z" } },
    { settings: { minMB: 3 } },
    { change: { incognito: true } },
    { change: { danger: "dangerous" } },
    { change: { state: "complete" } },
    { change: { url: "blob:https://example/test" } },
    { change: { byExtensionId: "other" } },
  ]) {
    const env = setup(config);
    await env.capture();
    assert.deepEqual(env.calls, []);
  }
  const env = setup({
    settings: { extensions: ".ZIP" },
    change: { filename: "" },
  });
  await env.capture();
  assert(env.calls.includes("offer"));
});
test("late server filename and size can qualify a newly created download exactly once", async () => {
  const env = setup({
    settings: { extensions: "zip", minMB: 1 },
    change: { url: "https://files.example/export", filename: "", totalBytes: -1 },
    status: null,
  });
  await env.capture();
  assert.deepEqual(env.calls, []);
  env.d.filename = "archive.zip";
  await Promise.all(env.api.downloads.onChanged.emit({id:env.d.id, filename:{current:env.d.filename}}));
  assert.deepEqual(env.calls, []);
  env.d.totalBytes = 2e6;
  await Promise.all([
    ...env.api.downloads.onChanged.emit({id:env.d.id, totalBytes:{current:2e6}}),
    ...env.api.downloads.onChanged.emit({id:env.d.id, filename:{current:env.d.filename}}),
  ]);
  assert.equal((await env.offer).offer.filename, "archive.zip");
  assert.deepEqual(env.calls, ["cancel","erase","offer"]);
});
test("metadata events skip preexisting, completed, interrupted and erased downloads", async () => {
  for (const ending of ["preexisting", "complete", "interrupted", "erased"]) {
    const env = setup({ settings: {minMB:1}, change:{totalBytes:-1} });
    if (ending !== "preexisting") await env.capture();
    if (ending === "erased") env.api.downloads.onErased.emit(env.d.id);
    else if (ending !== "preexisting")
      env.api.downloads.onChanged.emit({id:env.d.id,state:{current:ending}});
    env.d.totalBytes = 2e6;
    await Promise.all(env.api.downloads.onChanged.emit({id:env.d.id,totalBytes:{current:2e6}}));
    assert.deepEqual(env.calls, []);
  }
});
test("removal during cancellation cannot produce a second download or a spurious error", async () => {
  for (const throws of [true,false]) {
    const env = setup();
    env.api.downloads.cancel = async () => {
      env.api.downloads.search = async () => [];
      if (throws) throw Error("Invalid downloadId");
    };
    await env.capture();
    assert.deepEqual(env.calls, throws ? [] : ["erase", "offer"]);
    if (throws) assert.deepEqual(env.logs, []);
  }
});
test("a cancellation failure on a live download remains visible", async () => {
  const env = setup();
  env.api.downloads.cancel = async () => { throw Error("Cannot cancel active item"); };
  await env.capture();
  assert.match(env.data.lastResult,/Cannot cancel active item/);
  assert.deepEqual(env.calls, []);
});
test("Alt-click bypass is consumed once", async () => {
  const env = setup();
  await new Promise((r) =>
    env.api.runtime.onMessage.emit(
      { type: "alt-bypass", url: item.url },
      { id: "swiftfetch", tab: { id: 2 }, url: item.referrer },
      r,
    ),
  );
  await env.capture();
  assert.deepEqual(env.calls, []);
  await env.capture();
  assert.deepEqual(env.calls, []);
  env.d.id++;
  await env.capture();
  assert(env.calls.includes("offer"));
});
test("a worker restart recovers a paused download and ignores recycled IDs", async () => {
  for (const [start, take, last] of [
    [item.startTime, false, "resume"],
    [item.startTime, true, "erase"],
    ["recycled", true, undefined],
  ]) {
    const env = setup({
      change: { paused: true },
      settings: { "handoff.17": { start, take } },
    });
    await env.ready();
    assert.equal(env.calls.at(-1), last);
  }
});
test("manifest identity matches both native browser allowlists", () => {
  const m = JSON.parse(read("../extension/manifest.json"));
  const firefox = JSON.parse(read("../extension/manifest.firefox.json"));
  assert.deepEqual(m.background, { service_worker: "background.js" });
  assert.deepEqual(firefox.background, { scripts: ["background.js"], persistent:false });
  assert.equal(m.version, firefox.version);
  const ids = read("../native-host/src/ids.rs");
  const key = createHash("sha256")
    .update(Buffer.from(m.key, "base64"))
    .digest("hex")
    .slice(0, 32)
    .replace(/./g, (d) => String.fromCharCode(97 + parseInt(d, 16)));
  assert(ids.includes('"' + key + '"'));
  assert(ids.includes('"' + firefox.browser_specific_settings.gecko.id + '"'));
});
test("domain boundaries, explicit asset downloads and silent capture", async()=>{
  const env = setup({settings:{silentMode:true,blacklistedDomains:["iles.example"]}});
  await env.capture();
  const packet = await env.offer;
  assert.equal(packet.passive,false);
  assert.equal(packet.offer.silent,true);
  const manual = setup({settings:{silentMode:true},status:null});
  manual.api.contextMenus.onClicked.emit({menuItemId:"signalfield-link",linkUrl:"https://docs.example/test.pdf"},{});
  const explicit = await manual.offer;
  assert.equal(explicit.passive,false);
  assert.equal(explicit.offer.silent,true);
  assert.equal(manual.calls.includes("pause"),false);
});
test("test-connection wakes presence and reports live desktop state", async () => {
  const env = setup({ connected: false });
  env.api.runtime.getURL = (p) => "chrome-extension://test/" + p;
  env.api.runtime.sendNativeMessage = (_host, _msg, cb) => {
    const res = { version: 1, status: "installed", ok: true };
    if (cb) cb(res);
    return Promise.resolve(res);
  };
  await env.ready();
  const reply = await new Promise((resolve) =>
    env.api.runtime.onMessage.emit(
      { type: "test-connection" },
      { id: "swiftfetch", url: "chrome-extension://test/popup.html" },
      resolve,
    ),
  );
  assert.equal(reply.ok, true);
  assert.equal(reply.captureEnabled, true);
  assert.equal(reply.desktopReady, false);
  assert.ok(env.presence.ports.length >= 1);
});
test("direct-capture routes direct links without browser download bar and respects minMB via HEAD", async () => {
  const env = setup({
    settings: { minFileSizeMb: 5 },
    fetch: async (_url, opts) => {
      assert.equal(opts.method, "HEAD");
      return new Response(null, { headers: { "content-length": String(2 * 1e6) } });
    },
  });
  await env.ready();
  const smallOk = await new Promise((resolve) =>
    env.api.runtime.onMessage.emit(
      { type: "direct-capture", url: "https://files.example/tiny.zip", filename: "tiny.zip" },
      { id: "swiftfetch", tab: { id: 3 }, url: "https://files.example/index.html" },
      resolve,
    ),
  );
  assert.equal(smallOk, true);
  assert.equal(env.downloads.length, 1);
  assert.deepEqual(env.calls, []);

  const bigEnv = setup({ settings: { minFileSizeMb: 0 }, status: "claimed" });
  await bigEnv.ready();
  const bigOk = await new Promise((resolve) =>
    bigEnv.api.runtime.onMessage.emit(
      { type: "direct-capture", url: "https://files.example/setup.exe", filename: "setup.exe" },
      { id: "swiftfetch", tab: { id: 4 }, url: "https://files.example/index.html" },
      resolve,
    ),
  );
  assert.equal(bigOk, true);
  assert.deepEqual(bigEnv.calls, ["offer"]);
  assert.equal(bigEnv.downloads.length, 0);
});
test("bypass.js prevents default on direct file links when ready and lets normal nav or Alt-clicks through", async () => {
  const listeners = new Map();
  class MockAnchor {
    constructor(href, downloadAttr = null) {
      this.href = href;
      this._download = downloadAttr;
    }
    hasAttribute(name) { return name === "download" && this._download !== null; }
    getAttribute(name) { return name === "download" ? this._download : null; }
  }
  const sent = [];
  const storageListeners = [];
  const ctx = vm.createContext({
    URL,
    HTMLAnchorElement: MockAnchor,
    location: { href: "https://example.org/downloads" },
    window: {
      addEventListener: (type, fn) => {
        if (!listeners.has(type)) listeners.set(type, []);
        listeners.get(type).push(fn);
      },
    },
    chrome: {
      storage: {
        local: {
          get: async () => ({
            captureEnabled: true,
            enabled: true,
            sfDesktopReady: true,
            blacklistedDomains: ["mail.google.com"],
            excludedExtensions: ["txt"],
            extensions: "",
          }),
        },
        onChanged: { addListener: (fn) => storageListeners.push(fn) },
      },
      runtime: {
        sendMessage: async (msg) => { sent.push(msg); return true; },
      },
    },
  });
  vm.runInContext(read("../extension/bypass.js"), ctx);
  await new Promise(setImmediate);

  const dispatchClick = (target, opts = {}) => {
    let prevented = false;
    let stopped = false;
    const evt = {
      isTrusted: true,
      button: 0,
      altKey: false,
      ctrlKey: false,
      metaKey: false,
      shiftKey: false,
      detail: 1,
      ...opts,
      composedPath: () => [target],
      preventDefault: () => { prevented = true; },
      stopImmediatePropagation: () => { stopped = true; },
    };
    for (const fn of listeners.get("click") || []) fn(evt);
    return { prevented, stopped };
  };

  // Direct .zip, .exe, .msi, and .pdf links intercept synchronously and call preventDefault
  const zipRes = dispatchClick(new MockAnchor("https://cdn.example.net/files/archive.zip"));
  assert.equal(zipRes.prevented, true);
  assert.equal(sent.at(-1).type, "direct-capture");
  for (const href of [
    "https://cdn.example.net/files/installer.exe",
    "https://cdn.example.net/files/package.msi",
    "https://cdn.example.net/files/manual.pdf",
  ]) {
    const res = dispatchClick(new MockAnchor(href));
    assert.equal(res.prevented, true);
    assert.equal(sent.at(-1).url, href);
  }

  // blob: and data: URLs pass through untouched
  assert.equal(dispatchClick(new MockAnchor("blob:https://example.org/1234", "file.zip")).prevented, false);
  assert.equal(dispatchClick(new MockAnchor("data:application/octet-stream;base64,AA==", "file.bin")).prevented, false);

  // <a download> intercepts synchronously even without zip extension in URL path
  const dlAttrRes = dispatchClick(new MockAnchor("https://cdn.example.net/blob-token", "bundle.bin"));
  assert.equal(dlAttrRes.prevented, true);

  // Normal web navigation passes through untouched
  const navRes = dispatchClick(new MockAnchor("https://example.org/docs/getting-started"));
  assert.equal(navRes.prevented, false);

  // Excluded domain passes through untouched
  const mailRes = dispatchClick(new MockAnchor("https://mail.google.com/mail/attachment.zip"));
  assert.equal(mailRes.prevented, false);

  // Alt-click passes through without preventing default
  const altAnchor = new MockAnchor("https://cdn.example.net/files/archive.zip");
  for (const fn of listeners.get("pointerdown") || []) {
    fn({ isTrusted: true, altKey: true, button: 0, composedPath: () => [altAnchor] });
  }
  const altClickRes = dispatchClick(altAnchor, { altKey: true });
  assert.equal(altClickRes.prevented, false);
  assert.equal(sent.at(-1).type, "alt-bypass");
});
test("synchronous first-tick cancel, onDeterminingFilename race guard, 2s dedup, and offline fallback", async () => {
  const env = setup({ status: null });
  await env.ready();
  // First-tick synchronous cancel before any await resolves
  const pending = env.api.downloads.onCreated.emit(env.d)[0];
  assert.equal(env.calls[0], "cancel");
  await pending;
  const firstOffer = await env.offer;
  assert.equal(firstOffer.offer.url, env.d.url);
  assert.deepEqual(env.calls, ["cancel", "erase", "offer"]);

  // Duplicate onCreated within 2s cancels browser download without sending a second offer
  const dupItem = { ...env.d, id: 18, startTime: "2026-01-02" };
  env.d.id = 18;
  env.d.startTime = "2026-01-02";
  env.d.state = "in_progress";
  await env.api.downloads.onCreated.emit(dupItem)[0];
  assert.equal(env.calls.filter((c) => c === "offer").length, 1);
  assert.equal(env.calls.filter((c) => c === "cancel").length, 2);

  // onDeterminingFilename immediately cancels an uncaptured matching download without calling suggest
  const env2 = setup({ status: "claimed", change: { id: 25, url: "https://files.example/setup.exe", filename: "setup.exe" } });
  await env2.ready();
  let suggested = false;
  env2.api.downloads.onDeterminingFilename.emit(env2.d, () => { suggested = true; });
  assert.equal(suggested, false);
  assert.equal(env2.calls[0], "cancel");

  // Offline desktop triggers bypassUrls fallback without infinite loop
  const offlineEnv = setup({ connected: false });
  await offlineEnv.ready();
  const offlineHandled = await new Promise((resolve) =>
    offlineEnv.api.runtime.onMessage.emit(
      { type: "direct-capture", url: "https://files.example/app.exe", filename: "app.exe" },
      { id: "swiftfetch", tab: { id: 9 }, url: "https://files.example/download" },
      resolve,
    ),
  );
  assert.equal(offlineHandled, true);
  assert.equal(offlineEnv.downloads.length, 1);
  assert.equal(offlineEnv.downloads[0].url, "https://files.example/app.exe");
});
test("offerFor forwards cookies from both download URL and same-site referrer", async () => {
  const env = setup({
    status: "claimed",
    change: {
      url: "https://dl.fuckingfast.co/dl/token123",
      filename: "Game.part1.rar",
      referrer: "https://fuckingfast.co/abc123",
    },
  });
  const queried = [];
  env.api.cookies = {
    getAll: async (q) => {
      queried.push(q.url);
      if (q.url.startsWith("https://dl.fuckingfast.co/")) {
        return [{ name: "dl_tok", value: "abc", domain: "dl.fuckingfast.co", path: "/" }];
      }
      if (q.url.startsWith("https://fuckingfast.co/")) {
        return [{ name: "cf_clearance", value: "xyz", domain: ".fuckingfast.co", path: "/" }];
      }
      return [];
    },
  };
  await env.ready();
  await env.capture();
  const packet = await env.offer;
  assert(queried.some((u) => u.startsWith("https://dl.fuckingfast.co/")));
  assert(queried.some((u) => u.startsWith("https://fuckingfast.co/")));
  assert(packet.offer.cookie.includes("dl_tok=abc"));
  assert(packet.offer.cookie.includes("cf_clearance=xyz"));
  assert.equal(packet.offer.referrer, "https://fuckingfast.co/");
  assert.equal(packet.offer.agent, "browser");
});
