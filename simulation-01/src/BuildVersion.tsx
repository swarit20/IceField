import { useEffect, useState } from "react";
import { getVersion } from "@tauri-apps/api/app";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { desktop } from "./platform";

const PROJECT_PAGE_URL = "https://www.google.com/";

type UpdateState = "up_to_date" | "available" | "required";
type UpdateStatus = { state: UpdateState; version: string | null };

declare global {
  interface Window {
    __previewUpdateState?: (state: UpdateState | null) => void;
  }
}

export function BuildVersion() {
  const [version, setVersion] = useState<string>();
  const [status, setStatus] = useState<UpdateStatus>({ state: "up_to_date", version: null });
  const [preview, setPreview] = useState<UpdateState | null>(null);
  useEffect(() => {
    const showPreview = (state: UpdateState | null) => {
      if (state === null || state === "up_to_date" || state === "available" || state === "required") {
        setPreview(state);
      }
    };
    window.__previewUpdateState = showPreview;
    let alive = true;
    let received = false;
    const registration = desktop ? listen<UpdateStatus>("update-status", ({ payload }) => {
      received = true;
      if (alive) {
        setStatus(payload);

      }
    }) : undefined;
    if (desktop) {
      void getVersion().then(value => { if (alive) setVersion(value); }).catch(() => {});
      void registration?.then(() => invoke<UpdateStatus>("update_status")).then(value => {
        if (alive && !received && value) setStatus(value);
      }).catch(() => {});
    }
    return () => {
      alive = false;
      if (window.__previewUpdateState === showPreview) delete window.__previewUpdateState;
      void registration?.then(stop => stop()).catch(() => {});
    };
  }, []);

  const updateAvailable = (preview ?? status.state) !== "up_to_date";
  return (
    <a className={`build-version sf-version${updateAvailable ? " is-update" : ""}`}
      href={PROJECT_PAGE_URL} target="_blank" rel="noopener noreferrer"
      title={updateAvailable ? "Update available · Open project page" : "Open project page"}>
      SignalField v{version ?? "0.1.19"}
    </a>
  );
}
