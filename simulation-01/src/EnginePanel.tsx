import { useWindowForeground } from "./useWindowVisible";
import { FormEvent, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { ArrowDown, Pause, Play, Link2 } from "lucide-react";
import { bpsToUnit, speedUnitLabel, useSpeedUnit } from "./useDesk";

type Entry = {
  id: number;
  display_name: string;
  status: string;
  total_bytes: number | null;
  downloaded: number;
  error: string | null;
  budget_bytes: number | null;
  accepts_ranges: boolean;
};
type Usage = {
  enabled: boolean;
  limit_bytes: number;
  confirmed: number;
  uncertain: number;
  cycle: string;
  speed_bps: number | null;
  warn_first: number;
  warn_second: number;
  session_override: boolean;
};
const mb = (v: number) =>
  new Intl.NumberFormat(undefined, { maximumFractionDigits: 2 }).format(
    v / 1e6,
  ) + " MB";

export function EnginePanel({ storage = false }: { storage?: boolean }) {
  const visible = useWindowForeground();
  const [speedUnit] = useSpeedUnit();
  const [rows, setRows] = useState<Entry[]>([]),
    [usage, setUsage] = useState<Usage | null>(null),
    [error, setError] = useState(""),
    [busy, lock] = useState(false);
  const [url, link] = useState(""),
    [name, rename] = useState(""),
    [threads, connections] = useState(8),
    [budget, setBudget] = useState("");
  const [edit, setEdit] = useState<{
    id: number;
    kind: "refresh" | "budget";
    value: string;
  } | null>(null);
  const [revision, update] = useState(0);
  useEffect(() => {
    if (!visible) return;
    let active = true;
    let timer: number;
    async function read() {
      try {
        const [jobs, u] = await Promise.all([
          invoke<Entry[]>("transfers"),
          invoke<Usage>("quota_usage"),
        ]);
        if (active) {
          setRows(jobs);
          setUsage(u);
        }
      } catch (e) {
        if (active) setError(String(e));
      } finally {
        if (active) timer = window.setTimeout(read, 750);
      }
    }
    read();
    return () => {
      active = false;
      clearTimeout(timer);
    };
  }, [revision, visible]);
  async function perform(fn: () => Promise<unknown>) {
    if (busy) return;
    lock(true);
    setError("");
    try {
      await fn();
      update((v) => v + 1);
    } catch (e) {
      setError(String(e));
    } finally {
      lock(false);
    }
  }
  function act(id: number, action: string, value?: string) {
    return invoke("transfer_action", {
      id,
      action,
      url: action === "refresh" ? value : null,
      budget:
        action === "budget" && value ? Math.round(Number(value) * 1e6) : null,
    });
  }
  function adjust(
    policy: unknown = null,
    reset = false,
    topUp: number | null = null,
    lift = false,
  ) {
    return invoke("quota_settings", { policy, reset, topUp, lift });
  }
  async function add(e: FormEvent) {
    e.preventDefault();
    await perform(async () => {
      await invoke("start_download", {
        url: url.trim(),
        name: name.trim() || null,
        connections: threads,
        budget: budget ? Math.round(Number(budget) * 1e6) : null,
      });
      link("");
      rename("");
    });
  }
  return (
    <div className="engine-panel">
      {storage ? (
        usage && (
          <>
            <div className="quota-summary">
              <strong>Data allowance</strong>
              <code>
                {mb(usage.confirmed)} /{" "}
                {usage.enabled ? mb(usage.limit_bytes) : "Unlimited"}
              </code>
            </div>
            {usage.uncertain > 0 && (
              <p>
                Interrupted requests have {mb(usage.uncertain)} reserved against
                this period.
              </p>
            )}
            {usage.session_override && (
              <p>Global cap lifted for this session.</p>
            )}
            <form
              key={[
                usage.enabled,
                usage.limit_bytes,
                usage.cycle,
                usage.speed_bps,
                usage.warn_first,
                usage.warn_second,
              ].join("|")}
              onSubmit={(e) => {
                e.preventDefault();
                const d = new FormData(e.currentTarget);
                perform(() =>
                  adjust({
                    enabled: d.has("enabled"),
                    limit_bytes: Math.round(Number(d.get("limit")) * 1e6),
                    cycle: d.get("cycle"),
                    warn_first: Number(d.get("first")),
                    warn_second: Number(d.get("second")),
                    speed_bps: d.get("speed")
                      ? Math.round(
                          speedUnit === "mbps"
                            ? (Number(d.get("speed")) * 1e6) / 8
                            : Number(d.get("speed")) * 1e6,
                        )
                      : null,
                  }),
                );
              }}
            >
              <label className="inline-check">
                <input
                  type="checkbox"
                  name="enabled"
                  defaultChecked={usage.enabled}
                />{" "}
                Enable global cap
              </label>
              <div className="engine-fields">
                <label>
                  Allowance (MB)
                  <input
                    type="number"
                    name="limit"
                    required
                    min="0"
                    step=".001"
                    defaultValue={usage.limit_bytes / 1e6}
                  />
                </label>
                <label>
                  Reset cycle
                  <select name="cycle" defaultValue={usage.cycle}>
                    {["manual", "session", "daily", "monthly"].map((v) => (
                      <option key={v}>{v}</option>
                    ))}
                  </select>
                </label>
                <label>
                  Speed limit ({speedUnitLabel(speedUnit)})
                  <input
                    name="speed"
                    type="number"
                    min=".001"
                    step=".001"
                    placeholder="Unlimited"
                    defaultValue={
                      usage.speed_bps ? bpsToUnit(usage.speed_bps, speedUnit) : ""
                    }
                  />
                </label>
                <label>
                  First warning (%)
                  <input
                    name="first"
                    type="number"
                    required
                    min="1"
                    max="99"
                    defaultValue={usage.warn_first}
                  />
                </label>
                <label>
                  Second warning (%)
                  <input
                    name="second"
                    type="number"
                    required
                    min="2"
                    max="100"
                    defaultValue={usage.warn_second}
                  />
                </label>
              </div>
              <button disabled={busy} className="ice-btn">
                Apply settings
              </button>
            </form>
            <div className="engine-actions">
              {[250, 500].map((n) => (
                <button
                  key={n}
                  disabled={busy}
                  onClick={() => perform(() => adjust(null, false, n * 1e6))}
                >
                  +{n} MB
                </button>
              ))}
              <button
                disabled={busy}
                onClick={() => perform(() => adjust(null, false, null, true))}
              >
                Override for session
              </button>
              <button
                disabled={busy}
                onClick={() =>
                  perform(() =>
                    adjust(
                      {
                        enabled: usage.enabled,
                        limit_bytes: usage.limit_bytes,
                        cycle: usage.cycle,
                        warn_first: usage.warn_first,
                        warn_second: usage.warn_second,
                        speed_bps: usage.speed_bps,
                      },
                      true,
                    ),
                  )
                }
              >
                Reset usage
              </button>
            </div>
          </>
        )
      ) : (
        <>
          <form onSubmit={add}>
            <label>
              Download URL
              <input
                type="url"
                required
                placeholder="https://…"
                value={url}
                onChange={(e) => link(e.target.value)}
              />
            </label>
            <details>
              <summary>Transfer options</summary>
              <div className="engine-fields">
                <label>
                  File name
                  <input
                    placeholder="From server"
                    value={name}
                    onChange={(e) => rename(e.target.value)}
                  />
                </label>
                <label>
                  Connections
                  <select
                    aria-label="Connections" value={threads}
                    onChange={(e) => connections(+e.target.value)}
                  >
                    {[4, 8, 16, 32].map((n) => (
                      <option key={n}>{n}</option>
                    ))}
                  </select>
                </label>
                <label>
                  File budget (MB)
                  <input
                    type="number"
                    min="0"
                    step=".001"
                    placeholder="Unlimited"
                    value={budget}
                    onChange={(e) => setBudget(e.target.value)}
                  />
                </label>
              </div>
            </details>
            <button disabled={busy} className="ice-btn">
              <ArrowDown size={14} />
              Start download
            </button>
          </form>
          {rows.map((j) => (
            <section className="engine-row" key={j.id}>
              <strong>{j.display_name}</strong>
              <code>
                {j.status.replace("_", " ")} · {mb(j.downloaded)}
                {j.total_bytes !== null ? " / " + mb(j.total_bytes) : ""}
              </code>
              <progress
                aria-label={j.display_name}
                max={j.total_bytes || 1}
                value={j.total_bytes !== null ? j.downloaded : undefined}
              />
              {j.error && <p>{j.error}</p>}
              {!j.accepts_ranges && j.status !== "completed" && <p>Sequential transfer. Restarting requires the full file and sufficient remaining allowance.</p>}
              {j.status !== "completed" && (
                <div className="engine-actions">
                  <button
                    disabled={busy}
                    onClick={() =>
                      perform(() =>
                        act(j.id, j.status === "active" ? "pause" : "resume"),
                      )
                    }
                  >
                    {j.status === "active" ? (
                      <Pause size={12} />
                    ) : (
                      <Play size={12} />
                    )}{" "}
                    {j.status === "active" ? "Pause" : j.accepts_ranges ? "Resume" : "Restart"}
                  </button>
                  <button
                    disabled={j.status === "active" || busy}
                    onClick={() =>
                      setEdit({ id: j.id, kind: "refresh", value: "" })
                    }
                  >
                    <Link2 size={12} /> Refresh link
                  </button>
                  <button
                    onClick={() =>
                      setEdit({
                        id: j.id,
                        kind: "budget",
                        value:
                          j.budget_bytes === null
                            ? ""
                            : String(j.budget_bytes / 1e6),
                      })
                    }
                  >
                    File budget
                  </button>
                </div>
              )}
              {edit?.id === j.id && (
                <form
                  onSubmit={(e) => {
                    e.preventDefault();
                    perform(async () => {
                      await act(j.id, edit.kind, edit.value);
                      setEdit(null);
                    });
                  }}
                >
                  <label>
                    {edit.kind === "refresh"
                      ? "Fresh download URL"
                      : "Total file budget (MB)"}
                    <input
                      type={edit.kind === "refresh" ? "url" : "number"}
                      min="0"
                      step=".001"
                      required={edit.kind === "refresh"}
                      value={edit.value}
                      onChange={(e) =>
                        setEdit({ ...edit, value: e.target.value })
                      }
                    />
                  </label>
                  <div className="engine-actions">
                    <button disabled={busy}>Apply</button>
                    <button type="button" onClick={() => setEdit(null)}>
                      Cancel
                    </button>
                  </div>
                </form>
              )}
            </section>
          ))}
        </>
      )}
      {error && (
        <p className="error" role="alert">
          {error}
        </p>
      )}
    </div>
  );
}
