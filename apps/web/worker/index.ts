import { isSemVerNewer, parseSemVer } from "./semver";

export type CairnWorkerEnv = Env;

export const DEFAULT_GITHUB_REPO = "y-mitsuyoshi/cairn";

export const KNOWN_INSTALLER_FILENAMES: ReadonlySet<string> = new Set([
  "cairn-windows-x64-setup.exe",
  "cairn-windows-x64.msi",
  "cairn-macos-arm64.dmg",
  "cairn-linux-x64.deb",
  "cairn-linux-x64.AppImage",
]);

export const KNOWN_METADATA_FILENAMES: ReadonlySet<string> = new Set([
  "downloads.json",
  "latest.json",
  "SHA256SUMS.txt",
]);

const RELEASE_BINARY_PATTERN =
  /^cairn-[a-z0-9._-]+\.(exe|msi|dmg|deb|AppImage|tar\.gz|nsis\.zip)(\.sig)?$/;
const GITHUB_REPO_PATTERN = /^[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+$/;
const UPDATER_SEGMENT_PATTERN = /^[A-Za-z0-9][A-Za-z0-9._-]{0,39}$/;

const MAX_METADATA_BYTES = 256 * 1024;
const MAX_MANIFEST_URL_LENGTH = 2048;
const WORKER_USER_AGENT = "cairn-release-worker/1.0";
const MUTABLE_RELEASE_CACHE_CONTROL = "public, max-age=60, s-maxage=60, must-revalidate";
const SAFE_RELATIVE_CHANNEL_QUERY = /^(?:\?channel=(?:stable|beta))?$/;

const HTML_CONTENT_SECURITY_POLICY = [
  "default-src 'self'",
  "script-src 'self'",
  "style-src 'self' 'unsafe-inline'",
  "img-src 'self' data:",
  "font-src 'self'",
  "connect-src 'self'",
  "object-src 'none'",
  "frame-ancestors 'none'",
  "base-uri 'self'",
  "form-action 'self'",
].join("; ");

type ReleaseChannel = "stable" | "beta";
type ReleaseSource = "r2" | "github" | "bundled";

interface DownloadsPlatformRecord {
  os?: string;
  arch?: string;
  format?: string;
  installerType?: string;
  label?: string;
  filename?: string;
  url?: string;
  versionedUrl?: string;
  sizeBytes?: number;
  sha256?: string;
  osRequirement?: string;
  recommended?: boolean;
  [key: string]: unknown;
}

interface DownloadsManifestRecord {
  schemaVersion?: number;
  product?: string;
  version?: string;
  tag?: string;
  releaseDate?: string;
  repository?: string;
  releaseNotesUrl?: string;
  checksumsUrl?: string;
  channel?: string;
  signed?: Record<string, unknown>;
  platforms?: Record<string, DownloadsPlatformRecord>;
  [key: string]: unknown;
}

interface UpdaterPlatformRecord {
  signature: string;
  url: string;
}

interface TauriLatestManifest {
  version: string;
  notes?: string;
  pub_date?: string;
  platforms: Record<string, UpdaterPlatformRecord>;
}

function hasRawTraversal(rawUrl: string): boolean {
  const schemeEnd = rawUrl.indexOf("://");
  const pathStart = schemeEnd >= 0 ? rawUrl.indexOf("/", schemeEnd + 3) : rawUrl.indexOf("/");
  if (pathStart < 0) return false;
  const queryStart = rawUrl.indexOf("?", pathStart);
  const hashStart = rawUrl.indexOf("#", pathStart);
  let pathEnd = rawUrl.length;
  if (queryStart >= 0 && queryStart < pathEnd) pathEnd = queryStart;
  if (hashStart >= 0 && hashStart < pathEnd) pathEnd = hashStart;

  const rawPath = rawUrl.slice(pathStart, pathEnd);
  const lower = rawPath.toLowerCase();
  return (
    rawPath.includes("..") ||
    rawPath.includes("\\") ||
    rawPath.includes("\0") ||
    lower.includes("%2e") ||
    lower.includes("%2f") ||
    lower.includes("%5c") ||
    lower.includes("%00")
  );
}

function extractRawPathname(rawUrl: string): string {
  const schemeEnd = rawUrl.indexOf("://");
  const pathStart = schemeEnd >= 0 ? rawUrl.indexOf("/", schemeEnd + 3) : rawUrl.indexOf("/");
  if (pathStart < 0) return "/";
  const queryStart = rawUrl.indexOf("?", pathStart);
  const hashStart = rawUrl.indexOf("#", pathStart);
  let pathEnd = rawUrl.length;
  if (queryStart >= 0 && queryStart < pathEnd) pathEnd = queryStart;
  if (hashStart >= 0 && hashStart < pathEnd) pathEnd = hashStart;
  return rawUrl.slice(pathStart, pathEnd);
}

/**
 * Strict allowlist validator for downloadable release filenames.
 * Rejects path traversal, percent-encoding, subdirectories, dotfiles, and unknown extensions.
 */
export function isAllowedDownloadFilename(filename: string): boolean {
  if (!filename || filename.length > 128) {
    return false;
  }
  if (
    filename.includes("/") ||
    filename.includes("\\") ||
    filename.includes("%") ||
    filename.includes("..") ||
    filename.includes("\0") ||
    filename.startsWith(".") ||
    filename.startsWith("-") ||
    /\s/.test(filename)
  ) {
    return false;
  }
  if (KNOWN_INSTALLER_FILENAMES.has(filename) || KNOWN_METADATA_FILENAMES.has(filename)) {
    return true;
  }
  return RELEASE_BINARY_PATTERN.test(filename);
}

function resolveGithubRepo(env: Env): string {
  const raw = env.GITHUB_REPO?.trim();
  if (raw && GITHUB_REPO_PATTERN.test(raw) && !raw.includes("..")) {
    return raw;
  }
  return DEFAULT_GITHUB_REPO;
}

function parseChannel(raw: string | null): ReleaseChannel | null {
  if (raw === null || raw.trim() === "") {
    return "stable";
  }
  const normalized = raw.trim().toLowerCase();
  if (normalized === "stable" || normalized === "beta") {
    return normalized;
  }
  return null;
}

function r2PrefixForChannel(channel: ReleaseChannel): string {
  return channel === "beta" ? "beta" : "latest";
}

function contentTypeForFilename(filename: string): string {
  if (filename.endsWith(".json")) return "application/json; charset=utf-8";
  if (filename.endsWith(".txt") || filename.endsWith(".sig")) return "text/plain; charset=utf-8";
  if (filename.endsWith(".exe")) return "application/vnd.microsoft.portable-executable";
  if (filename.endsWith(".msi")) return "application/x-msi";
  if (filename.endsWith(".dmg")) return "application/x-apple-diskimage";
  if (filename.endsWith(".deb")) return "application/vnd.debian.binary-package";
  if (filename.endsWith(".tar.gz")) return "application/gzip";
  if (filename.endsWith(".zip")) return "application/zip";
  return "application/octet-stream";
}

function applySecurityHeaders(headers: Headers, isHtml: boolean): void {
  headers.set("Strict-Transport-Security", "max-age=31536000; includeSubDomains");
  headers.set("X-Content-Type-Options", "nosniff");
  headers.set("Referrer-Policy", "no-referrer");
  headers.set("X-Frame-Options", "DENY");
  headers.set("Permissions-Policy", "camera=(), microphone=(), geolocation=()");
  if (isHtml) {
    headers.set("Content-Security-Policy", HTML_CONTENT_SECURITY_POLICY);
  }
}

function jsonResponse(
  body: unknown,
  status = 200,
  extraHeaders?: Record<string, string>,
): Response {
  const headers = new Headers({
    "Content-Type": "application/json; charset=utf-8",
    ...extraHeaders,
  });
  applySecurityHeaders(headers, false);
  return new Response(JSON.stringify(body), { status, headers });
}

function emptyResponse(status: number, extraHeaders?: Record<string, string>): Response {
  const headers = new Headers(extraHeaders);
  applySecurityHeaders(headers, false);
  return new Response(null, { status, headers });
}

function buildGithubHeaders(env: Env, accept: string): Headers {
  const headers = new Headers({
    Accept: accept,
    "User-Agent": WORKER_USER_AGENT,
  });
  const token = env.GITHUB_TOKEN?.trim();
  if (token) {
    headers.set("Authorization", `Bearer ${token}`);
  }
  return headers;
}

async function getR2Object(
  bucket: R2Bucket | undefined,
  channel: ReleaseChannel,
  filename: string,
): Promise<R2ObjectBody | null> {
  if (!bucket) return null;
  const prefix = r2PrefixForChannel(channel);
  const prefixed = await bucket.get(`${prefix}/${filename}`);
  if (prefixed) return prefixed;
  if (channel === "stable") {
    return bucket.get(filename);
  }
  return null;
}

async function headR2Object(
  bucket: R2Bucket | undefined,
  channel: ReleaseChannel,
  filename: string,
): Promise<R2Object | null> {
  if (!bucket || !bucket.head) return null;
  const prefix = r2PrefixForChannel(channel);
  const prefixed = await bucket.head(`${prefix}/${filename}`);
  if (prefixed) return prefixed;
  if (channel === "stable") {
    return bucket.head(filename);
  }
  return null;
}

async function readBoundedText(response: Response, maxBytes: number): Promise<string | null> {
  const contentLengthHeader = response.headers.get("Content-Length");
  if (contentLengthHeader) {
    const declared = Number(contentLengthHeader);
    if (Number.isFinite(declared) && declared > maxBytes) {
      return null;
    }
  }
  const text = await response.text();
  if (new TextEncoder().encode(text).byteLength > maxBytes) {
    return null;
  }
  return text;
}

async function fetchGithubMetadataText(
  env: Env,
  filename: string,
): Promise<string | null> {
  const repo = resolveGithubRepo(env);
  const upstreamUrl = `https://github.com/${repo}/releases/latest/download/${filename}`;
  const resp = await fetch(upstreamUrl, {
    method: "GET",
    headers: buildGithubHeaders(env, "application/json, text/plain;q=0.9, */*;q=0.8"),
    redirect: "follow",
  });
  if (!resp.ok) {
    return null;
  }
  return readBoundedText(resp, MAX_METADATA_BYTES);
}

async function fetchBundledAssetText(
  env: Env,
  origin: string,
  assetPath: string,
): Promise<string | null> {
  try {
    const resp = await env.ASSETS.fetch(new Request(`${origin}${assetPath}`, { method: "GET" }));
    if (!resp.ok) {
      return null;
    }
    return readBoundedText(resp, MAX_METADATA_BYTES);
  } catch {
    return null;
  }
}

async function loadMetadataText(
  env: Env,
  origin: string,
  channel: ReleaseChannel,
  filename: "downloads.json" | "latest.json" | "SHA256SUMS.txt",
  allowBundledFallback: boolean,
): Promise<{ text: string; source: ReleaseSource } | null> {
  const r2Obj = await getR2Object(env.RELEASES_BUCKET, channel, filename);
  if (r2Obj) {
    if (r2Obj.size <= MAX_METADATA_BYTES) {
      return { text: await r2Obj.text(), source: "r2" };
    }
    return null;
  }

  // Never silently fall back to stable GitHub / bundled metadata when ?channel=beta is requested
  if (channel === "beta") {
    return null;
  }

  try {
    const ghText = await fetchGithubMetadataText(env, filename);
    if (ghText !== null) {
      return { text: ghText, source: "github" };
    }
  } catch (error) {
    console.error(
      JSON.stringify({
        message: "github metadata fetch failed",
        filename,
        error: error instanceof Error ? error.message : String(error),
      }),
    );
  }

  if (allowBundledFallback) {
    const bundled = await fetchBundledAssetText(env, origin, `/${filename}`);
    if (bundled !== null) {
      return { text: bundled, source: "bundled" };
    }
  }

  return null;
}

function isSafeHttpsUrl(raw: unknown): raw is string {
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
 * Strict manifest URL validator allowing ONLY https:// URLs or safe relative
 * `/download/<allowlisted-filename>` paths (with optional `?channel=stable|beta`).
 * Explicitly rejects `javascript:`, `data:`, `http:`, protocol-relative `//`,
 * embedded credentials, whitespace, control characters, backslashes, and traversal.
 */
export function isSafeManifestUrl(raw: unknown): raw is string {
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
    if (!SAFE_RELATIVE_CHANNEL_QUERY.test(query)) {
      return false;
    }
    return isAllowedDownloadFilename(filename);
  }
  return isSafeHttpsUrl(trimmed);
}

function extractFilenameFromUrl(rawUrl: string): string | null {
  if (!isSafeManifestUrl(rawUrl)) {
    return null;
  }
  const trimmed = rawUrl.trim();
  if (trimmed.startsWith("/download/")) {
    const rest = trimmed.slice("/download/".length);
    const queryIdx = rest.indexOf("?");
    const candidate = queryIdx >= 0 ? rest.slice(0, queryIdx) : rest;
    return isAllowedDownloadFilename(candidate) ? candidate : null;
  }
  try {
    const parsed = new URL(trimmed);
    const segments = parsed.pathname.split("/").filter(Boolean);
    const last = segments[segments.length - 1];
    if (!last || !isAllowedDownloadFilename(last)) {
      return null;
    }
    return last;
  } catch {
    return null;
  }
}

function sanitizeMicrosoftStoreUrl(raw: unknown): string | undefined {
  if (!isSafeHttpsUrl(raw)) return undefined;
  const trimmed = raw.trim();
  if (trimmed.length > 256) return undefined;
  try {
    const parsed = new URL(trimmed);
    if (parsed.hostname === "apps.microsoft.com" || parsed.hostname === "www.microsoft.com") {
      return trimmed;
    }
  } catch {
    return undefined;
  }
  return undefined;
}

function sanitizeRepositorySlug(raw: unknown, fallbackRepo: string): string {
  if (typeof raw === "string") {
    const trimmed = raw.trim();
    if (GITHUB_REPO_PATTERN.test(trimmed) && !trimmed.includes("..")) {
      return trimmed;
    }
  }
  return fallbackRepo;
}

function rewriteDownloadsManifest(
  manifest: DownloadsManifestRecord,
  origin: string,
  channel: ReleaseChannel,
  source: ReleaseSource,
  defaultRepo: string,
  envStoreUrl?: string,
): DownloadsManifestRecord {
  const channelQuery = channel === "beta" && source === "r2" ? "?channel=beta" : "";
  const rewrittenPlatforms: Record<string, DownloadsPlatformRecord> = {};

  if (manifest.platforms && typeof manifest.platforms === "object") {
    for (const [key, entry] of Object.entries(manifest.platforms)) {
      if (!entry || typeof entry !== "object") continue;
      const filename =
        typeof entry.filename === "string" && isAllowedDownloadFilename(entry.filename)
          ? entry.filename
          : typeof entry.url === "string"
            ? extractFilenameFromUrl(entry.url)
            : null;
      const safeUrl = filename
        ? `${origin}/download/${filename}${channelQuery}`
        : isSafeManifestUrl(entry.url)
          ? entry.url.trim()
          : undefined;
      if (!safeUrl) {
        continue;
      }
      const nextEntry: DownloadsPlatformRecord = {
        ...entry,
        url: safeUrl,
      };
      if (entry.versionedUrl !== undefined) {
        if (isSafeManifestUrl(entry.versionedUrl)) {
          nextEntry.versionedUrl = entry.versionedUrl.trim();
        } else {
          delete nextEntry.versionedUrl;
        }
      }
      rewrittenPlatforms[key] = nextEntry;
    }
  }

  const safeRepo = sanitizeRepositorySlug(manifest.repository, defaultRepo);
  const safeReleaseNotesUrl = isSafeHttpsUrl(manifest.releaseNotesUrl)
    ? manifest.releaseNotesUrl.trim()
    : `https://github.com/${safeRepo}/releases`;

  const microsoftStoreUrl =
    sanitizeMicrosoftStoreUrl(envStoreUrl) ??
    sanitizeMicrosoftStoreUrl(manifest["microsoftStoreUrl"]);

  const next: DownloadsManifestRecord = {
    ...manifest,
    repository: safeRepo,
    releaseNotesUrl: safeReleaseNotesUrl,
    checksumsUrl: `${origin}/SHA256SUMS.txt${channelQuery}`,
    platforms: rewrittenPlatforms,
  };
  if (microsoftStoreUrl) {
    next["microsoftStoreUrl"] = microsoftStoreUrl;
  } else {
    delete next["microsoftStoreUrl"];
  }
  return next;
}

function isValidLatestManifest(value: unknown): value is TauriLatestManifest {
  if (!value || typeof value !== "object") return false;
  const record = value as Record<string, unknown>;
  if (typeof record["version"] !== "string" || !parseSemVer(record["version"])) {
    return false;
  }
  const platforms = record["platforms"];
  if (!platforms || typeof platforms !== "object" || Array.isArray(platforms)) {
    return false;
  }
  for (const entry of Object.values(platforms as Record<string, unknown>)) {
    if (!entry || typeof entry !== "object") return false;
    const item = entry as Record<string, unknown>;
    if (
      typeof item["signature"] !== "string" ||
      !item["signature"].trim() ||
      !isSafeManifestUrl(item["url"])
    ) {
      return false;
    }
  }
  return true;
}

function rewriteLatestManifestUrls(
  manifest: TauriLatestManifest,
  origin: string,
  channel: ReleaseChannel,
  source: ReleaseSource,
): TauriLatestManifest {
  if (source !== "r2") {
    return manifest;
  }
  const channelQuery = channel === "beta" ? "?channel=beta" : "";
  const rewrittenPlatforms: Record<string, UpdaterPlatformRecord> = {};
  for (const [targetKey, platform] of Object.entries(manifest.platforms)) {
    const filename = extractFilenameFromUrl(platform.url);
    rewrittenPlatforms[targetKey] = {
      signature: platform.signature,
      url: filename ? `${origin}/download/${filename}${channelQuery}` : platform.url.trim(),
    };
  }
  return {
    ...manifest,
    platforms: rewrittenPlatforms,
  };
}

function hasMatchingUpdaterPlatform(
  platforms: Record<string, UpdaterPlatformRecord>,
  target: string,
  arch: string,
): boolean {
  const candidates = new Set<string>([
    target.toLowerCase(),
    `${target.toLowerCase()}-${arch.toLowerCase()}`,
  ]);
  return Object.keys(platforms).some((key) => candidates.has(key.toLowerCase()));
}

async function handleDownload(
  request: Request,
  env: Env,
  rawPath: string,
  url: URL,
): Promise<Response> {
  if (request.method !== "GET" && request.method !== "HEAD") {
    return emptyResponse(405, { Allow: "GET, HEAD" });
  }

  const channel = parseChannel(url.searchParams.get("channel"));
  if (!channel) {
    return jsonResponse({ error: "Invalid release channel" }, 400);
  }

  const rawFilename = rawPath.slice("/download/".length);
  if (!isAllowedDownloadFilename(rawFilename)) {
    return jsonResponse({ error: "Invalid download filename" }, 400);
  }

  const contentType = contentTypeForFilename(rawFilename);
  const disposition = `attachment; filename="${rawFilename}"`;
  const cacheControl = MUTABLE_RELEASE_CACHE_CONTROL;

  // 1. Prefer Cloudflare R2 binding for direct, zero-rate-limit streaming.
  if (env.RELEASES_BUCKET) {
    if (request.method === "HEAD" && env.RELEASES_BUCKET.head) {
      const headObj = await headR2Object(env.RELEASES_BUCKET, channel, rawFilename);
      if (headObj) {
        const headers = new Headers({
          "Content-Type": headObj.httpMetadata?.contentType ?? contentType,
          "Content-Disposition": disposition,
          "Content-Length": String(headObj.size),
          ETag: headObj.httpEtag,
          "Cache-Control": cacheControl,
          "X-Cairn-Release-Source": "r2",
        });
        applySecurityHeaders(headers, false);
        return new Response(null, { status: 200, headers });
      }
    }

    const r2Obj = await getR2Object(env.RELEASES_BUCKET, channel, rawFilename);
    if (r2Obj) {
      const headers = new Headers({
        "Content-Type": r2Obj.httpMetadata?.contentType ?? contentType,
        "Content-Disposition": disposition,
        "Content-Length": String(r2Obj.size),
        ETag: r2Obj.httpEtag,
        "Cache-Control": cacheControl,
        "X-Cairn-Release-Source": "r2",
      });
      applySecurityHeaders(headers, false);
      if (request.method === "HEAD") {
        await r2Obj.body.cancel().catch(() => undefined);
        return new Response(null, { status: 200, headers });
      }
      return new Response(r2Obj.body, {
        status: 200,
        headers,
      });
    }
  }

  // Never serve stable GitHub Releases binaries when ?channel=beta has no R2 beta artifact
  if (channel === "beta") {
    return jsonResponse({ error: "Beta release asset not found" }, 404);
  }

  // 2. Fallback: stream directly from GitHub Releases (zero buffering in Worker memory).
  const repo = resolveGithubRepo(env);
  const upstreamUrl = `https://github.com/${repo}/releases/latest/download/${rawFilename}`;
  let upstream: Response;
  try {
    upstream = await fetch(upstreamUrl, {
      method: request.method,
      headers: buildGithubHeaders(env, "application/octet-stream"),
      redirect: "follow",
    });
  } catch (error) {
    console.error(
      JSON.stringify({
        message: "github download upstream error",
        filename: rawFilename,
        error: error instanceof Error ? error.message : String(error),
      }),
    );
    return jsonResponse({ error: "Release upstream unavailable" }, 502);
  }

  if (upstream.ok) {
    const headers = new Headers({
      "Content-Type": contentType,
      "Content-Disposition": disposition,
      "Cache-Control": cacheControl,
      "X-Cairn-Release-Source": "github",
    });
    const upstreamLength = upstream.headers.get("Content-Length");
    if (upstreamLength) {
      headers.set("Content-Length", upstreamLength);
    }
    const upstreamEtag = upstream.headers.get("ETag");
    if (upstreamEtag) {
      headers.set("ETag", upstreamEtag);
    }
    applySecurityHeaders(headers, false);
    return new Response(request.method === "HEAD" ? null : upstream.body, {
      status: 200,
      headers,
    });
  }

  // 3. For bundled metadata files, allow static asset fallback if upstream is 404.
  if (rawFilename === "SHA256SUMS.txt" || rawFilename === "downloads.json") {
    const bundled = await fetchBundledAssetText(env, url.origin, `/${rawFilename}`);
    if (bundled !== null) {
      const headers = new Headers({
        "Content-Type": contentType,
        "Content-Disposition": disposition,
        "Cache-Control": cacheControl,
        "X-Cairn-Release-Source": "bundled",
      });
      applySecurityHeaders(headers, false);
      return new Response(request.method === "HEAD" ? null : bundled, { status: 200, headers });
    }
  }

  if (upstream.status === 404) {
    return jsonResponse({ error: "Release asset not found" }, 404);
  }
  return jsonResponse({ error: "Release upstream returned an error" }, 502);
}

async function handleDownloadsJson(request: Request, env: Env, url: URL): Promise<Response> {
  if (request.method === "OPTIONS") {
    return emptyResponse(204, {
      "Access-Control-Allow-Origin": "*",
      "Access-Control-Allow-Methods": "GET, HEAD, OPTIONS",
      "Cache-Control": "public, max-age=3600",
    });
  }
  if (request.method !== "GET" && request.method !== "HEAD") {
    return emptyResponse(405, { Allow: "GET, HEAD, OPTIONS" });
  }

  const channel = parseChannel(url.searchParams.get("channel"));
  if (!channel) {
    return jsonResponse({ error: "Invalid release channel" }, 400);
  }

  const loaded = await loadMetadataText(env, url.origin, channel, "downloads.json", true);
  if (!loaded) {
    return jsonResponse({ error: "Release manifest unavailable" }, 404);
  }

  let parsed: unknown;
  try {
    parsed = JSON.parse(loaded.text);
  } catch {
    return jsonResponse({ error: "Release manifest is malformed" }, 502);
  }

  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    return jsonResponse({ error: "Release manifest is malformed" }, 502);
  }

  const manifestRecord = parsed as DownloadsManifestRecord;
  // Never serve a non-stable manifest when the stable channel is requested.
  if (
    channel === "stable" &&
    typeof manifestRecord.channel === "string" &&
    manifestRecord.channel.trim() !== "" &&
    manifestRecord.channel.trim().toLowerCase() !== "stable"
  ) {
    return jsonResponse({ error: "Release manifest unavailable" }, 404);
  }

  const rewritten = rewriteDownloadsManifest(
    manifestRecord,
    url.origin,
    channel,
    loaded.source,
    resolveGithubRepo(env),
    env.MICROSOFT_STORE_URL,
  );

  const headers = new Headers({
    "Content-Type": "application/json; charset=utf-8",
    "Cache-Control": MUTABLE_RELEASE_CACHE_CONTROL,
    "Access-Control-Allow-Origin": "*",
    "X-Cairn-Release-Source": loaded.source,
  });
  applySecurityHeaders(headers, false);
  return new Response(request.method === "HEAD" ? null : JSON.stringify(rewritten), {
    status: 200,
    headers,
  });
}

async function handleStaticLatestJson(request: Request, env: Env, url: URL): Promise<Response> {
  if (request.method === "OPTIONS") {
    return emptyResponse(204, {
      "Access-Control-Allow-Origin": "*",
      "Access-Control-Allow-Methods": "GET, HEAD, OPTIONS",
      "Cache-Control": "public, max-age=3600",
    });
  }
  if (request.method !== "GET" && request.method !== "HEAD") {
    return emptyResponse(405, { Allow: "GET, HEAD, OPTIONS" });
  }

  const channel = parseChannel(url.searchParams.get("channel"));
  if (!channel) {
    return jsonResponse({ error: "Invalid release channel" }, 400);
  }

  const loaded = await loadMetadataText(env, url.origin, channel, "latest.json", false);
  if (!loaded) {
    return jsonResponse({ error: "Signed updater manifest not published" }, 404);
  }

  let parsed: unknown;
  try {
    parsed = JSON.parse(loaded.text);
  } catch {
    return jsonResponse({ error: "Updater manifest is malformed" }, 502);
  }
  if (!isValidLatestManifest(parsed)) {
    return jsonResponse({ error: "Updater manifest is malformed" }, 502);
  }

  const rewritten = rewriteLatestManifestUrls(parsed, url.origin, channel, loaded.source);
  const headers = new Headers({
    "Content-Type": "application/json; charset=utf-8",
    "Cache-Control": MUTABLE_RELEASE_CACHE_CONTROL,
    "Access-Control-Allow-Origin": "*",
    "X-Cairn-Release-Source": loaded.source,
  });
  applySecurityHeaders(headers, false);
  return new Response(request.method === "HEAD" ? null : JSON.stringify(rewritten), {
    status: 200,
    headers,
  });
}

async function handleDynamicUpdater(
  request: Request,
  env: Env,
  rawPath: string,
  url: URL,
): Promise<Response> {
  if (request.method === "OPTIONS") {
    return emptyResponse(204, {
      "Access-Control-Allow-Origin": "*",
      "Access-Control-Allow-Methods": "GET, HEAD, OPTIONS",
      "Cache-Control": "public, max-age=3600",
    });
  }
  if (request.method !== "GET" && request.method !== "HEAD") {
    return emptyResponse(405, { Allow: "GET, HEAD, OPTIONS" });
  }

  const channel = parseChannel(url.searchParams.get("channel"));
  if (!channel) {
    return jsonResponse({ error: "Invalid release channel" }, 400);
  }

  const rest = rawPath.slice("/api/updater/".length);
  const segments = rest.split("/");
  if (segments.length !== 3) {
    return jsonResponse(
      { error: "Expected /api/updater/:target/:arch/:current_version" },
      400,
    );
  }

  const [target, arch, currentVersion] = segments;
  if (
    !target ||
    !arch ||
    !currentVersion ||
    !UPDATER_SEGMENT_PATTERN.test(target) ||
    !UPDATER_SEGMENT_PATTERN.test(arch) ||
    !parseSemVer(currentVersion)
  ) {
    return jsonResponse({ error: "Invalid updater target, architecture, or version" }, 400);
  }

  const loaded = await loadMetadataText(env, url.origin, channel, "latest.json", false);
  if (!loaded) {
    return emptyResponse(204, {
      "Cache-Control": "public, max-age=60, s-maxage=300",
      "Access-Control-Allow-Origin": "*",
    });
  }

  let parsed: unknown;
  try {
    parsed = JSON.parse(loaded.text);
  } catch {
    return jsonResponse({ error: "Updater manifest is malformed" }, 502);
  }
  if (!isValidLatestManifest(parsed)) {
    return jsonResponse({ error: "Updater manifest is malformed" }, 502);
  }

  const latestSemVer = parseSemVer(parsed.version);
  if (!latestSemVer) {
    return emptyResponse(204, {
      "Cache-Control": "public, max-age=60, s-maxage=300",
      "Access-Control-Allow-Origin": "*",
    });
  }

  // Never serve prerelease builds to the stable channel.
  if (channel === "stable" && latestSemVer.prerelease.length > 0) {
    return emptyResponse(204, {
      "Cache-Control": "public, max-age=60, s-maxage=300",
      "Access-Control-Allow-Origin": "*",
    });
  }

  if (
    !isSemVerNewer(parsed.version, currentVersion) ||
    !hasMatchingUpdaterPlatform(parsed.platforms, target, arch)
  ) {
    return emptyResponse(204, {
      "Cache-Control": "public, max-age=60, s-maxage=300",
      "Access-Control-Allow-Origin": "*",
    });
  }

  const rewritten = rewriteLatestManifestUrls(parsed, url.origin, channel, loaded.source);
  const headers = new Headers({
    "Content-Type": "application/json; charset=utf-8",
    "Cache-Control": MUTABLE_RELEASE_CACHE_CONTROL,
    "Access-Control-Allow-Origin": "*",
    "X-Cairn-Release-Source": loaded.source,
  });
  applySecurityHeaders(headers, false);
  return new Response(request.method === "HEAD" ? null : JSON.stringify(rewritten), {
    status: 200,
    headers,
  });
}

async function handleChecksums(request: Request, env: Env, url: URL): Promise<Response> {
  if (request.method !== "GET" && request.method !== "HEAD") {
    return emptyResponse(405, { Allow: "GET, HEAD" });
  }

  const channel = parseChannel(url.searchParams.get("channel"));
  if (!channel) {
    return jsonResponse({ error: "Invalid release channel" }, 400);
  }

  const loaded = await loadMetadataText(env, url.origin, channel, "SHA256SUMS.txt", true);
  if (!loaded) {
    return jsonResponse({ error: "Checksums file unavailable" }, 404);
  }

  const headers = new Headers({
    "Content-Type": "text/plain; charset=utf-8",
    "Cache-Control": MUTABLE_RELEASE_CACHE_CONTROL,
    "Access-Control-Allow-Origin": "*",
    "X-Cairn-Release-Source": loaded.source,
  });
  applySecurityHeaders(headers, false);
  return new Response(request.method === "HEAD" ? null : loaded.text, {
    status: 200,
    headers,
  });
}

async function handleInstallScript(request: Request, env: Env): Promise<Response> {
  if (request.method !== "GET" && request.method !== "HEAD") {
    return emptyResponse(405, { Allow: "GET, HEAD" });
  }
  const assetResponse = await env.ASSETS.fetch(request);
  if (!assetResponse.ok) {
    return emptyResponse(404);
  }
  const headers = new Headers(assetResponse.headers);
  headers.set("Content-Type", "text/plain; charset=utf-8");
  headers.set("Cache-Control", MUTABLE_RELEASE_CACHE_CONTROL);
  applySecurityHeaders(headers, false);
  return new Response(request.method === "HEAD" ? null : assetResponse.body, {
    status: 200,
    headers,
  });
}

async function handleStaticAsset(request: Request, env: Env): Promise<Response> {
  const assetResponse = await env.ASSETS.fetch(request);
  const headers = new Headers(assetResponse.headers);
  const contentType = headers.get("Content-Type")?.toLowerCase() ?? "";
  applySecurityHeaders(headers, contentType.startsWith("text/html"));
  return new Response(assetResponse.body, {
    status: assetResponse.status,
    statusText: assetResponse.statusText,
    headers,
  });
}

export default {
  async fetch(request: Request, env: Env, _ctx: ExecutionContext): Promise<Response> {
    const rawPath = extractRawPathname(request.url);
    const url = new URL(request.url);

    try {
      if (rawPath === "/download" || rawPath.startsWith("/download/")) {
        if (rawPath === "/download" || hasRawTraversal(request.url)) {
          return jsonResponse({ error: "Invalid download path" }, 400);
        }
        return await handleDownload(request, env, rawPath, url);
      }

      if (rawPath === "/api/downloads.json" || rawPath === "/downloads.json") {
        return await handleDownloadsJson(request, env, url);
      }

      if (rawPath === "/latest.json") {
        return await handleStaticLatestJson(request, env, url);
      }

      if (rawPath.startsWith("/api/updater/")) {
        if (hasRawTraversal(request.url)) {
          return jsonResponse({ error: "Invalid updater path" }, 400);
        }
        return await handleDynamicUpdater(request, env, rawPath, url);
      }

      if (rawPath === "/SHA256SUMS.txt") {
        return await handleChecksums(request, env, url);
      }

      if (rawPath === "/install.sh") {
        return await handleInstallScript(request, env);
      }

      if (rawPath.startsWith("/api/")) {
        return jsonResponse({ error: "Not found" }, 404);
      }

      return await handleStaticAsset(request, env);
    } catch (error) {
      console.error(
        JSON.stringify({
          message: "unhandled worker error",
          path: url.pathname,
          method: request.method,
          error: error instanceof Error ? error.message : String(error),
        }),
      );
      return jsonResponse({ error: "Internal server error" }, 500);
    }
  },
} satisfies ExportedHandler<Env>;
