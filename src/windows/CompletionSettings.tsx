import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { FolderOpen, LoaderCircle, ScanSearch, SlidersHorizontal } from "lucide-react";
import { JellyGlassButton } from "../components/JellyGlassButton";
import { windowAction } from "../platform";
import { WindowHeader } from "./CompletePopup";

type Settings = {
  close_hud: boolean;
  show_popup: boolean;
  auto_scan: boolean;
  chime: boolean;
  custom_exe: string;
  custom_args: string;
  threat_codes: string;
  vt_enabled: boolean;
};

type DetectedScanner = { name: string; path: string };

const downloadOptions = [
  ["close_hud", "Close the active download HUD"],
  ["show_popup", "Show the Download Complete popup"],
  ["auto_scan", "Automatically scan downloads (optional)"],
  ["chime", "Play completion chime"],
] as const;

export function CompletionSettings() {
  const [settings, setSettings] = useState<Settings | null>(null);
  const [args, setArgs] = useState("");
  const [codes, setCodes] = useState("1");
  const [apiKey, setApiKey] = useState("");
  const [forget, setForget] = useState(false);
  const [error, setError] = useState("");
  const [saving, setSaving] = useState(false);
  const [browsing, setBrowsing] = useState(false);
  const [detected, setDetected] = useState<DetectedScanner[]>([]);
  const [detecting, setDetecting] = useState(true);
  const [detectionError, setDetectionError] = useState(false);
  const [verifiedManual, setVerifiedManual] = useState(false);

  async function detect(manual = false) {
    setDetecting(true);
    setDetectionError(false);
    try {
      const [scanners] = await Promise.all([
        invoke<DetectedScanner[]>("detect_av_scanners"),
        manual ? new Promise((resolve) => setTimeout(resolve, 320)) : Promise.resolve(),
      ]);
      setDetected(scanners);
      if (manual) setVerifiedManual(true);
    } catch {
      setDetected([]);
      setDetectionError(true);
    } finally {
      setDetecting(false);
    }
  }

  useEffect(() => {
    void detect();
    invoke<Settings>("av_settings").then(value => {
      setSettings(value);
      setArgs(JSON.parse(value.custom_args).join("\n"));
      setCodes(JSON.parse(value.threat_codes).join(", "));
    }).catch(e => setError(String(e)));
  }, []);

  async function browse() {
    setBrowsing(true);
    setError("");
    try {
      const path = await invoke<string | null>("browse_av_scanner");
      if (path && path !== settings?.custom_exe) {
        setSettings(current => current && { ...current, custom_exe: path });
        setArgs("");
        setCodes("1");
      }
    } catch (e) {
      setError(String(e));
    } finally {
      setBrowsing(false);
    }
  }

  const close = () => void windowAction("close");
  const scannerPath = settings?.custom_exe.trim() ?? "";
  const scannerName = scannerPath.split(/[\\/]/).at(-1)?.toLowerCase();
  const builtIn = scannerName === "avp.com" || scannerName === "mpcmdrun.exe";
  const status = detecting
    ? "Looking for Kaspersky and Microsoft Defender…"
    : detectionError
      ? "Automatic detection is unavailable."
      : detected.length > 0
        ? `Detected ${detected.map(scanner => scanner.name).join(" and ")}${verifiedManual ? " · Verified just now." : "."}`
        : verifiedManual
          ? "No supported scanner was found · Checked just now."
          : "No supported scanner was found.";

  return <section className="result-glass settings-glass">
    <WindowHeader icon={<SlidersHorizontal size={19} />} close={close}>Completion settings</WindowHeader>
    <form className="result-body av-settings" onSubmit={async event => {
      event.preventDefault();
      if (!settings || saving || browsing) return;
      setSaving(true);
      setError("");
      try {
        const values = codes.split(",").filter(code => code.trim()).map(code => Number(code.trim()));
        if (values.some(code => !Number.isInteger(code) || code <= 0)) {
          throw Error("Enter positive exit codes separated by commas.");
        }
        await invoke("save_av_settings", {
          options: {
            ...settings,
            custom_args: JSON.stringify(args.split("\n").filter(arg => arg.length > 0)),
            threat_codes: JSON.stringify(values),
          },
          apiKey: forget ? "" : apiKey.trim() || null,
        });
        close();
      } catch (e) {
        setError(String(e));
      } finally {
        setSaving(false);
      }
    }}>
      {settings && <>
        <fieldset>
          <legend>After a download</legend>
          {downloadOptions.map(([key, label]) => <label className="av-switch" key={key}>
            {label}
            <input type="checkbox" checked={settings[key]} onChange={e => setSettings({ ...settings, [key]: e.target.checked })} />
          </label>)}
        </fieldset>
        <fieldset>
          <legend>Local antivirus</legend>
          <div className="av-detection">
            <small role="status" title={detected.map(scanner => scanner.path).join("\n")}>{status}</small>
            <JellyGlassButton type="button" disabled={detecting || saving} onClick={() => void detect(true)}>
              {detecting ? <LoaderCircle size={13} className="av-spin" /> : <ScanSearch size={13} />}
              {detecting ? "Detecting…" : "Detect again"}
            </JellyGlassButton>
          </div>
          <div className="av-scanner-picker">
            <label>Scanner executable
              <input value={settings.custom_exe} placeholder={detected[0] ? `Automatic · ${detected[0].name}` : "Path to a command-line scanner"}
                onChange={e => setSettings({ ...settings, custom_exe: e.target.value })} />
            </label>
            <JellyGlassButton type="button" disabled={browsing || saving} onClick={() => void browse()}><FolderOpen size={13} />{browsing ? "Choosing…" : "Browse…"}</JellyGlassButton>
          </div>
          {!scannerPath && !detecting && detected.length === 0 && <small>
            Choose <strong>Browse…</strong> and select your antivirus command-line scanner (.exe or .com), such as avp.com or MpCmdRun.exe.
          </small>}
          {scannerPath && <>
            <div className="av-links"><button type="button" onClick={() => setSettings({ ...settings, custom_exe: "" })}>Use automatic detection</button></div>
            <label>{builtIn ? "Custom arguments (optional)" : "Scanner arguments"}
              <textarea value={args} onChange={e => setArgs(e.target.value)} rows={2} />
            </label>
            <small>{builtIn ? "Leave arguments blank to use built-in settings." : "Enter one argument per line using the vendor’s scan instructions."} Use {"{file}"} for the file path.</small>
            {(!builtIn || args.trim()) && <label>Threat detection exit codes<input value={codes} onChange={e => setCodes(e.target.value)} /></label>}
          </>}
        </fieldset>
        <fieldset>
          <legend>VirusTotal</legend>
          <label>API key
            <input type="password" autoComplete="new-password" disabled={forget} value={apiKey}
              onChange={e => setApiKey(e.target.value)} placeholder={settings.vt_enabled ? "Saved in your system credential store" : "Optional"} />
          </label>
          <small>Looks up the file’s SHA-256. The file stays on your device.</small>
          {settings.vt_enabled && <label className="av-switch">Remove saved key<input type="checkbox" checked={forget} onChange={e => setForget(e.target.checked)} /></label>}
        </fieldset>
      </>}
      {error && <p className="result-error" role="alert">{error}</p>}
      <div className="result-actions">
        <button className="primary3" disabled={saving || browsing || !settings}>{saving ? "Saving…" : "Save settings"}</button>
        <button type="button" onClick={close}>Cancel</button>
      </div>
    </form>
  </section>;
}
