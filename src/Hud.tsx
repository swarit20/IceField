import { useEffect, useRef, useState } from "react";
import { AnimatePresence, motion } from "framer-motion";
import {
  ArrowDownToLine,
  ChevronDown,
  Clipboard,
  Expand,
  FolderOpen,
  Link2,
  LoaderCircle,
  Maximize2,
  Minus,
  Pause,
  Play,
  ShieldCheck,
  SlidersHorizontal,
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
import { Badge, JobActionDialog, Liquid, MapBars, SpeedControl, Tile } from "./Controls";
import { JellyGlassButton } from "./components/JellyGlassButton";
import { DropletTabs } from "./components/DropletLens";
import {
  type Job,
  type Desk,
  type Options,
  eta,
  fmt,
  formatSpeedValue,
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
        <select name="connections" defaultValue={j.auto_connections?-j.connections:j.connections}>
          {[4,8,16,32,...(desktop&&!d.demo?[-8,-16,-32]:[])].map((n) => (
            <option value={n} key={n}>{n<0?"Auto · up to "+(-n):n}</option>
          ))}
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
export function Hud({
  d,
  j,
  native = false,
  close,
}: {
  d: Desk;
  j: Job;
  native?: boolean;
  close: () => void;
}) {
  const [advanced, drawer] = useState(false),
    [mini, shrink] = useState(false),
    [tab, select] = useState("Connections"),
    [dialog, ask] = useState<"cancel" | "refresh" | null>(null);
  const ref = useRef<HTMLDivElement>(null),
    prior = useRef<PhysicalPosition | null>(null);
  const jobRate = j.status === "active" ? d.rate(j.id) : 0;
  const segments = d.data.segments.filter((s) => s.download_id === j.id),
    working = segments.filter((p) => p.worker !== null);
  const countdown = d.data.countdown;
  const seconds = countdown
    ? countdown.deadline
      ? Math.max(0, Math.ceil((countdown.deadline - Date.now()) / 1000))
      : 15
    : 0;
  useEffect(() => {
    if (countdown?.id === j.id) {
      shrink(false);
      drawer(false);
      if (native && !countdown.deadline) {
        requestAnimationFrame(() =>
          invoke("acknowledge_power", { id: j.id }).catch((e) =>
            d.alert(String(e)),
          ),
        );
      }
    }
  }, [countdown?.id, countdown?.deadline, j.id]);
  useEffect(() => {
    if (!native || !desktop || !ref.current) return;
    const root = ref.current,
      w = getCurrentWindow();
    let alive = true;
    let previous = 0;
    const resize = async () => {
      const mon = await currentMonitor();
      if (!alive) return;
      const max = mon ? mon.workArea.size.height / mon.scaleFactor - 28 : 740;
      const height = Math.ceil(Math.min(max, root.scrollHeight + root.offsetHeight - root.clientHeight));
      if (previous === height) return;
      previous = height;
      const width = mini ? 188 : 380;
      await w.setSize(new LogicalSize(width, height));
      if (mon && alive) {
        const pos = await w.outerPosition();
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
            a.position.y + a.size.height - Math.ceil(height * mon.scaleFactor),
          ),
        );
        if (alive && (x !== pos.x || y !== pos.y))
          await w.setPosition(new PhysicalPosition(x, y));
      }
    };
    const ob = new ResizeObserver(() => {
      resize().catch((e) => d.alert(String(e)));
    });
    ob.observe(root);
    resize().catch((e) => d.alert(String(e)));
    return () => {
      alive = false;
      ob.disconnect();
    };
  }, [native, mini]);
  async function capsule() {
    if (native) {
      const w = getCurrentWindow();
      if (!mini) {
        prior.current = await w.outerPosition();
        const mon = await currentMonitor();
        if (mon) {
          const a = mon.workArea;
          await w.setPosition(
            new PhysicalPosition(
              Math.round(a.position.x + a.size.width - 202 * mon.scaleFactor),
              Math.round(a.position.y + a.size.height - 80 * mon.scaleFactor),
            ),
          );
        }
      } else if (prior.current) {
        await w.setPosition(prior.current);
      }
    }
    shrink(!mini);
  }
  const drag = (e: React.MouseEvent) => {
    if (native && e.button === 0 && !(e.target as Element).closest("button"))
      windowAction("startDragging").catch((v) => d.alert(String(v)));
  };
  const hide = () => {
    if (countdown?.id === j.id && !d.demo) void invoke("cancel_power");
    close();
  };
  const body = (
    <div
      ref={ref}
      className={"hud glass " + j.status + (mini ? " capsule" : "")}
    >
      {mini ? (
        <button
          className="mini-content"
          title="Expand HUD"
          onClick={() => capsule().catch((v) => d.alert(String(v)))}
        >
          <ArrowDownToLine size={16} />
          <b>{percent(j).toFixed(1)}%</b>
          <span>{speed(jobRate, d.speedUnit)}</span>
          <Expand size={11} />
        </button>
      ) : (
        <>
          <div className="hud-title" onMouseDown={drag}>
            <Tile job={j} />
            <strong title={j.display_name}>{j.display_name}</strong>
            <span className="pctpill">{percent(j).toFixed(1)}%</span>
            <button
              aria-label="Mini HUD"
              title="Mini HUD"
              onClick={() => capsule().catch((e) => d.alert(String(e)))}
            >
              <Maximize2 size={13} />
            </button>
            <button
              title="Close HUD to tray"
              aria-label="Close HUD to tray"
              onClick={() => {
                if (native) {
                  if (countdown?.id === j.id) void invoke("cancel_power");
                  void windowAction("close").catch((e) => d.alert(String(e)));
                } else hide();
              }}
            >
              <Minus size={14} />
            </button>
            <button aria-label="Close HUD" onClick={hide}>
              <X size={14} />
            </button>
          </div>
          <div className="hud-body">
            <div className="ratehero">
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
              <Badge state={j.status} />
            </div>
            <Liquid job={j} />
            <div className="hrow numbers">
              <span>
                {fmt(j.downloaded)} / {fmt(j.total_bytes)}
              </span>
              <span>{eta(j, jobRate)} left</span>
            </div>
            {j.error && (
              <div className="errline">
                {j.error}{" "}
                <button onClick={() => ask("refresh")}>Refresh link</button>
              </div>
            )}
            {countdown?.id === j.id && (
              <div className="errline">
                {countdown.action} in {seconds}s{" "}
                <button onClick={() => invoke("cancel_power")}>
                  Cancel power action
                </button>
              </div>
            )}
            <div className="hud-actions">
              <button
                className="plain3"
                aria-expanded={advanced}
                onClick={() => drawer(!advanced)}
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
                          d.action(
                            j,
                            j.status === "active" ? "pause" : "resume",
                          ),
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
                    <JellyGlassButton onClick={() => ask("cancel")}>Cancel</JellyGlassButton>
                  </>
                )}
              </div>
            </div>
            <AnimatePresence>
              {advanced && (
                <motion.div
                  className="advanced"
                  initial={{ opacity: 0, y: -5 }}
                  animate={{ opacity: 1, y: 0 }}
                  exit={{ opacity: 0, y: -5 }}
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
                    layoutId="hud-advanced-droplet"
                    ariaLabel="Transfer details"
                  />
                  {tab === "Connections" ? (
                    <>
                      <div className="hrow">
                        <small>Connection map</small>
                        <code>
                          {j.accepts_ranges ? `${working.length}/${j.connections} busy` : "Single stream"}
                        </code>
                      </div>
                      <MapBars d={d} j={j} />
                      {d.metrics[j.id] && <EngineTelemetry sample={d.metrics[j.id]} running={j.status==="active"}/>}
                      {!j.accepts_ranges && (
                        <small>{j.connection_mode === "unversioned"
                          ? "File offsets supported. A publisher checksum is needed to verify parallel downloads from this server."
                          : j.connection_mode === "single"
                            ? j.total_bytes == null ? "The server did not provide a file size." : "The server did not confirm separate file offsets."
                            : "This transfer was saved in single-stream mode."}</small>
                      )}
                      {j.connection_mode === "sha256" && <small>The complete file will be checked against the publisher’s SHA-256 before saving.</small>}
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
                                      {p
                                        ? fmt(p.next_byte - p.start_byte)
                                        : "—"}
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
                        <button
                          className="textbtn"
                          onClick={() => ask("refresh")}
                        >
                          Refresh link
                        </button>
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
            {d.error && (
              <div className="errline" role="alert">
                {d.error}
                <button onClick={() => d.alert("")}>Dismiss</button>
              </div>
            )}
          </div>
        </>
      )}
      {dialog && (
        <JobActionDialog d={d} j={j} mode={dialog} close={() => ask(null)} />
      )}
    </div>
  );
  return native ? (
    body
  ) : (
    <div
      className={"floating-hud " + (mini ? "is-mini" : "")}
      role="dialog"
      aria-label="Transfer HUD"
    >
      {body}
    </div>
  );
}
function EngineTelemetry({ sample, running }: { sample: Desk["metrics"][number]; running: boolean }) {
  const [start, setStart] = useState<{ bytes: number; time: number } | null>(null);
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
      <p>{sample.protocol} · {sample.ips} server IP{sample.ips === 1 ? "" : "s"} · {sample.active} receiving</p>
      <p>{sample.stolen} chunks stolen · {sample.recycled} sockets recycled · {sample.depth} disk buffers pending</p>
      <button className="plain3" disabled={!running || !!start} onClick={measure}>
        {start ? "Measuring…" : "Measure 10 s"}
      </button>{" "}
      <code aria-live="polite">{result}</code>
    </section>
  );
}
