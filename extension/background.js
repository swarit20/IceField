/* Both MV3 service workers and Firefox background scripts run this entry point. */
const ext = globalThis.browser ?? globalThis.chrome;
const api = ext;
const menus = ext.menus ?? ext.contextMenus;
const HOST = "app.swiftfetch.ice";
const assetTypes = "html htm mhtml pdf svg webp png jpg jpeg gif txt json xml css js ico".split(" ");
const defaults = {captureEnabled:null, silentMode:false, blacklistedDomains:[], excludedExtensions:[], minFileSizeMb:null, enabled:true, extensions:"", minMB:0};
const entries = value => (Array.isArray(value) ? value : String(value || "").split(/[\s,]+/)).map(s=>String(s).trim().toLowerCase()).filter(Boolean);
function blockedHost(raw, rules) {
  const host=httpUrl(raw)?.hostname.toLowerCase().replace(/\.$/,"");
  return host && entries(rules).some(rule=>{
    const domain=rule.replace(/^\*?\./,"").replace(/\.$/,"");
    return host===domain || host.endsWith("."+domain);
  });
}
let desktopReady = false;
let settingsLoaded = false;
let cachedSettings = { ...defaults };
function setDesktopReady(next) {
  const ready = Boolean(next);
  if (desktopReady === ready) return;
  desktopReady = ready;
  void api.storage.local.set({ sfDesktopReady: ready }).catch(() => {});
}
void api.storage.local.set({ sfDesktopReady: false }).catch(() => {});
void api.storage.local
  .get(defaults)
  .then((loaded) => {
    cachedSettings = { ...defaults, ...loaded };
    settingsLoaded = true;
  })
  .catch(() => {});
// Keep one authenticated presence channel independent of download handoffs.
let presencePort;
const reconnectAlarm = "swiftfetch-presence";
let presenceRevision = 0;
async function browserName() {
  const agent = navigator.userAgent;
  if (/Zen\//i.test(agent)) return "Zen";
  if (/Firefox\//.test(agent)) return "Firefox";
  if (/Edg\//.test(agent)) return "Edge";
  if (/OPR\//.test(agent)) return "Opera";
  if (/Vivaldi\//.test(agent)) return "Vivaldi";
  if (await navigator.brave?.isBrave?.().catch(() => false)) return "Brave";
  const brands = navigator.userAgentData?.brands?.map(({ brand }) => brand);
  if (brands?.includes("Google Chrome")) return "Chrome";
  return !brands && /Chrome\//.test(agent) ? "Chrome" : "Unknown";
}
async function syncPresence() {
  const revision = ++presenceRevision;
  const settings = await api.storage.local.get(defaults);
  const enabled = settings.captureEnabled ?? settings.enabled;
  const browser = enabled ? await browserName() : "Unknown";
  if (revision !== presenceRevision) return;
  if (!enabled) {
    const old = presencePort;
    setDesktopReady(false);
    presencePort = undefined;
    old?.disconnect();
    return;
  }
  if (presencePort) return;
  try {
    const port = api.runtime.connectNative(HOST);
    presencePort = port;
    port.onMessage.addListener(reply => { if(presencePort===port) setDesktopReady(reply?.ok===true && reply.status==="ready"); });
    port.onDisconnect.addListener(() => {
      const reason = api.runtime.lastError?.message || port.error?.message;
      if (presencePort !== port) return;
      setDesktopReady(false);
      presencePort = undefined;
      if (reason) console.info("[SignalField] Browser connection:", reason);
      api.alarms.create(reconnectAlarm, { delayInMinutes: 1 });
    });
    port.postMessage({ version: 1, action: "presence", browser });
  } catch {
    setDesktopReady(false);
    presencePort?.disconnect();
    presencePort = undefined;
    api.alarms.create(reconnectAlarm, { delayInMinutes: 1 });
  }
}
api.alarms.onAlarm.addListener(alarm => {
  if (alarm.name === reconnectAlarm) void syncPresence();
});
api.storage.onChanged.addListener((changes, area) => {
  if (area !== "local") return;
  for (const key of Object.keys(defaults)) {
    if (key in changes) {
      cachedSettings[key] = changes[key]?.newValue ?? defaults[key];
    }
  }
  if (changes.enabled || changes.captureEnabled) void syncPresence();
});
void syncPresence();
const candidates = new Map();
const bypasses = new Map();
const bypassUrls = new Map();
const recentCaptures = new Map();
const BYPASS_TTL_MS = 15000;
const DEDUP_TTL_MS = 2000;
const keyFor = (id) => "handoff." + id;
const handled = new Map();
function httpUrl(value) {
  try {
    const u = new URL(value);
    return ["http:", "https:"].includes(u.protocol) &&
      !u.username &&
      !u.password
      ? u
      : null;
  } catch {
    return null;
  }
}
function leaf(path) {
  return (path || "").split(/[/\\]/).pop() || "";
}
function safe(item) {
  return (
    item.state === "in_progress" &&
    !item.incognito &&
    !item.byExtensionId &&
    (!item.danger ||
      ["safe", "accepted", "allowlistedByPolicy", "deepScannedSafe"].includes(
        item.danger,
      ))
  );
}
function captureDecision(item, settings) {
  if (
    !(settings.captureEnabled ?? settings.enabled) ||
    [item.url,item.finalUrl,item.referrer].some(url=>blockedHost(url,settings.blacklistedDomains)) ||
    !safe(item) ||
    item.paused ||
    !httpUrl(item.finalUrl || item.url)
  )
    return "skip";
  const minimum = Math.max(0, Number(settings.minFileSizeMb ?? settings.minMB) || 0) * 1e6;
  if (minimum && item.totalBytes > 0 && item.totalBytes < minimum) return "skip";
  const exts = settings.extensions
    .toLowerCase()
    .split(/[\s,]+/)
    .map((s) => s.replace(/^\./, ""))
    .filter(Boolean);
  let name = leaf(item.filename);
  if (!name) {
    try {
      name = decodeURIComponent(
        leaf(httpUrl(item.finalUrl || item.url).pathname),
      );
    } catch {
      name = "";
    }
  }
  const excluded = new Set([...assetTypes,...entries(settings.excludedExtensions).map(e=>e.replace(/^\./,""))]);
  const suffix = name.toLowerCase().split(".");
  if (suffix.length > 1 && excluded.has(suffix.pop())) return "skip";
  if (!item.filename && !name.includes(".")) return "wait";
  if (exts.length && !exts.some((ext) => name.toLowerCase().endsWith("." + ext)))
    return item.filename ? "skip" : "wait";
  return minimum && !(item.totalBytes >= minimum) ? "wait" : "capture";
}
const MAX_COOKIE_BYTES = 16384;
function validCookiePair(c) {
  return (
    c &&
    typeof c.name === "string" &&
    typeof c.value === "string" &&
    /^[\x21-\x7e]+$/.test(c.name) &&
    !/[=;\s]/.test(c.name) &&
    /^[\t\x20-\x7e]*$/.test(c.value)
  );
}
function sameSiteHost(a, b) {
  const ha = httpUrl(a)?.hostname.toLowerCase().replace(/\.$/, "");
  const hb = httpUrl(b)?.hostname.toLowerCase().replace(/\.$/, "");
  if (!ha || !hb) return false;
  if (ha === hb || ha.endsWith("." + hb) || hb.endsWith("." + ha)) return true;
  const pa = ha.split(".");
  const pb = hb.split(".");
  if (pa.length >= 2 && pb.length >= 2) {
    const baseA = pa.slice(-2).join(".");
    const baseB = pb.slice(-2).join(".");
    return baseA === baseB && !/^(co|com|org|net|gov|edu)\.[a-z]{2}$/.test(baseA);
  }
  return false;
}
async function cookiesFor(item, targetUrl) {
  if (!api.cookies?.getAll) return "";
  const seenUrls = [];
  const addUrl = (raw) => {
    const u = httpUrl(raw);
    if (u && !seenUrls.includes(u.href)) seenUrls.push(u.href);
  };
  addUrl(targetUrl);
  if (item?.referrer && sameSiteHost(targetUrl, item.referrer)) {
    addUrl(item.referrer);
  }
  const primary = httpUrl(targetUrl);
  if (!seenUrls.length) return "";
  const storeId =
    typeof item?.cookieStoreId === "string" && item.cookieStoreId
      ? item.cookieStoreId
      : undefined;
  const topSite = httpUrl(item?.referrer)?.origin || primary?.origin;
  const collected = [];
  const seenKeys = new Set();
  const pushCookies = (list) => {
    if (!Array.isArray(list)) return;
    const sorted = [...list].sort(
      (a, b) => (b?.path?.length || 0) - (a?.path?.length || 0),
    );
    for (const c of sorted) {
      if (!validCookiePair(c)) continue;
      const key = `${c.name}\0${c.domain || ""}\0${c.path || ""}`;
      if (seenKeys.has(key)) continue;
      seenKeys.add(key);
      collected.push(`${c.name}=${c.value}`);
    }
  };
  for (const url of seenUrls) {
    const query = storeId ? { url, storeId } : { url };
    try {
      pushCookies(await api.cookies.getAll(query));
    } catch {}
    if (topSite) {
      try {
        pushCookies(
          await api.cookies.getAll({
            ...query,
            partitionKey: { topLevelSite: topSite },
          }),
        );
      } catch {}
    }
  }
  if (!collected.length) return "";
  const encoder = new TextEncoder();
  const parts = [];
  let usedBytes = 0;
  for (const pair of collected) {
    const pairBytes = encoder.encode(pair).length + (parts.length ? 2 : 0);
    if (usedBytes + pairBytes > MAX_COOKIE_BYTES) break;
    parts.push(pair);
    usedBytes += pairBytes;
  }
  return parts.join("; ");
}
async function offerFor(item) {
  const link = httpUrl(item.finalUrl || item.url);
  const ref = httpUrl(item.referrer);
  if (ref) ref.hash = "";
  const referrer =
    ref && !(ref.protocol === "https:" && link.protocol === "http:")
      ? ref.origin === link.origin
        ? ref.href
        : ref.origin + "/"
      : "";
  const cookie = await cookiesFor(item, link.href);
  return {
    url: link.href,
    filename: leaf(item.filename).slice(0, 180),
    size: item.totalBytes > 0 ? item.totalBytes : null,
    referrer,
    agent: navigator.userAgent,
    mime: (item.mime || "").split(";")[0].toLowerCase(),
    ...(cookie ? { cookie } : {}),
  };
}
// Brightspace may expose a form action in downloads.onCreated. Its documented
// topic file endpoint is a GET and can be replayed by the desktop engine.
async function courseFileOffer(offer, item) {
  const url = httpUrl(offer.url);
  if (url?.protocol !== "https:") return offer;
  const match = /^\/d2l\/le\/content\/(\d+)\/topics\/files\/(?:download\/)?(?:(\d+)\/)?DirectFileTopicDownload\/?$/i.exec(url.pathname);
  if (!match) return offer;
  const viewer = httpUrl(item.referrer);
  const context = viewer?.origin === url.origin && /^\/d2l\/le\/content\/(\d+)\/viewContent\/(\d+)\/view\/?$/i.exec(viewer.pathname);
  const topic = match[2] || url.searchParams.get("topicId") || (context && context[1] === match[1] && context[2]);
  if (!topic || !/^\d+$/.test(topic)) return offer;
  try {
    const versions = await fetch(new URL("/d2l/api/le/versions/", url.origin), {
      credentials: "omit", redirect: "error", signal: AbortSignal.timeout(2500),
    });
    if (!versions.ok) return offer;
    const { LatestVersion } = await versions.json();
    if (!/^\d+\.\d+$/.test(LatestVersion)) return offer;
    const file = new URL(`/d2l/api/le/${LatestVersion}/${match[1]}/content/topics/${topic}/file`, url.origin);
    // Check the same-origin response before substituting it. Keep a container's
    // original offer if the extension cannot use that browser session.
    const response = await fetch(file, {credentials:"include", redirect:"error",
      headers:{Range:"bytes=0-0"}, signal:AbortSignal.timeout(3500)});
    const type = response.headers.get("content-type")?.split(";")[0].toLowerCase();
    const binary = response.ok && type && !/html|json|xml/.test(type);
    await response.body?.cancel();
    if (binary) return {...offer, url:file.href, cookie:await cookiesFor(item, file.href)};
  } catch { /* Continue with the original browser offer and its scoped cookies. */ }
  return offer;
}
async function lookup(id) {
  return (await api.downloads.search({ id }))[0];
}
async function settleOriginal(id, record) {
  const item = await lookup(id);
  if (item && item.startTime === record.start) {
    if (record.take) {
      if (item.state === "in_progress") await api.downloads.cancel(id);
      const after = await lookup(id);
      if (after && after.state === "interrupted")
        await api.downloads.erase({ id });
    } else if (item.state === "in_progress" && item.paused) {
      await api.downloads.resume(id);
    }
  }
  await api.storage.local.remove(keyFor(id));
}
async function recover() {
  const saved = await api.storage.local.get(null);
  for (const [key, record] of Object.entries(saved)) {
    if (
      /^handoff\.\d+$/.test(key) &&
      record &&
      typeof record.start === "string"
    ) {
      const id = Number(key.slice(8));
      try {
        await settleOriginal(id, record);
      } catch {
        /* Retain the record for another startup. */
      }
    }
  }
}
const startup = recover().catch((error) =>
  console.error("[SignalField] Previous handoff recovery:", error),
);
api.runtime.onStartup.addListener(() => {
  void startup;
});
api.runtime.onInstalled.addListener(() => {
  void startup;
  menus.create({id:"signalfield-link",title:"Download with SignalField",contexts:["link"],targetUrlPatterns:["https://*/*","http://*/*"]});
});
menus.onClicked.addListener((info,tab)=>{
  if(info.menuItemId!=="signalfield-link" || tab?.incognito || !httpUrl(info.linkUrl)) return;
  const item={url:info.linkUrl,referrer:info.pageUrl,cookieStoreId:tab?.cookieStoreId};
  void Promise.all([offerFor(item),api.storage.local.get(defaults)]).then(([offer,settings])=>sendOffer({...offer,silent:settings.silentMode===true},item.url,item.cookieStoreId)).catch(e=>console.error("[SignalField] Link capture:",e));
});
function normalizeUrlKey(raw) {
  const u = httpUrl(raw);
  if (!u) return "";
  u.hash = "";
  return u.href;
}
function rememberBypassSync(url, source = "") {
  const key = normalizeUrlKey(url);
  if (!key) return;
  const now = Date.now();
  for (const [k, v] of bypassUrls) {
    if (v.until < now) bypassUrls.delete(k);
  }
  bypassUrls.set(key, {
    until: now + BYPASS_TTL_MS,
    source: httpUrl(source)?.origin ?? "",
  });
}
function consumeBypassSync(item) {
  const now = Date.now();
  for (const [k, v] of bypassUrls) {
    if (v.until < now) bypassUrls.delete(k);
  }
  for (const addr of new Set([item?.url, item?.finalUrl].filter(Boolean))) {
    const key = normalizeUrlKey(addr);
    const entry = key ? bypassUrls.get(key) : undefined;
    if (
      entry &&
      entry.until >= now &&
      (!item?.referrer ||
        !entry.source ||
        httpUrl(item.referrer)?.origin === entry.source)
    ) {
      bypassUrls.delete(key);
      return true;
    }
  }
  return false;
}
function isDuplicateCapture(urls) {
  const now = Date.now();
  for (const [k, ts] of recentCaptures) {
    if (now - ts > DEDUP_TTL_MS) recentCaptures.delete(k);
  }
  for (const raw of urls) {
    const key = normalizeUrlKey(raw);
    if (key && recentCaptures.has(key) && now - recentCaptures.get(key) <= DEDUP_TTL_MS) {
      return true;
    }
  }
  return false;
}
function markCaptured(urls) {
  const now = Date.now();
  for (const raw of urls) {
    const key = normalizeUrlKey(raw);
    if (!key) continue;
    recentCaptures.set(key, now);
    if (recentCaptures.size > 256) {
      recentCaptures.delete(recentCaptures.keys().next().value);
    }
  }
}
async function digest(url) {
  const u = httpUrl(url);
  if (!u) return "";
  u.hash = "";
  const bytes = await crypto.subtle.digest(
    "SHA-256",
    new TextEncoder().encode(u.href),
  );
  return Array.from(new Uint8Array(bytes), (b) =>
    b.toString(16).padStart(2, "0"),
  ).join("");
}
async function rememberBypass(url, source) {
  rememberBypassSync(url, source);
  const hash = await digest(url);
  if (!hash) return;
  const record = {
    until: Date.now() + BYPASS_TTL_MS,
    source: httpUrl(source)?.origin ?? "",
  };
  for (const [k, v] of bypasses) if (v.until < Date.now()) bypasses.delete(k);
  bypasses.set(hash, record);
}
async function shouldBypass(item) {
  if (consumeBypassSync(item)) return true;
  for (const addr of new Set([item.url, item.finalUrl].filter(Boolean))) {
    const k = await digest(addr),
      b = bypasses.get(k);
    if (
      b &&
      b.until >= Date.now() &&
      (!item.referrer ||
        !b.source ||
        httpUrl(item.referrer)?.origin === b.source)
    ) {
      bypasses.delete(k);
      return true;
    }
  }
  return false;
}
async function nativeRequest(request) {
  try {
    let reply;
    if (!globalThis.browser && globalThis.chrome?.runtime?.sendNativeMessage) {
      reply = await new Promise((resolve, reject) => {
        chrome.runtime.sendNativeMessage(HOST, request, (response) => {
          const error = chrome.runtime.lastError;
          if (error) {
            console.error(
              "[SignalField] chrome.runtime.lastError:",
              error.message,
            );
            reject(new Error(error.message));
          } else {
            resolve(response);
          }
        });
      });
    } else {
      reply = await api.runtime.sendNativeMessage(HOST, request);
    }
    console.info("[SignalField] Native host response:", reply);
    if (!reply?.ok)
      throw new Error(
        reply?.error ||
          "The host did not acknowledge the request. Check that the desktop and host are up to date.",
      );
    return reply;
  } catch (error) {
    console.error(
      "[SignalField] Native messaging failed:",
      error.message ?? error,
    );
    throw error;
  }
}
function remember(item) {
  handled.set(item.id, item.startTime);
  if (handled.size > 1024) handled.delete(handled.keys().next().value);
}
async function fallbackBrowserDownload(url, cookieStoreId, source = "") {
  const safeUrl = httpUrl(url)?.href;
  if (!safeUrl) return;
  await rememberBypass(safeUrl, source);
  const options = { url: safeUrl, conflictAction: "uniquify" };
  if (cookieStoreId && globalThis.browser) options.cookieStoreId = cookieStoreId;
  await api.downloads.download(options);
}
async function sendOffer(offer, originalUrl, cookieStoreId, held, { fallbackIfOffline = false } = {}) {
  const result = (lastResult) => api.storage.local.set({ lastResult });
  let ready = false;
  try {
    const port = api.runtime.connectNative(HOST);
    await new Promise((resolve, reject) => {
      let finished = false, launching = false, downloadId;
      const finish = (error) => {
        if (finished) return;
        finished = true;
        if (error) reject(error);
        else resolve();
        port.disconnect();
      };
      port.onDisconnect.addListener(() => {
        const error = api.runtime.lastError?.message || port.error?.message;
        if (error) console.error("[SignalField] Native port disconnected:", error);
        finish(new Error(error || "The native host disconnected before the handoff finished."));
      });
      port.onMessage.addListener(async (reply) => {
        console.info("[SignalField] Native host response:", reply);
        if (finished) return;
        try {
          if (reply?.version !== 1 || !reply.ok)
            throw new Error(reply?.error || "Invalid native host response.");
          switch (reply.status) {
            case "ready":
              ready = true;
              await result(offer.silent ? "Queuing in SignalField." : "SignalField opened the New download window.");
              break;
            case "browser": {
              if (!ready) throw new Error("The download window has not opened.");
              if (launching) return;
              launching = true;
              let ack;
              try {
                if (downloadId === undefined) {
                  if (held) {
                    await settleOriginal(held.id, {start:held.startTime,take:false});
                    downloadId=held.id;
                  } else {
                  await rememberBypass(originalUrl, "");
                  const options = { url: originalUrl, conflictAction: "uniquify" };
                  if (cookieStoreId && globalThis.browser) options.cookieStoreId = cookieStoreId;
                  const id = await api.downloads.download(options);
                  if (!Number.isInteger(id) || id < 0) throw new Error("No browser download ID returned.");
                  downloadId = id;
                  }
                }
                ack = { version: 1, status: "claimed", ok: true };
              } catch (e) {
                const error = String(e.message ?? e).replace(/https?:\/\/\S+/gi, "[link]").slice(0, 360);
                ack = { version: 1, status: "unavailable", ok: false, error };
                console.error("[SignalField] Browser download failed:", error);
              } finally {
                launching = false;
              }
              port.postMessage(ack);
              break;
            }
            case "claimed":
            case "cancelled":
              if (held && downloadId===undefined) {
                const record={start:held.startTime,take:true};
                await api.storage.local.set({[keyFor(held.id)]:record});
                await settleOriginal(held.id,record);
              }
              finish();
              await result(reply.status === "cancelled" ? "Download cancelled." :
                downloadId === undefined ? "SignalField accepted the download." : "Your browser accepted the download.");
              break;
            default:
              throw new Error("Unexpected handoff reply. Update the desktop app and extension together.");
          }
        } catch (error) {
          finish(error);
        }
      });
      port.postMessage({ version: 1, action: "capture", passive:!!held, offer });
    });
  } catch (error) {
    console.error("[SignalField] Download handoff failed:", error.message ?? error);
    await result(
      "Download handoff failed. " +
      (error.message ?? error) +
      " Check your downloads before retrying the original link.");
    if (held) {
      const key=keyFor(held.id);
      const record=(await api.storage.local.get({[key]:null}))[key];
      if(record) await settleOriginal(held.id,record);
    } else if (fallbackIfOffline && !ready && originalUrl) {
      setDesktopReady(false);
      rememberBypassSync(originalUrl, "");
      await fallbackBrowserDownload(originalUrl, cookieStoreId).catch(() => {});
    }
  }
}
async function cancelAndEraseBrowserDownload(id) {
  await api.downloads.cancel(id);
  await api.downloads.erase({ id }).catch(() => {});
}
async function finishCapturedDownload(item, settings, cancelPromise) {
  try {
    await cancelPromise;
  } catch (error) {
    const current = await lookup(item.id);
    if (current?.startTime === item.startTime && current.state === "in_progress") {
      handled.delete(item.id);
      throw error;
    }
    return;
  }
  await Promise.resolve(api.downloads.erase({ id: item.id })).catch(() => {});
  const urls = [item.url, item.finalUrl].filter(Boolean);
  if (isDuplicateCapture(urls)) return;
  markCaptured(urls);
  const offer = await offerFor(item);
  const resolved = await courseFileOffer(offer, item);
  void sendOffer(
    { ...resolved, silent: settings.silentMode === true },
    httpUrl(item.url)?.href ?? offer.url,
    item.cookieStoreId,
    undefined,
    { fallbackIfOffline: true },
  ).catch((error) => console.error("[SignalField] Handoff recovery:", error));
}
async function capture(initial) {
  if (handled.has(initial.id) && handled.get(initial.id) === initial.startTime)
    return;
  const settings = await api.storage.local.get(defaults);
  cachedSettings = { ...defaults, ...settings };
  settingsLoaded = true;
  if (!(settings.captureEnabled ?? settings.enabled)) return;
  const item = await lookup(initial.id);
  if (!item || item.startTime !== initial.startTime) return;
  if (!item.filename && initial.filename) item.filename = initial.filename;
  const decision = captureDecision(item, settings);
  if (decision === "skip") return;
  if (await shouldBypass(item)) {
    remember(item);
    return;
  }
  if (decision === "wait") return "wait";
  if (!desktopReady || candidates.get(item.id) !== initial) return;
  await startup;
  if (!desktopReady || candidates.get(item.id) !== initial) return;
  const record = { start: item.startTime, take: true };
  await api.storage.local.set({ [keyFor(item.id)]: record });
  try {
    await cancelAndEraseBrowserDownload(item.id);
  } catch (error) {
    await api.storage.local.remove(keyFor(item.id));
    const current = await lookup(item.id);
    if (current?.startTime === item.startTime && current.state === "in_progress") throw error;
    return;
  }
  await api.storage.local.remove(keyFor(item.id));
  remember(item);
  const urls = [item.url, item.finalUrl].filter(Boolean);
  if (isDuplicateCapture(urls)) return;
  markCaptured(urls);
  const offer = await offerFor(item);
  const resolved = await courseFileOffer(offer, item);
  void sendOffer(
    { ...resolved, silent: settings.silentMode === true },
    httpUrl(item.url)?.href ?? offer.url,
    item.cookieStoreId,
    undefined,
    { fallbackIfOffline: true },
  ).catch((error) => console.error("[SignalField] Handoff recovery:", error));
}
// Serialize the initial check and any metadata updates for this download.
// Only downloads waiting for a filter's filename or size stay in the map.
function checkCandidate(candidate) {
  candidate.pending = candidate.pending.then(async () => {
    if (candidates.get(candidate.id) !== candidate) return;
    try {
      if ((await capture(candidate)) === "wait") return;
    } catch (error) {
      console.error("[SignalField] Browser interception failed:", error);
      await api.storage.local.set({
        lastResult: "Browser interception failed. " + (error.message ?? error),
      }).catch((reason) => console.error("[SignalField] Could not save handoff status:", reason));
    }
    if (candidates.get(candidate.id) === candidate) candidates.delete(candidate.id);
  });
  return candidate.pending;
}
function tryImmediateSyncCapture(item) {
  if (handled.has(item.id) && handled.get(item.id) === item.startTime) {
    return Promise.resolve();
  }
  if (!settingsLoaded || !desktopReady) return null;
  if (!(cachedSettings.captureEnabled ?? cachedSettings.enabled)) return null;
  const decision = captureDecision(item, cachedSettings);
  if (decision !== "capture") return null;
  if (consumeBypassSync(item)) {
    remember(item);
    return Promise.resolve();
  }
  // Cancel immediately on the first tick before any async storage or native messaging awaits.
  remember(item);
  candidates.delete(item.id);
  let cancelPromise;
  try {
    cancelPromise = Promise.resolve(api.downloads.cancel(item.id));
  } catch (error) {
    cancelPromise = Promise.reject(error);
  }
  const settingsSnapshot = { ...cachedSettings };
  return finishCapturedDownload(item, settingsSnapshot, cancelPromise).catch(async (error) => {
    console.error("[SignalField] Browser interception failed:", error);
    await api.storage.local.set({
      lastResult: "Browser interception failed. " + (error.message ?? error),
    }).catch((reason) => console.error("[SignalField] Could not save handoff status:", reason));
  });
}
function intercept(item) {
  const existing = candidates.get(item.id);
  if (existing && existing.startTime === item.startTime) return existing.pending;
  const immediate = tryImmediateSyncCapture(item);
  if (immediate) return immediate;
  const candidate = { id: item.id, startTime: item.startTime, filename: item.filename, pending: Promise.resolve() };
  candidates.set(item.id, candidate);
  return checkCandidate(candidate);
}
api.downloads.onCreated.addListener(intercept);
api.downloads.onDeterminingFilename?.addListener((item) => {
  if (handled.has(item.id) && handled.get(item.id) === item.startTime) return;
  const immediate = tryImmediateSyncCapture(item);
  if (immediate) return;
  const candidate = candidates.get(item.id);
  if (candidate && candidate.startTime === item.startTime) {
    if (item.filename) candidate.filename = item.filename;
    void checkCandidate(candidate);
  }
});
api.downloads.onChanged.addListener((delta) => {
  const candidate = candidates.get(delta.id);
  if (!candidate) return;
  if (delta.state?.current === "complete" || delta.state?.current === "interrupted") {
    candidates.delete(delta.id);
    return;
  }
  if (delta.filename?.current || delta.totalBytes?.current > 0) {
    if (delta.filename?.current) candidate.filename = delta.filename.current;
    return checkCandidate(candidate);
  }
});
api.downloads.onErased.addListener((id) => candidates.delete(id));
api.runtime.onMessage.addListener((msg, sender, respond) => {
  if (
    sender.id === api.runtime.id &&
    msg?.type === "test-connection" &&
    sender.url === api.runtime.getURL("popup.html")
  ) {
    (async () => {
      const settings = await api.storage.local.get(defaults);
      const captureEnabled = settings.captureEnabled ?? settings.enabled;
      if (captureEnabled) void syncPresence();
      const reply = await nativeRequest({ version: 1, action: "check" });
      if (captureEnabled && reply.status === "ready" && !desktopReady) {
        const deadline = Date.now() + 250;
        while (!desktopReady && Date.now() < deadline) {
          await new Promise((r) => setTimeout(r, 25));
        }
      }
      return { ...reply, desktopReady, captureEnabled };
    })().then(respond, (error) => respond({ ok: false, error: error.message }));
    return true;
  }
  if (sender.id === api.runtime.id && msg?.type === "direct-capture" && sender.tab && httpUrl(msg.url)) {
    (async () => {
      const settings = await api.storage.local.get(defaults);
      cachedSettings = { ...defaults, ...settings };
      settingsLoaded = true;
      const enabled = settings.captureEnabled ?? settings.enabled;
      const linkUrl = httpUrl(msg.url);
      if (!linkUrl || sender.tab.incognito) {
        return false;
      }
      if (
        !enabled ||
        !desktopReady ||
        blockedHost(linkUrl.href, settings.blacklistedDomains) ||
        blockedHost(sender.url, settings.blacklistedDomains)
      ) {
        await fallbackBrowserDownload(linkUrl.href, sender.tab.cookieStoreId, sender.url);
        return true;
      }
      if (isDuplicateCapture([linkUrl.href])) {
        return true;
      }
      const minimum = Math.max(0, Number(settings.minFileSizeMb ?? settings.minMB) || 0) * 1e6;
      let totalBytes = -1;
      if (minimum > 0 && typeof fetch === "function") {
        try {
          const head = await fetch(linkUrl.href, {
            method: "HEAD",
            credentials: "include",
            redirect: "follow",
            signal: AbortSignal.timeout(2500),
          });
          const len = Number(head.headers?.get?.("content-length"));
          if (Number.isFinite(len) && len >= 0) totalBytes = len;
        } catch { /* Proceed to capture or let desktop probe size. */ }
        if (totalBytes > 0 && totalBytes < minimum) {
          await fallbackBrowserDownload(linkUrl.href, sender.tab.cookieStoreId, sender.url);
          return true;
        }
      }
      markCaptured([linkUrl.href]);
      const item = {
        url: linkUrl.href,
        filename: String(msg.filename || "").slice(0, 180),
        totalBytes,
        referrer: msg.referrer || sender.url || "",
        cookieStoreId: sender.tab.cookieStoreId,
      };
      const offer = await offerFor(item);
      const resolved = await courseFileOffer(offer, item);
      await sendOffer(
        { ...resolved, silent: settings.silentMode === true },
        linkUrl.href,
        item.cookieStoreId,
        undefined,
        { fallbackIfOffline: true },
      );
      return true;
    })().then(respond, (error) => {
      console.error("[SignalField] Direct link capture:", error);
      respond(false);
    });
    return true;
  }
  if (
    sender.id !== api.runtime.id ||
    msg?.type !== "alt-bypass" ||
    !sender.tab ||
    !httpUrl(msg.url)
  )
    return false;
  rememberBypassSync(msg.url, sender.url);
  rememberBypass(msg.url, sender.url).then(
    () => respond(true),
    () => respond(false),
  );
  return true;
});
