import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { invoke } from "@tauri-apps/api/core";
import { Check, ChevronDown, Settings2, Trash2 } from "lucide-react";
import { Dialog } from "./Controls";
import { JellyGlassButton } from "./components/JellyGlassButton";

type Action = "none" | "sleep" | "shutdown";
type Power = { action: Action; seconds: number | null };
type InfoKey = "power" | "hosts" | "domain" | "conn";

const POWER_LABELS: Record<Action, string> = {
  none: "Do nothing",
  sleep: "Sleep PC",
  shutdown: "Shut down PC",
};

export function QueueOptions() {
  const [power, setPower] = useState<Power>({ action: "none", seconds: null });
  const [open, setOpen] = useState(false);
  const [powerMenuOpen, setPowerMenuOpen] = useState(false);
  const [openInfo, setOpenInfo] = useState<Record<InfoKey, boolean>>({
    power: false,
    hosts: false,
    domain: false,
    conn: false,
  });
  const [rules, setRules] = useState<[string, number][]>([]);
  const [domain, setDomain] = useState("*");
  const [maximum, setMaximum] = useState(32);
  const [error, setError] = useState("");
  const banner = useRef<HTMLDivElement>(null);
  const menuWrap = useRef<HTMLDivElement>(null);
  const epoch = useRef(0);

  function toggleInfo(key: InfoKey) {
    setOpenInfo((prev) => ({ ...prev, [key]: !prev[key] }));
  }

  useEffect(() => {
    let gone = false;
    let timer = 0;
    async function poll() {
      const revision = epoch.current;
      try {
        const rect = banner.current?.getBoundingClientRect();
        const bannerVisible =
          !!rect &&
          !!banner.current?.contains(
            document.elementFromPoint(
              rect.left + rect.width / 2,
              rect.top + rect.height / 2,
            ),
          ) &&
          document.hasFocus() &&
          !document.hidden;
        const next = await invoke<Power>("queue_power_status", { bannerVisible });
        if (!gone && revision === epoch.current) setPower(next);
      } catch (e) {
        if (!gone) setError(String(e));
      }
      if (!gone && power.action !== "none") {
        timer = window.setTimeout(poll, 1000);
      }
    }
    void poll();
    return () => {
      gone = true;
      clearTimeout(timer);
    };
  }, [power.action]);

  useEffect(() => {
    if (!powerMenuOpen) return;
    const onDown = (e: PointerEvent) => {
      if (!menuWrap.current?.contains(e.target as Node)) setPowerMenuOpen(false);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setPowerMenuOpen(false);
    };
    document.addEventListener("pointerdown", onDown);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("pointerdown", onDown);
      document.removeEventListener("keydown", onKey);
    };
  }, [powerMenuOpen]);

  async function select(action: Action) {
    epoch.current++;
    setPowerMenuOpen(false);
    try {
      await invoke("set_queue_power", { action });
      setPower({ action, seconds: null });
      setError("");
    } catch (e) {
      setError(String(e));
    }
  }

  async function read() {
    setRules(await invoke<[string, number][]>("host_rules"));
  }

  async function save(d: string, n: number | null) {
    try {
      await invoke("set_host_rule", { domain: d, maximum: n });
      await read();
      setError("");
    } catch (e) {
      setError(String(e));
    }
  }

  return (
    <>
      <JellyGlassButton
        type="button"
        className={power.action !== "none" ? "is-armed" : undefined}
        aria-haspopup="dialog"
        aria-expanded={open}
        title="Queue power action and per-host connection limits"
        onClick={() => {
          setError("");
          setPowerMenuOpen(false);
          setOpen(true);
          void read().catch((e) => setError(String(e)));
        }}
      >
        <Settings2 size={14} aria-hidden="true" />
        Settings
      </JellyGlassButton>

      {power.seconds !== null &&
        createPortal(
          <div ref={banner} role="alert" className="power-banner glass">
            <span>
              {power.action === "sleep" ? "Sleeping" : "Shutting down"} in{" "}
              <strong>{power.seconds}s</strong>
            </span>
            <JellyGlassButton type="button" onClick={() => void select("none")}>
              Cancel
            </JellyGlassButton>
          </div>,
          document.body,
        )}

      {open && (
        <Dialog
          title="Queue settings"
          close={() => {
            setPowerMenuOpen(false);
            setOpen(false);
          }}
        >
          <div className="queue-settings-dialog">
            <section className="queue-settings-section">
              <div className="queue-settings-row">
                <div className="qs-label-wrap">
                  <div className="qs-title-line">
                    <strong>When queue finishes</strong>
                    <button
                      type="button"
                      className="qs-info-btn"
                      aria-expanded={openInfo.power}
                      title="About finish action"
                      onClick={() => toggleInfo("power")}
                    >
                      i
                    </button>
                  </div>
                  <small>Runs automatically after all active downloads and archive extractions finish.</small>
                </div>
                <div className="queue-power-picker" ref={menuWrap}>
                  <JellyGlassButton
                    type="button"
                    aria-haspopup="menu"
                    aria-expanded={powerMenuOpen}
                    onClick={() => setPowerMenuOpen((v) => !v)}
                  >
                    <span>{POWER_LABELS[power.action]}</span>
                    <ChevronDown size={12} aria-hidden="true" />
                  </JellyGlassButton>
                  {powerMenuOpen && (
                    <div
                      role="menu"
                      aria-label="When queue finishes"
                      className="queue-sort-menu power-dropdown-menu"
                    >
                      {(Object.keys(POWER_LABELS) as Action[]).map((act) => (
                        <button
                          key={act}
                          type="button"
                          role="menuitemradio"
                          aria-checked={power.action === act}
                          onClick={() => void select(act)}
                        >
                          <span>{POWER_LABELS[act]}</span>
                          {power.action === act && <Check size={14} />}
                        </button>
                      ))}
                    </div>
                  )}
                </div>
              </div>
              {openInfo.power && (
                <div className="qs-info-callout">
                  Leave on <em>Do nothing</em> for normal transfers. Choosing <strong>Sleep PC</strong> or{" "}
                  <strong>Shut down PC</strong> waits for every active file and archive unpack to complete,
                  then runs a 30-second countdown you can cancel anytime.
                </div>
              )}
            </section>

            <section className="queue-settings-section">
              <div className="queue-settings-head">
                <div className="qs-title-line">
                  <strong>Connections per host</strong>
                  <button
                    type="button"
                    className="qs-info-btn"
                    aria-expanded={openInfo.hosts}
                    title="About host connection limits"
                    onClick={() => toggleInfo("hosts")}
                  >
                    i
                  </button>
                </div>
                <small>
                  Caps concurrent sockets per domain (<code>*</code> applies to hosts without a custom rule).
                </small>
              </div>
              {openInfo.hosts && (
                <div className="qs-info-callout">
                  Each download splits into parallel byte-range connections for speed. Keep{" "}
                  <strong>Default (*)</strong> high (<code>32</code>) for modern CDNs, and cap strict filehosts
                  lower (<code>datanodes.to = 1</code>, <code>pixeldrain.com = 2</code>) to prevent rate limits.
                  New transfers default to <strong>8 connections</strong>.
                </div>
              )}
              <div className="host-rule-list">
                {rules.map(([d, n]) => (
                  <div key={d} className="host-rule-row">
                    <JellyGlassButton
                      type="button"
                      className="host-rule-chip"
                      onClick={() => {
                        setDomain(d);
                        setMaximum(n);
                      }}
                    >
                      <span>{d === "*" ? "Default (*)" : d}</span>
                      <b>{n}</b>
                    </JellyGlassButton>
                    {d !== "*" && (
                      <JellyGlassButton
                        type="button"
                        aria-label={`Remove ${d}`}
                        onClick={() => void save(d, null)}
                      >
                        <Trash2 size={12} aria-hidden="true" />
                        Remove
                      </JellyGlassButton>
                    )}
                  </div>
                ))}
              </div>
              <form
                className="host-rule-form"
                onSubmit={(e) => {
                  e.preventDefault();
                  void save(domain, maximum);
                }}
              >
                <label>
                  <span className="qs-label-head">
                    Domain (* for default)
                    <button
                      type="button"
                      className="qs-info-btn"
                      aria-expanded={openInfo.domain}
                      title="Domain format"
                      onClick={() => toggleInfo("domain")}
                    >
                      i
                    </button>
                  </span>
                  <input
                    required
                    value={domain}
                    onChange={(e) => setDomain(e.target.value)}
                  />
                </label>
                <label className="host-rule-count">
                  <span className="qs-label-head">
                    Connections
                    <button
                      type="button"
                      className="qs-info-btn"
                      aria-expanded={openInfo.conn}
                      title="Allowed connections range"
                      onClick={() => toggleInfo("conn")}
                    >
                      i
                    </button>
                  </span>
                  <input
                    type="number"
                    min="1"
                    max="64"
                    required
                    value={maximum}
                    onChange={(e) => setMaximum(Number(e.target.value))}
                  />
                </label>
                <JellyGlassButton type="submit" variant="primary">
                  Save limit
                </JellyGlassButton>
              </form>
              {openInfo.domain && (
                <div className="qs-info-callout">
                  Enter a website hostname like <code>pixeldrain.com</code> (without <code>https://</code>) to
                  override a single site, or use <code>*</code> for the fallback rule.
                </div>
              )}
              {openInfo.conn && (
                <div className="qs-info-callout">
                  Valid range is <code>1–64</code> concurrent connections per domain. Use <code>1–2</code> for
                  strict free filehosts and <code>8–32</code> for high-speed mirrors.
                </div>
              )}
            </section>

            {error && <p role="alert">{error}</p>}
          </div>
        </Dialog>
      )}
    </>
  );
}
