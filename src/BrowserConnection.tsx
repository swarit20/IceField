import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { Dialog } from "./Controls";
import { JellyGlassButton } from "./components/JellyGlassButton";
import { CHROME_WEB_STORE_URL } from "./constants";
import { Globe2 } from "lucide-react";

const browserLabels = {
  Chrome: "Google Chrome",
  Edge: "Microsoft Edge",
  Brave: "Brave",
  Firefox: "Mozilla Firefox",
  Zen: "Zen Browser",
  Opera: "Opera",
  Vivaldi: "Vivaldi",
  Unknown: "Unidentified browser",
};
type Browser = keyof typeof browserLabels;

export function BrowserConnection() {
  const [browsers, setBrowsers] = useState<Browser[]>([]);
  const connected = browsers.length > 0;
  const [open, setOpen] = useState(false);
  const [guide, setGuide] = useState(false);
  const [browser, setBrowser] = useState("Chrome");
  const mozilla = browser === "Firefox" || browser === "Zen";
  const pages: Record<string, string> = { Chrome: "chrome://extensions", Edge: "edge://extensions", Brave: "brave://extensions", Opera: "opera://extensions", Vivaldi: "vivaldi://extensions", Zen: "about:debugging#/runtime/this-firefox", Firefox: "about:debugging#/runtime/this-firefox" };
  const [error, setError] = useState("");
  const [statusNote, setStatusNote] = useState("");
  const [folderPath, setFolderPath] = useState("");
  const [busy, setBusy] = useState(false);
  const listed = CHROME_WEB_STORE_URL.startsWith("https://chromewebstore.google.com/detail/");
  useEffect(() => {
    let alive = true;
    const sync = () => {
      void invoke<Browser[]>("browser_connected")
        .then((value) => { if (alive) setBrowsers(value); })
        .catch(console.error);
    };
    const registration = listen<Browser[]>("browser-connection", ({ payload }) => {
      if (alive) setBrowsers(payload);
    });
    void registration.then(sync).catch(console.error);
    const onFocus = () => { if (!document.hidden) sync(); };
    window.addEventListener("focus", onFocus);
    document.addEventListener("visibilitychange", onFocus);
    return () => {
      alive = false;
      window.removeEventListener("focus", onFocus);
      document.removeEventListener("visibilitychange", onFocus);
      void registration.then(stop => stop()).catch(console.error);
    };
  }, []);

  async function copyText(text: string, message: string) {
    try {
      await navigator.clipboard.writeText(text);
      setStatusNote(message);
    } catch {
      setStatusNote(text);
    }
  }

  async function openExtension(storeUrl: string | null) {
    setBusy(true);
    setError("");
    try {
      const resolved = await invoke<string>("open_browser_extension", { storeUrl, firefox: mozilla });
      if (storeUrl) {
        setOpen(false);
      } else if (resolved) {
        setFolderPath(resolved);
        await copyText(resolved, mozilla ? "Select manifest.json in the opened folder." : "Folder path copied. Paste it into Load unpacked.");
      }
    } catch (reason) {
      setError(String(reason));
    } finally {
      setBusy(false);
    }
  }

  async function openExtensionsPage() {
    const page = pages[browser];
    setBusy(true);
    setError("");
    try {
      const copied = await navigator.clipboard.writeText(page).then(() => true, () => false);
      await invoke<string>("open_browser_extensions_page", { browser });
      setStatusNote(`Opened ${browser} ${copied ? "· address copied" : ""}.`);
    } catch {
      setStatusNote(`Enter ${page} in ${browser}'s address bar and press Enter.`);
    } finally {
      setBusy(false);
    }
  }

  return <>
    <JellyGlassButton className="extension-status" data-connected={connected} aria-haspopup="dialog" aria-expanded={open}
      title={connected ? "Browser extension active" : "Connect your browser"}
      onClick={() => { setError(""); setStatusNote(""); setGuide(false); setBrowser(browsers.find(b => b !== "Unknown") ?? "Chrome"); setOpen(true); }}>
      <i className="sf-switch-dot" aria-hidden="true" />{connected ? "Connected" : "Disconnected"}
    </JellyGlassButton>
    {open && <Dialog title={guide ? "Manual extension setup" : connected ? "Connected browsers" : "Connect browser?"} close={() => setOpen(false)} confirmation>
      {guide ? <section className="extension-guide">
        <label>Browser <select value={browser} onChange={e => { setBrowser(e.target.value); setStatusNote(""); }}>
          {Object.keys(pages).map(name => <option key={name}>{name}</option>)}
        </select></label>
        <ol>
          <li>
            Open <strong>{pages[browser]}</strong> in {browser}:
            <div className="extension-guide-inline">
              <JellyGlassButton disabled={busy} onClick={() => void openExtensionsPage()}>Open {browser} page</JellyGlassButton>
              <button type="button" className="textbtn" onClick={() => void copyText(pages[browser], `Copied ${pages[browser]} to clipboard.`)}>Copy URL</button>
            </div>
          </li>
          {mozilla ? <li>Choose <strong>Load Temporary Add-on…</strong> and select <strong>manifest.json</strong> inside the Firefox extension folder (Firefox requires reloading temporary add-ons after browser restart).</li>
            : <li>Enable <strong>Developer mode</strong> (top-right toggle), click <strong>Load unpacked</strong>, and select the <strong>browser-extension</strong> folder opened below.</li>}
          <li>Using portable ZIP? Double-click <strong>Register Browser Connection.cmd</strong> next to <strong>SignalField.exe</strong>, reload the extension, and check for the green <strong>Connected</strong> pill.</li>
        </ol>
        {folderPath && <p className="extension-guide-path">Folder: <code>{folderPath}</code></p>}
        {statusNote && <p className="extension-guide-note" role="status">{statusNote}</p>}
        {error && <p role="alert">{error}</p>}
      </section> : connected ? <ul className="connected-browsers">
        {browsers.map(browser => <li key={browser}><Globe2 size={17} aria-hidden="true" />
          <strong>{browserLabels[browser]}</strong><span><i />Connected</span>
        </li>)}
      </ul> : <p className="confirm-copy" role={error ? "alert" : undefined}>{error || "Install the Chrome extension to catch downloads automatically."}</p>}
      <div className="extension-actions">
        {guide ? <>
          <JellyGlassButton onClick={() => { setGuide(false); setError(""); setStatusNote(""); }}>Back</JellyGlassButton>
          <JellyGlassButton variant="primary" disabled={busy} onClick={() => void openExtension(null)}>Open extension folder</JellyGlassButton>
        </> : <>
        <JellyGlassButton type="button" className="offline-extension" onClick={() => { setStatusNote(""); setGuide(true); }}>Manual setup</JellyGlassButton>
        {connected ? <JellyGlassButton onClick={() => setOpen(false)}>Done</JellyGlassButton> : <>
          <JellyGlassButton onClick={() => setOpen(false)}>Cancel</JellyGlassButton>
          <JellyGlassButton variant="primary" disabled={!listed || busy} title={listed ? undefined : "Coming to the Chrome Web Store"}
            onClick={() => void openExtension(CHROME_WEB_STORE_URL)}>Get Extension</JellyGlassButton>
        </>}
        </>}
      </div>
    </Dialog>}
  </>;
}
