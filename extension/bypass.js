// Handle Alt-click bypass and intercept direct downloadable links when SignalField is active.
(() => {
  const api = globalThis.browser ?? globalThis.chrome;
  const assetTypes = new Set("html htm xhtml php asp aspx jsp cgi mhtml svg webp png jpg jpeg gif bmp tiff ico txt json xml css js mjs map woff woff2 ttf".split(" "));
  const directDownloadExts = new Set("exe msi zip rar 7z tar gz bz2 xz zst tgz tbz2 txz iso img dmg pkg deb rpm appimage apk bin cab mp4 mkv mov webm avi flv wmv mp3 flac wav ogg m4a aac opus pdf part 001 002".split(" "));
  const bypassedUrls = new Map();
  const BYPASS_TTL_MS = 15000;
  const state = {
    captureEnabled: true,
    desktopReady: false,
    blacklistedDomains: [],
    excludedExtensions: [],
    extensions: "",
  };

  const toList = (raw) =>
    (Array.isArray(raw) ? raw : String(raw || "").split(/[\s,]+/))
      .map((s) => String(s).trim().toLowerCase())
      .filter(Boolean);

  function syncSettings(raw) {
    if (!raw) return;
    if ("captureEnabled" in raw || "enabled" in raw) {
      state.captureEnabled = raw.captureEnabled ?? raw.enabled ?? state.captureEnabled;
    }
    if ("sfDesktopReady" in raw) state.desktopReady = Boolean(raw.sfDesktopReady);
    if ("blacklistedDomains" in raw) state.blacklistedDomains = toList(raw.blacklistedDomains);
    if ("excludedExtensions" in raw) state.excludedExtensions = toList(raw.excludedExtensions).map((s) => s.replace(/^\./, ""));
    if ("extensions" in raw) state.extensions = String(raw.extensions || "");
  }

  void api.storage?.local
    ?.get({ captureEnabled: null, enabled: true, sfDesktopReady: false, blacklistedDomains: [], excludedExtensions: [], extensions: "" })
    .then(syncSettings)
    .catch(() => {});

  api.storage?.onChanged?.addListener((changes, area) => {
    if (area !== "local") return;
    const patch = {};
    for (const [k, v] of Object.entries(changes)) patch[k] = v?.newValue;
    syncSettings(patch);
  });

  function isBlockedHost(urlObj) {
    const host = urlObj?.hostname?.toLowerCase().replace(/\.$/, "");
    if (!host) return false;
    return state.blacklistedDomains.some((rule) => {
      const domain = rule.replace(/^\*?\./, "").replace(/\.$/, "");
      return host === domain || host.endsWith("." + domain);
    });
  }

  function extractExt(name) {
    const leaf = String(name || "").split(/[/\\]/).pop() || "";
    const parts = leaf.toLowerCase().split(".");
    return parts.length > 1 ? parts.pop() : "";
  }

  function shouldInterceptLink(link) {
    if (!state.captureEnabled || !state.desktopReady) return null;
    let targetUrl;
    let pageUrl;
    try {
      targetUrl = new URL(link.href);
      pageUrl = new URL(location.href);
    } catch {
      return null;
    }
    if (!["http:", "https:"].includes(targetUrl.protocol) || targetUrl.username || targetUrl.password) {
      return null;
    }
    // Same-page hash navigation without `download` attribute must pass through untouched.
    if (
      !link.hasAttribute("download") &&
      targetUrl.origin === pageUrl.origin &&
      targetUrl.pathname === pageUrl.pathname &&
      targetUrl.search === pageUrl.search &&
      targetUrl.hash
    ) {
      return null;
    }
    if (isBlockedHost(targetUrl) || isBlockedHost(pageUrl)) return null;

    const dlAttr = (link.getAttribute("download") || "").trim();
    let pathLeaf = "";
    try {
      pathLeaf = decodeURIComponent(targetUrl.pathname.split("/").pop() || "");
    } catch {
      pathLeaf = targetUrl.pathname.split("/").pop() || "";
    }
    const candidateName = dlAttr || pathLeaf;
    const ext = extractExt(candidateName);
    const excluded = new Set([...assetTypes, ...state.excludedExtensions]);
    if (ext && excluded.has(ext)) return null;

    const customExts = toList(state.extensions).map((s) => s.replace(/^\./, ""));
    if (customExts.length) {
      if (!ext || !customExts.includes(ext)) return null;
      return { url: targetUrl.href, filename: candidateName };
    }
    if (link.hasAttribute("download") || (ext && directDownloadExts.has(ext))) {
      return { url: targetUrl.href, filename: candidateName };
    }
    return null;
  }

  function findAnchor(e) {
    if (e.target && typeof e.target.closest === "function") {
      const hit = e.target.closest("a[href]");
      if (hit && hit.href) return hit;
    }
    if (typeof e.composedPath === "function") {
      return e.composedPath().find((n) => n instanceof HTMLAnchorElement && n.href) || null;
    }
    return null;
  }

  function isLocalBypassed(url) {
    const now = Date.now();
    for (const [k, until] of bypassedUrls) {
      if (until < now) bypassedUrls.delete(k);
    }
    const until = bypassedUrls.get(url);
    return typeof until === "number" && until >= now;
  }

  function altBypass(e) {
    if (!e.isTrusted || !e.altKey || e.button !== 0) return;
    const link = findAnchor(e);
    if (link && /^https?:\/\//i.test(link.href)) {
      bypassedUrls.set(link.href, Date.now() + BYPASS_TTL_MS);
      void api.runtime.sendMessage({ type: "alt-bypass", url: link.href }).catch(() => {});
    }
  }

  const clickTarget = typeof document !== "undefined" && typeof document.addEventListener === "function" ? document : window;
  window.addEventListener("pointerdown", altBypass, true);
  clickTarget.addEventListener(
    "click",
    (e) => {
      if (!e.isTrusted) return;
      if (e.altKey && e.detail === 0) {
        altBypass(e);
        return;
      }
      if (e.button !== 0 || e.altKey || e.ctrlKey || e.metaKey || e.shiftKey) return;
      const link = findAnchor(e);
      if (!link || isLocalBypassed(link.href)) return;
      const match = shouldInterceptLink(link);
      if (!match) return;
      e.preventDefault();
      if (typeof e.stopPropagation === "function") e.stopPropagation();
      if (typeof e.stopImmediatePropagation === "function") e.stopImmediatePropagation();
      void api.runtime
        .sendMessage({
          type: "direct-capture",
          url: match.url,
          filename: match.filename,
          referrer: location.href,
        })
        .catch(() => {});
    },
    true,
  );
})();
