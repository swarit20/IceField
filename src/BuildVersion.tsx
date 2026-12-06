import { useEffect, useState } from "react";
import { getVersion } from "@tauri-apps/api/app";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import packageJson from "../package.json";
import { LATEST_RELEASE_URL } from "./constants";
import { desktop } from "./platform";

type UpdateState = "up_to_date" | "available" | "required";
type UpdateStatus = { state: UpdateState; version: string | null };

export type GithubUpdateStatus = {
  update_available: boolean;
  latest_version: string;
  release_url: string;
};

type BuildVersionProps = {
  simulateUpdate?: boolean;
  simulatedUpdate?: GithubUpdateStatus | null;
};

declare global {
  interface Window {
    __previewUpdateState?: (state: UpdateState | null) => void;
  }
}

export function BuildVersion({ simulateUpdate = false, simulatedUpdate = null }: BuildVersionProps) {
  const [version, setVersion] = useState<string>(packageJson.version);
  const [status, setStatus] = useState<UpdateStatus>({ state: "up_to_date", version: null });
  const [githubUpdate, setGithubUpdate] = useState<GithubUpdateStatus | null>(null);
  const [preview, setPreview] = useState<UpdateState | null>(null);
  useEffect(() => {
    const showPreview = (state: UpdateState | null) => {
      if (state === null || state === "up_to_date" || state === "available" || state === "required") {
        setPreview(state);
      }
    };
    window.__previewUpdateState = showPreview;
    let alive = true;
    let receivedManifest = false;
    const runGithubCheck = (force = false) => {
      if (!desktop) {
        console.info("[SignalField Update] Browser preview mode (version=" + packageJson.version + ")");
        return;
      }
      void invoke<GithubUpdateStatus>("check_github_update", { force })
        .then(value => {
          console.info("[SignalField Update]", value);
          if (alive && value) setGithubUpdate(value);
        })
        .catch(err => {
          console.warn("[SignalField Update] Check failed:", err);
        });
    };
    const onManualCheck = () => runGithubCheck(true);
    window.addEventListener("signalfield:check-updates", onManualCheck);

    const registration = desktop ? listen<UpdateStatus>("update-status", ({ payload }) => {
      receivedManifest = true;
      if (alive) {
        setStatus(payload);
      }
    }) : undefined;
    const githubRegistration = desktop ? listen<GithubUpdateStatus>("github-update-status", ({ payload }) => {
      console.info("[SignalField Update] Event:", payload);
      if (alive) {
        setGithubUpdate(payload);
      }
    }) : undefined;
    if (desktop) {
      void getVersion().then(value => { if (alive) setVersion(value); }).catch(() => {});
      void registration?.then(() => invoke<UpdateStatus>("update_status")).then(value => {
        if (alive && !receivedManifest && value) setStatus(value);
      }).catch(() => {});
      runGithubCheck(false);
    }
    return () => {
      alive = false;
      window.removeEventListener("signalfield:check-updates", onManualCheck);
      if (window.__previewUpdateState === showPreview) delete window.__previewUpdateState;
      void registration?.then(stop => stop()).catch(() => {});
      void githubRegistration?.then(stop => stop()).catch(() => {});
    };
  }, []);

  const simulatedActive = simulatedUpdate?.update_available
    ? simulatedUpdate
    : simulateUpdate
      ? { update_available: true, latest_version: "1.1.0", release_url: LATEST_RELEASE_URL }
      : null;
  const previewActive = preview && preview !== "up_to_date"
    ? { update_available: true, latest_version: "1.1.0", release_url: LATEST_RELEASE_URL }
    : null;
  const githubActive = githubUpdate?.update_available ? githubUpdate : null;
  const manifestActive = status.state !== "up_to_date" && status.version
    ? { update_available: true, latest_version: status.version, release_url: LATEST_RELEASE_URL }
    : null;
  const isUpdateAvailable = Boolean(githubActive || manifestActive || previewActive);
  const showCrimsonUpdate = isUpdateAvailable || Boolean(simulatedActive);
  const activeUpdate = simulatedActive ?? previewActive ?? githubActive ?? manifestActive;
  const releaseUrl = activeUpdate?.release_url || LATEST_RELEASE_URL;
  const latestVersion = activeUpdate?.latest_version || version;

  return (
    <a className={`build-version sf-version${showCrimsonUpdate ? " is-update" : ""}`}
      href={releaseUrl} target="_blank" rel="noopener noreferrer"
      onClick={event => {
        if (!desktop) return;
        event.preventDefault();
        event.stopPropagation();
        void invoke("open_challenge_page", { url: releaseUrl }).catch(() => {
          window.open(releaseUrl, "_blank", "noopener,noreferrer");
        });
      }}
      title={showCrimsonUpdate ? `Update available (v${latestVersion}) — View latest release on GitHub` : "View latest release on GitHub"}>
      {showCrimsonUpdate ? `Update Available • v${latestVersion}` : `SignalField v${version}`}
    </a>
  );
}
