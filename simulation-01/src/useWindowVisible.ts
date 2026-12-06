import { useSyncExternalStore } from "react";

function subscribe(change: () => void) {
  document.addEventListener("visibilitychange", change);
  return () => document.removeEventListener("visibilitychange", change);
}
function subscribeForeground(change: () => void) {
  window.addEventListener("focus", change);
  window.addEventListener("blur", change);
  const unsubscribe = subscribe(change);
  return () => {
    window.removeEventListener("focus", change);
    window.removeEventListener("blur", change);
    unsubscribe();
  };
}
export function useWindowForeground() {
  return useSyncExternalStore(subscribeForeground, () => !document.hidden && document.hasFocus());
}
export function useWindowVisible() {
  return useSyncExternalStore(subscribe, () => !document.hidden);
}
