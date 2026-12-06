const api = globalThis.browser ?? globalThis.chrome;
const $ = (id) => document.getElementById(id);

const presets = {
  All: "", Archives: "zip, rar, 7z, tar, part", Installers: "exe, msi, dmg, iso, pkg", Media: "mp4, mkv, flac, mp3"
};
const parseList = (raw) =>
  String(raw || "")
    .toLowerCase()
    .split(/[\s,]+/)
    .map((s) => s.replace(/^\./, "").trim())
    .filter(Boolean);

const parseDomainList = (raw) =>
  String(raw || "")
    .toLowerCase()
    .split(/[\s,]+/)
    .map((s) => s.trim())
    .filter(Boolean);

(async () => {
  // Segmented tabs switching between Capture and Exceptions
  for (const tabBtn of document.querySelectorAll("[data-ext-tab]")) {
    tabBtn.addEventListener("click", () => {
      const next = tabBtn.dataset.extTab;
      for (const b of document.querySelectorAll("[data-ext-tab]")) {
        const on = b.dataset.extTab === next;
        b.classList.toggle("is-selected", on);
        b.setAttribute("aria-selected", String(on));
      }
      $("extTabCapture").hidden = next !== "capture";
      $("extTabExceptions").hidden = next !== "exceptions";
    });
  }

  const s = await api.storage.local.get({
    captureEnabled: null,
    silentMode: false,
    blacklistedDomains: [],
    excludedExtensions: [],
    minFileSizeMb: null,
    enabled: true,
    extensions: "",
    minMB: 0,
    lastResult: "",
  });

  $("enabled").checked = s.captureEnabled ?? s.enabled;
  $("silent").checked = s.silentMode;
  const list = (value) =>
    Array.isArray(value) ? value.join(", ") : String(value || "");
  $("ignoredSites").value = list(s.blacklistedDomains);
  $("excluded").value = list(s.excludedExtensions);
  $("extensions").value = s.extensions;
  $("min").value = s.minFileSizeMb ?? s.minMB;
  function notice(message) {
    $("result").textContent = message;
    $("notice").hidden = !message;
  }
  const failure = text => /failed|refused|error|exited|disconnected|unavailable/i.test(text || "");
  const signature = value => [...new Set(parseList(value))].sort().join(",");
  let extMode = Object.keys(presets).find(key => signature(presets[key]) === signature(s.extensions)) ?? "Custom";
  let sizeMode = ["0","5","25","100"].includes($("min").value) ? $("min").value : "Custom";
  function renderChips() {
    $("customExtRow").hidden = extMode !== "Custom";
    $("customSizeRow").hidden = sizeMode !== "Custom";
    for (const btn of $("extChips").querySelectorAll("[data-ext]")) {
      btn.classList.toggle("is-active", btn.dataset.ext === extMode);
      btn.setAttribute("aria-pressed",String(btn.dataset.ext === extMode));
    }
    for (const btn of $("sizeChips").querySelectorAll("[data-size]")) {
      btn.classList.toggle("is-active", btn.dataset.size === sizeMode);
      btn.setAttribute("aria-pressed",String(btn.dataset.size === sizeMode));
    }
    const ignored = parseDomainList($("ignoredSites").value);
    for (const btn of $("sitePresetChips").querySelectorAll("[data-site]")) {
      btn.classList.toggle("is-active", ignored.includes(btn.dataset.site));
    }
    const excluded = parseList($("excluded").value);
    for (const btn of $("exclPresetChips").querySelectorAll("[data-ex]")) {
      btn.classList.toggle("is-active", excluded.includes(btn.dataset.ex));
    }
  }

  async function save() {
    if (!$("min").reportValidity()) return;
    renderChips();
    await api.storage.local.set({
      captureEnabled: $("enabled").checked,
      silentMode: $("silent").checked,
      blacklistedDomains: parseDomainList($("ignoredSites").value),
      excludedExtensions: parseList($("excluded").value),
      minFileSizeMb: Number($("min").value) || 0,
      enabled: $("enabled").checked,
      extensions: $("extensions").value.trim().slice(0, 512),
      minMB: Number($("min").value) || 0,
    });
    $("saved").textContent = "Saved";
  }

  $("enabled").addEventListener("change", () => {
    void check();
  });

  $("extChips").addEventListener("click", (e) => {
    const btn = e.target.closest("[data-ext]");
    if (!btn) return;
    extMode = btn.dataset.ext;
    if (extMode === "Custom") { renderChips(); $("extensions").focus(); return; }
    $("extensions").value = presets[extMode];
    save().catch((err) => ($("saved").textContent = String(err)));
  });

  $("sizeChips").addEventListener("click", (e) => {
    const btn = e.target.closest("[data-size]");
    if (!btn) return;
    sizeMode = btn.dataset.size;
    if (sizeMode === "Custom") { renderChips(); $("min").focus(); return; }
    $("min").value = sizeMode;
    save().catch((err) => ($("saved").textContent = String(err)));
  });

  $("sitePresetChips").addEventListener("click", (e) => {
    const btn = e.target.closest("[data-site]");
    if (!btn) return;
    const site = btn.dataset.site;
    const cur = parseDomainList($("ignoredSites").value);
    const next = cur.includes(site) ? cur.filter((x) => x !== site) : [...cur, site];
    $("ignoredSites").value = next.join(", ");
    save().catch((err) => ($("saved").textContent = String(err)));
  });

  $("exclPresetChips").addEventListener("click", (e) => {
    const btn = e.target.closest("[data-ex]");
    if (!btn) return;
    const ex = btn.dataset.ex;
    const cur = parseList($("excluded").value);
    const next = cur.includes(ex) ? cur.filter((x) => x !== ex) : [...cur, ex];
    $("excluded").value = next.join(", ");
    save().catch((err) => ($("saved").textContent = String(err)));
  });

  $("learnMoreBtn").addEventListener("click", () => {
    const box = $("learnMoreBox");
    box.hidden = !box.hidden;
    $("learnMoreBtn").setAttribute("aria-expanded", String(!box.hidden));
  });

  for (const id of [
    "enabled",
    "extensions",
    "min",
    "silent",
    "ignoredSites",
    "excluded",
  ]) {
    $(id).addEventListener("change", () =>
      save().catch((e) => ($("saved").textContent = String(e))),
    );
  }

  let storedNotice = failure(s.lastResult) ? s.lastResult : "";
  api.storage.onChanged.addListener((changes, area) => {
    if (area === "local" && changes.lastResult) {
      const latest = changes.lastResult.newValue;
      storedNotice = failure(latest) ? latest : "";
      notice(storedNotice);
    }
  });
  async function clearOld(message) {
    if (!message) return;
    const current = await api.storage.local.get({lastResult:""});
    if (current.lastResult === message) await api.storage.local.remove("lastResult");
  }
  $("dismiss").addEventListener("click",() => {
    notice("");
    void clearOld(storedNotice).catch(() => {});
  });
  async function check() {
    const button = $("connPill");
    if (!$("enabled").checked) {
      button.disabled = false;
      button.dataset.ok = "paused";
      $("connText").textContent = "Paused";
      button.title = "Capture is off — turn on Capture downloads to link with SignalField";
      if (!storedNotice) notice("");
      return;
    }
    button.disabled = true;
    const previous = storedNotice;
    delete button.dataset.ok;
    $("connText").textContent = "Checking…";
    try {
      const reply = await api.runtime.sendMessage({type:"test-connection"});
      if (!reply?.ok) throw Error(reply?.error || "Start SignalField and check again.");
      const live = reply.status === "ready" || reply.desktopReady === true;
      if (!live) {
        throw Error("SignalField is not running. Open SignalField and click to reconnect.");
      }
      button.dataset.ok = "true";
      $("connText").textContent = "Connected";
      button.title = "Re-check connection";
      if (previous === storedNotice) notice("");
      await clearOld(previous).catch(() => {});
    } catch (error) {
      button.dataset.ok = "false";
      $("connText").textContent = "Disconnected";
      button.title = "Reconnect to SignalField";
      notice(storedNotice || error.message || "Start SignalField and check again.");
    } finally {
      button.disabled = false;
    }
  }
  $("connPill").addEventListener("click",check);
  renderChips();
  void check();
})().catch(() => {
  $("notice").hidden = false;
  $("result").textContent = "Browser settings could not be loaded.";
});
