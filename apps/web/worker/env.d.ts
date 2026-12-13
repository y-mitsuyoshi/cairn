/// Ambient Cloudflare Workers runtime types for @cairn/web.
/// Kept minimal and strictly typed so `tsc --noEmit` verifies both `src/` and `worker/`
/// without requiring an external `@cloudflare/workers-types` package.

interface R2HTTPMetadata {
  readonly contentType?: string | undefined;
  readonly contentLanguage?: string | undefined;
  readonly contentDisposition?: string | undefined;
  readonly contentEncoding?: string | undefined;
  readonly cacheControl?: string | undefined;
}

interface R2Object {
  readonly key: string;
  readonly size: number;
  readonly etag: string;
  readonly httpEtag: string;
  readonly httpMetadata?: R2HTTPMetadata | undefined;
  writeHttpMetadata(headers: Headers): void;
}

interface R2ObjectBody extends R2Object {
  readonly body: ReadableStream<Uint8Array>;
  text(): Promise<string>;
  json<T = unknown>(): Promise<T>;
  arrayBuffer(): Promise<ArrayBuffer>;
}

interface R2Bucket {
  get(key: string): Promise<R2ObjectBody | null>;
  head?(key: string): Promise<R2Object | null>;
}

interface Fetcher {
  fetch(input: Request | string | URL, init?: RequestInit): Promise<Response>;
}

interface ExecutionContext {
  waitUntil(promise: Promise<unknown>): void;
  passThroughOnException(): void;
}

interface ExportedHandler<Env = unknown> {
  fetch?(request: Request, env: Env, ctx: ExecutionContext): Response | Promise<Response>;
}

interface Env {
  readonly ASSETS: Fetcher;
  readonly GITHUB_REPO?: string | undefined;
  readonly GITHUB_TOKEN?: string | undefined;
  readonly MICROSOFT_STORE_URL?: string | undefined;
  readonly RELEASES_BUCKET?: R2Bucket | undefined;
}
