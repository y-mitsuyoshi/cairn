// @vitest-environment node
import { afterEach, describe, expect, it, vi } from "vitest";
import worker, {
  isAllowedDownloadFilename,
  isSafeManifestUrl,
  type CairnWorkerEnv,
} from "../../worker/index";
import { isSemVerNewer, parseSemVer } from "../../worker/semver";

function createMockCtx(): ExecutionContext {
  return {
    waitUntil: vi.fn(),
    passThroughOnException: vi.fn(),
  };
}

function createR2Object(key: string, payload: string | Uint8Array, contentType?: string): R2ObjectBody {
  const bytes = typeof payload === "string" ? new TextEncoder().encode(payload) : payload;
  const body = new ReadableStream<Uint8Array>({
    start(controller) {
      controller.enqueue(bytes);
      controller.close();
    },
  });
  return {
    key,
    size: bytes.byteLength,
    etag: `etag-${key}`,
    httpEtag: `"etag-${key}"`,
    httpMetadata: contentType ? { contentType } : undefined,
    body,
    writeHttpMetadata(headers: Headers) {
      if (contentType) headers.set("Content-Type", contentType);
    },
    async text() {
      return new TextDecoder().decode(bytes);
    },
    async json<T = unknown>() {
      return JSON.parse(new TextDecoder().decode(bytes)) as T;
    },
    async arrayBuffer() {
      return bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength) as ArrayBuffer;
    },
  };
}

function createMockR2(entries: Record<string, string | Uint8Array>): R2Bucket {
  return {
    get: vi.fn(async (key: string) => {
      const val = entries[key];
      if (val === undefined) return null;
      return createR2Object(key, val);
    }),
  };
}

function createMockAssets(files: Record<string, { body: string; contentType: string }>): Fetcher {
  return {
    fetch: vi.fn(async (input: Request | string | URL) => {
      const urlStr = typeof input === "string" ? input : input instanceof URL ? input.toString() : input.url;
      const pathname = new URL(urlStr).pathname;
      const hit = files[pathname];
      if (!hit) {
        return new Response("Not Found", { status: 404 });
      }
      return new Response(hit.body, {
        status: 200,
        headers: { "Content-Type": hit.contentType },
      });
    }),
  };
}

const SAMPLE_DOWNLOADS_JSON = JSON.stringify({
  schemaVersion: 1,
  product: "cairn",
  version: "0.2.0",
  tag: "v0.2.0",
  releaseDate: "2026-12-13T00:00:00Z",
  repository: "y-mitsuyoshi/cairn",
  releaseNotesUrl: "https://github.com/y-mitsuyoshi/cairn/releases/tag/v0.2.0",
  checksumsUrl: "https://github.com/y-mitsuyoshi/cairn/releases/latest/download/SHA256SUMS.txt",
  signed: { windowsAuthenticode: false, macosNotarized: false, tauriUpdater: true },
  platforms: {
    "windows-x64-nsis": {
      os: "windows",
      arch: "x64",
      format: "exe",
      installerType: "nsis",
      label: "Windows (x64 Installer)",
      filename: "cairn-windows-x64-setup.exe",
      url: "https://github.com/y-mitsuyoshi/cairn/releases/latest/download/cairn-windows-x64-setup.exe",
      versionedUrl:
        "https://github.com/y-mitsuyoshi/cairn/releases/download/v0.2.0/cairn-windows-x64-setup.exe",
      sizeBytes: 28_000_000,
      sha256: "a".repeat(64),
      osRequirement: "Windows 10 / 11 (64-bit)",
      recommended: true,
    },
  },
});

const SAMPLE_LATEST_JSON = JSON.stringify({
  version: "0.2.0",
  notes: "cairn v0.2.0 release notes",
  pub_date: "2026-12-13T00:00:00Z",
  platforms: {
    "windows-x86_64": {
      signature: "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZQ==",
      url: "https://github.com/y-mitsuyoshi/cairn/releases/download/v0.2.0/cairn-windows-x64-setup.exe",
    },
    "darwin-aarch64": {
      signature: "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZQ==",
      url: "https://github.com/y-mitsuyoshi/cairn/releases/download/v0.2.0/cairn-macos-arm64.dmg.tar.gz",
    },
  },
});

describe("Cloudflare Worker release download & auto-updater feed", () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("compares SemVer 2.0.0 versions accurately and fails closed on invalid input", () => {
    expect(parseSemVer("0.2.0")).toEqual({ major: 0, minor: 2, patch: 0, prerelease: [] });
    expect(isSemVerNewer("0.2.0", "0.1.0")).toBe(true);
    expect(isSemVerNewer("0.2.0", "0.2.0-beta.1")).toBe(true);
    expect(isSemVerNewer("0.2.0-beta.2", "0.2.0-beta.1")).toBe(true);
    expect(isSemVerNewer("0.2.0", "0.2.0")).toBe(false);
    expect(isSemVerNewer("0.1.0", "0.2.0")).toBe(false);
    expect(isSemVerNewer("not-a-version", "0.1.0")).toBe(false);
    expect(isSemVerNewer("0.2.0", "../etc/passwd")).toBe(false);
  });

  it("enforces strict filename allowlist and blocks traversal / SSRF attempts", async () => {
    expect(isAllowedDownloadFilename("cairn-windows-x64-setup.exe")).toBe(true);
    expect(isAllowedDownloadFilename("cairn-macos-arm64.dmg.tar.gz.sig")).toBe(true);
    expect(isAllowedDownloadFilename("SHA256SUMS.txt")).toBe(true);

    expect(isAllowedDownloadFilename("../secret")).toBe(false);
    expect(isAllowedDownloadFilename("%2e%2e/secret")).toBe(false);
    expect(isAllowedDownloadFilename(".env")).toBe(false);
    expect(isAllowedDownloadFilename("cairn-..exe")).toBe(false);
    expect(isAllowedDownloadFilename("https://evil.example/cairn-windows-x64-setup.exe")).toBe(false);

    const fetchSpy = vi.spyOn(globalThis, "fetch");
    const r2 = createMockR2({});
    const env: CairnWorkerEnv = {
      ASSETS: createMockAssets({}),
      GITHUB_REPO: "y-mitsuyoshi/cairn",
      RELEASES_BUCKET: r2,
    };

    const badPaths = [
      "/download/..%2fsecret",
      "/download/%2e%2e%2fsecret",
      "/download/%252e%252e/secret",
      "/download/.env",
      "/download/cairn-..exe",
      "/download/https://evil.example/payload.exe",
      "/download/arbitrary.sh",
      "/download/",
    ];

    for (const path of badPaths) {
      const resp = await worker.fetch!(
        new Request(`https://cairn.example.com${path}`),
        env,
        createMockCtx(),
      );
      expect(resp.status, `expected 400 for ${path}`).toBe(400);
      expect(resp.headers.get("X-Content-Type-Options")).toBe("nosniff");
    }

    // WHATWG URL normalizes /download/../secret and /download/%2e%2e/secret to /secret
    // before Worker dispatch -> misses R2 & GitHub, returns 404 from ASSETS with nosniff.
    for (const normalizedPath of ["/download/../secret", "/download/%2e%2e/secret"]) {
      const normalizedResp = await worker.fetch!(
        new Request(`https://cairn.example.com${normalizedPath}`),
        env,
        createMockCtx(),
      );
      expect(normalizedResp.status, `expected 404 for ${normalizedPath}`).toBe(404);
      expect(normalizedResp.headers.get("X-Content-Type-Options")).toBe("nosniff");
    }

    expect(r2.get).not.toHaveBeenCalled();
    expect(fetchSpy).not.toHaveBeenCalled();
  });

  it("streams /download/cairn-windows-x64-setup.exe from R2 with attachment and security headers", async () => {
    const payload = new Uint8Array([0x4d, 0x5a, 0x90, 0x00, 0x03, 0x00]);
    const r2 = createMockR2({
      "latest/cairn-windows-x64-setup.exe": payload,
    });
    const env: CairnWorkerEnv = {
      ASSETS: createMockAssets({}),
      GITHUB_REPO: "y-mitsuyoshi/cairn",
      RELEASES_BUCKET: r2,
    };

    const resp = await worker.fetch!(
      new Request("https://cairn.example.com/download/cairn-windows-x64-setup.exe"),
      env,
      createMockCtx(),
    );

    expect(resp.status).toBe(200);
    expect(resp.headers.get("Content-Disposition")).toBe(
      'attachment; filename="cairn-windows-x64-setup.exe"',
    );
    expect(resp.headers.get("X-Content-Type-Options")).toBe("nosniff");
    expect(resp.headers.get("Referrer-Policy")).toBe("no-referrer");
    expect(resp.headers.get("X-Frame-Options")).toBe("DENY");
    expect(resp.headers.get("X-Cairn-Release-Source")).toBe("r2");
    expect(resp.headers.get("Cache-Control")).toContain("public");

    const received = new Uint8Array(await resp.arrayBuffer());
    expect(Array.from(received)).toEqual(Array.from(payload));
  });

  it("rewrites /api/downloads.json URLs to same-origin /download/... from R2 and bundled ASSETS fallback", async () => {
    // Case 1: Served from R2
    const r2Env: CairnWorkerEnv = {
      ASSETS: createMockAssets({}),
      GITHUB_REPO: "y-mitsuyoshi/cairn",
      RELEASES_BUCKET: createMockR2({
        "latest/downloads.json": SAMPLE_DOWNLOADS_JSON,
      }),
    };

    const r2Resp = await worker.fetch!(
      new Request("https://cairn.example.com/api/downloads.json"),
      r2Env,
      createMockCtx(),
    );
    expect(r2Resp.status).toBe(200);
    expect(r2Resp.headers.get("Access-Control-Allow-Origin")).toBe("*");
    expect(r2Resp.headers.get("X-Cairn-Release-Source")).toBe("r2");

    const r2Data = (await r2Resp.json()) as {
      checksumsUrl: string;
      platforms: Record<string, { url: string }>;
    };
    expect(r2Data.platforms["windows-x64-nsis"]?.url).toBe(
      "https://cairn.example.com/download/cairn-windows-x64-setup.exe",
    );
    expect(r2Data.checksumsUrl).toBe("https://cairn.example.com/SHA256SUMS.txt");

    // Case 2: R2 unbound + GitHub returns 404 -> falls back cleanly to bundled ASSETS /downloads.json
    vi.spyOn(globalThis, "fetch").mockResolvedValue(new Response("Not Found", { status: 404 }));
    const fallbackEnv: CairnWorkerEnv = {
      ASSETS: createMockAssets({
        "/downloads.json": {
          body: SAMPLE_DOWNLOADS_JSON,
          contentType: "application/json",
        },
      }),
      GITHUB_REPO: "y-mitsuyoshi/cairn",
    };

    const fallbackResp = await worker.fetch!(
      new Request("https://cairn.example.com/api/downloads.json"),
      fallbackEnv,
      createMockCtx(),
    );
    expect(fallbackResp.status).toBe(200);
    expect(fallbackResp.headers.get("X-Cairn-Release-Source")).toBe("bundled");
    const fallbackData = (await fallbackResp.json()) as {
      platforms: Record<string, { url: string }>;
    };
    expect(fallbackData.platforms["windows-x64-nsis"]?.url).toBe(
      "https://cairn.example.com/download/cairn-windows-x64-setup.exe",
    );
  });

  it("serves Tauri v2 dynamic updater feed: 200 when newer, 204 when current_version >= latest", async () => {
    const env: CairnWorkerEnv = {
      ASSETS: createMockAssets({}),
      GITHUB_REPO: "y-mitsuyoshi/cairn",
      RELEASES_BUCKET: createMockR2({
        "latest/latest.json": SAMPLE_LATEST_JSON,
      }),
    };

    // Older client -> 200 OK with R2-rewritten same-origin download URLs
    const updateResp = await worker.fetch!(
      new Request("https://cairn.example.com/api/updater/windows-x86_64/x86_64/0.1.0"),
      env,
      createMockCtx(),
    );
    expect(updateResp.status).toBe(200);
    const body = (await updateResp.json()) as {
      version: string;
      notes: string;
      pub_date: string;
      platforms: Record<string, { signature: string; url: string }>;
    };
    expect(body.version).toBe("0.2.0");
    expect(body.notes).toBe("cairn v0.2.0 release notes");
    expect(body.platforms["windows-x86_64"]?.url).toBe(
      "https://cairn.example.com/download/cairn-windows-x64-setup.exe",
    );

    // Tauri split target/arch format (/windows/x86_64/0.1.0) also matches windows-x86_64
    const splitResp = await worker.fetch!(
      new Request("https://cairn.example.com/api/updater/windows/x86_64/0.1.0"),
      env,
      createMockCtx(),
    );
    expect(splitResp.status).toBe(200);

    // Up-to-date client (0.2.0 == 0.2.0) -> 204 No Content
    const sameResp = await worker.fetch!(
      new Request("https://cairn.example.com/api/updater/windows-x86_64/x86_64/0.2.0"),
      env,
      createMockCtx(),
    );
    expect(sameResp.status).toBe(204);

    // Newer client (0.3.0 > 0.2.0) -> 204 No Content
    const newerResp = await worker.fetch!(
      new Request("https://cairn.example.com/api/updater/windows-x86_64/x86_64/0.3.0"),
      env,
      createMockCtx(),
    );
    expect(newerResp.status).toBe(204);

    // Invalid semver -> 400 Bad Request
    const badVersion = await worker.fetch!(
      new Request("https://cairn.example.com/api/updater/windows-x86_64/x86_64/not-semver"),
      env,
      createMockCtx(),
    );
    expect(badVersion.status).toBe(400);
  });

  it("attaches strict CSP and security headers on HTML asset responses", async () => {
    const env: CairnWorkerEnv = {
      ASSETS: createMockAssets({
        "/": { body: "<!doctype html><html><body>cairn</body></html>", contentType: "text/html; charset=utf-8" },
      }),
      GITHUB_REPO: "y-mitsuyoshi/cairn",
    };

    const resp = await worker.fetch!(
      new Request("https://cairn.example.com/"),
      env,
      createMockCtx(),
    );
    expect(resp.status).toBe(200);
    expect(resp.headers.get("Content-Security-Policy")).toContain("default-src 'self'");
    expect(resp.headers.get("Content-Security-Policy")).toContain("frame-ancestors 'none'");
    expect(resp.headers.get("X-Content-Type-Options")).toBe("nosniff");
    expect(resp.headers.get("X-Frame-Options")).toBe("DENY");
  });

  it("injects validated MICROSOFT_STORE_URL into /api/downloads.json and strips untrusted values", async () => {
    const validEnv: CairnWorkerEnv = {
      ASSETS: createMockAssets({}),
      RELEASES_BUCKET: createMockR2({
        "latest/downloads.json": SAMPLE_DOWNLOADS_JSON,
      }),
      GITHUB_REPO: "y-mitsuyoshi/cairn",
      MICROSOFT_STORE_URL: "https://apps.microsoft.com/detail/9NTESTCAIRN0",
    };

    const validResp = await worker.fetch!(
      new Request("https://cairn.example.com/api/downloads.json"),
      validEnv,
      createMockCtx(),
    );
    expect(validResp.status).toBe(200);
    expect(validResp.headers.get("X-Cairn-Release-Source")).toBe("r2");
    const validPayload = (await validResp.json()) as { microsoftStoreUrl?: string };
    expect(validPayload.microsoftStoreUrl).toBe("https://apps.microsoft.com/detail/9NTESTCAIRN0");

    const unsafeEnv: CairnWorkerEnv = {
      ASSETS: createMockAssets({}),
      RELEASES_BUCKET: createMockR2({
        "latest/downloads.json": SAMPLE_DOWNLOADS_JSON,
      }),
      GITHUB_REPO: "y-mitsuyoshi/cairn",
      MICROSOFT_STORE_URL: "https://evil.example.com/fake-store",
    };

    const unsafeResp = await worker.fetch!(
      new Request("https://cairn.example.com/api/downloads.json"),
      unsafeEnv,
      createMockCtx(),
    );
    expect(unsafeResp.status).toBe(200);
    expect(unsafeResp.headers.get("X-Cairn-Release-Source")).toBe("r2");
    const unsafePayload = (await unsafeResp.json()) as { microsoftStoreUrl?: string };
    expect(unsafePayload.microsoftStoreUrl).toBeUndefined();
  });

  it("serves /install.sh as plain text with security headers and rejects POST", async () => {
    const env: CairnWorkerEnv = {
      ASSETS: createMockAssets({
        "/install.sh": {
          body: "#!/bin/sh\nset -eu\necho cairn\n",
          contentType: "application/x-sh",
        },
      }),
      GITHUB_REPO: "y-mitsuyoshi/cairn",
    };

    const resp = await worker.fetch!(
      new Request("https://cairn.example.com/install.sh"),
      env,
      createMockCtx(),
    );
    expect(resp.status).toBe(200);
    expect(resp.headers.get("Content-Type")).toBe("text/plain; charset=utf-8");
    expect(resp.headers.get("X-Content-Type-Options")).toBe("nosniff");
    expect(resp.headers.get("X-Frame-Options")).toBe("DENY");
    expect(resp.headers.get("Strict-Transport-Security")).toContain("max-age=31536000");
    expect(await resp.text()).toContain("#!/bin/sh");

    const postResp = await worker.fetch!(
      new Request("https://cairn.example.com/install.sh", { method: "POST" }),
      env,
      createMockCtx(),
    );
    expect(postResp.status).toBe(405);
  });

  it("never serves stable GitHub or bundled metadata/binaries when ?channel=beta has no R2 beta artifact", async () => {
    const fetchSpy = vi
      .spyOn(globalThis, "fetch")
      .mockResolvedValue(new Response(SAMPLE_DOWNLOADS_JSON, { status: 200 }));
    const env: CairnWorkerEnv = {
      ASSETS: createMockAssets({
        "/downloads.json": { body: SAMPLE_DOWNLOADS_JSON, contentType: "application/json" },
      }),
      GITHUB_REPO: "y-mitsuyoshi/cairn",
      RELEASES_BUCKET: createMockR2({
        "latest/downloads.json": SAMPLE_DOWNLOADS_JSON,
        "latest/cairn-windows-x64-setup.exe": new Uint8Array([1, 2, 3]),
      }),
    };

    const metaResp = await worker.fetch!(
      new Request("https://cairn.example.com/api/downloads.json?channel=beta"),
      env,
      createMockCtx(),
    );
    expect(metaResp.status).toBe(404);

    const binResp = await worker.fetch!(
      new Request("https://cairn.example.com/download/cairn-windows-x64-setup.exe?channel=beta"),
      env,
      createMockCtx(),
    );
    expect(binResp.status).toBe(404);
    expect(fetchSpy).not.toHaveBeenCalled();
  });

  it("uses short revalidated Cache-Control (never s-maxage=3600) on mutable /download and metadata routes", async () => {
    const env: CairnWorkerEnv = {
      ASSETS: createMockAssets({
        "/install.sh": { body: "#!/bin/sh\necho ok\n", contentType: "application/x-sh" },
      }),
      GITHUB_REPO: "y-mitsuyoshi/cairn",
      RELEASES_BUCKET: createMockR2({
        "latest/cairn-windows-x64-setup.exe": new Uint8Array([0x4d, 0x5a]),
        "latest/SHA256SUMS.txt": `${"a".repeat(64)}  cairn-windows-x64-setup.exe\n`,
        "latest/downloads.json": SAMPLE_DOWNLOADS_JSON,
        "latest/latest.json": SAMPLE_LATEST_JSON,
      }),
    };

    for (const path of [
      "/download/cairn-windows-x64-setup.exe",
      "/SHA256SUMS.txt",
      "/api/downloads.json",
      "/latest.json",
      "/install.sh",
    ]) {
      const resp = await worker.fetch!(
        new Request(`https://cairn.example.com${path}`),
        env,
        createMockCtx(),
      );
      expect(resp.status, `status for ${path}`).toBe(200);
      const cc = resp.headers.get("Cache-Control") ?? "";
      expect(cc, `s-maxage=3600 must not be set on mutable route ${path}`).not.toContain(
        "s-maxage=3600",
      );
      expect(cc, `expected must-revalidate on ${path}`).toContain("must-revalidate");
      expect(cc, `expected short s-maxage=60 on ${path}`).toContain("s-maxage=60");
    }
  });

  it("validates manifest URLs strictly in isSafeManifestUrl, /api/downloads.json, and /latest.json", async () => {
    expect(isSafeManifestUrl("https://github.com/y-mitsuyoshi/cairn/releases/tag/v0.3.0")).toBe(
      true,
    );
    expect(isSafeManifestUrl("/download/cairn-windows-x64-setup.exe")).toBe(true);
    expect(isSafeManifestUrl("/download/cairn-windows-x64-setup.exe?channel=beta")).toBe(true);

    for (const badUrl of [
      "javascript:alert(1)",
      "JAVASCRIPT:alert(1)",
      "data:text/html,<script>alert(1)</script>",
      "http://github.com/y-mitsuyoshi/cairn/releases/latest/download/cairn-windows-x64-setup.exe",
      "//evil.example/cairn-windows-x64-setup.exe",
      "https://user:pass@evil.example/cairn-windows-x64-setup.exe",
      "/download/../secret",
      "/download/evil.sh",
      "/download/cairn-windows-x64-setup.exe?channel=evil",
      "/arbitrary/path",
      "vbscript:msgbox(1)",
      "",
    ]) {
      expect(isSafeManifestUrl(badUrl), `should reject ${badUrl}`).toBe(false);
    }

    // Malicious /api/downloads.json entries must be sanitized or dropped
    const poisonedDownloads = JSON.stringify({
      schemaVersion: 1,
      product: "cairn",
      version: "0.3.0",
      tag: "v0.3.0",
      channel: "stable",
      repository: "evil/../../escape",
      releaseNotesUrl: "javascript:alert('notes')",
      checksumsUrl: "data:text/plain,evil",
      microsoftStoreUrl: "http://apps.microsoft.com/detail/insecure",
      platforms: {
        "windows-x64-nsis": {
          os: "windows",
          arch: "x64",
          filename: "cairn-windows-x64-setup.exe",
          url: "javascript:alert('win')",
          versionedUrl: "//evil.example/cairn-windows-x64-setup.exe",
        },
        "evil-platform": {
          os: "linux",
          arch: "x64",
          filename: "../not-allowed.sh",
          url: "javascript:alert('evil')",
        },
        "http-platform": {
          os: "linux",
          arch: "x64",
          filename: "evil.sh",
          url: "http://evil.example/evil.sh",
        },
      },
    });

    const dlEnv: CairnWorkerEnv = {
      ASSETS: createMockAssets({}),
      GITHUB_REPO: "y-mitsuyoshi/cairn",
      RELEASES_BUCKET: createMockR2({
        "latest/downloads.json": poisonedDownloads,
      }),
    };

    const dlResp = await worker.fetch!(
      new Request("https://cairn.example.com/api/downloads.json"),
      dlEnv,
      createMockCtx(),
    );
    expect(dlResp.status).toBe(200);
    const dlBody = (await dlResp.json()) as {
      repository: string;
      releaseNotesUrl: string;
      checksumsUrl: string;
      microsoftStoreUrl?: string;
      platforms: Record<string, { url?: string; versionedUrl?: string }>;
    };
    expect(dlBody.repository).toBe("y-mitsuyoshi/cairn");
    expect(dlBody.releaseNotesUrl).toBe("https://github.com/y-mitsuyoshi/cairn/releases");
    expect(dlBody.checksumsUrl).toBe("https://cairn.example.com/SHA256SUMS.txt");
    expect(dlBody.microsoftStoreUrl).toBeUndefined();
    expect(dlBody.platforms["windows-x64-nsis"]?.url).toBe(
      "https://cairn.example.com/download/cairn-windows-x64-setup.exe",
    );
    expect(dlBody.platforms["windows-x64-nsis"]?.versionedUrl).toBeUndefined();
    expect(dlBody.platforms["evil-platform"]).toBeUndefined();
    expect(dlBody.platforms["http-platform"]).toBeUndefined();

    // Malicious /latest.json & /api/updater URLs must fail closed with 502
    for (const badUpdaterUrl of [
      "javascript:alert(1)",
      "data:application/octet-stream,abc",
      "http://evil.example/cairn-windows-x64-setup.exe",
      "//evil.example/cairn-windows-x64-setup.exe",
    ]) {
      const poisonedLatest = JSON.stringify({
        version: "0.9.0",
        platforms: {
          "windows-x86_64": {
            signature: "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZQ==",
            url: badUpdaterUrl,
          },
        },
      });
      const updEnv: CairnWorkerEnv = {
        ASSETS: createMockAssets({}),
        GITHUB_REPO: "y-mitsuyoshi/cairn",
        RELEASES_BUCKET: createMockR2({ "latest/latest.json": poisonedLatest }),
      };

      const staticResp = await worker.fetch!(
        new Request("https://cairn.example.com/latest.json"),
        updEnv,
        createMockCtx(),
      );
      expect(staticResp.status, `/latest.json should reject ${badUpdaterUrl}`).toBe(502);

      const dynResp = await worker.fetch!(
        new Request("https://cairn.example.com/api/updater/windows-x86_64/x86_64/0.1.0"),
        updEnv,
        createMockCtx(),
      );
      expect(dynResp.status, `/api/updater should reject ${badUpdaterUrl}`).toBe(502);
    }
  });

  it("refuses to serve a beta-tagged downloads.json on the stable channel", async () => {
    const betaManifest = JSON.stringify({
      ...JSON.parse(SAMPLE_DOWNLOADS_JSON),
      channel: "beta",
      version: "0.4.0-beta.1",
      tag: "v0.4.0-beta.1",
    });
    const env: CairnWorkerEnv = {
      ASSETS: createMockAssets({
        "/downloads.json": { body: betaManifest, contentType: "application/json" },
      }),
      GITHUB_REPO: "y-mitsuyoshi/cairn",
      RELEASES_BUCKET: createMockR2({
        "latest/downloads.json": betaManifest,
      }),
    };

    const resp = await worker.fetch!(
      new Request("https://cairn.example.com/api/downloads.json"),
      env,
      createMockCtx(),
    );
    expect(resp.status).toBe(404);
  });
});
