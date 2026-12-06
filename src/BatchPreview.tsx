import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { JellyGlassButton } from "./components/JellyGlassButton";
import { desktop } from "./platform";

export type BatchPlan = {
  text: string;
  packages: [string, number][];
  singles: number;
  landingUrls?: string[];
  landingHosts?: string[];
};
type BatchOptions = { text: string; createSubfolder: boolean; autoExtract: boolean };

export function startBatch(options: BatchOptions) {
  return invoke<string | null>("add_batch_urls", options);
}

export function resolveBatchViaBrowser(options: BatchOptions) {
  return invoke<string | null>("resolve_batch_via_browser", options);
}

export function pastedLinks(text: string) {
  return text.replace(/\[[^\]\r\n]*\]\((https?:\/\/[^\s)]+)\)/gi, "$1").replace(/^\s*(?:[-*\u2022]\s+)?(https?:\/\/\S+)\s*$/i, "$1");
}

export function isBatchPaste(text: string) {
  const links = text.match(/https?:\/\/[^\s<>"`•]+/gi) ?? [];
  let count = 0;
  for (const link of links) {
    try {
      const url = new URL(link);
      if (!url.username && !url.password && ++count >= 2) return true;
    } catch {
      // The Rust planner validates each candidate before adding downloads.
    }
  }
  return false;
}

export async function previewBatch(text: string): Promise<BatchPlan> {
  const plan = await invoke<Omit<BatchPlan, "text">>("preview_batch_urls", { text });
  return { text, ...plan };
}

export function BatchPreview({ plan, onCancel, onStart, onResolveViaBrowser, busy }: {
  plan: BatchPlan;
  onCancel: () => void;
  onStart: (options: BatchOptions) => void;
  onResolveViaBrowser?: (options: BatchOptions) => void;
  busy: boolean;
}) {
  const [createSubfolder, setSubfolder] = useState(true);
  const [autoExtract, setAutoExtract] = useState(false);
  const [page, setPage] = useState(0);
  const [browserConnected, setBrowserConnected] = useState(false);
  const pageSize = 5;
  const totalPages = Math.ceil(plan.packages.length / pageSize);
  const landingCount = plan.landingUrls?.length ?? 0;
  const landingHosts = plan.landingHosts ?? [];

  useEffect(() => {
    if (!desktop) return;
    let alive = true;
    void invoke<string[]>("browser_connected")
      .then((list) => {
        if (alive) setBrowserConnected(Array.isArray(list) && list.length > 0);
      })
      .catch(() => {});
    const unlisten = listen<string[]>("browser-connection", ({ payload }) => {
      if (alive) setBrowserConnected(Array.isArray(payload) && payload.length > 0);
    });
    return () => {
      alive = false;
      void unlisten.then((stop) => stop()).catch(() => {});
    };
  }, []);

  return <>
    <p>Detected {plan.packages.length} {plan.packages.length === 1 ? "package" : "packages"}{plan.singles > 0 && ` · ${plan.singles} individual downloads`}</p>
    {plan.packages.slice(page * pageSize, (page + 1) * pageSize).map(([name, count], i) =>
      <p key={page * pageSize + i}><strong>{name}</strong> · {count} parts</p>)}
    {totalPages > 1 && <div className="package-actions">
      <JellyGlassButton type="button" disabled={busy || page === 0} onClick={() => setPage(page - 1)}>Previous</JellyGlassButton>
      <span>{page + 1} / {totalPages}</span>
      <JellyGlassButton type="button" disabled={busy || page + 1 >= totalPages} onClick={() => setPage(page + 1)}>Next</JellyGlassButton>
    </div>}
    {landingCount > 0 && (
      <p className="package-error" role="status">
        Detected {landingCount} verification-gated landing {landingCount === 1 ? "page" : "pages"}
        {landingHosts.length > 0 ? ` (${landingHosts.join(", ")})` : ""}.{" "}
        {browserConnected
          ? "Use Resolve via Browser to open tabs in order and auto-attach each captured download to this bundle."
          : "Connect the browser extension to resolve verification-gated links automatically."}
      </p>
    )}
    {plan.packages.length > 0 && <>
      <label className="checkline"><input type="checkbox" checked={createSubfolder} disabled={busy} onChange={e => setSubfolder(e.target.checked)} /> Create package subfolder</label>
      <label className="checkline"><input type="checkbox" checked={autoExtract} disabled={busy} onChange={e => setAutoExtract(e.target.checked)} /> Auto-extract when complete</label>
    </>}
    <small>SignalField checks disk space before queuing. Unlisted sizes are checked as each part starts.</small>
    <div className="package-actions">
      <JellyGlassButton type="button" disabled={busy} onClick={onCancel}>Cancel</JellyGlassButton>
      {landingCount > 0 && browserConnected && onResolveViaBrowser && (
        <JellyGlassButton
          type="button"
          variant="primary"
          disabled={busy}
          onClick={() => onResolveViaBrowser({ text: plan.text, createSubfolder, autoExtract })}
        >
          {busy ? "Opening browser tabs…" : "Resolve via Browser"}
        </JellyGlassButton>
      )}
      <JellyGlassButton
        type="button"
        variant={landingCount > 0 && browserConnected && onResolveViaBrowser ? undefined : "primary"}
        disabled={busy}
        onClick={() => onStart({ text: plan.text, createSubfolder, autoExtract })}
      >
        {busy ? "Preparing downloads…" : "Start downloads"}
      </JellyGlassButton>
    </div>
  </>;
}
