import { useEffect, useRef, useState } from "react";
import { AnimatePresence, motion } from "framer-motion";
import {
  ArrowDownToLine,
  ChevronDown,
  Clipboard,
  FolderOpen,
  Link2,
  LoaderCircle,
  Maximize2,
  Minimize2,
  Minus,
  Pause,
  Play,
  ShieldCheck,
  X,
} from "lucide-react";
import {
  currentMonitor,
  getCurrentWindow,
  LogicalSize,
  PhysicalPosition,
} from "@tauri-apps/api/window";
import { invoke } from "@tauri-apps/api/core";
import { desktop, windowAction } from "./platform";
import {
  Badge,
  JobActionDialog,
  Liquid,
  MapBars,
  RefreshLinkButton,
  Spark,
  SpeedControl,
  Tile,
} from "./Controls";
import { JellyGlassButton } from "./components/JellyGlassButton";
import { DropletTabs } from "./components/DropletLens";
import {
  type Job,
  type Desk,
  type Options,
  eta,
  fmt,
  formatSpeedValue,
  labels,
  percent,
  speed,
  speedUnitLabel,
} from "./useDesk";

function Completion({ d, j }: { d: Desk; j: Job }) {
  const [o, set] = useState<Options>(j.options);
  return (
    <form
      className="hud-form"
      onSubmit={(e) => {
        e.preventDefault();
        d.run(() =>
          d.options(j, { ...o, expected_hash: j.options.expected_hash }),
        );
      }}
    >
      {(
        [
          ["auto_open", "Open file"],
          ["reveal", "Show in folder"],
          ["extract", "Extract ZIP, RAR or 7z"],
          ["chime", "Completion chime"],
        ] as const
      ).map(([key, label]) => (
        <label className="checkline" key={key}>
          <input
            type="checkbox"
            checked={o[key]}
            onChange={(e) => set({ ...o, [key]: e.target.checked })}
          />
          {label}
        </label>
      ))}
      <label>
        Power action
        <select
          value={o.power}
          onChange={(e) => set({ ...o, power: e.target.value })}
        >
          <option value="none">Do nothing</option>
          <option value="close">Close app</option>
          <option value="sleep">Sleep PC</option>
          <option value="shutdown">Shut down PC</option>
        </select>
      </label>
      {o.power !== "none" && (
        <small>A 15-second cancel countdown appears on completion.</small>
      )}
      <button className="plain3" disabled={d.busy || j.status === "completed"}>
        Save completion actions
      </button>
    </form>
  );
}

function Tune({ d, j }: { d: Desk; j: Job }) {
  return (
    <form
      className="hud-form"
      onSubmit={(e) => {
        e.preventDefault();
        const f = new FormData(e.currentTarget),
          hash = String(f.get("hash")).trim(),
          alg = f.get("alg");
        if (
          hash &&
          !(alg === "md5" ? /^[a-f0-9]{32}$/i : /^[a-f0-9]{64}$/i).test(hash)
        ) {
          d.alert("The digest length does not match the selected algorithm.");
          return;
        }
        d.run(async () => {
          await d.options(j, { ...j.options, expected_hash: hash });
          await d.tune(
            j,
            Number(f.get("connections")),
            null,
            String(f.get("folder") || ""),
          );
        });
      }}
    >
      <label>
        Connections
        <select
          name="connections"
          defaultValue={j.auto_connections ? -j.connections : j.connections}
        >
          {[4, 8, 16, 32, ...(desktop && !d.demo ? [-8, -16, -32] : [])].map(
            (n) => (
              <option value={n} key={n}>
                {n < 0 ? "Auto · up to " + -n : n}
              </option>
            ),
          )}
        </select>
      </label>
      <label>
        Save folder
        <input
          name="folder"
          placeholder={j.destination_path.replace(/[\\/][^\\/]+$/, "")}
        />
      </label>
      <div className="pair hashrow">
        <label>
          Hash
          <select
            name="alg"
            disabled={j.connection_mode === "sha256"}
            defaultValue={
              j.options.expected_hash.length === 32 ? "md5" : "sha256"
            }
          >
            <option value="sha256">SHA-256</option>
            <option value="md5">MD5</option>
          </select>
        </label>
        <label>
          Expected digest
          <input
            name="hash"
            readOnly={j.connection_mode === "sha256"}
            defaultValue={j.options.expected_hash}
            placeholder="Optional"
          />
        </label>
      </div>
      <button className="plain3" disabled={d.busy || j.status === "completed"}>
        Apply tuning
      </button>
    </form>
  );
}

function HudTransferCard({
  d,
  j,
  native,
  onForceExpand,
}: {
  d: Desk;
  j: Job;
  native: boolean;
  onForceExpand: () => void;
}) {
  const [advanced, drawer] = useState(false);
  const [tab, select] = useState("Connections");
  const [dialog, ask] = useState<"cancel" | "refresh" | null>(null);

  const pct = percent(j);
  const jobRate = j.status === "active" ? d.rate(j.id) : 0;
  const curve = d.history[j.id] || [];
  const segments = d.data.segments.filter((s) => s.download_id === j.id);
  const working = segments.filter((p) => p.worker !== null);
  const countdown = d.data.countdown;
  const seconds = countdown
    ? countdown.deadline
      ? Math.max(0, Math.ceil((countdown.deadline - Date.now()) / 1000))
      : 15
    : 0;

  useEffect(() => {
    if (countdown?.id === j.id) {
      onForceExpand();
      drawer(false);
      if (native && !countdown.deadline) {
        requestAnimationFrame(() =>
          invoke("acknowledge_power", { id: j.id }).catch((e) =>
            d.alert(String(e)),
          ),
        );
      }
    }
  }, [countdown?.id, countdown?.deadline, j.id, native, onForceExpand]);

  return (
    <section className={"hud-card " + j.status} aria-label={j.display_name}>
      <div className="hud-card-head">
        <Tile job={j} />
        <strong className="hud-card-name" title={j.display_name}>
          {j.display_name}
        </strong>
        <span className="pctpill">{pct.toFixed(1)}%</span>
      </div>

      <div className="ratehero hud-card-rate">
        <div className="hud-rate-readout">
          <small>Transfer rate</small>
          <button
            type="button"
            className="hero-rate-toggle"
            onClick={d.toggleSpeedUnit}
            title={
              d.speedUnit === "mbps"
                ? "Showing Megabits/s (Mbps) — click for Megabytes/s (MB/s)"
                : "Showing Megabytes/s (MB/s) — click for Megabits/s (Mbps)"
            }
          >
            <strong>
              {formatSpeedValue(jobRate, d.speedUnit)}{" "}
              <em>{speedUnitLabel(d.speedUnit)}</em>
            </strong>
          </button>
        </div>
        <div className="hud-card-spark-col">
          <Badge state={j.status} />
          <Spark values={curve} />
        </div>
      </div>

      <Liquid job={j} />

      <div className="hrow numbers">
        <span>
          {fmt(j.downloaded)} / {j.total_bytes ? fmt(j.total_bytes) : "Unknown"}
        </span>
        <span>
          {j.status === "active"
            ? j.youtube_progress?.muxing
              ? "Finalizing"
              : j.youtube_progress?.retrying
                ? "Switching engine…"
                : j.youtube_progress && j.youtube_progress.eta_secs === null
                  ? "Estimating…"
                  : `${eta(j, jobRate)} left`
            : labels[j.status]}
        </span>
      </div>

      {(j.error || (j.status === "failed" && !j.error)) && (
        <div className="errline">
          <span>{j.error || "Network error"}</span>
          <RefreshLinkButton onClick={() => ask("refresh")} />
        </div>
      )}

      {countdown?.id === j.id && (
        <div className="errline">
          <span>
            {countdown.action} in {seconds}s
          </span>
          <button type="button" onClick={() => invoke("cancel_power")}>
            Cancel power action
          </button>
        </div>
      )}

      <div className="hud-actions">
        <button
          type="button"
          className="plain3"
          aria-expanded={advanced}
          onClick={() => drawer((v) => !v)}
        >
          Advanced{" "}
          <ChevronDown size={13} className={advanced ? "turn" : ""} />
        </button>
        <div className="pills">
          {j.status === "completed" ? (
            <>
              <JellyGlassButton onClick={() => d.run(() => d.file(j, false))}>
                Open file
              </JellyGlassButton>
              <JellyGlassButton
                disabled={d.busy || j.av_status === "scanning"}
                onClick={() => d.run(() => d.avScan(j))}
              >
                {j.av_status === "scanning" ? (
                  <LoaderCircle size={12} className="spin" />
                ) : (
                  <ShieldCheck size={12} />
                )}
                {j.av_status === "scanning"
                  ? "Scanning…"
                  : j.av_status === "clean"
                    ? "Scan again"
                    : "Scan AV"}
              </JellyGlassButton>
              <JellyGlassButton
                variant="circle"
                aria-label="Show in folder"
                onClick={() => d.run(() => d.file(j, true))}
              >
                <FolderOpen size={14} />
              </JellyGlassButton>
            </>
          ) : (
            <>
              <JellyGlassButton
                disabled={d.busy}
                onClick={() =>
                  d.run(() =>
                    d.action(j, j.status === "active" ? "pause" : "resume"),
                  )
                }
              >
                {j.status === "active" ? (
                  <Pause size={12} />
                ) : (
                  <Play size={12} />
                )}{" "}
                {j.status === "active"
                  ? "Pause"
                  : j.status === "failed"
                    ? "Retry"
                    : "Resume"}
              </JellyGlassButton>
              <JellyGlassButton onClick={() => ask("cancel")}>
                Cancel
              </JellyGlassButton>
            </>
          )}
        </div>
      </div>

      <AnimatePresence initial={false}>
        {advanced && (
          <motion.div
            className="advanced"
            initial={{ height: 0, opacity: 0, y: -5 }}
            animate={{ height: "auto", opacity: 1, y: 0 }}
            exit={{ height: 0, opacity: 0, y: -5 }}
            transition={{ type: "spring", damping: 24, stiffness: 220 }}
          >
            <DropletTabs
              items={[
                { id: "Connections", label: "Connections" },
                { id: "On completion", label: "On completion" },
                { id: "Tuning", label: "Tuning" },
              ]}
              active={tab}
              onChange={select}
              layoutId={`hud-advanced-droplet-${j.id}`}
              ariaLabel={`Transfer details for ${j.display_name}`}
            />
            {tab === "Connections" ? (
              <>
                <div className="hrow">
                  <small>Connection map</small>
                  <code>
                    {j.accepts_ranges
                      ? `${working.length}/${j.connections} busy`
                      : "Single stream"}
                  </code>
                </div>
                <MapBars d={d} j={j} />
                {d.metrics[j.id] && (
                  <EngineTelemetry
                    sample={d.metrics[j.id]}
                    running={j.status === "active"}
                  />
                )}
                {!j.accepts_ranges && (
                  <small>
                    {j.connection_mode === "unversioned"
                      ? "File offsets supported. A publisher checksum is needed to verify parallel downloads from this server."
                      : j.connection_mode === "single"
                        ? j.total_bytes == null
                          ? "The server did not provide a file size."
                          : "The server did not confirm separate file offsets."
                        : "This transfer was saved in single-stream mode."}
                  </small>
                )}
                {j.connection_mode === "sha256" && (
                  <small>
                    The complete file will be checked against the publisher’s
                    SHA-256 before saving.
                  </small>
                )}
                <div className="threadscroll">
                  <table>
                    <thead>
                      <tr>
                        <th>#</th>
                        <th>Downloaded in range</th>
                        <th>Info</th>
                      </tr>
                    </thead>
                    <tbody>
                      {Array.from(
                        { length: j.accepts_ranges ? j.connections : 1 },
                        (_, i) => {
                          const p = working.find((p) => p.worker === i);
                          return (
                            <tr key={i}>
                              <td>{String(i + 1).padStart(2, "0")}</td>
                              <td>
                                {p ? fmt(p.next_byte - p.start_byte) : "—"}
                              </td>
                              <td>
                                {p
                                  ? p.receiving
                                    ? "Receiving data…"
                                    : "Send GET…"
                                  : j.status === "completed"
                                    ? "Done"
                                    : "Idle"}
                              </td>
                            </tr>
                          );
                        },
                      )}
                    </tbody>
                  </table>
                </div>
                <div className="urlbar">
                  <Link2 size={12} />
                  <span title={j.source_url}>{j.source_url}</span>
                  <button
                    type="button"
                    aria-label="Copy URL"
                    onClick={() =>
                      d.run(async () => {
                        await navigator.clipboard.writeText(j.source_url);
                      })
                    }
                  >
                    <Clipboard size={13} />
                  </button>
                </div>
                <div className="hrow">
                  <small>
                    Resume capability ·{" "}
                    {j.accepts_ranges ? "Supported" : "Unavailable"}
                  </small>
                  <RefreshLinkButton onClick={() => ask("refresh")} />
                </div>
                <small className="path">{j.destination_path}</small>
              </>
            ) : tab === "On completion" ? (
              <Completion d={d} j={j} />
            ) : (
              <>
                <SpeedControl d={d} />
                <Tune d={d} j={j} />
              </>
            )}
          </motion.div>
        )}
      </AnimatePresence>

      {dialog && (
        <JobActionDialog d={d} j={j} mode={dialog} close={() => ask(null)} />
      )}
    </section>
  );
}

export function Hud({
  d,
  jobs,
  j,
  native = false,
  close,
}: {
  d: Desk;
  jobs?: Job[];
  j?: Job;
  native?: boolean;
  close: () => void;
}) {
  const list = jobs ?? (j ? [j] : []);
  const [mini, shrink] = useState(false);
  const ref = useRef<HTMLDivElement>(null);
  const headerRef = useRef<HTMLDivElement>(null);
  const stackRef = useRef<HTMLDivElement>(null);
  const prior = useRef<PhysicalPosition | null>(null);
  const shownRef = useRef(false);

  const totalRate = list.reduce(
    (sum, item) => sum + (item.status === "active" ? d.rate(item.id) : 0),
    0,
  );
  const knownTotal = list.reduce(
    (sum, item) => sum + (item.total_bytes ?? 0),
    0,
  );
  const knownDownloaded = list.reduce(
    (sum, item) => sum + (item.total_bytes ? item.downloaded : 0),
    0,
  );
  const aggregatePct =
    list.length === 0
      ? 0
      : knownTotal > 0
        ? Math.min(100, (100 * knownDownloaded) / knownTotal)
        : list.reduce((sum, item) => sum + percent(item), 0) / list.length;

  const primaryStatus = list[0]?.status ?? "active";
  const countdown = d.data.countdown;

  useEffect(() => {
    if (!native || !desktop || !ref.current) return;
    const root = ref.current;
    const stack = stackRef.current;
    const w = getCurrentWindow();
    let alive = true;
    let lastKey = "";

    const resize = async () => {
      const width = mini ? 188 : 388;
      let desiredHeight = 52;
      if (!mini) {
        const headerHeight =
          headerRef.current?.getBoundingClientRect().height ?? 38;
        const stackHeight = stack ? stack.scrollHeight : root.scrollHeight;
        const extra = stack ? 2 : 0;
        desiredHeight = Math.max(120, Math.ceil(headerHeight + stackHeight + extra));
      }
      const key = `${width}x${desiredHeight}`;
      if (lastKey === key) return;
      lastKey = key;

      try {
        await invoke("resize_download_popup", { width, height: desiredHeight });
      } catch {
        const mon = await currentMonitor().catch(() => null);
        if (!alive) return;
        const max = mon ? mon.workArea.size.height / mon.scaleFactor - 28 : 740;
        const clamped = Math.ceil(Math.min(max, desiredHeight));
        await w.setSize(new LogicalSize(width, clamped)).catch(() => {});
        if (mon && alive) {
          const pos = await w.outerPosition().catch(() => null);
          if (pos) {
            const a = mon.workArea;
            const x = Math.max(
              a.position.x,
              Math.min(
                pos.x,
                a.position.x + a.size.width - Math.ceil(width * mon.scaleFactor),
              ),
            );
            const y = Math.max(
              a.position.y,
              Math.min(
                pos.y,
                a.position.y +
                  a.size.height -
                  Math.ceil(clamped * mon.scaleFactor),
              ),
            );
            if (alive && (x !== pos.x || y !== pos.y)) {
              await w.setPosition(new PhysicalPosition(x, y)).catch(() => {});
            }
          }
        }
      }

      if (alive && !shownRef.current) {
        shownRef.current = true;
        requestAnimationFrame(() => {
          if (alive) void w.show().catch(() => {});
        });
      }
    };

    const ob = new ResizeObserver(() => {
      void resize();
    });
    ob.observe(root);
    if (stack) ob.observe(stack);
    void resize();

    return () => {
      alive = false;
      ob.disconnect();
    };
  }, [native, mini, list.length]);

  if (list.length === 0) return null;

  async function capsule() {
    if (native && desktop) {
      const w = getCurrentWindow();
      if (!mini) {
        prior.current = await w.outerPosition().catch(() => null);
      } else if (prior.current) {
        await w.setPosition(prior.current).catch(() => {});
      }
    }
    shrink((v) => !v);
  }

  const drag = (e: React.MouseEvent) => {
    if (native && e.button === 0 && !(e.target as Element).closest("button")) {
      windowAction("startDragging").catch((v) => d.alert(String(v)));
    }
  };

  const hide = () => {
    if (
      countdown &&
      list.some((item) => item.id === countdown.id) &&
      !d.demo
    ) {
      void invoke("cancel_power").catch(() => {});
    }
    close();
  };

  const windowHeading =
    list.length > 1
      ? `${list.length} active transfers`
      : primaryStatus === "active"
        ? "1 active transfer"
        : labels[primaryStatus];

  const body = (
    <div
      ref={ref}
      className={
        "hud glass " +
        primaryStatus +
        (mini ? " capsule" : "") +
        (list.length > 1 ? " is-multi" : "")
      }
    >
      {mini ? (
        <button
          type="button"
          className="mini-content"
          title="Expand HUD"
          onClick={() => capsule().catch((v) => d.alert(String(v)))}
        >
          <ArrowDownToLine size={15} />
          <b>{aggregatePct.toFixed(1)}%</b>
          <span>{speed(totalRate, d.speedUnit)}</span>
          {list.length > 1 && (
            <span className="hud-mini-count">×{list.length}</span>
          )}
          <Maximize2 size={11} />
        </button>
      ) : (
        <>
          <div
            ref={headerRef}
            className="hud-window-bar"
            onMouseDown={drag}
          >
            <div className="hud-window-meta">
              <span
                className={
                  "hud-window-dot" +
                  (list.some((item) => item.status === "active")
                    ? " is-live"
                    : "")
                }
                aria-hidden="true"
              />
              <strong className="hud-window-title">{windowHeading}</strong>
              {list.length > 1 && (
                <span className="hud-window-rate">
                  {speed(totalRate, d.speedUnit)}
                </span>
              )}
            </div>
            <div className="hud-window-controls">
              <button
                type="button"
                aria-label="Mini HUD"
                title="Mini capsule"
                onClick={() => capsule().catch((e) => d.alert(String(e)))}
              >
                <Minimize2 size={13} />
              </button>
              <button
                type="button"
                title={native ? "Minimize window" : "Mini capsule"}
                aria-label={native ? "Minimize HUD" : "Minimize to capsule"}
                onClick={() => {
                  if (native) {
                    void windowAction("minimize").catch((e) =>
                      d.alert(String(e)),
                    );
                  } else {
                    void capsule().catch((e) => d.alert(String(e)));
                  }
                }}
              >
                <Minus size={14} />
              </button>
              <button
                type="button"
                aria-label="Close HUD"
                title="Close popup"
                onClick={hide}
              >
                <X size={14} />
              </button>
            </div>
          </div>

          <div ref={stackRef} className="hud-stack">
            <AnimatePresence initial={false}>
              {list.map((job) => (
                <motion.div
                  key={job.id}
                  className="hud-card-motion"
                  initial={{ height: 0, opacity: 0, y: -6, scale: 0.985 }}
                  animate={{ height: "auto", opacity: 1, y: 0, scale: 1 }}
                  exit={{ height: 0, opacity: 0, y: -6, scale: 0.985 }}
                  transition={{ duration: 0.3, ease: [0.22, 1, 0.36, 1] }}
                >
                  <HudTransferCard
                    d={d}
                    j={job}
                    native={native}
                    onForceExpand={() => shrink(false)}
                  />
                </motion.div>
              ))}
            </AnimatePresence>

            {d.error && (
              <div className="hud-global-error">
                <div className="errline" role="alert">
                  <span>{d.error}</span>
                  <button type="button" onClick={() => d.alert("")}>
                    Dismiss
                  </button>
                </div>
              </div>
            )}
          </div>
        </>
      )}
    </div>
  );

  return native ? (
    body
  ) : (
    <div
      className={"floating-hud " + (mini ? "is-mini" : "")}
      role="dialog"
      aria-label="Active downloads HUD"
    >
      {body}
    </div>
  );
}

function EngineTelemetry({
  sample,
  running,
}: {
  sample: Desk["metrics"][number];
  running: boolean;
}) {
  const [start, setStart] = useState<{ bytes: number; time: number } | null>(
    null,
  );
  const [result, setResult] = useState("");
  useEffect(() => {
    if (!start) return;
    const seconds = (sample.elapsed_ms - start.time) / 1000;
    if (seconds < 0 || sample.received < start.bytes) {
      setResult("Transfer restarted");
      setStart(null);
    } else if (seconds >= 10 || !running) {
      setResult(
        seconds > 0
          ? speed((sample.received - start.bytes) / seconds) + " average"
          : "Transfer stopped",
      );
      setStart(null);
    }
  }, [sample, running, start]);
  function measure() {
    setResult("");
    setStart({ time: sample.elapsed_ms, bytes: sample.received });
  }
  return (
    <section className="engine-diag">
      <small>Engine telemetry</small>
      <p>
        {sample.protocol} · {sample.ips} server IP
        {sample.ips === 1 ? "" : "s"} · {sample.active} receiving
      </p>
      <p>
        {sample.stolen} chunks stolen · {sample.recycled} sockets recycled ·{" "}
        {sample.depth} disk buffers pending
      </p>
      <button
        type="button"
        className="plain3"
        disabled={!running || !!start}
        onClick={measure}
      >
        {start ? "Measuring…" : "Measure 10 s"}
      </button>{" "}
      <code aria-live="polite">{result}</code>
    </section>
  );
}
