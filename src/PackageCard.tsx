import { useEffect, useRef, useState } from "react";
import { Archive, ChevronDown, ExternalLink, FolderOpen, Pause, Play, RotateCw, X } from "lucide-react";
import { invoke } from "@tauri-apps/api/core";
import { Dialog, RefreshLinkButton } from "./Controls";
import { JellyGlassButton } from "./components/JellyGlassButton";
import { fmt, speed, type Desk } from "./useDesk";

export type DownloadPackage = {
  package_id: number;
  created_ms: number;
  updated_ms: number;
  queue_hidden?: boolean;
  display_name: string;
  save_dir: string;
  total_bytes: number | null;
  downloaded_bytes: number;
  aggregate_speed_bps: number;
  status: "queued" | "downloading" | "paused" | "completed" | "error" | "extracting";
  extraction_notice?: string | null;
  parts: {
    id: number;
    download_id: number | null;
    name: string;
    size: number | null;
    downloaded: number;
    status: string;
    error: string | null;
  }[];
};

export const packageStatus = {
  queued: "Queued",
  downloading: "Downloading",
  paused: "Paused",
  completed: "Completed",
  error: "Needs attention",
  extracting: "Extracting…",
};

export function PackageCard({ job, desk, floating = false }: { job: DownloadPackage; desk: Desk; floating?: boolean }) {
  const [expanded, expand] = useState(false);
  const [canceling, confirm] = useState(false);
  const [failedOnly, setFailedOnly] = useState(false);
  const [page, setPage] = useState(0);
  const [replacement, setReplacement] = useState<{ id: number; name: string } | null>(null);
  const [incompatible,setIncompatible]=useState("");
  const [refreshPhase, setRefreshPhase] = useState<"idle" | "refreshing" | "done">("idle");
  const mountedRef = useRef(true);
  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);
  const pageSize = 25;
  const filteredParts = expanded ? (failedOnly ? job.parts.filter(part => part.status === "failed") : job.parts) : [];
  const pageCount = Math.max(1, Math.ceil(filteredParts.length / pageSize));
  const currentPage = Math.min(page, pageCount - 1);
  const completed = job.parts.filter(part => part.status === "completed").length;
  const failedParts = job.parts.filter(part => part.status === "failed");
  const firstFailure = failedParts[0];
  const rate = job.aggregate_speed_bps;
  const percentage = job.status === "completed" || job.status === "extracting" ? 100 : 100 * (
    job.total_bytes ? job.downloaded_bytes / job.total_bytes : completed / job.parts.length
  );
  const minutes = job.total_bytes !== null && rate > 0
    ? Math.ceil(Math.max(0, job.total_bytes - job.downloaded_bytes) / rate / 60)
    : null;
  const act = (command: string, partId?: number) => desk.run(async () => {
    await invoke(command, { packageId: job.package_id, partId });
  });

  return (
    <section className="package-card glass">
      <div className="package-header">
        <Archive size={22} aria-hidden="true" />
        <div className="package-title">
          <strong title={job.display_name}>{job.display_name}</strong>
          <span>{completed}/{job.parts.length} parts · {packageStatus[job.status]}</span>
        </div>
        <JellyGlassButton onClick={() => expand(!expanded)} aria-expanded={expanded}>
          Parts <ChevronDown size={14} />
        </JellyGlassButton>
        {!floating && <JellyGlassButton aria-label="Open package HUD" title="Open package HUD" onClick={() => void act("open_package_hud")}><ExternalLink size={14} /></JellyGlassButton>}
      </div>
      <progress aria-label="Package progress" className={"package-progress " + job.status} max={100} value={Math.min(100, percentage)} />
      <div className="package-meta">
        <span>{fmt(job.downloaded_bytes)} / {fmt(job.total_bytes)} · {speed(rate, desk.speedUnit)}{minutes !== null && ` · ~${minutes} min left`}</span>
        <div className="package-actions">
          {(job.status === "downloading" || job.status === "queued") && <JellyGlassButton disabled={desk.busy} onClick={() => void act("pause_package")}><Pause size={14} /> Pause</JellyGlassButton>}
          {job.status === "paused" && <JellyGlassButton disabled={desk.busy} onClick={() => void act("resume_package")}><Play size={14} /> Resume</JellyGlassButton>}
          {job.parts.some(part => part.status === "failed") && <JellyGlassButton disabled={desk.busy} onClick={() => void act("retry_failed_parts")}><RotateCw size={14} /> Retry failed</JellyGlassButton>}
          <JellyGlassButton disabled={desk.busy} onClick={() => void act("open_package_folder")}><FolderOpen size={14} /> Open folder</JellyGlassButton>
          <JellyGlassButton disabled={desk.busy || job.status === "extracting"} onClick={() => confirm(true)}><X size={14} /> {job.status === "completed" ? "Remove" : "Cancel"}</JellyGlassButton>
        </div>
      </div>
      {job.extraction_notice && <p role="status">{job.extraction_notice}</p>}
      <div
        className={"smooth-reveal-row" + (!expanded && firstFailure?.error ? " is-open" : "")}
        aria-hidden={!(!expanded && firstFailure?.error)}
      >
        <div className="smooth-reveal-inner">
          {!expanded && firstFailure?.error && <div className="package-actions">
            <p className="package-error" role="status">{firstFailure.error}</p>
            {failedParts.length > 1 ? (
              <JellyGlassButton title="Open all failed parts in your browser — captured downloads automatically re-attach to this bundle" onClick={() => void act("open_failed_parts_in_browser")}>Open all in browser ({failedParts.length})</JellyGlassButton>
            ) : (
              <JellyGlassButton title="Open in browser — captured download automatically re-attaches to this bundle" onClick={() => void act("open_part_page", firstFailure.id)}>Open in browser</JellyGlassButton>
            )}
            <RefreshLinkButton onClick={() => { setIncompatible(""); setRefreshPhase("idle"); setReplacement(firstFailure); }} />
          </div>}
        </div>
      </div>
      {expanded && <>
        <div className="package-actions">
          <JellyGlassButton aria-pressed={failedOnly} onClick={() => { setFailedOnly(!failedOnly); setPage(0); }}>Failed only</JellyGlassButton>
          {pageCount > 1 && <>
            <JellyGlassButton disabled={currentPage === 0} onClick={() => setPage(currentPage - 1)}>Previous</JellyGlassButton>
            <span>{currentPage + 1} / {pageCount}</span>
            <JellyGlassButton disabled={currentPage + 1 >= pageCount} onClick={() => setPage(currentPage + 1)}>Next</JellyGlassButton>
          </>}
        </div>
        {filteredParts.length === 0 && <p>No failed parts.</p>}
        <ul className="package-parts">
        {filteredParts.slice(currentPage * pageSize, (currentPage + 1) * pageSize).map(part => <li key={part.id}>
          <div><strong title={part.name}>{part.name}</strong><small>{part.error ?? part.status} · {fmt(part.downloaded)} / {fmt(part.size)}</small></div>
          {part.status === "failed" && <div className="package-actions">
            <JellyGlassButton disabled={desk.busy} onClick={() => void act("open_part_page", part.id)}>Open in browser</JellyGlassButton>
            <RefreshLinkButton disabled={desk.busy} onClick={() => { setIncompatible(""); setRefreshPhase("idle"); setReplacement(part); }} />
            <JellyGlassButton disabled={desk.busy} onClick={() => void act("retry_failed_parts", part.id)}>Retry</JellyGlassButton>
          </div>}
        </li>)}
        </ul>
      </>}
      {replacement && <Dialog title="Refresh download link" close={() => !desk.busy && refreshPhase !== "refreshing" && setReplacement(null)}>
        <p title={replacement.name}>Paste the direct file URL from your browser.</p>
        <form onSubmit={async event => {
          event.preventDefault();
          if (refreshPhase === "refreshing") return;
          const url = String(new FormData(event.currentTarget).get("url") ?? "").trim();
          const linked=job.parts.find(p=>p.id===replacement.id)?.download_id;
          setRefreshPhase("refreshing");
          const minSpin = new Promise<void>(resolve => window.setTimeout(resolve, 700));
          let succeeded = false;
          if (linked != null) {
            await desk.run(async ()=>{
              const [result] = await Promise.all([
                invoke<{status:string;reason?:string}>("refresh_download_url",{downloadId:linked,newUrl:url,forceRestart:!!incompatible}),
                minSpin,
              ]);
              if(result.status==="incompatible") setIncompatible(result.reason ?? "The files differ.");
              else succeeded = true;
            });
          } else {
            const ok = await desk.run(async () => {
              await Promise.all([
                invoke<void>("replace_package_part_url", { packageId: job.package_id, partId: replacement.id, url }),
                minSpin,
              ]);
            });
            if (ok) succeeded = true;
          }
          if (!mountedRef.current) return;
          if (succeeded) {
            setRefreshPhase("done");
            window.setTimeout(() => {
              if (mountedRef.current) {
                setReplacement(null);
                setRefreshPhase("idle");
              }
            }, 260);
          } else {
            setRefreshPhase("idle");
          }
        }}>
          {incompatible && <p role="alert">{incompatible} Restarting discards saved progress.</p>}
          <label>Replacement URL<input onChange={()=>setIncompatible("")} name="url" type="url" required disabled={desk.busy || refreshPhase === "refreshing"} /></label>
          <div className="confirm-actions">
            <JellyGlassButton type="button" disabled={desk.busy || refreshPhase === "refreshing"} onClick={() => setReplacement(null)}>Cancel</JellyGlassButton>
            <JellyGlassButton
              type="submit"
              variant="primary"
              className={
                "refresh-submit-btn" +
                (refreshPhase === "refreshing" ? " is-refreshing" : "") +
                (refreshPhase === "done" ? " is-done" : "")
              }
              disabled={desk.busy || refreshPhase === "refreshing"}
            >
              <RotateCw size={13} className="refresh-link-icon" aria-hidden="true" />
              <span className="refresh-link-label" key={refreshPhase}>
                {refreshPhase === "refreshing"
                  ? "Refreshing…"
                  : refreshPhase === "done"
                    ? "Updated"
                    : incompatible
                      ? "Restart from 0%"
                      : "Verify and retry"}
              </span>
            </JellyGlassButton>
          </div>
        </form>
      </Dialog>}
      {canceling && <Dialog title="Remove package?" confirmation close={() => confirm(false)}>
        <p>{job.status === "completed" ? "Saved files stay on disk." : "Unfinished downloads will stop and lose progress."}</p>
        <div className="confirm-actions">
          <JellyGlassButton disabled={desk.busy} onClick={() => confirm(false)}>Cancel</JellyGlassButton>
          <JellyGlassButton className="confirm-danger" disabled={desk.busy} onClick={async () => { if (await act("cancel_package")) confirm(false); }}>Remove</JellyGlassButton>
        </div>
      </Dialog>}
    </section>
  );
}
