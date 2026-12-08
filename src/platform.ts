import { invoke, isTauri } from "@tauri-apps/api/core";
import { getCurrentWindow, LogicalSize } from "@tauri-apps/api/window";

export const desktop = isTauri();
export const isMac =
  typeof navigator !== "undefined" &&
  /Mac|iPod|iPhone|iPad/i.test(navigator.platform || navigator.userAgent);

export function fitPopupHeight(
  root: HTMLElement,
  width: number,
  onError: (error: string) => void,
  options?: { recenter?: boolean; onFirstFit?: () => void },
) {
  if (!desktop) return;
  const win = getCurrentWindow();
  let height = 0;
  let stopped = false;
  let resizing = false;
  let firstReported = false;
  const finishFirst = () => {
    if (firstReported || stopped) return;
    firstReported = true;
    options?.onFirstFit?.();
  };
  const resize = async () => {
    if (stopped || resizing) return;
    const next = Math.ceil(Math.max(root.scrollHeight + root.offsetHeight - root.clientHeight, root.getBoundingClientRect().height));
    if (!next || next === height) {
      if (next && height === next) finishFirst();
      return;
    }
    resizing = true;
    try {
      if (options?.recenter) {
        await invoke("fit_intake_window", { width, height: next });
      } else {
        await win.setSize(new LogicalSize(width, next));
      }
      height = next;
    } catch (error) {
      if (!stopped) onError(String(error));
      return;
    } finally {
      resizing = false;
    }
    finishFirst();
    void resize();
  };
  const observer = new ResizeObserver(() => void resize());
  observer.observe(root);
  void resize();
  return () => { stopped = true; observer.disconnect(); };
}
export type Overview = {
  transfers: number;
  usedBytes: number;
  database: string;
};
export function readOverview(): Promise<Overview> {
  return desktop
    ? invoke("overview")
    : Promise.resolve({
        transfers: 0,
        usedBytes: 0,
        database: "Browser preview",
      });
}

export function afterPaint(action: () => void) {
  let revealed = false;
  let frame = 0;
  function reveal() {
    if (revealed) return;
    revealed = true;
    action();
  }
  frame = requestAnimationFrame(() => {
    frame = requestAnimationFrame(reveal);
  });
  // Hidden native webviews can suspend animation frames even when visibilityState stays "visible".
  const hiddenFallback = window.setTimeout(reveal, 250);
  return () => {
    cancelAnimationFrame(frame);
    clearTimeout(hiddenFallback);
  };
}

export async function windowAction(
  action:
    | "setFocus"
    | "close"
    | "show"
    | "hide"
    | "minimize"
    | "toggleMaximize"
    | "startDragging",
) {
  if (!desktop) return;
  const win = getCurrentWindow();
  await win[action]();
}
