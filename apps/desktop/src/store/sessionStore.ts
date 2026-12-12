import { create } from "zustand";

import {
  type AppSettings,
  type CairnIpcClient,
  type CollectionMeta,
  type ConnectMysqlRequest,
  type ConnectPostgresRequest,
  type ConnectRedisRequest,
  type ConnectResponse,
  type ConnectSpannerSidecarRequest,
  type ConnectionConfig,
  type DecodedArrowPage,
  type EffectiveSecurityPolicy,
  type EngineId,
  type EnvironmentTag,
  type KvTreeNode,
  type KvValueEntry,
  type QueryResultMeta,
  type RedisTopologyConfig,
  type RelationalSchema,
  type SaveProfileRequest,
  type SshConnectInput,
  type TlsConfig,
  decodeArrowIpcBytes,
  isIpcError,
  tauriIpcClient,
} from "../ipc/client";
import { computeBoundedPageWindow } from "../utils/documentUtils";

export const DEFAULT_PAGE_SIZE = 200;
export const DEFAULT_KV_SCAN_COUNT = 200;

export type ActiveParadigm = "relational" | "document" | "key_value";
export type SpannerDialect = "google_sql" | "postgres";
export type RedisTopologyMode = "standalone" | "cluster" | "sentinel";

export interface PendingConfirmation {
  sql: string;
  reason: string;
}

export interface PendingKvConfirmation {
  command: string[];
  reason: string;
}

export interface ConnectionFormPatch {
  engine?: EngineId;
  filePath?: string;
  environment?: EnvironmentTag;
  readOnly?: boolean;
  host?: string;
  port?: string;
  database?: string;
  username?: string;
  password?: string;
  tlsEnabled?: boolean;
  tlsAcceptInvalidCerts?: boolean;
  tlsCaCertPem?: string;
  tlsClientCertPem?: string;
  tlsClientKeyPem?: string;
  sshEnabled?: boolean;
  sshHost?: string;
  sshPort?: string;
  sshUsername?: string;
  sshPassword?: string;
  sshPrivateKeyPem?: string;
  sshPassphrase?: string;
  sshTrustOnFirstUse?: boolean;
  spannerProjectId?: string;
  spannerInstanceId?: string;
  spannerDatabaseId?: string;
  spannerDialect?: SpannerDialect;
  spannerStaleReadSecs?: string;
  spannerEmulatorHost?: string;
  spannerBinaryPath?: string;
  mongoUri?: string;
  mongoDefaultDatabase?: string;
  mongoPreferSecondaryRead?: boolean;
  mongoMaxTimeMs?: string;
  redisTopologyMode?: RedisTopologyMode;
  redisUrl?: string;
  redisNodes?: string;
  redisSentinelServiceName?: string;
  redisUsername?: string;
  redisPassword?: string;
  redisTlsEnabled?: boolean;
}

export interface SessionState {
  engine: EngineId;
  activeParadigm: ActiveParadigm;
  filePath: string;
  environment: EnvironmentTag;
  readOnly: boolean;

  // Relational network / TLS / SSH form fields
  host: string;
  port: string;
  database: string;
  username: string;
  password: string;
  tlsEnabled: boolean;
  tlsAcceptInvalidCerts: boolean;
  tlsCaCertPem: string;
  tlsClientCertPem: string;
  tlsClientKeyPem: string;
  sshEnabled: boolean;
  sshHost: string;
  sshPort: string;
  sshUsername: string;
  sshPassword: string;
  sshPrivateKeyPem: string;
  sshPassphrase: string;
  sshTrustOnFirstUse: boolean;

  // Cloud Spanner Sidecar form fields
  spannerProjectId: string;
  spannerInstanceId: string;
  spannerDatabaseId: string;
  spannerDialect: SpannerDialect;
  spannerStaleReadSecs: string;
  spannerEmulatorHost: string;
  spannerBinaryPath: string;

  // MongoDB form fields
  mongoUri: string;
  mongoDefaultDatabase: string;
  mongoPreferSecondaryRead: boolean;
  mongoMaxTimeMs: string;

  // Redis / Valkey form fields
  redisTopologyMode: RedisTopologyMode;
  redisUrl: string;
  redisNodes: string;
  redisSentinelServiceName: string;
  redisUsername: string;
  redisPassword: string;
  redisTlsEnabled: boolean;

  // Saved profiles & settings / security policy
  profiles: ConnectionConfig[];
  selectedProfileId: string | null;
  profileName: string;
  appSettings: AppSettings;
  securityPolicy: EffectiveSecurityPolicy | null;

  // Active connection & Relational SQL state
  connection: ConnectResponse | null;
  schema: RelationalSchema | null;
  sql: string;
  isConnecting: boolean;
  isExecuting: boolean;
  activeRequestId: string | null;
  resultMeta: QueryResultMeta | null;
  pageOffset: number;
  pageSize: number;
  pageData: DecodedArrowPage | null;
  pendingConfirmation: PendingConfirmation | null;
  errorMessage: string | null;

  // Document (MongoDB) state
  collections: CollectionMeta[];
  docDatabase: string;
  docCollection: string;
  docFilterJson: string;
  docProjectionJson: string;
  docSortJson: string;
  docLimit: number;
  docSessionId: string | null;
  docTotalItems: number;
  docPageOffset: number;
  docPageSize: number;
  documents: Record<string, unknown>[];
  docElapsedMs: number | null;
  isDocLoading: boolean;

  // Key-Value (Redis / Valkey) state
  kvTree: KvTreeNode[];
  kvNextCursor: number;
  kvPattern: string;
  kvCount: number;
  kvDelimiter: string;
  kvSelectedValue: KvValueEntry | null;
  kvCliOutput: string[];
  isKvLoading: boolean;
  pendingKvConfirmation: PendingKvConfirmation | null;

  // Setters
  setEngine(engine: EngineId): void;
  setActiveParadigm(paradigm: ActiveParadigm): void;
  setFilePath(filePath: string): void;
  setEnvironment(env: EnvironmentTag): void;
  setReadOnly(readOnly: boolean): void;
  setProfileName(name: string): void;
  updateConnectionForm(patch: ConnectionFormPatch): void;
  setSql(sql: string): void;
  dismissConfirmation(): void;
  setDocDatabase(db: string): void;
  setDocCollection(col: string): void;
  setDocFilterJson(filter: string): void;
  setDocProjectionJson(projection: string): void;
  setDocSortJson(sort: string): void;
  setDocLimit(limit: number): void;
  setKvDelimiter(delim: string): void;
  setKvPattern(pat: string): void;
  dismissKvConfirmation(): void;

  // Lifecycle & Profile / Settings actions
  connect(): Promise<void>;
  disconnect(): Promise<void>;
  refreshSchema(): Promise<void>;
  loadProfiles(): Promise<void>;
  saveCurrentProfile(): Promise<void>;
  selectProfile(profile: ConnectionConfig): void;
  clearSelectedProfile(): void;
  deleteProfile(profileId: string): Promise<void>;
  loadAppSettings(): Promise<void>;
  toggleAirGapped(enabled: boolean): Promise<void>;

  // Relational SQL actions
  executeQuery(confirmedDangerous?: boolean): Promise<void>;
  loadPage(offset: number): Promise<void>;
  cancelActiveQuery(): Promise<void>;
  closeResultSession(): Promise<void>;

  // Document actions
  refreshCollections(): Promise<void>;
  executeDocumentFind(): Promise<void>;
  loadDocumentPage(offset: number): Promise<void>;
  closeNdjsonSession(): Promise<void>;

  // Key-Value actions
  scanKvKeys(cursor?: number): Promise<void>;
  selectKvKey(key: string): Promise<void>;
  runKvCommand(parts: string[], confirmedDangerous?: boolean): Promise<void>;
}

const DEFAULT_PORTS: Partial<Record<EngineId, string>> = {
  postgres: "5432",
  mysql: "3306",
  maria_db: "3306",
  ti_db: "4000",
  mongo_db: "27017",
  redis: "6379",
  valkey: "6379",
};

const KNOWN_DEFAULT_PORT_VALUES = new Set(Object.values(DEFAULT_PORTS));

function formatError(err: unknown): string {
  if (isIpcError(err)) {
    return `[${err.code}] ${err.message}`;
  }
  if (err instanceof Error) {
    return err.message;
  }
  return String(err);
}

function parseOptionalInt(raw: string): number | undefined {
  const trimmed = raw.trim();
  if (!trimmed) {
    return undefined;
  }
  const parsed = Number.parseInt(trimmed, 10);
  return Number.isFinite(parsed) && parsed >= 0 ? parsed : undefined;
}

function generateUuid(): string {
  if (typeof crypto !== "undefined" && typeof crypto.randomUUID === "function") {
    return crypto.randomUUID();
  }
  return "00000000-0000-4000-8000-000000000000";
}

function encodeRfc3986Userinfo(raw: string): string {
  return encodeURIComponent(raw).replace(
    /[!'()*]/g,
    (c) => `%${c.charCodeAt(0).toString(16).toUpperCase()}`,
  );
}

function normalizeUriUserinfo(rawUser: string): string {
  try {
    return encodeRfc3986Userinfo(decodeURIComponent(rawUser));
  } catch {
    return encodeRfc3986Userinfo(rawUser);
  }
}

function sanitizeUriPassword(uri: string): string {
  const schemeIdx = uri.indexOf("://");
  if (schemeIdx === -1) {
    return uri;
  }
  const scheme = uri.slice(0, schemeIdx);
  const rest = uri.slice(schemeIdx + 3);
  const slashIdx = rest.search(/[/?#]/);
  const authority = slashIdx === -1 ? rest : rest.slice(0, slashIdx);
  const suffix = slashIdx === -1 ? "" : rest.slice(slashIdx);
  const atIdx = authority.lastIndexOf("@");
  if (atIdx === -1) {
    return uri;
  }
  const userinfo = authority.slice(0, atIdx);
  const hostPort = authority.slice(atIdx + 1);
  const colonIdx = userinfo.indexOf(":");
  if (colonIdx === -1) {
    return uri;
  }
  const user = userinfo.slice(0, colonIdx);
  return user ? `${scheme}://${user}@${hostPort}${suffix}` : `${scheme}://${hostPort}${suffix}`;
}

function injectUriCredentials(
  rawUri: string,
  username: string,
  password: string,
  allowEmptyUser: boolean,
): string {
  const trimmedUri = rawUri.trim();
  const schemeIdx = trimmedUri.indexOf("://");
  if (schemeIdx === -1) {
    return trimmedUri;
  }
  const scheme = trimmedUri.slice(0, schemeIdx);
  const rest = trimmedUri.slice(schemeIdx + 3);
  const slashIdx = rest.search(/[/?#]/);
  const authority = slashIdx === -1 ? rest : rest.slice(0, slashIdx);
  const suffix = slashIdx === -1 ? "" : rest.slice(slashIdx);
  const atIdx = authority.lastIndexOf("@");

  let existingUser = "";
  let hostPort = authority;
  if (atIdx !== -1) {
    const userinfo = authority.slice(0, atIdx);
    hostPort = authority.slice(atIdx + 1);
    const colonIdx = userinfo.indexOf(":");
    if (colonIdx !== -1) {
      const existingPass = userinfo.slice(colonIdx + 1);
      if (existingPass.length > 0) {
        return trimmedUri;
      }
      existingUser = userinfo.slice(0, colonIdx);
    } else {
      existingUser = userinfo;
    }
  }

  const encodedUser = existingUser
    ? normalizeUriUserinfo(existingUser)
    : username.trim()
      ? encodeRfc3986Userinfo(username.trim())
      : "";

  if (!password) {
    if (encodedUser && atIdx === -1) {
      return `${scheme}://${encodedUser}@${hostPort}${suffix}`;
    }
    return trimmedUri;
  }

  if (!encodedUser && !allowEmptyUser) {
    return trimmedUri;
  }

  const encodedPass = encodeRfc3986Userinfo(password);
  return `${scheme}://${encodedUser}:${encodedPass}@${hostPort}${suffix}`;
}

function applyRedisTlsScheme(url: string, tlsEnabled: boolean): string {
  if (!tlsEnabled) {
    return url;
  }
  if (url.startsWith("redis://")) {
    return `rediss://${url.slice("redis://".length)}`;
  }
  return url;
}

function splitNodeList(raw: string): string[] {
  return raw
    .split(/[,\n]/)
    .map((item) => item.trim())
    .filter((item) => item.length > 0);
}

function buildTlsConfig(state: SessionState): TlsConfig | undefined {
  if (!state.tlsEnabled) {
    return undefined;
  }
  const tls: TlsConfig = {
    enabled: true,
    acceptInvalidCerts: state.tlsAcceptInvalidCerts,
  };
  if (state.tlsCaCertPem.trim()) {
    tls.caCertPem = state.tlsCaCertPem.trim();
  }
  if (state.tlsClientCertPem.trim()) {
    tls.clientCertPem = state.tlsClientCertPem.trim();
  }
  if (state.tlsClientKeyPem.trim()) {
    tls.clientKeyPem = state.tlsClientKeyPem.trim();
  }
  return tls;
}

function buildSshConfig(state: SessionState): SshConnectInput | undefined {
  if (!state.sshEnabled || !state.sshHost.trim()) {
    return undefined;
  }
  const ssh: SshConnectInput = {
    sshHost: state.sshHost.trim(),
    username: state.sshUsername.trim(),
    trustOnFirstUse: state.sshTrustOnFirstUse,
  };
  const sshPort = parseOptionalInt(state.sshPort);
  if (sshPort !== undefined) {
    ssh.sshPort = sshPort;
  }
  if (state.sshPassword) {
    ssh.password = state.sshPassword;
  }
  if (state.sshPrivateKeyPem.trim()) {
    ssh.privateKeyPem = state.sshPrivateKeyPem.trim();
  }
  if (state.sshPassphrase) {
    ssh.passphrase = state.sshPassphrase;
  }
  return ssh;
}

function buildConnectionConfigFromState(state: SessionState): SaveProfileRequest {
  const profileId = state.selectedProfileId ?? generateUuid();
  const fallbackName = (() => {
    switch (state.engine) {
      case "sqlite":
        return `SQLite (${state.filePath || ":memory:"})`;
      case "cloud_spanner":
        return `Spanner (${state.spannerProjectId}/${state.spannerDatabaseId})`;
      case "mongo_db":
        return `MongoDB (${state.mongoDefaultDatabase || state.host})`;
      case "redis":
      case "valkey":
        return `${state.engine === "valkey" ? "Valkey" : "Redis"} (${state.redisTopologyMode})`;
      default:
        return `${state.engine} (${state.host}:${state.port}/${state.database})`;
    }
  })();

  const name = state.profileName.trim() || fallbackName;
  const base: ConnectionConfig = {
    profile_id: profileId,
    name,
    engine: state.engine,
    environment: state.environment,
    read_only: state.readOnly,
    host: null,
    port: null,
    database: null,
    username: null,
    file_path: null,
    tls_enabled: false,
    ssh_enabled: false,
  };

  let secretPassword: string | undefined;

  switch (state.engine) {
    case "sqlite":
      base.file_path = state.filePath || ":memory:";
      break;
    case "postgres":
    case "mysql":
    case "maria_db":
    case "ti_db": {
      base.host = state.host.trim() || null;
      base.port = parseOptionalInt(state.port) ?? null;
      base.database = state.database.trim() || null;
      base.username = state.username.trim() || null;
      base.tls_enabled = state.tlsEnabled;
      base.ssh_enabled = state.sshEnabled;
      if (state.sshEnabled) {
        base.file_path = JSON.stringify({
          sshHost: state.sshHost.trim(),
          sshPort: parseOptionalInt(state.sshPort) ?? 22,
          sshUsername: state.sshUsername.trim(),
          sshTrustOnFirstUse: state.sshTrustOnFirstUse,
        });
      }
      if (state.password) {
        secretPassword = state.password;
      }
      break;
    }
    case "cloud_spanner": {
      base.database = `${state.spannerProjectId.trim()}/${state.spannerInstanceId.trim()}/${state.spannerDatabaseId.trim()}`;
      base.username = state.spannerDialect;
      base.host = state.spannerEmulatorHost.trim() || null;
      const stale = parseOptionalInt(state.spannerStaleReadSecs);
      base.port = stale !== undefined ? Math.min(stale, 65535) : null;
      base.file_path = state.spannerBinaryPath.trim() || null;
      break;
    }
    case "mongo_db": {
      const sanitizedUri = sanitizeUriPassword(state.mongoUri.trim());
      base.host = state.host.trim() || null;
      base.port = parseOptionalInt(state.port) ?? null;
      base.database = state.mongoDefaultDatabase.trim() || null;
      base.username = state.username.trim() || null;
      base.tls_enabled = state.tlsEnabled;
      base.file_path = JSON.stringify({
        uri: sanitizedUri,
        preferSecondaryRead: state.mongoPreferSecondaryRead,
        defaultMaxTimeMs: parseOptionalInt(state.mongoMaxTimeMs) ?? null,
      });
      if (state.password) {
        secretPassword = state.password;
      }
      break;
    }
    case "redis":
    case "valkey": {
      base.database =
        state.redisTopologyMode === "sentinel"
          ? `sentinel:${state.redisSentinelServiceName.trim() || "mymaster"}`
          : state.redisTopologyMode;
      base.host =
        state.redisTopologyMode === "standalone"
          ? sanitizeUriPassword(state.redisUrl.trim())
          : splitNodeList(state.redisNodes).map(sanitizeUriPassword).join(",") || null;
      base.port = parseOptionalInt(state.port) ?? 6379;
      base.username = state.redisUsername.trim() || null;
      base.tls_enabled = state.redisTlsEnabled;
      if (state.redisPassword) {
        secretPassword = state.redisPassword;
      }
      break;
    }
  }

  return secretPassword ? { profile: base, password: secretPassword } : { profile: base };
}

function defaultParadigmForEngine(engine: EngineId): ActiveParadigm {
  if (engine === "mongo_db") {
    return "document";
  }
  if (engine === "redis" || engine === "valkey") {
    return "key_value";
  }
  return "relational";
}

function tryParseJsonRecord(raw: string | null): Record<string, unknown> | null {
  if (!raw) {
    return null;
  }
  try {
    const parsed: unknown = JSON.parse(raw);
    if (typeof parsed === "object" && parsed !== null && !Array.isArray(parsed)) {
      return parsed as Record<string, unknown>;
    }
  } catch {
    return null;
  }
  return null;
}

export function createSessionStore(ipc: CairnIpcClient = tauriIpcClient) {
  return create<SessionState>((set, get) => ({
    engine: "sqlite",
    activeParadigm: "relational",
    filePath: ":memory:",
    environment: "development",
    readOnly: false,

    host: "127.0.0.1",
    port: "5432",
    database: "",
    username: "",
    password: "",
    tlsEnabled: false,
    tlsAcceptInvalidCerts: false,
    tlsCaCertPem: "",
    tlsClientCertPem: "",
    tlsClientKeyPem: "",
    sshEnabled: false,
    sshHost: "",
    sshPort: "22",
    sshUsername: "",
    sshPassword: "",
    sshPrivateKeyPem: "",
    sshPassphrase: "",
    sshTrustOnFirstUse: false,

    spannerProjectId: "",
    spannerInstanceId: "",
    spannerDatabaseId: "",
    spannerDialect: "google_sql",
    spannerStaleReadSecs: "",
    spannerEmulatorHost: "",
    spannerBinaryPath: "",

    mongoUri: "mongodb://127.0.0.1:27017",
    mongoDefaultDatabase: "",
    mongoPreferSecondaryRead: false,
    mongoMaxTimeMs: "5000",

    redisTopologyMode: "standalone",
    redisUrl: "redis://127.0.0.1:6379",
    redisNodes: "redis://127.0.0.1:6379",
    redisSentinelServiceName: "mymaster",
    redisUsername: "",
    redisPassword: "",
    redisTlsEnabled: false,

    profiles: [],
    selectedProfileId: null,
    profileName: "",
    appSettings: {
      air_gapped: false,
      default_page_size: DEFAULT_PAGE_SIZE,
      theme: "dark",
    },
    securityPolicy: null,

    connection: null,
    schema: null,
    sql: "SELECT 1 AS id, 'cairn ready' AS status, 9007199254740993 AS big_int;",
    isConnecting: false,
    isExecuting: false,
    activeRequestId: null,
    resultMeta: null,
    pageOffset: 0,
    pageSize: DEFAULT_PAGE_SIZE,
    pageData: null,
    pendingConfirmation: null,
    errorMessage: null,

    collections: [],
    docDatabase: "",
    docCollection: "",
    docFilterJson: "{}",
    docProjectionJson: "",
    docSortJson: "",
    docLimit: 100,
    docSessionId: null,
    docTotalItems: 0,
    docPageOffset: 0,
    docPageSize: DEFAULT_PAGE_SIZE,
    documents: [],
    docElapsedMs: null,
    isDocLoading: false,

    kvTree: [],
    kvNextCursor: 0,
    kvPattern: "",
    kvCount: DEFAULT_KV_SCAN_COUNT,
    kvDelimiter: ":",
    kvSelectedValue: null,
    kvCliOutput: [],
    isKvLoading: false,
    pendingKvConfirmation: null,

    setEngine(engine) {
      const currentPort = get().port.trim();
      const suggestedPort = DEFAULT_PORTS[engine];
      const nextPort =
        suggestedPort && (!currentPort || KNOWN_DEFAULT_PORT_VALUES.has(currentPort))
          ? suggestedPort
          : currentPort;
      set({ engine, port: nextPort });
    },

    setActiveParadigm(activeParadigm) {
      set({ activeParadigm });
    },

    setFilePath(filePath) {
      set({ filePath });
    },

    setEnvironment(environment) {
      set({ environment });
    },

    setReadOnly(readOnly) {
      set({ readOnly });
    },

    setProfileName(profileName) {
      set({ profileName });
    },

    updateConnectionForm(patch) {
      set(patch);
    },

    setSql(sql) {
      set({ sql });
    },

    dismissConfirmation() {
      set({ pendingConfirmation: null });
    },

    setDocDatabase(docDatabase) {
      set({ docDatabase });
    },

    setDocCollection(docCollection) {
      set({ docCollection });
    },

    setDocFilterJson(docFilterJson) {
      set({ docFilterJson });
    },

    setDocProjectionJson(docProjectionJson) {
      set({ docProjectionJson });
    },

    setDocSortJson(docSortJson) {
      set({ docSortJson });
    },

    setDocLimit(docLimit) {
      set({ docLimit });
    },

    setKvDelimiter(kvDelimiter) {
      set({ kvDelimiter });
    },

    setKvPattern(kvPattern) {
      set({ kvPattern });
    },

    dismissKvConfirmation() {
      set({ pendingKvConfirmation: null });
    },

    async connect() {
      const state = get();
      if (state.connection) {
        await get().disconnect();
      }
      set({ isConnecting: true, errorMessage: null });

      const current = get();
      const targetParadigm = defaultParadigmForEngine(current.engine);

      try {
        let resp: ConnectResponse;
        switch (current.engine) {
          case "sqlite": {
            resp = await ipc.connectSqlite({
              filePath: current.filePath,
              ...(current.selectedProfileId ? { profileId: current.selectedProfileId } : {}),
              environment: current.environment,
              readOnly: current.readOnly,
            });
            break;
          }
          case "postgres": {
            if (!ipc.connectPostgres) {
              throw new Error("PostgreSQL IPC client is not available.");
            }
            const tls = buildTlsConfig(current);
            const ssh = buildSshConfig(current);
            const port = parseOptionalInt(current.port);
            const req: ConnectPostgresRequest = {
              ...(current.selectedProfileId ? { profileId: current.selectedProfileId } : {}),
              host: current.host.trim() || "127.0.0.1",
              ...(port !== undefined ? { port } : {}),
              database: current.database.trim() || "postgres",
              username: current.username.trim(),
              ...(current.password ? { password: current.password } : {}),
              environment: current.environment,
              readOnly: current.readOnly,
              ...(tls ? { tls } : {}),
              ...(ssh ? { ssh } : {}),
            };
            resp = await ipc.connectPostgres(req);
            break;
          }
          case "mysql":
          case "maria_db":
          case "ti_db": {
            if (!ipc.connectMysql) {
              throw new Error("MySQL/MariaDB/TiDB IPC client is not available.");
            }
            const tls = buildTlsConfig(current);
            const ssh = buildSshConfig(current);
            const port = parseOptionalInt(current.port);
            const req: ConnectMysqlRequest = {
              ...(current.selectedProfileId ? { profileId: current.selectedProfileId } : {}),
              engine: current.engine,
              host: current.host.trim() || "127.0.0.1",
              ...(port !== undefined ? { port } : {}),
              ...(current.database.trim() ? { database: current.database.trim() } : {}),
              username: current.username.trim(),
              ...(current.password ? { password: current.password } : {}),
              environment: current.environment,
              readOnly: current.readOnly,
              ...(tls ? { tls } : {}),
              ...(ssh ? { ssh } : {}),
            };
            resp = await ipc.connectMysql(req);
            break;
          }
          case "cloud_spanner": {
            if (!ipc.connectSpannerSidecar) {
              throw new Error("Cloud Spanner Sidecar IPC client is not available.");
            }
            const staleReadSecs = parseOptionalInt(current.spannerStaleReadSecs);
            const req: ConnectSpannerSidecarRequest = {
              ...(current.selectedProfileId ? { profileId: current.selectedProfileId } : {}),
              ...(current.spannerBinaryPath.trim()
                ? { binaryPath: current.spannerBinaryPath.trim() }
                : {}),
              projectId: current.spannerProjectId.trim(),
              instanceId: current.spannerInstanceId.trim(),
              databaseId: current.spannerDatabaseId.trim(),
              dialect: current.spannerDialect,
              environment: current.environment,
              readOnly: current.readOnly,
              ...(staleReadSecs !== undefined ? { staleReadSecs } : {}),
              ...(current.spannerEmulatorHost.trim()
                ? { emulatorHost: current.spannerEmulatorHost.trim() }
                : {}),
            };
            resp = await ipc.connectSpannerSidecar(req);
            break;
          }
          case "mongo_db": {
            if (!ipc.connectMongodb) {
              throw new Error("MongoDB IPC client is not available.");
            }
            const maxTimeMs = parseOptionalInt(current.mongoMaxTimeMs);
            const connectionUri = injectUriCredentials(
              current.mongoUri || "mongodb://127.0.0.1:27017",
              current.username,
              current.password,
              false,
            );
            resp = await ipc.connectMongodb({
              ...(current.selectedProfileId ? { profileId: current.selectedProfileId } : {}),
              connectionUri,
              defaultDatabase: current.mongoDefaultDatabase.trim() || "admin",
              environment: current.environment,
              readOnly: current.readOnly,
              preferSecondaryRead: current.mongoPreferSecondaryRead,
              ...(maxTimeMs !== undefined ? { defaultMaxTimeMs: maxTimeMs } : {}),
            });
            break;
          }
          case "redis":
          case "valkey": {
            if (!ipc.connectRedis) {
              throw new Error("Redis/Valkey IPC client is not available.");
            }
            let topology: RedisTopologyConfig;
            if (current.redisTopologyMode === "cluster") {
              const nodes = splitNodeList(current.redisNodes).map((u) =>
                applyRedisTlsScheme(
                  injectUriCredentials(u, current.redisUsername, current.redisPassword, true),
                  current.redisTlsEnabled,
                ),
              );
              topology = { mode: "cluster", nodes };
            } else if (current.redisTopologyMode === "sentinel") {
              const sentinels = splitNodeList(current.redisNodes).map((u) =>
                applyRedisTlsScheme(u, current.redisTlsEnabled),
              );
              topology = {
                mode: "sentinel",
                sentinels,
                service_name: current.redisSentinelServiceName.trim() || "mymaster",
                ...(current.redisUsername.trim() ? { username: current.redisUsername.trim() } : {}),
                ...(current.redisPassword ? { password: current.redisPassword } : {}),
              };
            } else {
              const url = applyRedisTlsScheme(
                injectUriCredentials(
                  current.redisUrl || "redis://127.0.0.1:6379",
                  current.redisUsername,
                  current.redisPassword,
                  true,
                ),
                current.redisTlsEnabled,
              );
              topology = { mode: "standalone", url };
            }
            const req: ConnectRedisRequest = {
              ...(current.selectedProfileId ? { profileId: current.selectedProfileId } : {}),
              engine: current.engine,
              topology,
              environment: current.environment,
              readOnly: current.readOnly,
            };
            resp = await ipc.connectRedis(req);
            break;
          }
        }

        set({
          connection: resp,
          activeParadigm: targetParadigm,
          isConnecting: false,
        });

        if (targetParadigm === "document") {
          await get().refreshCollections();
        } else if (targetParadigm === "key_value") {
          await get().scanKvKeys(0);
        } else {
          await get().refreshSchema();
        }
      } catch (err) {
        set({ isConnecting: false, errorMessage: formatError(err) });
      }
    },

    async disconnect() {
      const { connection } = get();
      await get().closeResultSession();
      await get().closeNdjsonSession();
      if (connection) {
        try {
          await ipc.disconnectSource(connection.connectionId);
        } catch {
          // Best-effort cleanup on disconnect
        }
      }
      set({
        connection: null,
        schema: null,
        resultMeta: null,
        pageData: null,
        pageOffset: 0,
        pendingConfirmation: null,
        collections: [],
        docDatabase: "",
        docCollection: "",
        docSessionId: null,
        docTotalItems: 0,
        docPageOffset: 0,
        documents: [],
        docElapsedMs: null,
        kvTree: [],
        kvNextCursor: 0,
        kvSelectedValue: null,
        kvCliOutput: [],
        pendingKvConfirmation: null,
      });
    },

    async refreshSchema() {
      const { connection } = get();
      if (!connection) {
        return;
      }
      try {
        const introspect = ipc.introspectSchema ?? ipc.introspectSqlite;
        const schema = await introspect(connection.connectionId);
        set({ schema });
      } catch (err) {
        set({ errorMessage: formatError(err) });
      }
    },

    async loadProfiles() {
      if (!ipc.listProfiles) {
        return;
      }
      try {
        const profiles = await ipc.listProfiles();
        set({ profiles });
      } catch {
        // Ignore non-Tauri test environments during initial mount hydration
      }
    },

    async saveCurrentProfile() {
      if (!ipc.saveProfile) {
        set({ errorMessage: "Profile persistence IPC is not available." });
        return;
      }
      const req = buildConnectionConfigFromState(get());
      try {
        await ipc.saveProfile(req);
        set({
          selectedProfileId: req.profile.profile_id,
          profileName: req.profile.name,
          errorMessage: null,
        });
        await get().loadProfiles();
      } catch (err) {
        set({ errorMessage: formatError(err) });
      }
    },

    selectProfile(profile) {
      const basePatch: Partial<SessionState> = {
        selectedProfileId: profile.profile_id,
        profileName: profile.name,
        engine: profile.engine,
        environment: profile.environment,
        readOnly: profile.read_only,
        password: "",
        sshPassword: "",
        sshPrivateKeyPem: "",
        sshPassphrase: "",
        redisPassword: "",
        errorMessage: null,
      };

      switch (profile.engine) {
        case "sqlite": {
          set({
            ...basePatch,
            filePath: profile.file_path ?? ":memory:",
          });
          break;
        }
        case "postgres":
        case "mysql":
        case "maria_db":
        case "ti_db": {
          const sshMeta = tryParseJsonRecord(profile.file_path);
          set({
            ...basePatch,
            host: profile.host ?? "127.0.0.1",
            port:
              profile.port !== null
                ? String(profile.port)
                : (DEFAULT_PORTS[profile.engine] ?? "5432"),
            database: profile.database ?? "",
            username: profile.username ?? "",
            tlsEnabled: profile.tls_enabled,
            sshEnabled: profile.ssh_enabled,
            sshHost: typeof sshMeta?.["sshHost"] === "string" ? sshMeta["sshHost"] : "",
            sshPort:
              typeof sshMeta?.["sshPort"] === "number" ? String(sshMeta["sshPort"]) : "22",
            sshUsername:
              typeof sshMeta?.["sshUsername"] === "string" ? sshMeta["sshUsername"] : "",
            sshTrustOnFirstUse: Boolean(sshMeta?.["sshTrustOnFirstUse"]),
          });
          break;
        }
        case "cloud_spanner": {
          const parts = (profile.database ?? "").split("/");
          const dialect: SpannerDialect =
            profile.username === "postgres" ? "postgres" : "google_sql";
          set({
            ...basePatch,
            spannerProjectId: parts[0] ?? "",
            spannerInstanceId: parts[1] ?? "",
            spannerDatabaseId: parts[2] ?? "",
            spannerDialect: dialect,
            spannerEmulatorHost: profile.host ?? "",
            spannerStaleReadSecs: profile.port !== null ? String(profile.port) : "",
            spannerBinaryPath: profile.file_path ?? "",
          });
          break;
        }
        case "mongo_db": {
          const meta = tryParseJsonRecord(profile.file_path);
          const uri =
            typeof meta?.["uri"] === "string"
              ? meta["uri"]
              : profile.file_path && !profile.file_path.startsWith("{")
                ? profile.file_path
                : "mongodb://127.0.0.1:27017";
          set({
            ...basePatch,
            host: profile.host ?? "127.0.0.1",
            port: profile.port !== null ? String(profile.port) : "27017",
            username: profile.username ?? "",
            tlsEnabled: profile.tls_enabled,
            mongoUri: uri,
            mongoDefaultDatabase: profile.database ?? "",
            mongoPreferSecondaryRead: Boolean(meta?.["preferSecondaryRead"]),
            mongoMaxTimeMs:
              typeof meta?.["defaultMaxTimeMs"] === "number"
                ? String(meta["defaultMaxTimeMs"])
                : "5000",
          });
          break;
        }
        case "redis":
        case "valkey": {
          const dbTag = profile.database ?? "standalone";
          let mode: RedisTopologyMode = "standalone";
          let serviceName = "mymaster";
          if (dbTag === "cluster") {
            mode = "cluster";
          } else if (dbTag.startsWith("sentinel:")) {
            mode = "sentinel";
            serviceName = dbTag.slice("sentinel:".length) || "mymaster";
          }
          set({
            ...basePatch,
            port: profile.port !== null ? String(profile.port) : "6379",
            redisTopologyMode: mode,
            redisUrl: mode === "standalone" ? (profile.host ?? "redis://127.0.0.1:6379") : "redis://127.0.0.1:6379",
            redisNodes: mode !== "standalone" ? (profile.host ?? "") : "redis://127.0.0.1:6379",
            redisSentinelServiceName: serviceName,
            redisUsername: profile.username ?? "",
            redisTlsEnabled: profile.tls_enabled,
          });
          break;
        }
      }
    },

    clearSelectedProfile() {
      set({ selectedProfileId: null, profileName: "" });
    },

    async deleteProfile(profileId) {
      if (!ipc.deleteProfile) {
        return;
      }
      try {
        await ipc.deleteProfile(profileId);
        if (get().selectedProfileId === profileId) {
          set({ selectedProfileId: null, profileName: "" });
        }
        await get().loadProfiles();
      } catch (err) {
        set({ errorMessage: formatError(err) });
      }
    },

    async loadAppSettings() {
      try {
        const settings = ipc.getAppSettings ? await ipc.getAppSettings() : null;
        const policy = ipc.getEffectiveSecurityPolicy
          ? await ipc.getEffectiveSecurityPolicy()
          : null;
        if (settings) {
          set({
            appSettings: settings,
            pageSize: settings.default_page_size > 0 ? settings.default_page_size : DEFAULT_PAGE_SIZE,
            docPageSize:
              settings.default_page_size > 0 ? settings.default_page_size : DEFAULT_PAGE_SIZE,
          });
        }
        if (policy) {
          set({ securityPolicy: policy });
        }
      } catch {
        // Ignore non-Tauri test environments during initial mount hydration
      }
    },

    async toggleAirGapped(enabled) {
      const { appSettings, securityPolicy } = get();
      if (securityPolicy?.managedByEnterprisePolicy) {
        return;
      }
      if (!ipc.updateAppSettings) {
        return;
      }
      const nextSettings: AppSettings = {
        ...appSettings,
        air_gapped: enabled,
      };
      try {
        await ipc.updateAppSettings(nextSettings);
        set({ appSettings: nextSettings, errorMessage: null });
        if (ipc.getEffectiveSecurityPolicy) {
          const policy = await ipc.getEffectiveSecurityPolicy();
          set({ securityPolicy: policy });
        }
      } catch (err) {
        set({ errorMessage: formatError(err) });
      }
    },

    async executeQuery(confirmedDangerous = false) {
      const { connection, sql, pageSize } = get();
      if (!connection) {
        set({ errorMessage: "Connect to a relational database before running a query." });
        return;
      }
      if (!sql.trim()) {
        return;
      }

      await get().closeResultSession();
      const requestId = generateUuid();

      set({
        isExecuting: true,
        activeRequestId: requestId,
        errorMessage: null,
        pendingConfirmation: null,
      });

      try {
        const resp = await ipc.executeSql({
          connectionId: connection.connectionId,
          sql,
          confirmedDangerous,
          requestId,
        });

        set({
          resultMeta: resp.result,
          pageOffset: 0,
          isExecuting: false,
          activeRequestId: null,
        });

        if (resp.result.is_result_set && resp.result.session_id) {
          const bytes = await ipc.fetchArrowPage(resp.result.session_id, 0, pageSize);
          const decoded = decodeArrowIpcBytes(bytes);
          set({ pageData: decoded });
        } else {
          set({ pageData: null });
          await get().refreshSchema();
        }
      } catch (err) {
        if (isIpcError(err) && err.code === "CONFIRMATION_REQUIRED") {
          set({
            isExecuting: false,
            activeRequestId: null,
            pendingConfirmation: { sql, reason: err.message },
          });
          return;
        }
        set({
          isExecuting: false,
          activeRequestId: null,
          errorMessage: formatError(err),
        });
      }
    },

    async loadPage(offset) {
      const { resultMeta, pageSize } = get();
      if (!resultMeta?.session_id) {
        return;
      }
      const clamped = Math.max(0, Math.min(offset, Math.max(0, resultMeta.total_rows - 1)));
      try {
        const bytes = await ipc.fetchArrowPage(resultMeta.session_id, clamped, pageSize);
        const decoded = decodeArrowIpcBytes(bytes);
        set({ pageOffset: clamped, pageData: decoded, errorMessage: null });
      } catch (err) {
        set({ errorMessage: formatError(err) });
      }
    },

    async cancelActiveQuery() {
      const { activeRequestId } = get();
      if (!activeRequestId) {
        return;
      }
      try {
        await ipc.cancelQuery(activeRequestId);
      } catch (err) {
        set({ errorMessage: formatError(err) });
      }
    },

    async closeResultSession() {
      const prevSession = get().resultMeta?.session_id;
      if (prevSession) {
        try {
          await ipc.closeResultSession(prevSession);
        } catch {
          // Best-effort cleanup
        }
      }
      set({ resultMeta: null, pageData: null, pageOffset: 0 });
    },

    async refreshCollections() {
      const { connection } = get();
      if (!connection || !ipc.listCollections) {
        return;
      }
      set({ isDocLoading: true, errorMessage: null });
      try {
        const collections = await ipc.listCollections(connection.connectionId);
        const currentCol = get().docCollection;
        const first = collections[0];
        const hasCurrent = collections.some(
          (c) => c.name === currentCol && c.database === get().docDatabase,
        );
        set({
          collections,
          isDocLoading: false,
          ...(!hasCurrent && first
            ? { docDatabase: first.database, docCollection: first.name }
            : {}),
        });
      } catch (err) {
        set({ isDocLoading: false, errorMessage: formatError(err) });
      }
    },

    async executeDocumentFind() {
      const {
        connection,
        docDatabase,
        docCollection,
        docFilterJson,
        docProjectionJson,
        docSortJson,
        docLimit,
        docPageSize,
      } = get();
      if (!connection) {
        set({ errorMessage: "Connect to MongoDB before running a document query." });
        return;
      }
      if (!ipc.executeDocumentFind || !ipc.fetchNdjsonPage) {
        set({ errorMessage: "Document IPC client is not available." });
        return;
      }
      if (!docCollection.trim()) {
        set({ errorMessage: "Select or enter a collection name." });
        return;
      }

      await get().closeNdjsonSession();
      set({ isDocLoading: true, errorMessage: null });

      try {
        const meta = await ipc.executeDocumentFind({
          connectionId: connection.connectionId,
          database: docDatabase.trim() || "admin",
          collection: docCollection.trim(),
          filterJson: docFilterJson.trim() || "{}",
          ...(docProjectionJson.trim() ? { projectionJson: docProjectionJson.trim() } : {}),
          ...(docSortJson.trim() ? { sortJson: docSortJson.trim() } : {}),
          ...(docLimit > 0 ? { limit: docLimit } : {}),
        });

        const docs =
          meta.totalItems > 0 ? await ipc.fetchNdjsonPage(meta.sessionId, 0, docPageSize) : [];

        set({
          docSessionId: meta.sessionId,
          docTotalItems: meta.totalItems,
          docElapsedMs: meta.elapsedMs,
          docPageOffset: 0,
          documents: docs,
          isDocLoading: false,
        });
      } catch (err) {
        set({ isDocLoading: false, errorMessage: formatError(err) });
      }
    },

    async loadDocumentPage(offset) {
      const { docSessionId, docTotalItems, docPageSize } = get();
      if (!docSessionId || !ipc.fetchNdjsonPage) {
        return;
      }
      const win = computeBoundedPageWindow(docTotalItems, offset, docPageSize);
      set({ isDocLoading: true, errorMessage: null });
      try {
        const docs = await ipc.fetchNdjsonPage(docSessionId, win.offset, win.count);
        set({
          docPageOffset: win.offset,
          documents: docs,
          isDocLoading: false,
        });
      } catch (err) {
        set({ isDocLoading: false, errorMessage: formatError(err) });
      }
    },

    async closeNdjsonSession() {
      const prevSession = get().docSessionId;
      if (prevSession && ipc.closeNdjsonSession) {
        try {
          await ipc.closeNdjsonSession(prevSession);
        } catch {
          // Best-effort cleanup
        }
      }
      set({
        docSessionId: null,
        docTotalItems: 0,
        docPageOffset: 0,
        documents: [],
        docElapsedMs: null,
      });
    },

    async scanKvKeys(cursor = 0) {
      const { connection, kvPattern, kvCount, kvDelimiter } = get();
      if (!connection || !ipc.scanKvKeys) {
        return;
      }
      set({ isKvLoading: true, errorMessage: null });
      try {
        const resp = await ipc.scanKvKeys(
          connection.connectionId,
          cursor,
          kvPattern.trim() || null,
          kvCount > 0 ? kvCount : DEFAULT_KV_SCAN_COUNT,
          kvDelimiter || ":",
        );
        set({
          kvTree: resp.tree,
          kvNextCursor: resp.page.next_cursor,
          isKvLoading: false,
        });
      } catch (err) {
        set({ isKvLoading: false, errorMessage: formatError(err) });
      }
    },

    async selectKvKey(key) {
      const { connection } = get();
      if (!connection || !ipc.getKvValue) {
        return;
      }
      set({ isKvLoading: true, errorMessage: null });
      try {
        const entry = await ipc.getKvValue(connection.connectionId, key);
        set({ kvSelectedValue: entry, isKvLoading: false });
      } catch (err) {
        set({ isKvLoading: false, errorMessage: formatError(err) });
      }
    },

    async runKvCommand(parts, confirmedDangerous = false) {
      const { connection } = get();
      if (!connection || !ipc.executeKvCommand || parts.length === 0) {
        return;
      }
      set({ pendingKvConfirmation: null, errorMessage: null });
      try {
        const outcome = await ipc.executeKvCommand({
          connectionId: connection.connectionId,
          command: parts,
          ...(confirmedDangerous ? { confirmedDangerous: true } : {}),
        });
        set((prev) => ({
          kvCliOutput: [
            ...prev.kvCliOutput,
            `> ${parts.join(" ")}`,
            `${outcome.reply_text} (${outcome.elapsed_ms} ms)`,
          ],
        }));
      } catch (err) {
        if (isIpcError(err) && err.code === "CONFIRMATION_REQUIRED") {
          set({
            pendingKvConfirmation: { command: parts, reason: err.message },
          });
          return;
        }
        const msg = formatError(err);
        set((prev) => ({
          errorMessage: msg,
          kvCliOutput: [...prev.kvCliOutput, `> ${parts.join(" ")}`, `ERROR: ${msg}`],
        }));
      }
    },
  }));
}

export const useSessionStore = createSessionStore();
