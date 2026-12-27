import type { DetectedOs } from "./platform";

export const HOMEBREW_INSTALL_CMD =
  "brew install --cask y-mitsuyoshi/cairn/cairn";

export const MACOS_CURL_INSTALL_CMD =
  "curl -fsSL https://cairn-web.uma-core-edge.workers.dev/install.sh | sh";

export const MACOS_XATTR_CMD =
  "xattr -dr com.apple.quarantine /Applications/cairn.app";

export interface PlatformDownload {
  readonly os: DetectedOs;
  readonly arch: string;
  readonly format: string;
  readonly installerType: string;
  readonly label: string;
  readonly filename: string;
  readonly url: string;
  readonly versionedUrl: string;
  readonly sizeBytes: number;
  readonly sha256: string;
  readonly osRequirement: string;
  readonly recommended: boolean;
}

export interface DownloadsManifest {
  readonly schemaVersion: number;
  readonly product: string;
  readonly version: string;
  readonly tag: string;
  readonly channel?: string | undefined;
  readonly releaseDate: string;
  readonly repository: string;
  readonly releaseNotesUrl: string;
  readonly checksumsUrl: string;
  readonly microsoftStoreUrl?: string | undefined;
  readonly signed: {
    readonly windowsAuthenticode: boolean;
    readonly macosNotarized: boolean;
    readonly tauriUpdater: boolean;
  };
  readonly platforms: Readonly<Record<string, PlatformDownload>>;
}

const DEFAULT_WINDOWS_PLATFORM: PlatformDownload = {
  os: "windows",
  arch: "x64",
  format: "exe",
  installerType: "nsis",
  label: "Windows (x64 Installer)",
  filename: "cairn-windows-x64-setup.exe",
  url: "/download/cairn-windows-x64-setup.exe",
  versionedUrl:
    "https://github.com/y-mitsuyoshi/cairn/releases/download/v0.3.1/cairn-windows-x64-setup.exe",
  sizeBytes: 0,
  sha256: "",
  osRequirement: "Windows 10 / 11 (64-bit)",
  recommended: true,
};

export const FALLBACK_MANIFEST: DownloadsManifest = {
  schemaVersion: 1,
  product: "cairn",
  version: "0.3.1",
  tag: "v0.3.1",
  channel: "stable",
  releaseDate: "2026-12-16T00:00:00Z",
  repository: "y-mitsuyoshi/cairn",
  releaseNotesUrl: "https://github.com/y-mitsuyoshi/cairn/releases/tag/v0.3.1",
  checksumsUrl: "/SHA256SUMS.txt",
  microsoftStoreUrl: "https://apps.microsoft.com/detail/9NBF1X9TBDKD",
  signed: {
    windowsAuthenticode: false,
    macosNotarized: false,
    tauriUpdater: false,
  },
  platforms: {
    "windows-x64-nsis": DEFAULT_WINDOWS_PLATFORM,
    "windows-x64-msi": {
      os: "windows",
      arch: "x64",
      format: "msi",
      installerType: "msi",
      label: "Windows (x64 MSI — Enterprise)",
      filename: "cairn-windows-x64.msi",
      url: "/download/cairn-windows-x64.msi",
      versionedUrl:
        "https://github.com/y-mitsuyoshi/cairn/releases/download/v0.3.1/cairn-windows-x64.msi",
      sizeBytes: 0,
      sha256: "",
      osRequirement: "Windows 10 / 11 (64-bit)",
      recommended: false,
    },
    "macos-arm64-dmg": {
      os: "macos",
      arch: "arm64",
      format: "dmg",
      installerType: "dmg",
      label: "macOS (Apple Silicon)",
      filename: "cairn-macos-arm64.dmg",
      url: "/download/cairn-macos-arm64.dmg",
      versionedUrl:
        "https://github.com/y-mitsuyoshi/cairn/releases/download/v0.3.1/cairn-macos-arm64.dmg",
      sizeBytes: 0,
      sha256: "",
      osRequirement: "macOS 12.0+ (Apple Silicon)",
      recommended: true,
    },
    "linux-x64-deb": {
      os: "linux",
      arch: "x64",
      format: "deb",
      installerType: "deb",
      label: "Linux (Debian / Ubuntu .deb)",
      filename: "cairn-linux-x64.deb",
      url: "/download/cairn-linux-x64.deb",
      versionedUrl:
        "https://github.com/y-mitsuyoshi/cairn/releases/download/v0.3.1/cairn-linux-x64.deb",
      sizeBytes: 0,
      sha256: "",
      osRequirement: "Ubuntu 22.04+ / Debian 12+ (x86_64)",
      recommended: true,
    },
    "linux-x64-appimage": {
      os: "linux",
      arch: "x64",
      format: "AppImage",
      installerType: "appimage",
      label: "Linux (Portable AppImage)",
      filename: "cairn-linux-x64.AppImage",
      url: "/download/cairn-linux-x64.AppImage",
      versionedUrl:
        "https://github.com/y-mitsuyoshi/cairn/releases/download/v0.3.1/cairn-linux-x64.AppImage",
      sizeBytes: 0,
      sha256: "",
      osRequirement: "Linux x86_64 (FUSE2)",
      recommended: false,
    },
  },
};

const SHA256_REGEX = /^[0-9a-f]{64}$/i;
const GITHUB_REPO_SLUG_REGEX = /^[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+$/;
const SAFE_DOWNLOAD_FILENAME_REGEX = /^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$/;
const SAFE_CHANNEL_QUERY_REGEX = /^(?:\?channel=(?:stable|beta))?$/;
const MAX_MANIFEST_URL_LENGTH = 2048;

export function isSafeFilename(raw: unknown): raw is string {
  if (typeof raw !== "string") return false;
  if (!SAFE_DOWNLOAD_FILENAME_REGEX.test(raw)) return false;
  if (raw.includes("..") || raw.includes("/") || raw.includes("\\") || raw.includes("%")) {
    return false;
  }
  return true;
}

export function isSafeHttpsUrl(raw: unknown): raw is string {
  if (typeof raw !== "string") return false;
  const trimmed = raw.trim();
  if (
    !trimmed ||
    trimmed.length > MAX_MANIFEST_URL_LENGTH ||
    /[\u0000-\u001F\u007F\s\\]/.test(trimmed) ||
    !trimmed.startsWith("https://")
  ) {
    return false;
  }
  try {
    const parsed = new URL(trimmed);
    return (
      parsed.protocol === "https:" &&
      parsed.hostname.length > 0 &&
      parsed.username === "" &&
      parsed.password === ""
    );
  } catch {
    return false;
  }
}

/**
 * Strictly validates a manifest URL before rendering `<a href>`:
 * allows ONLY `https://` URLs or safe relative `/download/<filename>` paths
 * (plus optional `/SHA256SUMS.txt` when `allowChecksumsRelative` is enabled).
 * Explicitly rejects `javascript:`, `data:`, `http:`, protocol-relative `//`,
 * embedded credentials, whitespace, control characters, and traversal.
 */
export function isSafeManifestUrl(
  raw: unknown,
  options?: { readonly allowChecksumsRelative?: boolean | undefined },
): raw is string {
  if (typeof raw !== "string") return false;
  const trimmed = raw.trim();
  if (
    !trimmed ||
    trimmed.length > MAX_MANIFEST_URL_LENGTH ||
    /[\u0000-\u001F\u007F\s\\]/.test(trimmed)
  ) {
    return false;
  }
  if (trimmed.startsWith("//")) {
    return false;
  }
  if (trimmed.startsWith("/download/")) {
    const rest = trimmed.slice("/download/".length);
    const queryIdx = rest.indexOf("?");
    const filename = queryIdx >= 0 ? rest.slice(0, queryIdx) : rest;
    const query = queryIdx >= 0 ? rest.slice(queryIdx) : "";
    if (!SAFE_CHANNEL_QUERY_REGEX.test(query)) {
      return false;
    }
    return isSafeFilename(filename);
  }
  if (options?.allowChecksumsRelative && trimmed.startsWith("/SHA256SUMS.txt")) {
    const query = trimmed.slice("/SHA256SUMS.txt".length);
    return SAFE_CHANNEL_QUERY_REGEX.test(query);
  }
  return isSafeHttpsUrl(trimmed);
}

export function sanitizeRepositorySlug(raw: unknown): string {
  if (typeof raw === "string") {
    const trimmed = raw.trim();
    if (GITHUB_REPO_SLUG_REGEX.test(trimmed) && !trimmed.includes("..")) {
      return trimmed;
    }
  }
  return "y-mitsuyoshi/cairn";
}

export function getSafeDownloadHref(rawUrl: unknown, fallbackFilename: string): string {
  if (isSafeManifestUrl(rawUrl)) {
    return rawUrl.trim();
  }
  const safeFile = isSafeFilename(fallbackFilename)
    ? fallbackFilename
    : DEFAULT_WINDOWS_PLATFORM.filename;
  return `/download/${safeFile}`;
}

export function getSafeChecksumsHref(rawUrl: unknown): string {
  if (isSafeManifestUrl(rawUrl, { allowChecksumsRelative: true })) {
    return rawUrl.trim();
  }
  return "/SHA256SUMS.txt";
}

export function getSafeExternalHttpsUrl(rawUrl: unknown, fallbackHttpsUrl: string): string {
  if (isSafeHttpsUrl(rawUrl)) {
    return rawUrl.trim();
  }
  return fallbackHttpsUrl;
}

export function getSafeMicrosoftStoreUrl(manifest: DownloadsManifest): string | null {
  const raw = manifest.microsoftStoreUrl?.trim();
  if (!raw || raw.length > 256 || !isSafeHttpsUrl(raw)) {
    return null;
  }
  try {
    const parsed = new URL(raw);
    if (parsed.hostname === "apps.microsoft.com" || parsed.hostname === "www.microsoft.com") {
      return raw;
    }
  } catch {
    return null;
  }
  return null;
}

export function sanitizeManifest(manifest: DownloadsManifest): DownloadsManifest {
  const safeRepo = sanitizeRepositorySlug(manifest.repository);
  const safeRepoUrl = `https://github.com/${safeRepo}`;
  const sanitizedPlatforms: Record<string, PlatformDownload> = {};

  for (const [key, entry] of Object.entries(manifest.platforms)) {
    if (!entry || typeof entry !== "object") continue;
    const fallbackFile = FALLBACK_MANIFEST.platforms[key]?.filename ?? DEFAULT_WINDOWS_PLATFORM.filename;
    const safeFilename = isSafeFilename(entry.filename) ? entry.filename : fallbackFile;
    sanitizedPlatforms[key] = {
      ...entry,
      filename: safeFilename,
      url: getSafeDownloadHref(entry.url, safeFilename),
      versionedUrl: getSafeDownloadHref(entry.versionedUrl, safeFilename),
    };
  }

  return {
    ...manifest,
    repository: safeRepo,
    releaseNotesUrl: getSafeExternalHttpsUrl(manifest.releaseNotesUrl, `${safeRepoUrl}/releases`),
    checksumsUrl: getSafeChecksumsHref(manifest.checksumsUrl),
    microsoftStoreUrl: getSafeMicrosoftStoreUrl(manifest) ?? undefined,
    platforms:
      Object.keys(sanitizedPlatforms).length > 0 ? sanitizedPlatforms : FALLBACK_MANIFEST.platforms,
  };
}

export function isValidSha256(hash: string | undefined): boolean {
  return typeof hash === "string" && SHA256_REGEX.test(hash.trim());
}

export function formatBytes(bytes: number): string | null {
  if (!Number.isFinite(bytes) || bytes <= 0) {
    return null;
  }
  const mb = bytes / (1024 * 1024);
  if (mb >= 1) {
    return `${mb.toFixed(1)} MB`;
  }
  const kb = bytes / 1024;
  return `${Math.round(kb)} KB`;
}

function isValidManifest(raw: unknown): raw is DownloadsManifest {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return false;
  const obj = raw as Record<string, unknown>;
  if (obj["schemaVersion"] !== 1) return false;
  if (typeof obj["version"] !== "string" || !obj["version"].trim()) return false;
  if (!obj["platforms"] || typeof obj["platforms"] !== "object") return false;
  return Object.keys(obj["platforms"] as Record<string, unknown>).length > 0;
}

export async function fetchDownloadsManifest(
  signal?: AbortSignal,
): Promise<DownloadsManifest> {
  const candidates = ["/api/downloads.json", "/downloads.json"];
  for (const endpoint of candidates) {
    try {
      const init: RequestInit = {
        headers: { Accept: "application/json" },
      };
      if (signal) {
        init.signal = signal;
      }
      const response = await fetch(endpoint, init);
      if (!response.ok) continue;
      const data: unknown = await response.json();
      if (isValidManifest(data)) {
        return sanitizeManifest(data);
      }
    } catch {
      if (signal?.aborted) {
        return FALLBACK_MANIFEST;
      }
    }
  }
  return FALLBACK_MANIFEST;
}

const PREFERRED_PLATFORM_KEYS: Readonly<Record<DetectedOs, readonly string[]>> = {
  windows: ["windows-x64-nsis", "windows-x64-msi"],
  macos: ["macos-arm64-dmg"],
  linux: ["linux-x64-deb", "linux-x64-appimage"],
};

export function selectPrimaryPlatform(
  manifest: DownloadsManifest,
  os: DetectedOs,
): PlatformDownload {
  const preferredKeys = PREFERRED_PLATFORM_KEYS[os];
  for (const key of preferredKeys) {
    const found = manifest.platforms[key];
    if (found) return found;
  }

  const fallbackMatch = Object.values(manifest.platforms).find((item) => item.os === os);
  if (fallbackMatch) return fallbackMatch;

  const anyPlatform = Object.values(manifest.platforms)[0];
  if (anyPlatform) return anyPlatform;

  return DEFAULT_WINDOWS_PLATFORM;
}

export async function copyToClipboard(text: string): Promise<boolean> {
  if (typeof navigator !== "undefined" && navigator.clipboard?.writeText) {
    try {
      await navigator.clipboard.writeText(text);
      return true;
    } catch {
      // Fall through to execCommand fallback.
    }
  }
  if (typeof document !== "undefined") {
    try {
      const textarea = document.createElement("textarea");
      textarea.value = text;
      textarea.setAttribute("readonly", "");
      textarea.style.position = "fixed";
      textarea.style.opacity = "0";
      document.body.appendChild(textarea);
      textarea.select();
      const ok = document.execCommand("copy");
      document.body.removeChild(textarea);
      return ok;
    } catch {
      return false;
    }
  }
  return false;
}
