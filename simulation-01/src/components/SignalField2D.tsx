import { useWindowForeground } from "../useWindowVisible";
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { AnimatePresence, motion } from "framer-motion";
import { Activity, Gauge, LoaderCircle, Radio, X, Zap } from "lucide-react";
import { JellyGlassButton } from "./JellyGlassButton";
import { CAP_PRESETS_BPS, clamp } from "./fieldSettings";
import type { SharedTelemetryProps } from "./SignalField";
import { formatSpeedValue, speedUnitLabel } from "../useDesk";

const BAR_COUNT_2D = 8;
const BAR_HEIGHT_2D = 104;
function altitudeScale(peakMbps: number) {
  return Math.max(300,Math.ceil(peakMbps/50)*50);
}

function altitudeGradient(scale:number) {
  const stop=(mbps:number)=>Math.min(100,100*mbps/scale)+"%";
  return `linear-gradient(to top, #63B69B 0%, #7DD4B1 ${stop(75)}, #79C9CE ${stop(105)}, #7AB9E4 ${stop(165)}, #8BAFDA ${stop(205)}, #9F9CCF ${stop(265)}, #B6A6D8 100%)`;
}
function AltitudeFill({ height, gradient }: { height: number; gradient: string }) {
  return <>
    <div className="sf2d-bar-fill" style={{ height, backgroundImage: gradient }} />
    <div className="sf2d-bar-meniscus" />
  </>;
}

interface SnapshotFrozen {
  mbps: number;
  offsetSec: number;
  barNum: number;
  ping: number | null;
  pctPeak: number;
  capped: boolean;
  testing: boolean;
}

function seedInitial2DBars(
  samples: number[],
  active: boolean,
  effectiveBps: number,
  capBps: number | null,
  testing = false,
): number[] {
  const capMBps = capBps !== null && !testing ? capBps / 1e6 : null;
  const out = new Array<number>(BAR_COUNT_2D).fill(0);
  const firstNonZero = samples.findIndex((v) => v > 0);

  if (firstNonZero >= 0) {
    const recent = samples.slice(firstNonZero);
    if (testing && recent.length >= BAR_COUNT_2D * 2) {
      // Speed test emits at 250ms; step by 2 to match -3.5s..LIVE (0.5s per bar)
      for (let i = 0; i < BAR_COUNT_2D; i++) {
        const idx = recent.length - 1 - (BAR_COUNT_2D - 1 - i) * 2;
        out[i] = idx >= 0 ? Math.max(0, recent[idx] / 1e6) : 0;
      }
    } else {
      const tail = recent.slice(-BAR_COUNT_2D);
      for (let i = 0; i < BAR_COUNT_2D; i++) {
        const sampleIdx = i - (BAR_COUNT_2D - tail.length);
        let mbPerSec =
          sampleIdx >= 0 ? Math.max(0, (tail[sampleIdx] ?? 0) / 1e6) : 0;
        if (capMBps !== null && mbPerSec > capMBps) {
          mbPerSec = Math.min(mbPerSec, capMBps);
        }
        out[i] = mbPerSec;
      }
    }
    const liveMBps = Math.max(0, effectiveBps / 1e6);
    if (effectiveBps > 0) {
      out[BAR_COUNT_2D - 1] =
        capMBps !== null && liveMBps > capMBps ? capMBps : liveMBps;
    }
    return out;
  }

  if (active || testing || effectiveBps > 0) {
    const liveMBps = Math.max(0, effectiveBps / 1e6);
    const val = capMBps !== null && liveMBps > capMBps ? capMBps : liveMBps;
    for (let i = 0; i < BAR_COUNT_2D; i++) {
      const ramp = (i + 1) / BAR_COUNT_2D;
      out[i] = val * Math.pow(ramp, 0.7);
    }
  }
  return out;
}

/**
 * Lightweight 2D SignalField — ZERO <canvas>, ZERO requestAnimationFrame,
 * ZERO backdrop-filter, driven strictly by a 500ms tick + smooth CSS transitions.
 */
export function SignalField2D({
  active,
  rateBps,
  samples,
  capBps,
  onSetCap,
  effectiveBps,
  sessionPeakBps,
  onResetSessionPeak,
  pingOn,
  lastPingMs,
  onTogglePing,
  pingTitle,
  testing,
  testBps,
  testAvgBps,
  testResultPeak,
  testResultAvg,
  onStartSpeedTest,
  onCancelSpeedTest,
  speedUnit,
  onToggleSpeedUnit,
}: SharedTelemetryProps) {
  const visible = useWindowForeground();
  const LIVE_IDX = BAR_COUNT_2D - 1;
  const rootRef = useRef<HTMLDivElement>(null);
  const slotRefs = useRef<(HTMLDivElement | null)[]>([]);
  const pillarRefs = useRef<(HTMLDivElement | null)[]>([]);

  const [bars2D, setBars2D] = useState<number[]>(() =>
    seedInitial2DBars(samples, active, effectiveBps, capBps, testing),
  );
  const [barPings2D, setBarPings2D] = useState<(number | null)[]>(() =>
    new Array<number | null>(BAR_COUNT_2D).fill(pingOn ? lastPingMs : null),
  );

  const [selectedBar, setSelectedBar] = useState(-1);
  const [snapshotFrozen, setSnapshotFrozen] = useState<SnapshotFrozen | null>(null);
  const [popoverPos, setPopoverPos] = useState({ left: 14, top: 16 });

  const telemetryRef = useRef({
    effectiveBps,
    pingMs: pingOn ? lastPingMs : null,
    capBps,
    testing,
  });
  telemetryRef.current = {
    effectiveBps,
    pingMs: pingOn ? lastPingMs : null,
    capBps,
    testing,
  };

  // A single clock for transfers and speed tests keeps the eight half-second slots aligned.
  const sampleBars = effectiveBps > 0;
  useEffect(() => {
    if (!visible) return;
    const value=Math.max(0, effectiveBps / 1e6);
    setBars2D(last => value === 0 ? (last.some(Boolean) ? last.map(()=>0) : last) : last[LIVE_IDX] === value ? last : [...last.slice(0,-1), value]);
  }, [effectiveBps, visible]);
  useEffect(() => {
    if (!visible || !sampleBars) return;
    const id = window.setInterval(() => {
      const { effectiveBps: bps, pingMs, capBps: curCap, testing: measuring } =
        telemetryRef.current;
      const rawMBps = Math.max(0, bps / 1e6);
      const capMBps = !measuring && curCap !== null ? curCap / 1e6 : null;
      const nextVal =
        capMBps !== null && rawMBps > capMBps
          ? capMBps + Math.tanh((rawMBps - capMBps) / 6) * 0.35
          : rawMBps;

      setBars2D(prev => prev.every(v => v === nextVal) ? prev : [...prev.slice(1), nextVal]);
      setBarPings2D(prev => prev.every(v => v === pingMs) ? prev : [...prev.slice(1), pingMs]);
    }, 500);
    return () => window.clearInterval(id);
  }, [visible, sampleBars]);

  const positionPopoverBesideBar = (idx: number) => {
    const rootEl = rootRef.current;
    const slotEl = slotRefs.current[idx];
    if (!rootEl || !slotEl) return;

    const rootRect = rootEl.getBoundingClientRect();
    const slotRect = slotEl.getBoundingClientRect();
    const cardW = 256;
    const cardH = 122;
    const gap = 10;

    const relLeft = slotRect.left - rootRect.left;
    const relRight = slotRect.right - rootRect.left;
    const fitsRight = relRight + gap + cardW <= rootRect.width - 14;
    const targetLeft = fitsRight ? relRight + gap : relLeft - gap - cardW;
    const clampedLeft = Math.round(
      clamp(targetLeft, 14, Math.max(14, rootRect.width - cardW - 14)),
    );

    const pillarH = pillarRefs.current[idx]?.offsetHeight ?? 24;
    const barTop = slotRect.bottom - pillarH - rootRect.top;
    const clampedTop = Math.round(
      clamp(barTop - 22, 12, Math.max(12, rootRect.height - cardH - 14)),
    );

    setPopoverPos({ left: clampedLeft, top: clampedTop });
  };

  useLayoutEffect(() => {
    if (selectedBar < 0 || !snapshotFrozen) return;
    positionPopoverBesideBar(selectedBar);
    const rootEl = rootRef.current;
    if (!rootEl) return;
    const ro = new ResizeObserver(() => positionPopoverBesideBar(selectedBar));
    ro.observe(rootEl);
    return () => ro.disconnect();
  }, [selectedBar, snapshotFrozen]);

  // Dismiss on Escape or arrow-step cleanly across bars 1..8
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const targetEl = e.target as HTMLElement | null;
      if (targetEl?.closest?.("input, textarea, select, [contenteditable]")) return;
      if (
        selectedBar === -1 &&
        e.key !== "ArrowLeft" &&
        e.key !== "ArrowRight"
      ) {
        return;
      }
      if (e.key === "Escape") {
        setSelectedBar(-1);
        setSnapshotFrozen(null);
      } else if (e.key === "ArrowLeft") {
        e.preventDefault();
        selectBar(selectedBar <= 0 ? 0 : selectedBar - 1);
      } else if (e.key === "ArrowRight") {
        e.preventDefault();
        selectBar(
          selectedBar < 0 ? LIVE_IDX : Math.min(LIVE_IDX, selectedBar + 1),
        );
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [selectedBar, bars2D, barPings2D, sessionPeakBps, capBps, testing]);

  function selectBar(idx: number) {
    if (idx < 0 || idx > LIVE_IDX) {
      setSelectedBar(-1);
      setSnapshotFrozen(null);
      return;
    }
    const v = bars2D[idx] ?? 0;
    const peakMbps = Math.max(sessionPeakBps / 1e6, v);
    const pctPeak = peakMbps > 0.1 ? Math.round((v / peakMbps) * 100) : 0;
    setSelectedBar(idx);
    setSnapshotFrozen({
      mbps: v,
      offsetSec: (LIVE_IDX - idx) * 0.5,
      barNum: idx + 1,
      ping: barPings2D[idx] ?? null,
      pctPeak,
      capped: capBps !== null && !testing,
      testing,
    });
  }

  function handleCycleCap() {
    if (!onSetCap) return;
    let nextIdx = 0;
    const curIdx = CAP_PRESETS_BPS.indexOf(capBps);
    if (curIdx >= 0) {
      nextIdx = (curIdx + 1) % CAP_PRESETS_BPS.length;
    } else if (capBps !== null) {
      const larger = CAP_PRESETS_BPS.findIndex(
        (p) => p !== null && p > capBps,
      );
      nextIdx = larger >= 0 ? larger : 0;
    } else {
      nextIdx = 1;
    }
    const nextCap = CAP_PRESETS_BPS[nextIdx] ?? null;
    onSetCap(nextCap);
    if (nextCap !== null) {
      const nextMbps = nextCap / 1e6;
      setBars2D((prev) => prev.map((v) => Math.min(v, nextMbps)));
    }
  }

  const liveMBps = Math.max(0, effectiveBps / 1e6);
  const sumMBps = bars2D.reduce((acc, v) => acc + v, 0);
  const rollingAvgBps = (sumMBps / BAR_COUNT_2D) * 1e6;
  const displayedAvgBps = testing
    ? testAvgBps > 0
      ? testAvgBps
      : effectiveBps
    : testResultAvg !== null && !active
      ? testResultAvg
      : rollingAvgBps;
  const peakBps = Math.max(sessionPeakBps, effectiveBps);

  const barMbpsList = bars2D.map((v) => v * 8);
  const maxBarMbps = Math.max(...barMbpsList, liveMBps * 8, 0);
  const capMbpsBit = capBps !== null ? (capBps * 8) / 1e6 : null;
  const visualScaleMbps = altitudeScale(Math.max(maxBarMbps, peakBps * 8 / 1e6));
  const gradient = useMemo(() => altitudeGradient(visualScaleMbps), [visualScaleMbps]);

  const capBottomPx =
    capMbpsBit !== null
      ? Math.round(clamp(capMbpsBit / visualScaleMbps, 0, 1) * BAR_HEIGHT_2D)
      : 0;
  const unitLabel = speedUnitLabel(speedUnit);
  const capTagLabel =
    capBps !== null
      ? `Cap ${formatSpeedValue(capBps, speedUnit, { trimWhole: true })} ${unitLabel}`
      : "";

  const pingTone =
    !pingOn || lastPingMs === null
      ? "off"
      : lastPingMs < 50
        ? "good"
        : lastPingMs <= 100
          ? "warn"
          : "bad";

  const isIdleAtRest =
    !testing &&
    testResultAvg === null &&
    testResultPeak === null &&
    !active &&
    rateBps < 50_000;
  const showTopRightTestStatus =
    testing || testResultAvg !== null || testResultPeak !== null;

  const snapLatRounded = snapshotFrozen?.ping == null ? 0 : Math.round(snapshotFrozen.ping);
  const snapStatusLabel = snapshotFrozen?.testing ? "Testing" : snapshotFrozen?.capped ? "Throttled" : null;

  return (
    <div
      ref={rootRef}
      className="sf2d-root" data-foreground={visible} data-flow={sampleBars}
      onClick={(e) => {
        if (!(e.target as Element).closest(".sf2d-bar-slot, .sf2d-snapshot")) {
          selectBar(-1);
        }
      }}
    >
      {/* Top-Right: Ping (+ Testing / Result chip strictly during test) */}
      <div className="telemetry-top-right">
        <AnimatePresence>
          {showTopRightTestStatus && (
            <motion.div
              className="speedtest-topright-wrap"
              initial={{ opacity: 0, scale: 0.9 }}
              animate={{ opacity: 1, scale: 1 }}
              exit={{ opacity: 0, scale: 0.9 }}
              transition={{ type: "spring", stiffness: 380, damping: 24 }}
            >
              {testing ? (
                <>
                  <JellyGlassButton className="speedtest-pill" disabled>
                    <LoaderCircle size={12} className="spin" />
                    <span>
                      Testing… {formatSpeedValue(testBps, speedUnit)} {unitLabel}
                    </span>
                  </JellyGlassButton>
                  <JellyGlassButton
                    variant="circle"
                    className="speedtest-cancel-btn"
                    aria-label="Cancel speed test"
                    onClick={onCancelSpeedTest}
                  >
                    <X size={12} />
                  </JellyGlassButton>
                </>
              ) : (
                (testResultAvg !== null || testResultPeak !== null) && (
                  <motion.div
                    className="speedtest-result-chip"
                    title={
                      testResultPeak !== null
                        ? `Sustained Avg: ${formatSpeedValue(testResultAvg ?? testResultPeak, speedUnit)} ${unitLabel} · Peak: ${formatSpeedValue(testResultPeak, speedUnit)} ${unitLabel}`
                        : undefined
                    }
                    initial={{ scale: 0.92, opacity: 0 }}
                    animate={{ scale: 1, opacity: 1 }}
                    exit={{ scale: 0.95, opacity: 0 }}
                  >
                    <Gauge size={12} />
                    Avg{" "}
                    {formatSpeedValue(
                      testResultAvg ?? testResultPeak ?? 0,
                      speedUnit,
                    )}{" "}
                    {unitLabel}
                  </motion.div>
                )
              )}
            </motion.div>
          )}
        </AnimatePresence>

        <JellyGlassButton
          className={"telemetry-ping-btn" + (pingOn ? " is-active" : "")}
          aria-pressed={pingOn}
          title={pingTitle}
          onClick={onTogglePing}
        >
          <span className={`telemetry-ping-dot is-${pingTone}`} />
          <Activity size={12} />
          <span>
            {pingOn
              ? lastPingMs !== null
                ? `${lastPingMs} ms`
                : "Ping…"
              : "Ping"}
          </span>
        </JellyGlassButton>
      </div>

      {/* Left Column: Live Aggregate Rate + Roomy Jelly Liquid Glass Stat Pills */}
      <div className="sf2d-left">
        <div className="sf2d-rate-block">
          <div className="hero-rate">
            <small>
              <Radio size={12} /> Aggregate bandwidth
            </small>
            <button
              type="button"
              className="hero-rate-toggle"
              onClick={onToggleSpeedUnit}
              title={
                speedUnit === "mbps"
                  ? "Showing Megabits/s (Mbps) — click for Megabytes/s (MB/s)"
                  : "Showing Megabytes/s (MB/s) — click for Megabits/s (Mbps)"
              }
            >
              <strong>
                {formatSpeedValue(effectiveBps, speedUnit, {
                  zeroClamp: 0.05,
                })}{" "}
                <em>{unitLabel}</em>
              </strong>
            </button>
          </div>
        </div>

        <div className="sf2d-pills">
          <JellyGlassButton
            id="sf2dPeakBtn"
            className="sf2d-stat-pill"
            title="Click to reset session peak"
            onClick={onResetSessionPeak}
          >
            <span className="sf2d-pill-k">Peak</span>
            <span className="sf2d-pill-v">
              {formatSpeedValue(peakBps, speedUnit)} {unitLabel}
            </span>
          </JellyGlassButton>

          <div
            className="sf2d-stat-pill sf2d-avg-pill is-static"
            title="Trimmed sustained speed test / rolling average bandwidth"
          >
            <span className="sf2d-pill-k">Avg</span>
            <span className="sf2d-pill-v">
              {formatSpeedValue(displayedAvgBps, speedUnit)} {unitLabel}
            </span>
          </div>

          <JellyGlassButton
            id="sf2dCapBtn"
            className={
              "sf2d-stat-pill sf2d-pill-wide" +
              (capBps !== null ? " is-capped" : "")
            }
            disabled={!onSetCap}
            title={
              onSetCap
                ? "Click to cycle global speed cap"
                : "Speed cap unavailable"
            }
            onClick={handleCycleCap}
          >
            <span className="sf2d-pill-k">Speed Cap</span>
            <span className="sf2d-pill-v">
              {capBps !== null
                ? `${formatSpeedValue(capBps, speedUnit, { trimWhole: true })} ${unitLabel}`
                : "Unlimited"}
            </span>
          </JellyGlassButton>
        </div>
      </div>

      {/* Center-Right Equalizer Bay: 8 Fixed 24x104px Rainbow-Prism Bars */}
      <div className="sf2d-bay-wrap">
        <div className="sf2d-bay">
          <div id="sf2dBarsStage" className="sf2d-bars-stage">
            {capMbpsBit !== null && (
              <div
                id="sf2dCapLine"
                className="sf2d-cap-line"
                style={{ bottom: `${capBottomPx}px` }}
              >
                <span id="sf2dCapTag" className="sf2d-cap-tag">
                  {capTagLabel}
                </span>
              </div>
            )}

            {bars2D.map((v, i) => {
              const barMbps = v * 8;
              const pxH =
                barMbps <= 0.1
                  ? 6
                  : Math.max(
                      11,
                      Math.round(
                        clamp(barMbps / visualScaleMbps, 0, 1) * BAR_HEIGHT_2D,
                      ),
                    );
              const isLive = i === LIVE_IDX;
              const isSelected = selectedBar === i;
              const glowOpacity = isLive
                ? 0.45 + 0.45 * clamp(barMbps / visualScaleMbps, 0, 1)
                : 0.14 + 0.45 * clamp(barMbps / visualScaleMbps, 0, 1);

              return (
                <div
                  key={i}
                  ref={(el) => {
                    slotRefs.current[i] = el;
                  }}
                  className={
                    "sf2d-bar-slot" +
                    (isLive ? " is-live" : "") +
                    (isSelected ? " is-selected" : "")
                  }
                  tabIndex={0}
                  role="button"
                  aria-label={`Inspect bar ${i + 1}`}
                  aria-pressed={isSelected}
                  onClick={(e) => {
                    e.stopPropagation();
                    selectBar(selectedBar === i ? -1 : i);
                  }}
                  onKeyDown={(e) => {
                    if (e.key === "Enter" || e.key === " ") {
                      e.preventDefault();
                      e.stopPropagation();
                      selectBar(selectedBar === i ? -1 : i);
                    }
                  }}
                >
                  <div
                    ref={(el) => {
                      pillarRefs.current[i] = el;
                    }}
                    className="sf2d-bar-pillar"
                    style={{ height: `${pxH}px` }}
                  >
                    <AltitudeFill height={BAR_HEIGHT_2D} gradient={gradient} />
                  </div>
                  <div
                    className="sf2d-bar-glow"
                    style={{ opacity: glowOpacity }}
                  />
                </div>
              );
            })}
          </div>

          <div className="sf2d-axis-row">
            <span>-3.5s</span>
            <span>-1.8s</span>
            <span className="sf2d-axis-live">LIVE</span>
          </div>
        </div>

        {/* Centered Jelly Test Speed Button ONLY when idle (0 MB/s) */}
        {isIdleAtRest && (
          <div id="sf2dIdleTestWrap" className="sf2d-idle-test-wrap">
            <JellyGlassButton
              id="sf2dTestBtn"
              className="sf2d-jelly-test-btn"
              onClick={onStartSpeedTest}
            >
              <Zap size={13} />
              <span>Test Speed</span>
            </JellyGlassButton>
          </div>
        )}
      </div>

      {/* Floating Bar-Adjacent Translucent Liquid Glass Popover */}
      {snapshotFrozen && (
        <div
          id="sf2dSnapshot"
          className="sf2d-snapshot"
          role="dialog"
          aria-label="Bar telemetry snapshot"
          style={{ left: `${popoverPos.left}px`, top: `${popoverPos.top}px` }}
          onClick={(e) => e.stopPropagation()}
        >
          <div className="snap-hero">
            <span className="snap-speed">
              {formatSpeedValue(snapshotFrozen.mbps * 1e6, speedUnit)}{" "}
              {unitLabel}
            </span>
            {snapStatusLabel && <span className={`snap-badge ${snapshotFrozen.testing ? "is-green" : "is-cap"}`}>
              {snapStatusLabel}
            </span>}
            <button
              id="snapCloseBtn"
              type="button"
              className="snap-close"
              aria-label="Close snapshot"
              onClick={(e) => {
                e.stopPropagation();
                selectBar(-1);
              }}
            >
              &times;
            </button>
          </div>

          <div className="snap-metrics">
            <div>
              <span>Captured</span>
              <b>
                {snapshotFrozen.offsetSec === 0
                  ? `LIVE · #${snapshotFrozen.barNum}`
                  : `-${snapshotFrozen.offsetSec.toFixed(1)}s · #${snapshotFrozen.barNum}`}
              </b>
            </div>
            <div>
              <span>Latency</span>
              <b
                className={
                  snapLatRounded > 90
                    ? "snap-lat-bad"
                    : snapLatRounded > 45
                      ? "snap-lat-warn"
                      : "snap-lat-good"
                }
              >
                {snapshotFrozen?.ping == null ? "—" : `${snapLatRounded} ms`}
              </b>
            </div>
            <div>
              <span>Of Peak</span>
              <b>{snapshotFrozen.pctPeak}%</b>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
