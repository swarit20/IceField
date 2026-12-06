// Observe only an actual Alt-click on a link. Leave the browser's default action intact.
(() => {
  const api = globalThis.browser ?? globalThis.chrome;
  function bypass(e) {
    if (!e.isTrusted || !e.altKey || e.button !== 0) return;
    const link = e
      .composedPath()
      .find((n) => n instanceof HTMLAnchorElement && n.href);
    if (link && /^https?:\/\//i.test(link.href))
      void api.runtime
        .sendMessage({ type: "alt-bypass", url: link.href })
        .catch(() => {});
  }
  window.addEventListener("pointerdown", bypass, true);
  window.addEventListener(
    "click",
    (e) => {
      if (e.detail === 0) bypass(e);
    },
    true,
  );
})();
