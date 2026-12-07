import { useWindowForeground } from "./useWindowVisible";
import { lazy, Suspense, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { desktop } from "./platform";
import type {
  BandwidthWaveProps,
  SharedTelemetryProps,
  SpeedTestTick,
} from "./components/SignalField";
import { SPEED_TEST_MS } from "./components/fieldSettings";
import { SignalField2D } from "./components/SignalField2D";

try {
  localStorage.removeItem("signalfield_graph_lab");
} catch {
  // Ignore storage restrictions
}

const SignalField3D = lazy(() => import("./components/SignalField").then(m => ({ default: m.SignalField3D })));

export {
  type SignalFieldMode,
  type BandwidthWaveProps,
} from "./components/SignalField";

/**
 * Hero telemetry controller — cleanly unmounts 3D <canvas> & rAF in 2D mode
 * while sharing Ping, Speed Test, Speed Cap, and Session Peak state.
 */
type SpeedReport = { download_bytes: number; upload_bytes: number; probe_bytes: number; download_bps: number; upload_bps: number | null; latency_ms: number | null; server: string };

export function BandwidthWave({
  active,
  rateBps = 0,
  samples = [],
  mode = "3d",
  compact = false,
  capBps = null,
  onSetCap,
  demoMode = false,
  onSpeedTestRate,
  onSpeedTestError,
  onSpeedTestSample,
  speedUnit = "mbps",
  onToggleSpeedUnit,
  meshTuning,
  children,
}: React.PropsWithChildren<BandwidthWaveProps>) {
  const visible = useWindowForeground();
  const [testing, setTesting] = useState(false);
  const [testBps, setTestBps] = useState(0);
  const [testAvgBps, setTestAvgBps] = useState(0);
  const [testResultPeak, setTestResultPeak] = useState<number | null>(null);
  const [testResultAvg, setTestResultAvg] = useState<number | null>(null);
  const testResultTimerRef = useRef<number>();
  const simTestIntervalRef = useRef<number>();
  const testSessionRef = useRef(0);
  const highestTestIdRef = useRef(0);
  const testPeakRef = useRef(0);
  const testAvgRef = useRef(0);
  const onSpeedTestSampleRef = useRef(onSpeedTestSample);
  onSpeedTestSampleRef.current = onSpeedTestSample;

  const [pingOn, setPingOn] = useState(false);
  const [lastPingMs, setLastPingMs] = useState<number | null>(null);
  const [pingTarget, setPingTarget] = useState("");
  const [sessionPeakBps, setSessionPeakBps] = useState(0);

  const effectiveActive = active || testing;
  const effectiveBps = testing ? testBps : active ? rateBps : 0;

  useEffect(() => {
    onSpeedTestRate?.(testing ? testBps : null);
  }, [testing, testBps, onSpeedTestRate]);

  useEffect(() => {
    if (effectiveBps > sessionPeakBps) {
      setSessionPeakBps(effectiveBps);
    }
  }, [effectiveBps, sessionPeakBps]);

  useEffect(() => {
    if (active) {
      window.clearTimeout(testResultTimerRef.current);
      setTestResultAvg(null);
      setTestResultPeak(null);
      setTestAvgBps(0);
    }
  }, [active]);

  // Dissolve the speed-test Peak pill 5 seconds after the speed test finishes
  // while keeping the frozen start-to-end Avg pill visible.
  useEffect(() => {
    window.clearTimeout(testResultTimerRef.current);
    if (!testing && testResultPeak !== null && testResultPeak > 0) {
      testResultTimerRef.current = window.setTimeout(() => {
        setTestResultPeak(null);
      }, 5000);
    }
    return () => {
      window.clearTimeout(testResultTimerRef.current);
    };
  }, [testing, testResultPeak]);

  useEffect(() => {
    if (!desktop || demoMode) return;
    let disposed = false;
    let unlisten: (() => void) | undefined;
    listen<SpeedTestTick>("speed-test-tick", (e) => {
      if (disposed || document.hidden || !document.hasFocus()) return;
      const tick = e.payload;
      if (typeof tick.test_id === "number") {
        if (tick.test_id < highestTestIdRef.current) return;
        highestTestIdRef.current = tick.test_id;
      }
      const liveBps =
        tick.bps > 0 || !tick.mbps ? tick.bps : (tick.mbps * 1_000_000) / 8;

      const tickPeak = tick.peak_bps > 0 ? tick.peak_bps : liveBps;
      if (tickPeak > testPeakRef.current) {
        testPeakRef.current = tickPeak;
      }
      const tickAvg = (tick.avg_bps ?? 0) > 0 ? tick.avg_bps! : liveBps;
      if (!tick.cancelled && tickAvg > 0) {
        testAvgRef.current = tickAvg;
        setTestAvgBps(tickAvg);
      }

      if (!tick.done) {
        setTestBps(liveBps);
        onSpeedTestSampleRef.current?.(liveBps);
      }
      if (tick.peak_bps > 0) {
        setSessionPeakBps((prev) => Math.max(prev, tick.peak_bps));
      }
      if (tick.done && !tick.cancelled) {
        setTestBps(0);
        if (testAvgRef.current > 0) {
          setTestResultAvg(testAvgRef.current);
        }
        if (testPeakRef.current > 0) {
          setTestResultPeak(testPeakRef.current);
          setSessionPeakBps((prev) => Math.max(prev, testPeakRef.current));
        }
        onSpeedTestSampleRef.current?.(null);
      }
    })
      .then((fn) => {
        if (disposed) fn();
        else unlisten = fn;
      })
      .catch(() => {});
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [demoMode]);

  function startSpeedTest() {
    if (testing || active || rateBps >= 50_000) return;
    const mySession = ++testSessionRef.current;
    onSpeedTestError?.("");
    testPeakRef.current = 0;
    testAvgRef.current = 0;
    setTestResultPeak(null);
    setTestResultAvg(null);
    setTestAvgBps(0);
    setTesting(true);
    setTestBps(0);
    onSpeedTestSampleRef.current?.(null);

    if (desktop && !demoMode) {
      void invoke<SpeedReport>("run_speed_test")
        .then((result) => {
          if (testSessionRef.current !== mySession) return;
          setTesting(false);
          setTestBps(0);
          onSpeedTestSampleRef.current?.(null);
          const finalAvg = result.download_bps > 0 ? result.download_bps : testAvgRef.current;
          const finalPeak = Math.max(testPeakRef.current, finalAvg);
          if (finalAvg > 0) {
            setTestAvgBps(finalAvg);
            setTestResultAvg(finalAvg);
          }
          if (finalPeak > 0) {
            setTestResultPeak(finalPeak);
            setSessionPeakBps((prev) => Math.max(prev, finalPeak));
          }
        })
        .catch((error) => {
          if (testSessionRef.current !== mySession) return;
          onSpeedTestError?.(`Speed test failed: ${String(error)}`);
          setTesting(false);
          setTestBps(0);
          onSpeedTestSampleRef.current?.(null);
        });
      return;
    }

    const started = performance.now();
    let localPeak = 0;
    const simSamples: Array<{ t: number; bps: number }> = [];
    window.clearInterval(simTestIntervalRef.current);
    simTestIntervalRef.current = window.setInterval(() => {
      const elapsed = performance.now() - started;
      if (elapsed >= SPEED_TEST_MS) {
        window.clearInterval(simTestIntervalRef.current);
        setTesting(false);
        setTestBps(0);
        onSpeedTestSampleRef.current?.(null);
        const valid = simSamples.filter((s) => s.bps > 0).map((s) => s.bps);
        const finalAvg =
          valid.length > 0
            ? valid.reduce((a, b) => a + b, 0) / valid.length
            : localPeak;
        setTestAvgBps(finalAvg);
        setTestResultAvg(finalAvg);
        setTestResultPeak(localPeak);
        setSessionPeakBps((prev) => Math.max(prev, localPeak));
        return;
      }
      const p = elapsed / SPEED_TEST_MS;
      const ramp = Math.sin(Math.min(1, p * 2.2) * (Math.PI / 2));
      const jitter = 0.91 + 0.12 * Math.sin(elapsed / 260);
      // ~16.5 Mbps (2.06 MB/s) cellular/broadband test curve
      const bps = Math.round(2.06e6 * ramp * jitter);
      localPeak = Math.max(localPeak, bps);
      simSamples.push({ t: elapsed, bps });
      const curAvg =
        simSamples.reduce((acc, s) => acc + s.bps, 0) / Math.max(1, simSamples.length);
      setTestBps(bps);
      setTestAvgBps(curAvg);
      setSessionPeakBps((prev) => Math.max(prev, bps));
      onSpeedTestSampleRef.current?.(bps);
    }, 250);
  }

  function cancelSpeedTest() {
    if (!testing) return;
    testSessionRef.current++;
    if (desktop && !demoMode) {
      void invoke("cancel_speed_test").catch(() => {});
    } else {
      window.clearInterval(simTestIntervalRef.current);
    }
    setTesting(false);
    setTestBps(0);
    setTestAvgBps(0);
    onSpeedTestSampleRef.current?.(null);
  }

  useEffect(() => {
    return () => window.clearInterval(simTestIntervalRef.current);
  }, []);

  useEffect(() => {
    if ((active || rateBps >= 50_000) && testing) {
      cancelSpeedTest();
    }
  }, [active, rateBps]);

  // Poll latency ONLY when Ping toggle is enabled
  useEffect(() => {
    if (compact || !pingOn || !visible) return;
    let alive = true;
    let timer: number | undefined;
    const poll = async () => {
      try {
        const [ms, target] =
          desktop && !demoMode
            ? await invoke<[number, string]>("measure_ping")
            : [22, "Demo server"] as const;
        if (alive) { setLastPingMs(ms); setPingTarget(target); }
      } catch {
        if (alive) { setLastPingMs(null); setPingTarget(""); }
      }
      if (alive) timer = window.setTimeout(poll, 1000);
    };
    void poll();
    return () => {
      alive = false;
      window.clearTimeout(timer);
    };
  }, [pingOn, compact, demoMode, visible]);

  const shared: SharedTelemetryProps = {
    active,
    rateBps,
    samples,
    compact,
    capBps,
    onSetCap,
    effectiveActive,
    effectiveBps,
    sessionPeakBps,
    onUpdateSessionPeak: (bps) =>
      setSessionPeakBps((prev) => Math.max(prev, bps)),
    onResetSessionPeak: () => {
      testPeakRef.current = effectiveBps;
      setSessionPeakBps(effectiveBps);
      setTestResultPeak(null);
    },
    pingOn,
    lastPingMs,
    pingTitle: pingOn && pingTarget ? `Your PC → ${pingTarget} · TCP connect, port 443`
      : "Test TCP latency from your PC to Cloudflare, with Google as fallback",
    onTogglePing: () => setPingOn((v) => !v),
    testing,
    testBps,
    testAvgBps,
    testResultPeak,
    testResultAvg,
    onStartSpeedTest: startSpeedTest,
    onCancelSpeedTest: cancelSpeedTest,
    speedUnit,
    onToggleSpeedUnit,
    meshTuning,
  };

  return (
    <section className={`telemetry glass mode-${mode}`}>
      <span className="wave-top-gloss" aria-hidden="true" />
      {mode === "2d" ? <SignalField2D {...shared} /> : <Suspense fallback={null}><SignalField3D {...shared} /></Suspense>}
      {children}
    </section>
  );
}

export const SignalField = BandwidthWave;
