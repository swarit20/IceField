import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { AnimatePresence, LayoutGroup, motion } from "framer-motion";
import {
  AlertCircle,
  ArrowDownToLine,
  Film,
  FolderOpen,
  Music,
  RefreshCw,
  X,
  Youtube,
} from "lucide-react";
import { DropletLens } from "./DropletLens";
import { JellyGlassButton } from "./JellyGlassButton";
import { desktop } from "../platform";
import { fmt } from "../useDesk";
import {
  displaySiteLabel,
  enqueueYouTubeDownload,
  isYouTubeMusicUrl,
  isYouTubeUrl,
  probeMediaUrl,
  probeYouTubeMedia,
  type YouTubeProbe,
} from "../youtube";

type VideoFormat = "mp4" | "webm";
type AudioFormat = "mp3" | "m4a" | "opus" | "wav";

export type YouTubeDownloadModalProps = {
  url: string;
  sampleData?: YouTubeProbe | null;
  preloadedProbe?: YouTubeProbe | null;
  onClose: () => void;
  onFallbackToHttp?: (url: string) => Promise<void> | void;
  onQueued?: (downloadId: number) => void;
  onSimulateEnqueue?: (request: {
    url: string;
    title: string;
    format: string;
    mediaType: "video" | "audio";
    outputDir: string;
    estimatedBytes?: number;
  }) => Promise<void> | void;
};

export function YouTubeDownloadModal({
  url,
  sampleData = null,
  preloadedProbe = null,
  onClose,
  onFallbackToHttp,
  onQueued,
  onSimulateEnqueue,
}: YouTubeDownloadModalProps) {
  const initialProbe = sampleData ?? preloadedProbe;
  const dialogRef = useRef<HTMLDialogElement>(null);
  const requestIdRef = useRef(0);
  const [probe, setProbe] = useState<YouTubeProbe | null>(initialProbe);
  const [probing, setProbing] = useState(!initialProbe);
  const [probeError, setProbeError] = useState("");
  const [mediaType, setMediaType] = useState<"video" | "audio">(
    isYouTubeMusicUrl(url) ? "audio" : "video",
  );
  const [resolution, setResolution] = useState<number>(1080);
  const [videoFormat, setVideoFormat] = useState<VideoFormat>("mp4");
  const [audioFormat, setAudioFormat] = useState<AudioFormat>("mp3");
  const [outputDir, setOutputDir] = useState(
    initialProbe?.defaultOutputDir ?? "",
  );
  const [submitting, setSubmitting] = useState(false);
  const [submitError, setSubmitError] = useState("");
  const [modeAnimating, setModeAnimating] = useState(false);
  const [formatAnimating, setFormatAnimating] = useState(false);
  const modeAnimTimerRef = useRef<number>();
  const formatAnimTimerRef = useRef<number>();

  function selectMediaType(next: "video" | "audio") {
    if (next === mediaType) return;
    setMediaType(next);
    setModeAnimating(false);
    window.clearTimeout(modeAnimTimerRef.current);
    requestAnimationFrame(() => {
      setModeAnimating(true);
      modeAnimTimerRef.current = window.setTimeout(() => {
        setModeAnimating(false);
      }, 380);
    });
  }

  function selectVideoFormat(next: VideoFormat) {
    if (next === videoFormat) return;
    setVideoFormat(next);
    setFormatAnimating(false);
    window.clearTimeout(formatAnimTimerRef.current);
    requestAnimationFrame(() => {
      setFormatAnimating(true);
      formatAnimTimerRef.current = window.setTimeout(() => {
        setFormatAnimating(false);
      }, 380);
    });
  }

  useEffect(() => {
    return () => {
      window.clearTimeout(modeAnimTimerRef.current);
      window.clearTimeout(formatAnimTimerRef.current);
    };
  }, []);

  async function runProbe(targetUrl: string) {
    const seq = ++requestIdRef.current;
    setProbing(true);
    setProbeError("");
    setSubmitError("");
    try {
      let data: YouTubeProbe;
      if (isYouTubeUrl(targetUrl)) {
        data = await probeYouTubeMedia(targetUrl);
      } else {
        const outcome = await probeMediaUrl(targetUrl);
        if (seq !== requestIdRef.current) return;
        if (outcome.kind === "fallback") {
          onClose();
          await onFallbackToHttp?.(outcome.url);
          return;
        }
        data = outcome.probe;
      }
      if (seq !== requestIdRef.current) return;
      setProbe(data);
      setOutputDir(data.defaultOutputDir);
      const preferred =
        data.videoOptions.find((v) => v.height === 1080) ??
        data.videoOptions[0];
      if (preferred) setResolution(preferred.height);
    } catch (err) {
      if (seq !== requestIdRef.current) return;
      setProbeError(String(err));
    } finally {
      if (seq === requestIdRef.current) setProbing(false);
    }
  }

  useEffect(() => {
    const dialog = dialogRef.current;
    if (dialog && !dialog.open) {
      dialog.showModal();
    }
    setMediaType(isYouTubeMusicUrl(url) ? "audio" : "video");
    const seeded = sampleData ?? preloadedProbe;
    if (seeded) {
      setProbe(seeded);
      setOutputDir(seeded.defaultOutputDir);
      const preferred =
        seeded.videoOptions.find((v) => v.height === 1080) ??
        seeded.videoOptions[0];
      if (preferred) setResolution(preferred.height);
      setProbing(false);
      setProbeError("");
      setSubmitError("");
    } else {
      void runProbe(url);
    }
    return () => {
      requestIdRef.current++;
    };
  }, [url, sampleData, preloadedProbe]);

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        if (!submitting) onClose();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [submitting, onClose]);

  const selectedVideoOption =
    probe?.videoOptions.find((opt) => opt.height === resolution) ??
    probe?.videoOptions[0] ??
    null;
  const selectedAudioOption =
    probe?.audioOptions.find((opt) => opt.format === audioFormat) ??
    probe?.audioOptions[0] ??
    null;

  const estimatedBytes =
    mediaType === "video"
      ? videoFormat === "mp4"
        ? (selectedVideoOption?.mp4Bytes ?? null)
        : (selectedVideoOption?.webmBytes ?? null)
      : (selectedAudioOption?.estimatedBytes ?? null);

  async function handleBrowseFolder() {
    if (!desktop || submitting) return;
    try {
      const picked = await invoke<string | null>("pick_save_folder");
      if (picked) {
        setOutputDir(picked);
        setSubmitError("");
        void invoke("set_default_save_folder", { folder: picked }).catch(() => {});
      }
    } catch (err) {
      setSubmitError(String(err));
    }
  }

  async function handleStartDownload() {
    if (!probe || submitting) return;
    const cleanDir = outputDir.trim();
    if (!cleanDir) {
      setSubmitError("Choose a destination folder.");
      return;
    }
    setSubmitting(true);
    setSubmitError("");
    try {
      const chosenFormat = mediaType === "video" ? videoFormat : audioFormat;
      if ((sampleData || !desktop) && onSimulateEnqueue) {
        await onSimulateEnqueue({
          url: probe.url,
          title: probe.title,
          format: chosenFormat,
          mediaType,
          outputDir: cleanDir,
          estimatedBytes: estimatedBytes ?? undefined,
        });
        onClose();
        return;
      }
      const id = await enqueueYouTubeDownload({
        url: probe.url,
        mediaType,
        resolution:
          mediaType === "video"
            ? (selectedVideoOption?.height ?? resolution)
            : undefined,
        format: chosenFormat,
        outputDir: cleanDir,
        title: probe.title,
        selector: (mediaType === "audio" ? selectedAudioOption?.selector
          : videoFormat === "mp4" ? selectedVideoOption?.mp4Selector : selectedVideoOption?.webmSelector) ?? undefined,
        transferBytes: (mediaType === "audio" ? selectedAudioOption?.transferBytes : estimatedBytes) ?? undefined,
        estimatedBytes: estimatedBytes ?? undefined,
      });
      onQueued?.(id);
      onClose();
    } catch (err) {
      setSubmitError(String(err));
      setSubmitting(false);
    }
  }

  const isYoutubeSite = probe
    ? probe.isYoutube
    : (initialProbe?.isYoutube ?? isYouTubeUrl(url));
  const resolvedSiteName =
    probe?.siteName || (isYoutubeSite ? "YouTube" : displaySiteLabel(url));
  const modalTitle = isYoutubeSite
    ? "YouTube Media Download"
    : `${resolvedSiteName} Media Download`;

  return (
    <dialog
      ref={dialogRef}
      className="intake-panel glass lg-refract-bar yt-download-dialog"
      aria-labelledby="yt-modal-title"
      onCancel={(e) => {
        e.preventDefault();
        if (!submitting) onClose();
      }}
      onMouseDown={(e) => {
        if (e.target === dialogRef.current && !submitting) {
          onClose();
        }
      }}
    >
      <div className="yt-modal-shell">
        <header className="intake-head yt-modal-head">
          <span className="intake-mark" aria-hidden="true">
            {isYoutubeSite ? <Youtube size={17} /> : <Film size={17} />}
          </span>
          <div className="yt-head-copy">
            <h2 id="yt-modal-title">{modalTitle}</h2>
            <p title={url}>{url}</p>
          </div>
          {sampleData && <span className="resume-chip">Simulation</span>}
          <button
            type="button"
            className="iconbutton"
            aria-label={`Close ${resolvedSiteName} downloader`}
            disabled={submitting}
            onClick={onClose}
          >
            <X size={17} />
          </button>
        </header>

        <AnimatePresence mode="wait" initial={false}>
          {probing ? (
            <motion.section
              key="probing"
              className="intake-content yt-probing-card"
              role="status"
              initial={{ opacity: 0 }}
              animate={{ opacity: 1 }}
              exit={{ opacity: 0 }}
              transition={{ duration: 0.14 }}
            >
              <div className="yt-shimmer-hero" aria-hidden="true">
                <div className="yt-shimmer-thumb yt-shimmer" />
                <div className="yt-shimmer-lines">
                  <div className="yt-shimmer yt-shimmer-title" />
                  <div className="yt-shimmer yt-shimmer-sub" />
                  <div className="yt-shimmer yt-shimmer-badge" />
                </div>
              </div>
              <div className="yt-shimmer-pills" aria-hidden="true">
                <span className="yt-shimmer" />
                <span className="yt-shimmer" />
                <span className="yt-shimmer" />
                <span className="yt-shimmer" />
              </div>
              <p className="yt-probing-caption">
                Inspecting {resolvedSiteName} formats &amp; bitrates with yt-dlp…
              </p>
            </motion.section>
          ) : probeError ? (
            <motion.section
              key="error"
              className="intake-content"
              role="alert"
              initial={{ opacity: 0 }}
              animate={{ opacity: 1 }}
              transition={{ duration: 0.14 }}
            >
              <div className="errline yt-error-banner">
                <AlertCircle size={17} />
                <div>
                  <strong>Could not inspect {resolvedSiteName} media</strong>
                  <p>{probeError}</p>
                </div>
              </div>
              <div className="intake-actions">
                <JellyGlassButton className="plain3" onClick={onClose}>
                  Cancel
                </JellyGlassButton>
                <JellyGlassButton
                  variant="primary"
                  className="primary3"
                  onClick={() => void runProbe(url)}
                >
                  <RefreshCw size={13} />
                  Retry probe
                </JellyGlassButton>
              </div>
            </motion.section>
          ) : (
            probe && (
              <section className="intake-content yt-content">
                <div className="intake-file yt-media-card">
                  <div className="yt-thumb">
                    {probe.thumbnailDataUrl ? (
                      <img src={probe.thumbnailDataUrl} alt="" />
                    ) : (
                      <div className="yt-thumb-fallback" aria-hidden="true">
                        {mediaType === "audio" ? (
                          <Music size={24} />
                        ) : (
                          <Film size={24} />
                        )}
                      </div>
                    )}
                    <span className="yt-duration">{probe.durationText}</span>
                  </div>
                  <div className="yt-media-meta">
                    <strong className="yt-media-title" title={probe.title}>
                      {probe.title}
                    </strong>
                    {probe.uploader && (
                      <small className="yt-media-uploader">
                        {probe.uploader}
                      </small>
                    )}
                    <span className="resume-chip yt-size-badge">
                      Est. size: {estimatedBytes ? fmt(estimatedBytes) : "Auto"}
                    </span>
                  </div>
                </div>

                <div
                  role="tablist"
                  aria-label="Download mode"
                  className="yt-droplet-bar"
                  data-mode={mediaType}
                >
                  <span
                    aria-hidden="true"
                    className={
                      "yt-mode-thumb droplet-lens lg-refract-droplet rail-active-pill yt-active-pill" +
                      (modeAnimating ? " is-gliding" : "")
                    }
                  />
                  {(
                    [
                      { id: "video", label: "Video", Icon: Film },
                      { id: "audio", label: "Audio Only", Icon: Music },
                    ] as const
                  ).map(({ id, label, Icon }) => {
                    const active = mediaType === id;
                    return (
                      <button
                        key={id}
                        type="button"
                        role="tab"
                        aria-selected={active}
                        disabled={submitting}
                        className={
                          "yt-droplet-btn yt-mode-btn" +
                          (active ? " chosen" : "")
                        }
                        onClick={() => selectMediaType(id)}
                      >
                        <Icon size={14} />
                        <span>{label}</span>
                      </button>
                    );
                  })}
                </div>

                {mediaType === "video" ? (
                  <>
                    <div className="yt-section">
                      <div className="yt-section-head">
                        <span>Resolution</span>
                        <small>Best combined video + audio</small>
                      </div>
                      <LayoutGroup id="yt-res-group">
                        <div className="yt-pill-grid yt-res-grid">
                          {probe.videoOptions.map((opt) => {
                            const active =
                              (selectedVideoOption?.height ?? resolution) ===
                              opt.height;
                            const sizeForOpt =
                              videoFormat === "mp4"
                                ? opt.mp4Bytes
                                : opt.webmBytes;
                            return (
                              <button
                                key={opt.height}
                                type="button"
                                disabled={submitting}
                                aria-pressed={active}
                                className={
                                  "yt-droplet-btn yt-option-btn yt-res-btn" +
                                  (active ? " chosen" : "")
                                }
                                onClick={() => setResolution(opt.height)}
                              >
                                {active && (
                                  <DropletLens
                                    layoutId="yt-res-droplet"
                                    className="rail-active-pill yt-active-pill"
                                  />
                                )}
                                <span className="yt-pill-copy">
                                  <strong>{opt.label}</strong>
                                  <small>
                                    {sizeForOpt ? fmt(sizeForOpt) : "Auto"}
                                  </small>
                                </span>
                              </button>
                            );
                          })}
                        </div>
                      </LayoutGroup>
                    </div>

                    <div className="yt-section">
                      <div className="yt-section-head">
                        <span>Format</span>
                      </div>
                      <div
                        className="yt-format-grid"
                        data-format={videoFormat}
                      >
                        <span
                          aria-hidden="true"
                          className={
                            "yt-mode-thumb droplet-lens lg-refract-droplet rail-active-pill yt-active-pill" +
                            (formatAnimating ? " is-gliding" : "")
                          }
                        />
                        {(["mp4", "webm"] as const).map((ext) => {
                          const active = videoFormat === ext;
                          const bytesForExt =
                            ext === "mp4"
                              ? selectedVideoOption?.mp4Bytes
                              : selectedVideoOption?.webmBytes;
                          return (
                            <button
                              key={ext}
                              type="button"
                              disabled={submitting}
                              aria-pressed={active}
                              className={
                                "yt-droplet-btn yt-option-btn yt-mode-btn" +
                                (active ? " chosen" : "")
                              }
                              onClick={() => selectVideoFormat(ext)}
                            >
                              <span className="yt-pill-copy">
                                <strong>
                                  {ext === "mp4" ? "MP4" : "WebM"}
                                </strong>
                                <small>
                                  {bytesForExt
                                    ? fmt(bytesForExt)
                                    : "Best mux"}
                                </small>
                              </span>
                            </button>
                          );
                        })}
                      </div>
                    </div>
                  </>
                ) : (
                  <div className="yt-section">
                    <div className="yt-section-head">
                      <span>Audio Format</span>
                      <small>Extracted via ffmpeg</small>
                    </div>
                    <LayoutGroup id="yt-afmt-group">
                      <div className="yt-pill-grid yt-audio-grid">
                        {probe.audioOptions.map((opt) => {
                          const active = audioFormat === opt.format;
                          return (
                            <button
                              key={opt.format}
                              type="button"
                              disabled={submitting}
                              aria-pressed={active}
                              className={
                                "yt-droplet-btn yt-option-btn" +
                                (active ? " chosen" : "")
                              }
                              onClick={() => setAudioFormat(opt.format)}
                            >
                              {active && (
                                <DropletLens
                                  layoutId="yt-afmt-droplet"
                                  className="rail-active-pill yt-active-pill"
                                />
                              )}
                              <span className="yt-pill-copy">
                                <strong>{opt.label}</strong>
                                <small>
                                  {opt.quality}
                                  {opt.estimatedBytes
                                    ? ` · ${fmt(opt.estimatedBytes)}`
                                    : ""}
                                </small>
                              </span>
                            </button>
                          );
                        })}
                      </div>
                    </LayoutGroup>
                  </div>
                )}

                <label>
                  Save folder
                  <div className="folderline">
                    <input
                      aria-label="Output folder"
                      value={outputDir}
                      disabled={submitting}
                      onChange={(e) => {
                        setOutputDir(e.target.value);
                        setSubmitError("");
                      }}
                    />
                    {desktop && (
                      <JellyGlassButton
                        title="Browse folders"
                        aria-label="Browse folders"
                        disabled={submitting}
                        className="plain3 yt-browse-pill"
                        onClick={() => void handleBrowseFolder()}
                      >
                        <FolderOpen size={14} />
                      </JellyGlassButton>
                    )}
                  </div>
                </label>

                {submitError && (
                  <p className="intake-error yt-submit-error" role="alert">
                    {submitError}
                  </p>
                )}

                <div className="intake-actions yt-footer-actions">
                  <span className="yt-total-readout">
                    Estimated:{" "}
                    <strong>
                      {estimatedBytes ? fmt(estimatedBytes) : "Auto"}
                    </strong>
                  </span>
                  <JellyGlassButton
                    className="plain3"
                    disabled={submitting}
                    onClick={onClose}
                  >
                    Cancel
                  </JellyGlassButton>
                  <JellyGlassButton
                    variant="primary"
                    className="primary3"
                    disabled={submitting}
                    onClick={() => void handleStartDownload()}
                  >
                    <ArrowDownToLine size={14} />
                    {submitting ? "Starting…" : "Download"}
                  </JellyGlassButton>
                </div>
              </section>
            )
          )}
        </AnimatePresence>
      </div>
    </dialog>
  );
}
