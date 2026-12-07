import { invoke } from "@tauri-apps/api/core";
import { desktop } from "./platform";

export type YouTubeVideoOption = {
  height: number;
  label: string;
  mp4Selector?: string | null;
  webmSelector?: string | null;
  mp4Bytes: number | null;
  webmBytes: number | null;
};

export type YouTubeAudioOption = {
  format: "mp3" | "m4a" | "opus" | "wav";
  label: string;
  quality: string;
  selector?: string | null;
  transferBytes?: number | null;
  estimatedBytes: number | null;
};

export type YouTubeProbe = {
  url: string;
  title: string;
  uploader: string | null;
  durationSeconds: number | null;
  durationText: string;
  thumbnailDataUrl: string | null;
  defaultOutputDir: string;
  isYoutube: boolean;
  siteName: string;
  siteDomain: string;
  videoOptions: YouTubeVideoOption[];
  audioOptions: YouTubeAudioOption[];
};

export type MediaProbeOutcome =
  | { kind: "media"; probe: YouTubeProbe }
  | { kind: "fallback"; url: string };

export type YouTubeDownloadRequest = {
  url: string;
  mediaType: "video" | "audio";
  resolution?: number;
  format: string;
  outputDir: string;
  title?: string;
  estimatedBytes?: number;
  transferBytes?: number;
  selector?: string;
};

const YOUTUBE_HOSTS = new Set([
  "youtube.com",
  "www.youtube.com",
  "m.youtube.com",
  "music.youtube.com",
]);

const SAMPLE_THUMB_SVG = encodeURIComponent(
  `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 640 360">
    <defs>
      <linearGradient id="bg" x1="0" y1="0" x2="1" y2="1">
        <stop offset="0%" stop-color="#0b3b5c"/>
        <stop offset="52%" stop-color="#14749c"/>
        <stop offset="100%" stop-color="#36b58f"/>
      </linearGradient>
      <radialGradient id="glow" cx="72%" cy="24%" r="55%">
        <stop offset="0%" stop-color="#9beeff" stop-opacity="0.72"/>
        <stop offset="100%" stop-color="#0b3b5c" stop-opacity="0"/>
      </radialGradient>
    </defs>
    <rect width="640" height="360" fill="url(#bg)"/>
    <rect width="640" height="360" fill="url(#glow)"/>
    <path d="M0 245 Q 160 190 320 238 T 640 206 L 640 360 L 0 360 Z" fill="rgba(255,255,255,0.14)"/>
    <path d="M0 280 Q 190 230 370 272 T 640 244 L 640 360 L 0 360 Z" fill="rgba(255,255,255,0.16)"/>
    <circle cx="320" cy="170" r="46" fill="rgba(255,255,255,0.22)" stroke="rgba(255,255,255,0.65)" stroke-width="2.5"/>
    <polygon points="308,148 346,170 308,192" fill="#ffffff"/>
  </svg>`,
);

export const SIMULATION_YOUTUBE_SAMPLE: YouTubeProbe = {
  url: "https://www.youtube.com/watch?v=aqz-KE-bpKQ",
  title: "Big Buck Bunny 60fps 4K — Official Blender Foundation Short Film",
  uploader: "Blender Foundation",
  durationSeconds: 635,
  durationText: "10:35",
  thumbnailDataUrl: `data:image/svg+xml;charset=utf-8,${SAMPLE_THUMB_SVG}`,
  defaultOutputDir: "Downloads/SignalField",
  isYoutube: true,
  siteName: "YouTube",
  siteDomain: "www.youtube.com",
  videoOptions: [
    { height: 2160, label: "4K (2160p)", mp4Bytes: 742_000_000, webmBytes: 668_000_000 },
    { height: 1440, label: "1440p", mp4Bytes: 384_000_000, webmBytes: 332_000_000 },
    { height: 1080, label: "1080p", mp4Bytes: 186_000_000, webmBytes: 158_000_000 },
    { height: 720, label: "720p", mp4Bytes: 94_000_000, webmBytes: 79_000_000 },
    { height: 480, label: "480p", mp4Bytes: 51_000_000, webmBytes: 44_000_000 },
  ],
  audioOptions: [
    { format: "mp3", label: "MP3", quality: "320 kbps", estimatedBytes: 25_400_000 },
    { format: "m4a", label: "M4A", quality: "AAC High", estimatedBytes: 15_240_000 },
    { format: "opus", label: "OPUS", quality: "Original", estimatedBytes: 12_700_000 },
    { format: "wav", label: "WAV", quality: "Lossless PCM", estimatedBytes: 112_014_000 },
  ],
};

export function isYouTubeUrl(raw: string): boolean {
  const trimmed = raw.trim();
  if (!trimmed || /\s/.test(trimmed)) return false;
  try {
    const parsed = new URL(trimmed);
    if (!["http:", "https:"].includes(parsed.protocol)) return false;
    if (parsed.username || parsed.password) return false;
    const host = parsed.hostname.toLowerCase();
    if (host === "youtu.be") {
      const slug = parsed.pathname.replace(/^\/+|\/+$/g, "");
      return slug.length > 0 && !slug.includes("/");
    }
    if (YOUTUBE_HOSTS.has(host)) {
      if (parsed.pathname === "/watch" || parsed.pathname === "/watch/") {
        return Boolean(parsed.searchParams.get("v")?.trim());
      }
      if (parsed.pathname.startsWith("/shorts/")) {
        const id = parsed.pathname.slice("/shorts/".length).replace(/^\/+|\/+$/g, "");
        return id.length > 0;
      }
      if (parsed.pathname.startsWith("/live/")) {
        const id = parsed.pathname.slice("/live/".length).replace(/^\/+|\/+$/g, "");
        return id.length > 0;
      }
    }
    return false;
  } catch {
    return false;
  }
}

export function isYouTubeMusicUrl(raw: string): boolean {
  try {
    return new URL(raw.trim()).hostname.toLowerCase() === "music.youtube.com";
  } catch {
    return false;
  }
}

export function extractYouTubeUrlFromText(raw: string): string | null {
  if (!raw) return null;
  const lines = raw
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter((line) => line.length > 0 && !line.startsWith("#"));
  if (lines.length !== 1) return null;
  return isYouTubeUrl(lines[0]) ? lines[0] : null;
}

export function extractSingleHttpUrl(raw: string): string | null {
  if (!raw) return null;
  const lines = raw
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter((line) => line.length > 0 && !line.startsWith("#"));
  if (lines.length !== 1) return null;
  try {
    const parsed = new URL(lines[0]);
    if (["http:", "https:"].includes(parsed.protocol)) {
      return lines[0];
    }
  } catch {
    return null;
  }
  return null;
}

const DIRECT_FILE_EXTENSIONS = [
  ".exe",
  ".msi",
  ".zip",
  ".rar",
  ".7z",
  ".tar",
  ".gz",
  ".iso",
  ".apk",
  ".dmg",
  ".pkg",
  ".deb",
  ".rpm",
  ".pdf",
  ".bin",
];

const LANDING_HOST_DOMAINS = [
  "fuckingfast.co",
  "fuckingfast.net",
  "datanodes.to",
  "filekeeper.net",
  "pixeldrain.com",
  "gofile.io",
  "dropbox.com",
  "dropboxusercontent.com",
  "mediafire.com",
];

export function shouldBypassMediaProbe(raw: string): boolean {
  const trimmed = raw.trim();
  if (!trimmed || /\s/.test(trimmed)) return true;
  try {
    const parsed = new URL(trimmed);
    if (!["http:", "https:"].includes(parsed.protocol)) return true;
    if (parsed.username || parsed.password) return true;
    if (isYouTubeUrl(trimmed)) return false;
    const host = parsed.hostname.toLowerCase().replace(/\.+$/, "");
    if (
      LANDING_HOST_DOMAINS.some(
        (domain) => host === domain || host.endsWith(`.${domain}`),
      )
    ) {
      return true;
    }
    const lowerPath = parsed.pathname.toLowerCase();
    return DIRECT_FILE_EXTENSIONS.some((ext) => lowerPath.endsWith(ext));
  } catch {
    return true;
  }
}

export function displaySiteLabel(rawUrl: string): string {
  try {
    const host = new URL(rawUrl.trim()).hostname.toLowerCase().replace(/\.+$/, "");
    return host.replace(/^www\./, "") || "Website";
  } catch {
    return "Website";
  }
}

export async function probeYouTubeMedia(url: string): Promise<YouTubeProbe> {
  if (desktop) {
    return invoke<YouTubeProbe>("probe_youtube_media", { url });
  }
  return {
    ...SIMULATION_YOUTUBE_SAMPLE,
    url,
  };
}

export async function probeMediaUrl(url: string): Promise<MediaProbeOutcome> {
  if (desktop) {
    return invoke<MediaProbeOutcome>("probe_media_url", { url });
  }
  if (isYouTubeUrl(url)) {
    return {
      kind: "media",
      probe: {
        ...SIMULATION_YOUTUBE_SAMPLE,
        url,
      },
    };
  }
  return { kind: "fallback", url };
}

export async function enqueueYouTubeDownload(request: YouTubeDownloadRequest): Promise<number> {
  if (!desktop) {
    return Date.now();
  }
  return invoke<number>("enqueue_youtube_download", { request });
}
