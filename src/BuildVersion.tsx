import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { RefreshCw } from "lucide-react";
import packageJson from "../package.json";
import { LATEST_RELEASE_URL } from "./constants";
import { desktop } from "./platform";

type Release = {
  current_version: string;
  latest_version: string | null;
  update_available: boolean;
  release_url: string;
  error: string | null;
};
type Feedback = { text: string; detail?: string };
type Preview = "up_to_date" | "available" | "required";
declare global {
  interface Window {
    __previewUpdateState?: (state: Preview | null) => void;
  }
}

export function BuildVersion() {
  const [version, setVersion] = useState<string | null>(desktop ? null : packageJson.version);
  const [update, setUpdate] = useState<Release | null>(null);
  const [simulateUpdate, setSimulateUpdate] = useState(false);
  const [checking, setChecking] = useState(false);
  const [feedback, setFeedback] = useState<Feedback | null>(null);
  const runCheck = useRef<() => void>(() => {});
  const announce = useRef<(message: Feedback) => void>(() => {});

  useEffect(() => {
    let mounted = true;
    let inFlight: Promise<Release> | null = null;
    let manualPending = false;
    let feedbackTimer: number | undefined;
    let spinTimer: number | undefined;
    const turnMs = 650;

    announce.current = message => {
      if (!mounted) return;
      window.clearTimeout(feedbackTimer);
      setFeedback(message);
      feedbackTimer = window.setTimeout(() => setFeedback(null), 2500);
    };

    const check = async (manual: boolean) => {
      if (manualPending || (!manual && inFlight)) return;
      const started = performance.now();
      let outcome: Feedback | undefined;
      if (manual) {
        manualPending = true;
        window.clearTimeout(feedbackTimer);
        setChecking(true);
        setFeedback({ text: "Checking…" });
      }
      try {
        if (desktop) {
          inFlight ??= invoke<Release>("check_github_update").finally(() => { inFlight = null; });
          const result = await inFlight;
          if (!mounted) return;
          setVersion(result.current_version);
          if (result.error) outcome = { text: "Offline", detail: result.error };
          else {
            setUpdate(result.update_available ? result : null);
            if (!result.update_available) outcome = { text: "Up to date" };
          }
        } else {
          outcome = { text: "Offline", detail: "Release checks are available in the desktop app." };
        }
      } catch (error) {
        outcome = { text: "Offline", detail: String(error) };
      } finally {
        if (manual && mounted) {
          const elapsed = performance.now() - started;
          // End on a full turn so the arrow returns to its resting position.
          spinTimer = window.setTimeout(() => {
            manualPending = false;
            setChecking(false);
            if (outcome) announce.current(outcome);
            else setFeedback(null);
          }, Math.max(1, Math.ceil(elapsed / turnMs)) * turnMs - elapsed);
        }
      }
    };

    const manualCheck = () => { void check(true); };
    runCheck.current = manualCheck;
    window.addEventListener("signalfield:check-updates", manualCheck);
    const preview = (state: Preview | null) => setSimulateUpdate(state === "available" || state === "required");
    window.__previewUpdateState = preview;

    if (desktop) {
      void invoke<string>("installed_version").then(current => {
        if (mounted) setVersion(current);
      }).catch(() => {});
    }
    const startup = desktop ? window.setTimeout(() => { void check(false); }, 2000) : undefined;
    const interval = desktop ? window.setInterval(() => { void check(false); }, 6 * 60 * 60 * 1000) : undefined;
    return () => {
      mounted = false;
      window.clearTimeout(startup);
      window.clearInterval(interval);
      window.clearTimeout(feedbackTimer);
      window.clearTimeout(spinTimer);
      window.removeEventListener("signalfield:check-updates", manualCheck);
      if (window.__previewUpdateState === preview) delete window.__previewUpdateState;
    };
  }, []);

  const previewVersion = version?.replace(/^(\d+\.\d+\.)(\d+).*$/, (_, prefix, patch) =>
    prefix + (Number(patch) + 1),
  );
  const latest = update?.latest_version ?? (simulateUpdate ? previewVersion : null);
  const tag = latest && (/^[vV]/.test(latest) ? latest : `v${latest}`);

  function openRelease() {
    const url =
      update?.update_available && update.release_url
        ? update.release_url
        : LATEST_RELEASE_URL;
    if (desktop) {
      void invoke("open_release_url", { url }).catch(error => {
        announce.current({ text: "Could not open release", detail: String(error) });
      });
    } else {
      window.open(url, "_blank", "noopener,noreferrer");
    }
  }

  return (
    <div className="build-version-wrap">
      <span className="build-version-status" title={feedback?.detail} role="status">
        {feedback?.text}
      </span>
      <button
        type="button"
        className={`build-version-reload${checking ? " is-spinning" : ""}`}
        aria-label="Check for SignalField updates"
        aria-disabled={checking}
        title={feedback?.detail ?? "Check for SignalField updates"}
        onClick={() => runCheck.current()}
      >
        <RefreshCw size={12} strokeWidth={2.2} aria-hidden="true" />
      </button>
      {tag ? (
        <button
          type="button"
          className="build-version is-update"
          onClick={openRelease}
          title={`Open SignalField ${tag} release page`}
        >
          Update Available • {tag}
        </button>
      ) : (
        <button
          type="button"
          className="build-version"
          onClick={openRelease}
          title="Open latest release on GitHub"
        >
          {version ? `SignalField v${version}` : "SignalField"}
        </button>
      )}
    </div>
  );
}
