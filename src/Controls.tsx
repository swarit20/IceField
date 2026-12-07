import {invoke} from "@tauri-apps/api/core";
import { useEffect, useId, useRef, useState, type ReactNode } from "react";
import { LayoutGroup, motion } from "framer-motion";
import { JellyGlassButton } from "./components/JellyGlassButton";
import { DropletLens } from "./components/DropletLens";
import { ElasticCapsuleSlider } from "./components/ElasticCapsuleSlider";
import {
  Activity,
  Archive,
  AudioLines,
  Check,
  Clock3,
  FileText,
  Film,
  LoaderCircle,
  Pause,
  RotateCw,
  ShieldAlert,
  ShieldCheck,
  ShieldQuestion,
  SquareTerminal,
  TriangleAlert,
  X,
} from "lucide-react";
import {
  type Desk,
  type Job,
  type State,
  fmt,
  formatSpeedValue,
  kind,
  labels,
  percent,
  speedUnitLabel,
} from "./useDesk";
export const typeIcons: Record<string, typeof Archive> = {
  Archives: Archive,
  Audio: AudioLines,
  Videos: Film,
  Documents: FileText,
  Software: SquareTerminal,
};
export function Tile({ job }: { job: Job }) {
  const type = job.category || kind(job.display_name),
    Icon = typeIcons[type];
  return (
    <span className={"tile3 " + type}>
      <Icon size={20} />
    </span>
  );
}
export function Badge({ state }: { state: State }) {
  const Icon = {
    active: Activity,
    completed: Check,
    deleted_threat: ShieldAlert,
    failed: TriangleAlert,
    paused: Pause,
    quota_paused: ShieldAlert,
    queued: Clock3,
    verifying: Activity,
    probing: Activity,
  }[state];
  return (
    <span className={"statebadge " + state}>
      <motion.span
        key={state}
        initial={{ scale: 0.7 }}
        animate={{ scale: 1 }}
        transition={{ type: "spring", stiffness: 380, damping: 19 }}
      >
        <Icon size={12} />
      </motion.span>
      {labels[state]}
    </span>
  );
}
export function StatusGlyph({
  job,
  onReview,
}: {
  job: Job;
  onReview?: () => void;
}) {
  if (job.status === "completed") {
    const status = job.av_status || "unavailable";
    const Icon =
      status === "threat"
        ? ShieldAlert
        : status === "clean"
          ? ShieldCheck
          : status === "scanning"
            ? LoaderCircle
            : ShieldQuestion;
    const label =
      status === "threat"
        ? "Threat detected — review"
        : status === "clean"
          ? "Verified clean"
          : status === "scanning"
            ? `Scanning with ${job.av_engine || "antivirus"}…`
            : job.av_details || "Scan unavailable";
    return (
      <motion.button
        type="button"
        key="completed-glyph"
        className={"status-glyph " + status}
        title={label}
        aria-label={label}
        initial={{ scale: 0.45, opacity: 0 }}
        animate={{ scale: 1, opacity: 1 }}
        transition={{ type: "spring", stiffness: 440, damping: 20 }}
        whileTap={{ scale: 0.92 }}
        onClick={(e) => {
          e.stopPropagation();
          onReview?.();
        }}
      >
        <Icon size={13} className={status === "scanning" ? "spin" : ""} />
      </motion.button>
    );
  }
  if (job.status === "active") {
    return (
      <motion.span
        key="active-dot"
        className="status-dot active"
        aria-hidden="true"
        initial={{ scale: 0.6, opacity: 0 }}
        animate={{ scale: 1, opacity: 1 }}
        transition={{ type: "spring", stiffness: 420, damping: 22 }}
      />
    );
  }
  return null;
}
export function Dialog({
  title,
  close,
  children,
  confirmation = false,
}: {
  title: string;
  close: () => void;
  children: ReactNode;
  confirmation?: boolean;
}) {
  const ref = useRef<HTMLDialogElement>(null),
    id = useId();
  useEffect(() => {
    const dialog = ref.current!;
    dialog.showModal();
    return () => dialog.close();
  }, []);
  return (
    <dialog
      ref={ref}
      aria-labelledby={id}
      onCancel={(e) => {
        e.preventDefault();
        close();
      }}
      className={confirmation ? "desk-dialog confirm-dialog" : "desk-dialog lg-refract-bar"}
    >
      <div className="hrow">
        <h2 id={id}>{title}</h2>
        <button
          className="iconbutton"
          aria-label="Close dialog"
          onClick={close}
        >
          <X size={15} />
        </button>
      </div>
      {children}
    </dialog>
  );
}
export function Spark({ values }: { values: number[] }) {
  const id = useId().replace(/:/g, "");
  const list = [...Array(Math.max(0, 36 - values.length)).fill(0), ...values];
  const max = Math.max(1, ...list) * 1.15;
  const pts = list.map((v, i) => [
    (i * 260) / (list.length - 1),
    42 - (39 * v) / max,
  ]);
  let d = "M" + pts[0].join(" ");
  pts.slice(1).forEach(([x, y], i) => {
    const [a, b] = pts[i];
    d +=
      " C" +
      (a + x) / 2 +
      " " +
      b +
      " " +
      (a + x) / 2 +
      " " +
      y +
      " " +
      x +
      " " +
      y;
  });
  return (
    <svg
      role="img"
      aria-label="Recent throughput"
      className="spark"
      viewBox="0 0 260 46"
      preserveAspectRatio="none"
    >
      <defs>
        <linearGradient id={id}>
          <stop stopColor="var(--spark-start,#ef4fb6)" />
          <stop offset=".48" stopColor="var(--spark-middle,#708aff)" />
          <stop offset="1" stopColor="var(--spark-end,#7ce7ff)" />
        </linearGradient>
      </defs>
      <path d={d + " L260 46 H0Z"} fill={"url(#" + id + ")"} opacity=".11" />
      <path
        d={d}
        stroke={"url(#" + id + ")"}
        strokeWidth="1.8"
        fill="none"
        vectorEffect="non-scaling-stroke"
      />
    </svg>
  );
}
export function Liquid({ job }: { job: Job }) {
  const value = percent(job);
  return (
    <div
      className={"liquid " + job.status}
      role="progressbar"
      aria-label="Download progress"
      aria-valuenow={Math.round(value)}
    >
      <motion.div
        animate={{ scaleX: value / 100 }}
        initial={false}
        transition={{ type: "spring", stiffness: 125, damping: 24 }}
      >
        <i />
        <b />
      </motion.div>
    </div>
  );
}
export function MapBars({ d, j }: { d: Desk; j: Job }) {
  const parts = d.data.segments.filter((p) => p.download_id === j.id);
  return (
    <div className="chunkmap" aria-label="Byte range progress">
      {parts.map((p) => (
        <span
          key={p.id}
          style={{
            flexGrow:
              (p.end_byte - p.start_byte) / (j.total_bytes || p.end_byte || 1),
          }}
          title={fmt(p.start_byte) + " – " + fmt(p.end_byte)}
        >
          <i
            className={p.worker === null ? "" : "working"}
            style={{
              transform:
                "scaleX(" +
                Math.max(
                  0,
                  (p.next_byte - p.start_byte) /
                    Math.max(1, p.end_byte - p.start_byte),
                ) +
                ")",
            }}
          />
        </span>
      ))}
    </div>
  );
}
export function SpeedControl({ d }: { d: Desk }) {
  const n = d.data.usage.speed_bps;
  const [custom, setCustom] = useState(false);
  const [previewMb, setPreviewMb] = useState<number | null>(null);
  const curMb = previewMb ?? (n ? Math.max(0.5, Math.min(25, n / 1e6)) : 5);
  const unitLabel = speedUnitLabel(d.speedUnit);
  return (
    <div className="speed-control">
      <JellyGlassButton
        aria-pressed={!!n}
        onClick={() => d.run(() => d.quota({ speed_bps: n ? null : 5e6 }))}
      >
        Speed limit{" "}
        <b>
          {n
            ? `${formatSpeedValue(n, d.speedUnit, { trimWhole: true })} ${unitLabel}`
            : "Off"}
        </b>
      </JellyGlassButton>
      {!!n && (
        <>
          <ElasticCapsuleSlider
            label="Bandwidth ceiling"
            valueText={`${formatSpeedValue(curMb * 1e6, d.speedUnit)} ${unitLabel}`}
            min={0.5}
            max={25}
            step={0.5}
            value={curMb}
            onPreview={(v) => setPreviewMb(v)}
            onCommit={(v) => {
              setPreviewMb(null);
              void d.run(() => d.quota({ speed_bps: Math.round(v * 1e6) }));
            }}
          />
          <LayoutGroup id="speed-pills">
            <div className="pills droplet-group">
              {[2, 5, 10].map((v) => {
                const active = !custom && n === v * 1e6;
                return (
                  <button
                    key={v}
                    type="button"
                    className="droplet-tab-btn"
                    aria-pressed={active}
                    onClick={() => {
                      setCustom(false);
                      void d.run(() => d.quota({ speed_bps: v * 1e6 }));
                    }}
                  >
                    {active && <DropletLens layoutId="speed-droplet" />}
                    <span>
                      {formatSpeedValue(v * 1e6, d.speedUnit, {
                        trimWhole: true,
                      })}{" "}
                      {unitLabel}
                    </span>
                  </button>
                );
              })}
              <button
                type="button"
                className="droplet-tab-btn"
                aria-pressed={custom}
                onClick={() => setCustom(!custom)}
              >
                {custom && <DropletLens layoutId="speed-droplet" />}
                <span>Custom</span>
              </button>
              {custom && (
                <form
                  onSubmit={(e) => {
                    e.preventDefault();
                    const v = Number(new FormData(e.currentTarget).get("rate"));
                    const bps =
                      d.speedUnit === "mbps"
                        ? Math.round((v * 1e6) / 8)
                        : Math.round(v * 1e6);
                    d.run(() => d.quota({ speed_bps: bps }));
                  }}
                >
                  <input
                    name="rate"
                    aria-label={`Custom ${unitLabel}`}
                    type="number"
                    min=".001"
                    step=".001"
                    required
                  />
                  <JellyGlassButton type="submit">Set</JellyGlassButton>
                </form>
              )}
            </div>
          </LayoutGroup>
        </>
      )}
    </div>
  );
}
export function RefreshLinkButton({
  onClick,
  disabled = false,
  label = "Refresh link",
  refreshingLabel = "Refreshing…",
  doneLabel = "Updated",
  className = "",
  title,
}: {
  onClick: () => void | Promise<unknown>;
  disabled?: boolean;
  label?: string;
  refreshingLabel?: string;
  doneLabel?: string;
  className?: string;
  title?: string;
}) {
  const [phase, setPhase] = useState<"idle" | "refreshing" | "done">("idle");
  const doneTimerRef = useRef<number>();
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      window.clearTimeout(doneTimerRef.current);
    };
  }, []);

  async function handleClick() {
    if (disabled || phase === "refreshing") return;
    window.clearTimeout(doneTimerRef.current);
    setPhase("refreshing");
    const minSpin = new Promise<void>((resolve) => {
      window.setTimeout(resolve, 700);
    });
    try {
      await Promise.all([Promise.resolve(onClick()), minSpin]);
      if (!mountedRef.current) return;
      setPhase("done");
      doneTimerRef.current = window.setTimeout(() => {
        if (mountedRef.current) setPhase("idle");
      }, 900);
    } catch {
      if (mountedRef.current) setPhase("idle");
    }
  }

  const displayLabel =
    phase === "refreshing"
      ? refreshingLabel
      : phase === "done"
        ? doneLabel
        : label;

  return (
    <button
      type="button"
      disabled={disabled}
      title={title}
      data-phase={phase}
      className={
        "refresh-link-btn" +
        (phase === "refreshing" ? " is-refreshing" : "") +
        (phase === "done" ? " is-done" : "") +
        (className ? " " + className : "")
      }
      onClick={() => void handleClick()}
    >
      <span className="refresh-link-sheen" aria-hidden="true" />
      <RotateCw size={12} className="refresh-link-icon" aria-hidden="true" />
      <span className="refresh-link-label" key={phase}>
        {displayLabel}
      </span>
    </button>
  );
}

export function JobActionDialog({
  d,
  j,
  mode,
  close,
}: {
  d: Desk;
  j: Job;
  mode: "refresh" | "cancel";
  close: () => void;
}) {
  const [deleteFile, setDeleteFile] = useState(false);
  const [incompatible, setIncompatible] = useState("");
  const [refreshPhase, setRefreshPhase] = useState<"idle" | "refreshing" | "done">("idle");
  const mountedRef = useRef(true);
  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);
  const finished = j.status === "completed" || j.status === "deleted_threat";
  return (
    <Dialog
      title={
        mode === "cancel"
          ? finished
            ? "Remove download?"
            : "Cancel download?"
          : "Refresh expired link"
      }
      close={close}
      confirmation={mode === "cancel"}
    >
      {mode === "cancel" ? (
        <>
          <p>
            {finished
              ? "Remove this download from the list?"
              : "Stop this download and discard its progress?"}
          </p>
          {j.status === "completed" && (
            <label className="checkline">
              <input
                type="checkbox"
                checked={deleteFile}
                onChange={(e) => setDeleteFile(e.target.checked)}
              />
              Also delete file from disk
            </label>
          )}
          <div className="confirm-actions">
            <JellyGlassButton onClick={close}>{finished ? "Cancel" : "Keep download"}</JellyGlassButton>
            <JellyGlassButton
              className="confirm-danger"
              disabled={d.busy}
              onClick={async () => {
                if (
                  await d.run(() =>
                    d.action(
                      j,
                      finished ? "delete" : "cancel",
                      undefined,
                      deleteFile,
                    ),
                  )
                )
                  close();
              }}
            >
              {finished ? "Remove" : "Stop download"}
            </JellyGlassButton>
          </div>
        </>
      ) : (
        <form
          onSubmit={async (e) => {
            e.preventDefault();
            if (refreshPhase === "refreshing") return;
            const url = String(new FormData(e.currentTarget).get("url"));
            setRefreshPhase("refreshing");
            const minSpin = new Promise<void>((resolve) => window.setTimeout(resolve, 700));
            let succeeded = false;
            await d.run(async () => {
              if (d.demo) {
                await Promise.all([d.action(j, "refresh", url), minSpin]);
                succeeded = true;
                return;
              }
              const [result] = await Promise.all([
                invoke<{ status: string; reason?: string; old_size?: number; new_size?: number }>(
                  "refresh_download_url",
                  { downloadId: j.id, newUrl: url, forceRestart: !!incompatible },
                ),
                minSpin,
              ]);
              if (result.status === "incompatible") {
                setIncompatible(result.reason ?? "The file differs.");
                return;
              }
              succeeded = true;
            });
            if (!mountedRef.current) return;
            if (succeeded) {
              setRefreshPhase("done");
              window.setTimeout(() => {
                if (mountedRef.current) close();
              }, 260);
            } else {
              setRefreshPhase("idle");
            }
          }}
        >
          <p>{j.display_name}</p>
          <label>
            Replacement URL
            <input name="url" type="url" autoFocus required onChange={() => setIncompatible("")} />
          </label>
          <p>
            SignalField checks the file length and validator before reusing saved
            ranges.
          </p>
          {incompatible && <p role="alert">{incompatible} Restarting discards saved progress.</p>}
          <div className="confirm-actions">
            <JellyGlassButton type="button" disabled={refreshPhase === "refreshing"} onClick={close}>Cancel</JellyGlassButton>
            <JellyGlassButton
              type="submit"
              variant="primary"
              className={
                "primary3 refresh-submit-btn" +
                (refreshPhase === "refreshing" ? " is-refreshing" : "") +
                (refreshPhase === "done" ? " is-done" : "")
              }
              disabled={d.busy || refreshPhase === "refreshing"}
            >
              <RotateCw size={13} className="refresh-link-icon" aria-hidden="true" />
              <span className="refresh-link-label" key={refreshPhase}>
                {refreshPhase === "refreshing"
                  ? "Refreshing…"
                  : refreshPhase === "done"
                    ? "Updated"
                    : incompatible
                      ? "Restart from 0%"
                      : "Verify and resume"}
              </span>
            </JellyGlassButton>
          </div>
        </form>
      )}
      {d.error && <p role="alert">{d.error}</p>}
    </Dialog>
  );
}
