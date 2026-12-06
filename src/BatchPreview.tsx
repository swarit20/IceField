import { useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { JellyGlassButton } from "./components/JellyGlassButton";

export type BatchPlan = { text: string; packages: [string, number][]; singles: number };
type BatchOptions = { text: string; createSubfolder: boolean; autoExtract: boolean };

export function startBatch(options: BatchOptions) {
  return invoke<string | null>("add_batch_urls", options);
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

export function BatchPreview({ plan, onCancel, onStart, busy }: {
  plan: BatchPlan;
  onCancel: () => void;
  onStart: (options: BatchOptions) => void;
  busy: boolean;
}) {
  const [createSubfolder, setSubfolder] = useState(true);
  const [autoExtract, setAutoExtract] = useState(false);
  const [page, setPage] = useState(0);
  const pageSize = 5;
  const totalPages = Math.ceil(plan.packages.length / pageSize);
  return <>
    <p>Detected {plan.packages.length} {plan.packages.length === 1 ? "package" : "packages"}{plan.singles > 0 && ` · ${plan.singles} individual downloads`}</p>
    {plan.packages.slice(page * pageSize, (page + 1) * pageSize).map(([name, count], i) =>
      <p key={page * pageSize + i}><strong>{name}</strong> · {count} parts</p>)}
    {totalPages > 1 && <div className="package-actions">
      <JellyGlassButton type="button" disabled={busy || page === 0} onClick={() => setPage(page - 1)}>Previous</JellyGlassButton>
      <span>{page + 1} / {totalPages}</span>
      <JellyGlassButton type="button" disabled={busy || page + 1 >= totalPages} onClick={() => setPage(page + 1)}>Next</JellyGlassButton>
    </div>}
    {plan.packages.length > 0 && <>
      <label className="checkline"><input type="checkbox" checked={createSubfolder} disabled={busy} onChange={e => setSubfolder(e.target.checked)} /> Create package subfolder</label>
      <label className="checkline"><input type="checkbox" checked={autoExtract} disabled={busy} onChange={e => setAutoExtract(e.target.checked)} /> Auto-extract when complete</label>
    </>}
    <small>SignalField checks disk space before queuing. Unlisted sizes are checked as each part starts.</small>
    <div className="package-actions">
      <JellyGlassButton type="button" disabled={busy} onClick={onCancel}>Cancel</JellyGlassButton>
      <JellyGlassButton type="button" variant="primary" disabled={busy} onClick={() => onStart({ text: plan.text, createSubfolder, autoExtract })}>{busy ? "Preparing downloads…" : "Start downloads"}</JellyGlassButton>
    </div>
  </>;
}
