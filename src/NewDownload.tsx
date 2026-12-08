import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { emitTo } from "@tauri-apps/api/event";
import { AnimatePresence, motion } from "framer-motion";
import {
  isYouTubeUrl,
  probeMediaUrl,
  shouldBypassMediaProbe,
  type YouTubeProbe,
} from "./youtube";
import {
  ArrowDownToLine,
  Check,
  ChevronRight,
  CopyPlus,
  FileWarning,
  FolderOpen,
  Globe2,
  Link2,
  LoaderCircle,
  PauseCircle,
  Play,
  Replace,
  X,
} from "lucide-react";
import { desktop, fitPopupHeight, windowAction } from "./platform";
import { type Desk, fmt, kind } from "./useDesk";
import { typeIcons } from "./Controls";
import { JellyGlassButton } from "./components/JellyGlassButton";
import { BatchPreview, pastedLinks, isBatchPaste, previewBatch, resolveBatchViaBrowser, startBatch, type BatchPlan } from "./BatchPreview";

type Info = { package_part?: [number, string] | null; name: string; size: number | null; resumable: boolean; can_split?: boolean };
type Collision = {
  target: string;
  target_id: number | null;
  stamp: string | null;
  orphan_stamp: string | null;
  resume_id: number | null;
  resume_path: string | null;
  existing: string;
  can_overwrite: boolean;
  numbered: string;
};
type Choice = `package:${number}` | "check" | "resume" | "number" | "overwrite";
type Result =
  | { kind: "duplicate"; collision: Collision }
  | { kind: "accepted"; id: number; started: boolean };
const types = ["Videos", "Archives", "Software", "Documents", "Audio"];
function displayPath(path: string) {
  return path.startsWith("\\\\?\\UNC\\")
    ? "\\\\" + path.slice(8)
    : path.startsWith("\\\\?\\")
      ? path.slice(4)
      : path;
}
function compactFolder(path: string) {
  const clean = displayPath(path).replace(/[\\/][^\\/]+$/, "");
  const parts = clean.split(/[\\/]/).filter(Boolean);
  return parts.length >= 2 ? parts.slice(-2).join("\\") : clean || path;
}
function numbered(name: string, n: number) {
  const dot = name.lastIndexOf(".");
  return dot > 0
    ? name.slice(0, dot) + " (" + n + ")" + name.slice(dot)
    : name + " (" + n + ")";
}
function demoConflict(
  d: Desk,
  url: string,
  name: string,
  folder: string,
  info: Info,
): Collision | null {
  const target = folder.replace(/[\\/]$/, "") + "/" + name;
  const at = d.data.items.find(
    (j) => j.destination_path.toLowerCase() === target.toLowerCase(),
  );
  const others = d.data.items.filter(
    (j) =>
      j.source_url === url ||
      j.display_name.toLowerCase() === name.toLowerCase(),
  );
  const first = at || others[0];
  if (!first) return null;
  const candidate = [...(at ? [at] : []), ...others].find(
    (j) =>
      j.status !== "completed" &&
      j.accepts_ranges &&
      j.total_bytes === info.size &&
      j.source_url === url,
  );
  const used = new Set(
    d.data.items.map((j) => j.destination_path.toLowerCase()),
  );
  let i = 1;
  while (used.has((folder + "/" + numbered(name, i)).toLowerCase())) i++;
  return {
    target,
    target_id: at?.id ?? null,
    resume_id: candidate?.id ?? null,
    resume_path: candidate?.destination_path ?? null,
    existing: first.destination_path,
    can_overwrite: !!at,
    numbered: numbered(name, i),
    stamp: null,
    orphan_stamp: null,
  };
}
export function NewDownload({
  d,
  initial = "",
  native = false,
  onYouTube,
  close,
}: {
  d: Desk;
  initial?: string;
  native?: boolean;
  onYouTube?: (url: string, probe?: YouTubeProbe) => void;
  close: () => void;
}) {
  const [url, setUrl] = useState(initial),
    [info, setInfo] = useState<Info | null>(null),
    [name, setName] = useState(""),
    [category, setCategory] = useState("Documents"),
    [folder, setFolder] = useState(""),
    [connections, setConnections] = useState(8);
  const [busy, working] = useState<"inspect" | "submit" | null>(null),
    [error, report] = useState(""),
    [dupe, review] = useState<Collision | null>(null),
    [queued, queue] = useState(false);
  const inner = useRef<HTMLDivElement>(null);
  const dialog = useRef<HTMLDialogElement>(null),
    generation = useRef(0),
    locked = useRef(false);
  const Icon = typeIcons[category] || ArrowDownToLine;
  const [fromBrowser, setFromBrowser] = useState(false);
  const [browserHeld, setBrowserHeld] = useState(false);
  const [browserSession, setBrowserSession] = useState(false);
  const [offeredName, setOfferedName] = useState("");
  const [sha256, setSha256] = useState("");
  const [batch, setBatch] = useState<BatchPlan | null>(null);
  const [spaceWarning, setSpaceWarning] = useState<string | null>(null);
  useEffect(() => {
    setSpaceWarning(null);
    if (!native || info?.size == null || !folder.trim() || dupe || batch) return;
    let current = true;
    const timer = window.setTimeout(() => {
      void invoke<string | null>("disk_space_warning", { folder: folder.trim(), bytes: info.size })
        .then(message => { if (current) setSpaceWarning(message); })
        .catch(() => { /* Submission repeats the native check. */ });
    }, 180);
    return () => { current = false; window.clearTimeout(timer); };
  }, [native, info, folder, dupe, batch]);
  const needsDigest = !!info?.can_split && !info.resumable;
  const digest = needsDigest ? sha256.trim() : "";
  const parallel = !!info?.resumable || /^[a-f0-9]{64}$/i.test(digest);
  const browserOffer = useRef(false);
  async function inspectBatch(text: string) {
    const serial = ++generation.current;
    setInfo(null);
    review(null);
    setBatch(null);
    report("");
    working("inspect");
    try {
      const plan = await previewBatch(text);
      if (serial === generation.current) setBatch(plan);
    } catch (error) {
      if (serial === generation.current) report(String(error));
    } finally {
      if (serial === generation.current) working(null);
    }
  }
  async function handoffYouTube(raw: string): Promise<boolean> {
    const clean = raw.trim();
    if (!isYouTubeUrl(clean)) return false;
    if (onYouTube) {
      onYouTube(clean);
      close();
      return true;
    }
    if (native && desktop && !fromBrowser) {
      try {
        await emitTo("main", "yt-open", clean);
        close();
        return true;
      } catch {
        return false;
      }
    }
    return false;
  }

  async function inspect(raw: string) {
    if (await handoffYouTube(raw)) return;
    const serial = ++generation.current;
    const link = raw.trim();
    setInfo(null);
    setSha256("");
    review(null);
    report("");
    working("inspect");
    try {
      const parsed = new URL(link);
      if (
        !["http:", "https:"].includes(parsed.protocol) ||
        parsed.username ||
        parsed.password
      )
        throw Error("Enter an HTTP or HTTPS file URL.");
      if (native && desktop && !fromBrowser && !shouldBypassMediaProbe(link)) {
        try {
          const outcome = await probeMediaUrl(link);
          if (serial !== generation.current) return;
          if (outcome.kind === "media") {
            if (onYouTube) {
              onYouTube(outcome.probe.url, outcome.probe);
              close();
              return;
            }
            await emitTo("main", "yt-open", JSON.stringify(outcome.probe));
            close();
            return;
          }
        } catch {
          // Non-YouTube probe errors fall back seamlessly to standard HTTP link inspection.
        }
      }
      const sample = d.data.items.find((j) => j.source_url === link);
      const meta: Info = native
        ? await invoke("inspect_link", { url: link })
        : {
            name: decodeURIComponent(
              parsed.pathname.split("/").pop() || "download",
            ),
            size: sample?.total_bytes ?? 1.8e9,
            resumable: sample?.accepts_ranges ?? true,
          };
      if (serial !== generation.current) return;
      setInfo(meta);
      setUrl(link);
      setName(meta.name);
      setCategory(kind(meta.name));
    } catch (e) {
      if (serial === generation.current) {
        report(String(e));
      }
    } finally {
      if (serial === generation.current) working(null);
    }
  }
  useEffect(() => {
    let live = true;
    const serial = generation.current;
    if (!native) dialog.current?.showModal();
    (async () => {
      try {
        const seed = native
          ? await invoke<{
              url: string;
              folder: string;
              browser?: boolean;
              held?: boolean;
              browser_session?: boolean;
              filename?: string;
            }>("intake_seed")
          : {
              url: initial,
              folder: "Downloads/SignalField",
              browser: false,
              held: false,
              browser_session: false,
              filename: "",
            };
        if (!live) return;
        browserOffer.current = !!seed.browser;
        setFromBrowser(!!seed.browser);
        setBrowserHeld(!!seed.browser && seed.held !== false);
        setBrowserSession(!!seed.browser_session);
        setOfferedName(seed.filename || "");
        setFolder(seed.folder);
        if (serial !== generation.current) return;
        setUrl(seed.url);
        if (seed.url.trim()) void inspect(seed.url);
      } catch (e) {
        if (live) report(String(e));
      }
    })();
    return () => {
      live = false;
      generation.current++;
    };
  }, []);
  useEffect(() => {
    if (!native || !inner.current) return;
    let shown = false;
    let timer: number | undefined;
    const reveal = () => {
      if (shown) return;
      shown = true;
      if (timer !== undefined) window.clearTimeout(timer);
      void invoke("present_intake_window")
        .then(() => invoke("browser_presented"))
        .catch((error) => report(String(error)));
    };
    timer = window.setTimeout(reveal, 350);
    const stop = fitPopupHeight(inner.current.parentElement ?? inner.current, 500, report, {
      recenter: true,
      onFirstFit: reveal,
    });
    return () => {
      shown = true;
      if (timer !== undefined) window.clearTimeout(timer);
      stop?.();
    };
  }, [native]);
  async function leave(cancel = true) {
    if (locked.current) return;
    locked.current = true;
    if (!cancel) working("submit");
    try {
      if (browserOffer.current)
        await invoke("finish_browser_intake", { cancel });
      close();
    } catch (e) {
      locked.current = false;
      working(null);
      report(String(e));
    }
  }
  useEffect(() => {
    if (!native) return;
    const key = (e: KeyboardEvent) => {
      if (e.key === "Escape") leave();
    };
    window.addEventListener("keydown", key);
    return () => window.removeEventListener("keydown", key);
  }, [native]);
  async function submit(choice: Choice, toQueue: boolean) {
    if (!info || locked.current) return;
    if (digest && !/^[a-f0-9]{64}$/i.test(digest)) {
      report("Enter the publisher’s 64-digit SHA-256 checksum or clear it to use one connection.");
      return;
    }
    if (
      !name.trim() ||
      !folder.trim() ||
      /[<>:"/\\|?*\u0000-\u001f]/.test(name) ||
      /[. ]$/.test(name)
    ) {
      report("Choose a valid filename and save folder.");
      return;
    }
    locked.current = true;
    report("");
    working("submit");
    queue(toQueue);
    try {
      if (native) {
        const result = await invoke<Result>("accept_intake", {
          request: {
            url,
            name,
            folder: folder.trim(),
            category,
            connections,
            queued: toQueue,
            size: info.size,
            sha256: digest || null,
          },
          choice,
          review: dupe,
        });
        if (result.kind === "duplicate") {
          review(result.collision);
          return;
        }
      } else {
        const found = demoConflict(d, url, name, folder, info);
        if (
          found &&
          (choice === "check" || JSON.stringify(found) !== JSON.stringify(dupe))
        ) {
          review(found);
          return;
        }
        if (choice === "resume" && found) {
          const job = d.data.items.find((j) => j.id === found.resume_id);
          if (!job) throw Error("This partial is unavailable.");
          await d.action(job, "resume");
          await d.hud(job.id);
        } else {
          const filename = choice === "number" && found ? found.numbered : name;
          await d.add(url, toQueue, connections, {
            name: filename,
            folder,
            category,
            size: info.size ?? 1.8e9,
            replace: choice === "overwrite" ? found?.target_id : null,
          });
        }
      }
      close();
    } catch (e) {
      report(String(e));
    } finally {
      locked.current = false;
      working(null);
    }
  }
  const header = (
    <div
      className="intake-head"
      onMouseDown={(e) => {
        if (
          native &&
          e.button === 0 &&
          !(e.target as Element).closest("button")
        )
          void windowAction("startDragging");
      }}
    >
      <span className="intake-mark">
        {dupe ? <CopyPlus size={18} /> : <ArrowDownToLine size={18} />}
      </span>
      <h2 id="intake-title">{batch ? "Add pasted links" : dupe ? "Duplicate download" : "New download"}</h2>
      <button
        className="iconbutton"
        aria-label="Close download popup"
        disabled={busy === "submit"}
        onClick={() => void leave()}
      >
        <X size={17} />
      </button>
    </div>
  );
  const body = (
    <>
      {header}
      <AnimatePresence mode="wait" initial={false}>
        {batch ? (
          <section key="batch" className="intake-content intake-batch-preview">
            <BatchPreview
              plan={batch}
              busy={!!busy}
              onCancel={() => { setBatch(null); report(""); }}
              onResolveViaBrowser={async options => {
                if (locked.current) return;
                locked.current = true;
                working("submit");
                report("");
                try {
                  await resolveBatchViaBrowser(options);
                  close();
                } catch (e) {
                  report(String(e));
                } finally {
                  locked.current = false;
                  working(null);
                }
              }}
              onStart={async options => {
              if (locked.current) return;
              locked.current = true;
              working("submit");
              report("");
              try {
                const warning = await startBatch(options);
                if (warning) {
                  setBatch(null);
                  report(warning);
                } else {
                  close();
                }
              } catch (e) {
                report(String(e));
              } finally {
                locked.current = false;
                working(null);
              }
            }} />
          </section>
        ) : dupe ? (
          <motion.section
            key="duplicate"
            className="intake-content"
            initial={{ opacity: 0, y: 5 }}
            animate={{ opacity: 1, y: 0 }}
          >
            <div className="duplicate-notice">
              <span className="duplicate-label">
                <FileWarning size={13} />
                <span>
                  {dupe.resume_id !== null
                    ? `Paused partial found in ${compactFolder(dupe.existing)}`
                    : dupe.can_overwrite
                      ? `Duplicate found in ${compactFolder(dupe.target)}`
                      : `Duplicate found in ${compactFolder(dupe.existing)}`}
                </span>
              </span>
              <strong className="duplicate-name" title={name}>
                {name}
              </strong>
              <small
                className="duplicate-folder"
                title={displayPath(dupe.can_overwrite ? dupe.target : dupe.existing)}
              >
                {dupe.resume_id !== null
                  ? "Partially downloaded file can be resumed"
                  : dupe.can_overwrite
                    ? "Existing file already saved here"
                    : "Existing item saved at another location"}
              </small>
            </div>
            <div className="choices">
              {dupe.resume_id !== null && (
                <JellyGlassButton
                  variant="primary"
                  disabled={busy === "submit"}
                  onClick={() => void submit("resume", queued)}
                  className="choice resume is-primary"
                >
                  <Play size={16} />
                  <span>
                    <strong>Resume existing download</strong>
                    <small title={displayPath(dupe.resume_path ?? "")}>
                      Continue saved partial without restarting
                    </small>
                  </span>
                  <ChevronRight size={15} />
                </JellyGlassButton>
              )}
              <JellyGlassButton
                variant={dupe.resume_id === null ? "primary" : "clear"}
                disabled={busy === "submit"}
                onClick={() => void submit("number", queued)}
                className={
                  "choice number" + (dupe.resume_id === null ? " is-primary" : "")
                }
              >
                <CopyPlus size={16} />
                <span>
                  <strong>Save with a number</strong>
                  <small title={dupe.numbered}>{dupe.numbered}</small>
                </span>
                <ChevronRight size={15} />
              </JellyGlassButton>
              {dupe.can_overwrite && (
                <JellyGlassButton
                  disabled={busy === "submit"}
                  onClick={() => void submit("overwrite", queued)}
                  className="choice overwrite"
                >
                  <Replace size={16} />
                  <span>
                    <strong>Overwrite existing file</strong>
                    <small title={displayPath(dupe.target)}>
                      {dupe.orphan_stamp
                        ? "Replace orphan file and start fresh"
                        : "Replace existing file and start fresh"}
                    </small>
                  </span>
                  <ChevronRight size={15} />
                </JellyGlassButton>
              )}
            </div>
            <div className="intake-actions">
              {browserHeld && (
                <JellyGlassButton
                  className="plain3"
                  disabled={busy === "submit"}
                  onClick={() => void leave(false)}
                >
                  Use browser
                </JellyGlassButton>
              )}
              <JellyGlassButton
                className="plain3"
                disabled={!!busy}
                onClick={() => void leave()}
              >
                Cancel
              </JellyGlassButton>
            </div>
          </motion.section>
        ) : (
          <motion.section
            key="form"
            className="intake-content"
            initial={{ opacity: 0 }}
            animate={{ opacity: 1 }}
          >
            {fromBrowser && !info && (offeredName || error) && (
              <strong className="offered-name" title={offeredName}>
                {offeredName || "Filename unavailable"}
              </strong>
            )}
            <form
              className="source-form"
              onSubmit={(e) => {
                e.preventDefault();
                void inspect(url);
              }}
            >
              <label htmlFor="intake-url">Source URL</label>
              <div>
                <Link2 size={15} />
                <input
                  readOnly={fromBrowser}
                  id="intake-url"
                  type="url"
                  required
                  value={url}
                  placeholder="https://example.com/file.zip"
                  disabled={busy === "submit"}
                  onPaste={(event) => {
                    const original = event.clipboardData.getData("text");
                    const text = pastedLinks(original);
                    if (isYouTubeUrl(text)) {
                      event.preventDefault();
                      void handoffYouTube(text);
                      return;
                    }
                    if (original !== text && !isBatchPaste(text)) {
                      event.preventDefault(); generation.current++; setInfo(null); setUrl(text); report(""); return;
                    }
                    if (native && !fromBrowser && !locked.current && isBatchPaste(text)) {
                      event.preventDefault();
                      void inspectBatch(text);
                    }
                  }}
                  onChange={(e) => {
                    generation.current++;
                    setUrl(e.target.value);
                    setInfo(null);
                    working(null);
                    report("");
                  }}
                />
                {!info && (
                  <JellyGlassButton
                    type="submit"
                    className="plain3"
                    disabled={!url.trim() || busy !== null}
                  >
                    {busy === "inspect" ? (
                      <LoaderCircle className="spin" size={14} />
                    ) : error ? (
                      "Retry"
                    ) : (
                      "Inspect link"
                    )}
                  </JellyGlassButton>
                )}
                {info && <Check size={15} />}
              </div>
            </form>
            {info && (
              <>
                <div className="intake-file">
                  <span className={"tile3 " + category}>
                    <Icon size={21} />
                  </span>
                  <div>
                    <strong>
                      {fmt(info.size)} <em>·</em> {category}
                    </strong>
                    <small>
                      <Globe2 size={11} />
                      {new URL(url).hostname}
                    </small>
                  </div>
                  <span className="resume-chip">
                    Resume {parallel ? "supported" : "unavailable"}
                  </span>
                </div>
                <label>
                  Filename
                  <input
                    value={name}
                    disabled={!!busy}
                    onChange={(e) => setName(e.target.value)}
                  />
                </label>
                <div className="intake-pair">
                  <label>
                    Category
                    <select
                      value={category}
                      onChange={(e) => setCategory(e.target.value)}
                    >
                      {types.map((t) => (
                        <option key={t}>{t}</option>
                      ))}
                    </select>
                  </label>
                  <label>
                    Connections
                    <select
                      value={parallel ? connections : 1}
                      disabled={!parallel}
                      onChange={(e) => setConnections(+e.target.value)}
                    >
                      {(parallel ? [4, 8, 16, 32, ...(native || (desktop && !d.demo) ? [-8, -16, -32] : [])] : [1]).map((n) => (
                        <option value={n} key={n}>{n<0?"Auto · up to "+(-n):n}</option>
                      ))}
                    </select>
                  </label>
                </div>
                {needsDigest && (
                  <label>
                    Publisher’s SHA-256 checksum
                    <input value={sha256} onChange={e=>setSha256(e.target.value)} spellCheck={false}
                      placeholder="Optional · 64 hex digits" />
                    <small>This server supports file offsets but gives no file version. A checksum enables parallel connections and verifies the finished file.</small>
                  </label>
                )}
                <label>
                  Save folder
                  <div className="folderline">
                    <input
                      aria-label="Save folder"
                      value={folder}
                      disabled={!!busy}
                      onChange={(e) => { setFolder(e.target.value); report(""); }}
                    />
                    {native && (
                      <button
                        type="button"
                        title="Browse folders"
                        aria-label="Browse folders"
                        onClick={async () => {
                          try {
                            const dir = await invoke<string | null>(
                              "pick_save_folder",
                            );
                            if (dir) {
                              setFolder(dir);
                              report("");
                              if (desktop) {
                                void invoke("set_default_save_folder", { folder: dir }).catch(() => {});
                              }
                            }
                          } catch (e) {
                            report(String(e));
                          }
                        }}
                      >
                        <FolderOpen size={15} />
                      </button>
                    )}
                  </div>
                </label>
              </>
            )}
            <div className="intake-actions">
              {error.includes("Browser verification required") && <JellyGlassButton onClick={()=>void invoke("open_challenge_page",{url}).catch(e=>report(String(e)))}>Open in browser (extension will capture)</JellyGlassButton>}
              {browserSession && !info && error && (
                <>
                  <JellyGlassButton variant="primary" disabled={!!busy} onClick={() => void inspect(url)}>Retry in SignalField</JellyGlassButton>
                  <JellyGlassButton disabled={!!busy} onClick={() => void leave(false)}>
                    <Globe2 size={14} /> Use browser downloader
                  </JellyGlassButton>
                </>
              )}
              {browserHeld && (
                <JellyGlassButton
                  className="plain3"
                  disabled={busy === "submit"}
                  onClick={() => void leave(false)}
                >
                  Use browser
                </JellyGlassButton>
              )}
              <JellyGlassButton
                className="plain3"
                disabled={busy === "submit"}
                onClick={() => void leave()}
              >
                Cancel
              </JellyGlassButton>
              {info && (
                <>
                  {info.package_part && <JellyGlassButton variant="primary" disabled={!!busy} title={info.package_part[1]} onClick={() => void submit(`package:${info.package_part![0]}`, true)}>Use for package</JellyGlassButton>}
                  <JellyGlassButton
                    className="plain3"
                    disabled={!!busy}
                    onClick={() => void submit("check", true)}
                  >
                    <PauseCircle size={13} />
                    Add to queue
                  </JellyGlassButton>
                  <JellyGlassButton
                    variant="primary"
                    className="primary3"
                    disabled={!!busy}
                    onClick={() => void submit("check", false)}
                  >
                    <ArrowDownToLine size={14} />
                    Start download
                  </JellyGlassButton>
                </>
              )}
            </div>
          </motion.section>
        )}
      </AnimatePresence>
      {!error && spaceWarning && !dupe && !batch && <p className="intake-error" role="status">{spaceWarning}</p>}
      {error && (
        <p className="intake-error" role="alert">
          {error}
          {browserHeld && !info && (
            <>
              {" "}
              Your browser download is paused. Retry here or choose Use browser
              to continue it there.
            </>
          )}
          {fromBrowser && !browserHeld && !browserSession && !info && (
            <>
              {" "}
              Retry to check the link again. To use your browser, cancel here
              and Alt-click the original link.
            </>
          )}
          {dupe && (
            <button
              onClick={() => {
                review(null);
                report("");
              }}
            >
              Edit details
            </button>
          )}
        </p>
      )}
    </>
  );
  return native ? (
    <section
      className="intake-panel glass"
      role="dialog"
      aria-labelledby="intake-title"
    >
      <div ref={inner}>{body}</div>
    </section>
  ) : (
    <dialog
      ref={dialog}
      className="intake-panel glass"
      aria-labelledby="intake-title"
      onCancel={(e) => {
        e.preventDefault();
        leave();
      }}
    >
      {body}
    </dialog>
  );
}
