import { create } from "zustand";

import {
  type AppSettings,
  type CairnIpcClient,
  type CollectionMeta,
  type ColumnStats,
  type ConnectMysqlRequest,
  type ConnectPostgresRequest,
  type ConnectRedisRequest,
  type ConnectResponse,
  type ConnectSpannerSidecarRequest,
  type ConnectionConfig,
  type CredentialKindKey,
  type DecodedArrowPage,
  type EffectiveSecurityPolicy,
  type EngineId,
  type EnvironmentTag,
  type ExplainPlanResult,
  type HealthStatus,
  type ImportDataToTableRequest,
  type ImportDocumentsRequest,
  type ImportOutcome,
  type ImportPreview,
  type KnownHostEntry,
  type KvKeySummary,
  type KvTreeNode,
  type KvValueEntry,
  type KvValueType,
  type ParamBindValue,
  type QueryHistoryEntry,
  type QueryParamSpec,
  type QueryResultMeta,
  type RedisTopologyConfig,
  type RelationalSchema,
  type SaveProfileRequest,
  type SaveQuerySnippetInput,
  type SavedQuery,
  type ServerMetricsSnapshot,
  type ServerProcessEntry,
  type SqlitePathHints,
  type SshConnectInput,
  type StatementResultMeta,
  type TlsConfig,
  type UpdateCheckStatus,
  decodeArrowIpcBytesLazy,
  isIpcError,
  tauriIpcClient,
} from "../ipc/tauriClient";
import { computeBoundedPageWindow } from "../utils/documentUtils";
import {
  type ExportFormat,
  downloadTextFile,
  exportArrowPage,
  exportDocuments,
} from "../utils/exportData";
import {
  engineToSqlDialect,
  extractSqlParamsLocal,
  fallbackFormatSql,
  inferTargetTableFromSql,
} from "../utils/sqlUtils";
import {
  applyRedisTlsScheme,
  injectUriCredentials,
  sanitizeUriPassword,
  splitNodeList,
} from "../utils/uriUtils";
import {
  type StagingSnapshot,
  createEmptyStagingSnapshot,
  useStagingStore,
} from "./stagingStore";
import { useToastStore } from "./toastStore";

export const DEFAULT_PAGE_SIZE = 200;
export const DEFAULT_KV_SCAN_COUNT = 200;
export const MAX_CACHED_ARROW_PAGES = 16;

export type ActiveParadigm = "relational" | "document" | "key_value";
export type SpannerDialect = "google_sql" | "postgres";
export type RedisTopologyMode = "standalone" | "cluster" | "sentinel";
export type DocumentQueryMode = "find" | "aggregate";
export type CairnTheme = "dark" | "light";

export interface ConnectedSecurityMeta {
  tls: boolean;
  ssh: boolean;
  engine: EngineId;
}

export interface PendingConfirmation {
  sql: string;
  reason: string;
  /** When true, confirmed SQL originated from an out-of-editor action (e.g. Staging Diff commit or Run Selection). */
  isDirectSql?: boolean;
  /** When true, confirmation is for an EXPLAIN / EXPLAIN ANALYZE operation. */
  isExplain?: boolean;
  explainAnalyze?: boolean;
  params?: Record<string, ParamBindValue>;
}

export type PendingDocConfirmation =
  | { kind: "aggregate"; pipelineJson: string; reason: string }
  | { kind: "insert"; documentJson: string; reason: string }
  | { kind: "replace"; filterJson: string; replacementJson: string; reason: string }
  | { kind: "delete"; filterJson: string; reason: string }
  | { kind: "find"; reason: string };

export interface PendingKvConfirmation {
  kind?: "command" | "set" | "ttl" | "delete";
  command: string[];
  reason: string;
  key?: string;
  keys?: string[];
  valueType?: KvValueType;
  valueJson?: string;
  ttlSeconds?: number | null;
}

export interface ExecuteSqlTextResult {
  ok: boolean;
  needsConfirmation?: boolean;
  error?: string;
}

export interface WorkspaceTab {
  id: string;
  title: string;
  paradigm: ActiveParadigm;

  // Per-tab independent connection & schema state
  connection: ConnectResponse | null;
  connectedMeta: ConnectedSecurityMeta | null;
  schema: RelationalSchema | null;
  databases: string[];
  activeDatabase: string | null;
  isConnecting: boolean;
  isExecuting: boolean;
  isLoadingPage: boolean;
  isRefreshingSchema: boolean;
  activeRequestId: string | null;

  // Relational SQL state
  sql: string;
  resultSets: StatementResultMeta[];
  activeResultIndex: number;
  resultMeta: QueryResultMeta | null;
  pageOffset: number;
  pageData: DecodedArrowPage | null;
  pageCache: Record<number, DecodedArrowPage>;
  pageCacheOrder: number[];
  explainPlan: ExplainPlanResult | null;
  pendingConfirmation: PendingConfirmation | null;
  errorMessage: string | null;
  targetTableName: string;
  staging: StagingSnapshot;

  // Document state
  docDatabases: string[];
  collections: CollectionMeta[];
  docMode: DocumentQueryMode;
  docDatabase: string;
  docCollection: string;
  docFilterJson: string;
  docProjectionJson: string;
  docSortJson: string;
  docPipelineJson: string;
  docLimit: number;
  docSessionId: string | null;
  docTotalItems: number;
  docPageOffset: number;
  documents: Record<string, unknown>[];
  docElapsedMs: number | null;
  isDocLoading: boolean;
  activeDocRequestId: string | null;
  pendingDocConfirmation: PendingDocConfirmation | null;

  // Key-Value state
  kvTree: KvTreeNode[];
  kvKeyMetadata: Record<string, KvKeySummary>;
  kvNextCursor: number;
  kvNextCursorToken: string | null;
  kvScanComplete: boolean;
  kvScanAppend: boolean;
  kvPattern: string;
  kvDelimiter: string;
  kvSelectedValue: KvValueEntry | null;
  kvCliOutput: string[];
  isKvLoading: boolean;
  pendingKvConfirmation: PendingKvConfirmation | null;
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
  spannerReadTimestamp?: string;
  spannerAccessToken?: string;
  spannerEmulatorHost?: string;
  spannerBinaryPath?: string;
  mongoUri?: string;
  mongoDefaultDatabase?: string;
  mongoPreferSecondaryRead?: boolean;
  mongoMaxTimeMs?: string;
  mongoTlsEnabled?: boolean;
  redisTopologyMode?: RedisTopologyMode;
  redisUrl?: string;
  redisNodes?: string;
  redisSentinelServiceName?: string;
  redisUsername?: string;
  redisPassword?: string;
  redisTlsEnabled?: boolean;
}

export interface SessionState {
  // Multi-tab workspace
  tabs: WorkspaceTab[];
  activeTabId: string;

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
  spannerReadTimestamp: string;
  spannerAccessToken: string;
  spannerEmulatorHost: string;
  spannerBinaryPath: string;

  // MongoDB form fields
  mongoUri: string;
  mongoDefaultDatabase: string;
  mongoPreferSecondaryRead: boolean;
  mongoMaxTimeMs: string;
  mongoTlsEnabled: boolean;

  // Redis / Valkey form fields
  redisTopologyMode: RedisTopologyMode;
  redisUrl: string;
  redisNodes: string;
  redisSentinelServiceName: string;
  redisUsername: string;
  redisPassword: string;
  redisTlsEnabled: boolean;

  // Saved profiles, settings, security policy, history, snippets, diagnostics
  profiles: ConnectionConfig[];
  selectedProfileId: string | null;
  profileName: string;
  appSettings: AppSettings;
  securityPolicy: EffectiveSecurityPolicy | null;
  updateCheckStatus: UpdateCheckStatus | null;
  queryHistory: QueryHistoryEntry[];
  savedQueries: SavedQuery[];
  savedQueryFolders: string[];
  knownHosts: KnownHostEntry[];
  serverProcesses: ServerProcessEntry[];
  serverMetrics: ServerMetricsSnapshot | null;
  sqlitePathHints: SqlitePathHints | null;
  diagnosticsError: string | null;
  securityCheckError: string | null;
  knownHostsError: string | null;
  importPreviewError: string | null;

  // Active tab mirrors
  connection: ConnectResponse | null;
  connectedMeta: ConnectedSecurityMeta | null;
  schema: RelationalSchema | null;
  databases: string[];
  activeDatabase: string | null;
  sql: string;
  isConnecting: boolean;
  isExecuting: boolean;
  isLoadingPage: boolean;
  isRefreshingSchema: boolean;
  activeRequestId: string | null;
  resultSets: StatementResultMeta[];
  activeResultIndex: number;
  resultMeta: QueryResultMeta | null;
  pageOffset: number;
  pageSize: number;
  pageData: DecodedArrowPage | null;
  pageCache: Record<number, DecodedArrowPage>;
  pageCacheOrder: number[];
  explainPlan: ExplainPlanResult | null;
  pendingConfirmation: PendingConfirmation | null;
  errorMessage: string | null;

  // Document (MongoDB) active tab mirror
  docDatabases: string[];
  collections: CollectionMeta[];
  docMode: DocumentQueryMode;
  docDatabase: string;
  docCollection: string;
  docFilterJson: string;
  docProjectionJson: string;
  docSortJson: string;
  docPipelineJson: string;
  docLimit: number;
  docSessionId: string | null;
  docTotalItems: number;
  docPageOffset: number;
  docPageSize: number;
  documents: Record<string, unknown>[];
  docElapsedMs: number | null;
  isDocLoading: boolean;
  activeDocRequestId: string | null;
  pendingDocConfirmation: PendingDocConfirmation | null;

  // Key-Value (Redis / Valkey) active tab mirror
  kvTree: KvTreeNode[];
  kvKeyMetadata: Record<string, KvKeySummary>;
  kvNextCursor: number;
  kvNextCursorToken: string | null;
  kvScanComplete: boolean;
  kvScanAppend: boolean;
  kvPattern: string;
  kvCount: number;
  kvDelimiter: string;
  kvSelectedValue: KvValueEntry | null;
  kvCliOutput: string[];
  isKvLoading: boolean;
  pendingKvConfirmation: PendingKvConfirmation | null;

  // Tab management
  addTab(paradigm?: ActiveParadigm, title?: string): string;
  closeTab(tabId: string): Promise<void>;
  duplicateTab(tabId: string): string;
  switchTab(tabId: string): void;
  renameTab(tabId: string, title: string): void;
  restoreWorkspaceTabs(): void;
  flushWorkspaceTabs(): void;

  // Setters
  setEngine(engine: EngineId): void;
  setActiveParadigm(paradigm: ActiveParadigm): void;
  setFilePath(filePath: string): void;
  setEnvironment(env: EnvironmentTag): void;
  setReadOnly(readOnly: boolean): void;
  setProfileName(name: string): void;
  updateConnectionForm(patch: ConnectionFormPatch): void;
  setSql(sql: string): void;
  clearError(): void;
  dismissConfirmation(): void;
  dismissDocConfirmation(): void;
  setDocMode(mode: DocumentQueryMode): void;
  setDocDatabase(db: string): void;
  setDocCollection(col: string): void;
  setDocFilterJson(filter: string): void;
  setDocProjectionJson(projection: string): void;
  setDocSortJson(sort: string): void;
  setDocPipelineJson(pipeline: string): void;
  setDocLimit(limit: number): void;
  setKvDelimiter(delim: string): void;
  setKvPattern(pat: string): void;
  setKvScanAppend(append: boolean): void;
  clearKvCliOutput(): void;
  dismissKvConfirmation(): void;
  clearExplainPlan(): void;

  // Lifecycle & Profile / Settings / Security actions
  connect(): Promise<void>;
  launchDemoDatabase(opts?: { reset?: boolean; readOnly?: boolean }): Promise<boolean>;
  loadSqlitePathHints(): Promise<SqlitePathHints | null>;
  disconnect(): Promise<void>;
  pingActiveConnection(): Promise<HealthStatus | null>;
  toggleConnectedReadOnly(nextReadOnly: boolean): Promise<void>;
  refreshSchema(forceInvalidate?: boolean): Promise<void>;
  refreshDatabases(): Promise<void>;
  switchDatabase(database: string): Promise<boolean>;
  getTableDdl(namespace: string | undefined, table: string): Promise<string | null>;
  loadProfiles(): Promise<void>;
  saveCurrentProfile(clearSecrets?: CredentialKindKey[]): Promise<void>;
  duplicateProfile(profile: ConnectionConfig): Promise<void>;
  selectProfile(profile: ConnectionConfig): void;
  clearSelectedProfile(): void;
  deleteProfile(profileId: string): Promise<void>;
  loadAppSettings(): Promise<void>;
  toggleAirGapped(enabled: boolean): Promise<void>;
  setTheme(theme: CairnTheme): Promise<void>;
  checkForUpdates(): Promise<UpdateCheckStatus | null>;
  loadQueryHistory(search?: string, limit?: number, allProfiles?: boolean): Promise<void>;
  clearQueryHistory(allProfiles?: boolean): Promise<void>;
  loadSavedQueries(opts?: { folder?: string; search?: string; tag?: string }): Promise<void>;
  saveQuerySnippet(input: SaveQuerySnippetInput): Promise<SavedQuery | null>;
  deleteQuerySnippet(id: string): Promise<boolean>;
  loadKnownHosts(): Promise<void>;
  trustKnownHost(
    host: string,
    fingerprint: string,
    options?: { port?: number; keyType?: string },
  ): Promise<boolean>;
  removeKnownHost(hostPort: string): Promise<void>;
  loadServerDiagnostics(): Promise<void>;
  killServerProcess(processId: string, confirmedDangerous?: boolean): Promise<boolean>;

  // Relational SQL actions
  extractSqlParams(sqlText: string): Promise<QueryParamSpec[]>;
  executeQuery(confirmedDangerous?: boolean): Promise<void>;
  executeSqlText(
    sqlText: string,
    options?: {
      confirmedDangerous?: boolean;
      updateEditor?: boolean;
      params?: Record<string, ParamBindValue>;
    },
  ): Promise<ExecuteSqlTextResult>;
  formatActiveSql(): Promise<void>;
  explainActiveSql(
    analyze?: boolean,
    confirmedDangerous?: boolean,
    params?: Record<string, ParamBindValue>,
  ): Promise<void>;
  selectResultSet(index: number): Promise<void>;
  loadPage(offset: number): Promise<void>;
  fetchPageIntoCache(pageIndex: number): Promise<DecodedArrowPage | null>;
  computeColumnStats(columnIndex: number, topK?: number): Promise<ColumnStats | null>;
  exportCurrentResult(
    format: ExportFormat,
    scope: "page" | "all",
    options?: { tableName?: string; csvFormulaGuard?: boolean },
  ): Promise<void>;
  exportCurrentResultToFile(
    format: ExportFormat,
    fileName: string,
    options?: { tableName?: string; csvFormulaGuard?: boolean },
  ): Promise<string | null>;
  previewImportContent(content: string, format?: string): Promise<ImportPreview | null>;
  importDataToTable(
    req: Omit<ImportDataToTableRequest, "connectionId">,
  ): Promise<{ outcome?: ImportOutcome; needsConfirmation?: boolean; error?: string }>;
  importDocuments(
    req: Omit<ImportDocumentsRequest, "connectionId">,
  ): Promise<{ outcome?: ImportOutcome; needsConfirmation?: boolean; error?: string }>;
  cancelActiveQuery(): Promise<void>;
  closeResultSession(): Promise<void>;

  // Document actions
  refreshCollections(databaseOverride?: string | null): Promise<void>;
  executeDocumentFind(confirmedDangerous?: boolean): Promise<void>;
  executeDocumentAggregate(confirmedDangerous?: boolean): Promise<void>;
  cancelDocumentQuery(): Promise<void>;
  insertDocument(documentJson: string, confirmedDangerous?: boolean): Promise<boolean>;
  replaceDocument(
    filterJson: string,
    replacementJson: string,
    confirmedDangerous?: boolean,
  ): Promise<boolean>;
  deleteDocument(filterJson: string, confirmedDangerous?: boolean): Promise<boolean>;
  confirmPendingDocAction(): Promise<void>;
  loadDocumentPage(offset: number): Promise<void>;
  exportCurrentDocuments(
    format: "json" | "ndjson" | "csv",
    scope: "page" | "all",
    csvFormulaGuard?: boolean,
  ): Promise<void>;
  exportCurrentDocumentsToFile(
    format: "json" | "ndjson" | "csv",
    fileName: string,
    csvFormulaGuard?: boolean,
  ): Promise<string | null>;
  closeNdjsonSession(): Promise<void>;

  // Key-Value actions
  scanKvKeys(cursor?: number, cursorToken?: string | null): Promise<void>;
  selectKvKey(key: string): Promise<void>;
  runKvCommand(parts: string[], confirmedDangerous?: boolean): Promise<void>;
  setKvValue(
    key: string,
    valueType: KvValueType,
    valueJson: string,
    ttlSeconds: number | null,
    confirmedDangerous?: boolean,
  ): Promise<boolean>;
  updateKvTtl(
    key: string,
    ttlSeconds: number | null,
    confirmedDangerous?: boolean,
  ): Promise<boolean>;
  deleteKvKeys(keys: string[], confirmedDangerous?: boolean): Promise<boolean>;
  confirmPendingKvAction(): Promise<void>;
}

const DEFAULT_SQL = "SELECT 1 AS id, 'cairn ready' AS status, 9007199254740993 AS big_int;";
const PERSISTED_TABS_KEY = "cairn:workspace_tabs_v1";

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
  return `00000000-0000-4000-8000-${Math.random().toString(16).slice(2, 14).padEnd(12, "0")}`;
}

export function sanitizeExportFileName(raw: string, ext: string): string {
  const cleaned = raw
    .trim()
    .replace(/\.\.+/g, "_")
    .replace(/[\\/:*?"<>|\u0000-\u001f]+/g, "_")
    .replace(/^[._\s]+|[._\s]+$/g, "");
  return cleaned || `cairn-export.${ext}`;
}

/** Strip matching surrounding quotes pasted from Windows Explorer "Copy as path". */
export function normalizeSqlitePath(raw: string): string {
  const trimmed = raw.trim();
  if (
    trimmed.length >= 2 &&
    ((trimmed.startsWith('"') && trimmed.endsWith('"')) ||
      (trimmed.startsWith("'") && trimmed.endsWith("'")))
  ) {
    return trimmed.slice(1, -1).trim();
  }
  return trimmed;
}

/** Parse initial Redis DB index from standalone URL path (e.g. redis://host:6379/3 -> "3"). */
export function parseRedisUrlDbIndex(url: string): string {
  const trimmed = url.trim();
  if (!trimmed) return "0";
  try {
    const parsed = new URL(trimmed);
    const seg = parsed.pathname.replace(/^\/+/, "").split("/")[0] ?? "";
    if (/^\d+$/.test(seg)) {
      const idx = Number.parseInt(seg, 10);
      if (idx >= 0 && idx <= 15) {
        return String(idx);
      }
    }
  } catch {
    const match = trimmed.match(/\/(\d+)(?:\?|$)/);
    if (match?.[1]) {
      return match[1];
    }
  }
  return "0";
}

export function applyThemeToDocument(theme: string): void {
  if (typeof document === "undefined") {
    return;
  }
  const root = document.documentElement;
  if (theme === "light") {
    root.classList.remove("dark");
    root.classList.add("light");
  } else {
    root.classList.remove("light");
    root.classList.add("dark");
  }
  try {
    window.localStorage.setItem("cairn:theme", theme === "light" ? "light" : "dark");
  } catch {
    // Ignore storage restrictions
  }
}

export function isReadOnlyForcedByPolicy(
  env: EnvironmentTag,
  policy: EffectiveSecurityPolicy | null,
): boolean {
  return Boolean(policy?.enforceReadOnlyProduction && env === "production");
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

function buildConnectionConfigFromState(
  state: SessionState,
  clearSecrets?: CredentialKindKey[],
): SaveProfileRequest {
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
  const extraSecrets: Partial<Record<CredentialKindKey, string>> = {};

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
      if (state.tlsEnabled) {
        base.extra_options_json = JSON.stringify({
          tlsAcceptInvalidCerts: state.tlsAcceptInvalidCerts,
          tlsCaCertPem: state.tlsCaCertPem.trim() || null,
          tlsClientCertPem: state.tlsClientCertPem.trim() || null,
        });
      }
      if (state.password) {
        secretPassword = state.password;
      }
      if (state.sshPassword) {
        extraSecrets.ssh_password = state.sshPassword;
      }
      if (state.sshPrivateKeyPem.trim()) {
        extraSecrets.ssh_private_key = state.sshPrivateKeyPem.trim();
      }
      if (state.sshPassphrase) {
        extraSecrets.ssh_passphrase = state.sshPassphrase;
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
      if (state.spannerReadTimestamp.trim()) {
        base.extra_options_json = JSON.stringify({
          readTimestampRfc3339: state.spannerReadTimestamp.trim(),
        });
      }
      if (state.spannerAccessToken.trim()) {
        extraSecrets.cloud_credential = state.spannerAccessToken.trim();
      }
      break;
    }
    case "mongo_db": {
      const sanitizedUri = sanitizeUriPassword(state.mongoUri.trim());
      base.host = state.host.trim() || null;
      base.port = parseOptionalInt(state.port) ?? null;
      base.database = state.mongoDefaultDatabase.trim() || null;
      base.username = state.username.trim() || null;
      base.tls_enabled = state.mongoTlsEnabled;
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

  return {
    profile: base,
    ...(secretPassword ? { password: secretPassword } : {}),
    ...(Object.keys(extraSecrets).length > 0 ? { secrets: extraSecrets } : {}),
    ...(clearSecrets && clearSecrets.length > 0 ? { clearSecrets } : {}),
  };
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

function tryParseJsonRecord(raw: string | null | undefined): Record<string, unknown> | null {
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

function statementResultToQueryMeta(rs: StatementResultMeta): QueryResultMeta {
  return {
    session_id: rs.resultId,
    columns: rs.columns,
    total_rows: rs.totalRows,
    rows_affected: rs.rowsAffected,
    elapsed_ms: rs.elapsedMs,
    is_result_set: rs.isResultSet,
  };
}

function queryMetaToStatementResult(
  meta: QueryResultMeta,
  statementIndex: number,
  sqlPreview: string,
): StatementResultMeta {
  return {
    statementIndex,
    sqlPreview,
    resultId: meta.session_id,
    columns: meta.columns,
    totalRows: meta.total_rows,
    rowsAffected: meta.rows_affected,
    elapsedMs: meta.elapsed_ms,
    isResultSet: meta.is_result_set,
  };
}

function createWorkspaceTab(
  id: string,
  title: string,
  paradigm: ActiveParadigm = "relational",
  sql = DEFAULT_SQL,
): WorkspaceTab {
  return {
    id,
    title,
    paradigm,
    connection: null,
    connectedMeta: null,
    schema: null,
    databases: [],
    activeDatabase: null,
    isConnecting: false,
    isExecuting: false,
    isLoadingPage: false,
    isRefreshingSchema: false,
    activeRequestId: null,
    sql,
    resultSets: [],
    activeResultIndex: 0,
    resultMeta: null,
    pageOffset: 0,
    pageData: null,
    pageCache: {},
    pageCacheOrder: [],
    explainPlan: null,
    pendingConfirmation: null,
    errorMessage: null,
    targetTableName: "untitled_table",
    staging: createEmptyStagingSnapshot("untitled_table"),
    docDatabases: [],
    collections: [],
    docMode: "find",
    docDatabase: "",
    docCollection: "",
    docFilterJson: "{}",
    docProjectionJson: "",
    docSortJson: "",
    docPipelineJson: '[\n  { "$match": {} },\n  { "$limit": 50 }\n]',
    docLimit: 100,
    docSessionId: null,
    docTotalItems: 0,
    docPageOffset: 0,
    documents: [],
    docElapsedMs: null,
    isDocLoading: false,
    activeDocRequestId: null,
    pendingDocConfirmation: null,
    kvTree: [],
    kvKeyMetadata: {},
    kvNextCursor: 0,
    kvNextCursorToken: null,
    kvScanComplete: false,
    kvScanAppend: false,
    kvPattern: "",
    kvDelimiter: ":",
    kvSelectedValue: null,
    kvCliOutput: [],
    isKvLoading: false,
    pendingKvConfirmation: null,
  };
}

function snapshotActiveTabFromState(state: SessionState): WorkspaceTab {
  const existing = state.tabs.find((t) => t.id === state.activeTabId);
  return {
    id: state.activeTabId,
    title: existing?.title ?? "Query 1",
    paradigm: state.activeParadigm,
    connection: state.connection,
    connectedMeta: state.connectedMeta,
    schema: state.schema,
    databases: state.databases,
    activeDatabase: state.activeDatabase,
    isConnecting: state.isConnecting,
    isExecuting: state.isExecuting,
    isLoadingPage: state.isLoadingPage,
    isRefreshingSchema: state.isRefreshingSchema,
    activeRequestId: state.activeRequestId,
    sql: state.sql,
    resultSets: state.resultSets,
    activeResultIndex: state.activeResultIndex,
    resultMeta: state.resultMeta,
    pageOffset: state.pageOffset,
    pageData: state.pageData,
    pageCache: state.pageCache,
    pageCacheOrder: state.pageCacheOrder,
    explainPlan: state.explainPlan,
    pendingConfirmation: state.pendingConfirmation,
    errorMessage: state.errorMessage,
    targetTableName: useStagingStore.getState().tableName,
    staging: useStagingStore.getState().exportSnapshot(),
    docDatabases: state.docDatabases,
    collections: state.collections,
    docMode: state.docMode,
    docDatabase: state.docDatabase,
    docCollection: state.docCollection,
    docFilterJson: state.docFilterJson,
    docProjectionJson: state.docProjectionJson,
    docSortJson: state.docSortJson,
    docPipelineJson: state.docPipelineJson,
    docLimit: state.docLimit,
    docSessionId: state.docSessionId,
    docTotalItems: state.docTotalItems,
    docPageOffset: state.docPageOffset,
    documents: state.documents,
    docElapsedMs: state.docElapsedMs,
    isDocLoading: state.isDocLoading,
    activeDocRequestId: state.activeDocRequestId,
    pendingDocConfirmation: state.pendingDocConfirmation,
    kvTree: state.kvTree,
    kvKeyMetadata: state.kvKeyMetadata,
    kvNextCursor: state.kvNextCursor,
    kvNextCursorToken: state.kvNextCursorToken,
    kvScanComplete: state.kvScanComplete,
    kvScanAppend: state.kvScanAppend,
    kvPattern: state.kvPattern,
    kvDelimiter: state.kvDelimiter,
    kvSelectedValue: state.kvSelectedValue,
    kvCliOutput: state.kvCliOutput,
    isKvLoading: state.isKvLoading,
    pendingKvConfirmation: state.pendingKvConfirmation,
  };
}

function hydrateStateFromTab(tab: WorkspaceTab): Partial<SessionState> {
  return {
    activeTabId: tab.id,
    activeParadigm: tab.paradigm,
    connection: tab.connection,
    connectedMeta: tab.connectedMeta,
    schema: tab.schema,
    databases: tab.databases,
    activeDatabase: tab.activeDatabase,
    isConnecting: tab.isConnecting,
    isExecuting: tab.isExecuting,
    isLoadingPage: tab.isLoadingPage,
    isRefreshingSchema: tab.isRefreshingSchema,
    activeRequestId: tab.activeRequestId,
    sql: tab.sql,
    resultSets: tab.resultSets,
    activeResultIndex: tab.activeResultIndex,
    resultMeta: tab.resultMeta,
    pageOffset: tab.pageOffset,
    pageData: tab.pageData,
    pageCache: tab.pageCache,
    pageCacheOrder: tab.pageCacheOrder,
    explainPlan: tab.explainPlan,
    pendingConfirmation: tab.pendingConfirmation,
    errorMessage: tab.errorMessage,
    docDatabases: tab.docDatabases,
    collections: tab.collections,
    docMode: tab.docMode,
    docDatabase: tab.docDatabase,
    docCollection: tab.docCollection,
    docFilterJson: tab.docFilterJson,
    docProjectionJson: tab.docProjectionJson,
    docSortJson: tab.docSortJson,
    docPipelineJson: tab.docPipelineJson,
    docLimit: tab.docLimit,
    docSessionId: tab.docSessionId,
    docTotalItems: tab.docTotalItems,
    docPageOffset: tab.docPageOffset,
    documents: tab.documents,
    docElapsedMs: tab.docElapsedMs,
    isDocLoading: tab.isDocLoading,
    activeDocRequestId: tab.activeDocRequestId,
    pendingDocConfirmation: tab.pendingDocConfirmation,
    kvTree: tab.kvTree,
    kvKeyMetadata: tab.kvKeyMetadata,
    kvNextCursor: tab.kvNextCursor,
    kvNextCursorToken: tab.kvNextCursorToken,
    kvScanComplete: tab.kvScanComplete,
    kvScanAppend: tab.kvScanAppend,
    kvPattern: tab.kvPattern,
    kvDelimiter: tab.kvDelimiter,
    kvSelectedValue: tab.kvSelectedValue,
    kvCliOutput: tab.kvCliOutput,
    isKvLoading: tab.isKvLoading,
    pendingKvConfirmation: tab.pendingKvConfirmation,
  };
}

function persistTabsLayoutSafe(tabs: WorkspaceTab[], activeTabId: string): void {
  try {
    if (typeof window === "undefined" || !window.localStorage) return;
    const payload = {
      activeTabId,
      tabs: tabs.slice(0, 20).map((t) => ({
        id: t.id,
        title: t.title,
        paradigm: t.paradigm,
        sql: t.sql.slice(0, 16_000),
      })),
    };
    window.localStorage.setItem(PERSISTED_TABS_KEY, JSON.stringify(payload));
  } catch {
    // Ignore restricted storage
  }
}

function insertLruPage(
  cache: Record<number, DecodedArrowPage>,
  order: number[],
  pageIndex: number,
  page: DecodedArrowPage,
): { pageCache: Record<number, DecodedArrowPage>; pageCacheOrder: number[] } {
  const nextCache: Record<number, DecodedArrowPage> = { ...cache, [pageIndex]: page };
  const nextOrder = order.filter((idx) => idx !== pageIndex);
  nextOrder.push(pageIndex);
  while (nextOrder.length > MAX_CACHED_ARROW_PAGES) {
    const evicted = nextOrder.shift();
    if (evicted !== undefined) {
      delete nextCache[evicted];
    }
  }
  return { pageCache: nextCache, pageCacheOrder: nextOrder };
}

/** Build a sorted hierarchical prefix tree client-side when appending keys across SCAN batches. */
function buildClientPrefixTree(keys: string[], delimiter: string): KvTreeNode[] {
  interface MutableNode {
    segment: string;
    full_prefix: string;
    is_leaf_key: boolean;
    key_count: number;
    children: Map<string, MutableNode>;
  }

  const root = new Map<string, MutableNode>();
  const delim = delimiter || ":";
  const uniqueKeys = Array.from(new Set(keys)).sort();

  for (const key of uniqueKeys) {
    const parts = delim ? key.split(delim) : [key];
    let current = root;
    let prefix = "";
    for (let i = 0; i < parts.length; i += 1) {
      const seg = parts[i] ?? "";
      prefix = i === 0 ? seg : `${prefix}${delim}${seg}`;
      const isLeaf = i === parts.length - 1;
      let node = current.get(seg);
      if (!node) {
        node = {
          segment: seg,
          full_prefix: prefix,
          is_leaf_key: isLeaf,
          key_count: 0,
          children: new Map(),
        };
        current.set(seg, node);
      } else if (isLeaf) {
        node.is_leaf_key = true;
      }
      node.key_count += 1;
      current = node.children;
    }
  }

  const freeze = (map: Map<string, MutableNode>): KvTreeNode[] =>
    Array.from(map.values())
      .sort((a, b) => a.segment.localeCompare(b.segment))
      .map((n) => ({
        segment: n.segment,
        full_prefix: n.full_prefix,
        is_leaf_key: n.is_leaf_key,
        key_count: n.key_count,
        children: freeze(n.children),
      }));

  return freeze(root);
}

export function createSessionStore(ipc: CairnIpcClient = tauriIpcClient) {
  let tabCounter = 1;
  const tabOpSeqs = new Map<string, number>();
  let tabPersistTimer: ReturnType<typeof setTimeout> | null = null;

  const scheduleTabPersistence = (tabs: WorkspaceTab[], activeTabId: string) => {
    if (ipc !== tauriIpcClient) {
      return;
    }
    if (tabPersistTimer !== null) {
      clearTimeout(tabPersistTimer);
    }
    tabPersistTimer = setTimeout(() => {
      tabPersistTimer = null;
      persistTabsLayoutSafe(tabs, activeTabId);
    }, 500);
  };

  const bumpTabSeq = (tabId: string, kind: string): number => {
    const key = `${tabId}:${kind}`;
    const next = (tabOpSeqs.get(key) ?? 0) + 1;
    tabOpSeqs.set(key, next);
    return next;
  };

  const getTabSeq = (tabId: string, kind: string): number =>
    tabOpSeqs.get(`${tabId}:${kind}`) ?? 0;

  const initialTab = createWorkspaceTab("tab-1", "Query 1", "relational", DEFAULT_SQL);

  const store = create<SessionState>((set, get) => {
    /**
     * P0 Multi-Tab Isolation helper: applies a tab-scoped state patch exclusively to `originTabId`.
     * Updates top-level active mirrors ONLY if `originTabId === state.activeTabId`.
     */
    const applyTabPatch = (
      originTabId: string,
      patch: Partial<WorkspaceTab>,
      extraGlobal?: Partial<SessionState>,
    ) => {
      set((state) => {
        const exists = state.tabs.some((t) => t.id === originTabId);
        if (!exists) {
          return extraGlobal ?? state;
        }
        const nextTabs = state.tabs.map((t) =>
          t.id === originTabId ? { ...t, ...patch } : t,
        );
        if (state.activeTabId === originTabId) {
          const mirrorPatch: Partial<SessionState> = {};
          if ("paradigm" in patch && patch.paradigm !== undefined) {
            mirrorPatch.activeParadigm = patch.paradigm;
          }
          // Copy all matching active mirror fields from patch
          const {
            id: _id,
            title: _title,
            paradigm: _p,
            targetTableName: _tn,
            staging: _st,
            ...rest
          } = patch;
          return {
            ...extraGlobal,
            ...mirrorPatch,
            ...rest,
            tabs: nextTabs,
          };
        }
        return {
          ...extraGlobal,
          tabs: nextTabs,
        };
      });
    };

    const getTabById = (tabId: string): WorkspaceTab | undefined => {
      const s = get();
      if (s.activeTabId === tabId) {
        return snapshotActiveTabFromState(s);
      }
      return s.tabs.find((t) => t.id === tabId);
    };

    return {
      tabs: [initialTab],
      activeTabId: initialTab.id,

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
      spannerReadTimestamp: "",
      spannerAccessToken: "",
      spannerEmulatorHost: "",
      spannerBinaryPath: "",

      mongoUri: "mongodb://127.0.0.1:27017",
      mongoDefaultDatabase: "",
      mongoPreferSecondaryRead: false,
      mongoMaxTimeMs: "5000",
      mongoTlsEnabled: false,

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
      updateCheckStatus: null,
      queryHistory: [],
      savedQueries: [],
      savedQueryFolders: [],
      knownHosts: [],
      serverProcesses: [],
      serverMetrics: null,
      sqlitePathHints: null,
      diagnosticsError: null,
      securityCheckError: null,
      knownHostsError: null,
      importPreviewError: null,

      connection: null,
      connectedMeta: null,
      schema: null,
      databases: [],
      activeDatabase: null,
      sql: DEFAULT_SQL,
      isConnecting: false,
      isExecuting: false,
      isLoadingPage: false,
      isRefreshingSchema: false,
      activeRequestId: null,
      resultSets: [],
      activeResultIndex: 0,
      resultMeta: null,
      pageOffset: 0,
      pageSize: DEFAULT_PAGE_SIZE,
      pageData: null,
      pageCache: {},
      pageCacheOrder: [],
      explainPlan: null,
      pendingConfirmation: null,
      errorMessage: null,

      docDatabases: [],
      collections: [],
      docMode: "find",
      docDatabase: "",
      docCollection: "",
      docFilterJson: "{}",
      docProjectionJson: "",
      docSortJson: "",
      docPipelineJson: '[\n  { "$match": {} },\n  { "$limit": 50 }\n]',
      docLimit: 100,
      docSessionId: null,
      docTotalItems: 0,
      docPageOffset: 0,
      docPageSize: DEFAULT_PAGE_SIZE,
      documents: [],
      docElapsedMs: null,
      isDocLoading: false,
      activeDocRequestId: null,
      pendingDocConfirmation: null,

      kvTree: [],
      kvKeyMetadata: {},
      kvNextCursor: 0,
      kvNextCursorToken: null,
      kvScanComplete: false,
      kvScanAppend: false,
      kvPattern: "",
      kvCount: DEFAULT_KV_SCAN_COUNT,
      kvDelimiter: ":",
      kvSelectedValue: null,
      kvCliOutput: [],
      isKvLoading: false,
      pendingKvConfirmation: null,

      addTab(paradigm, title) {
        const state = get();
        const savedCurrent = snapshotActiveTabFromState(state);
        tabCounter += 1;
        const targetParadigm = paradigm ?? state.activeParadigm;
        const defaultTitle =
          title ??
          (targetParadigm === "document"
            ? `Doc ${tabCounter}`
            : targetParadigm === "key_value"
              ? `KV ${tabCounter}`
              : `Query ${tabCounter}`);
        const newTab = createWorkspaceTab(
          `tab-${tabCounter}-${Date.now()}`,
          defaultTitle,
          targetParadigm,
          targetParadigm === "relational" ? "" : DEFAULT_SQL,
        );
        newTab.docDatabase = state.docDatabase;
        newTab.docCollection = state.docCollection;

        const updatedTabs = state.tabs
          .map((t) => (t.id === state.activeTabId ? savedCurrent : t))
          .concat(newTab);

        useStagingStore.getState().loadSnapshot(newTab.staging);
        set({
          tabs: updatedTabs,
          ...hydrateStateFromTab(newTab),
        });
        persistTabsLayoutSafe(updatedTabs, newTab.id);
        return newTab.id;
      },

      async closeTab(tabId) {
        const initial = get();
        if (initial.tabs.length <= 1) {
          return;
        }
        const closing = getTabById(tabId);
        if (!closing) {
          return;
        }

        // Invalidate any in-flight operations for the closing tab
        bumpTabSeq(tabId, "query");
        bumpTabSeq(tabId, "page");
        bumpTabSeq(tabId, "doc");
        bumpTabSeq(tabId, "kvScan");
        bumpTabSeq(tabId, "kvVal");

        // Clean up Arrow/NDJSON sessions owned by this tab
        const sessionIds = new Set<string>();
        if (closing.resultMeta?.session_id) {
          sessionIds.add(closing.resultMeta.session_id);
        }
        for (const rs of closing.resultSets) {
          if (rs.resultId) {
            sessionIds.add(rs.resultId);
          }
        }
        for (const sid of sessionIds) {
          try {
            await ipc.closeResultSession(sid);
          } catch {
            // Best-effort cleanup
          }
        }
        if (closing.docSessionId && ipc.closeNdjsonSession) {
          try {
            await ipc.closeNdjsonSession(closing.docSessionId);
          } catch {
            // Best-effort cleanup
          }
        }

        // Disconnect the tab's dedicated connection if no remaining tab shares it
        const closingConnId = closing.connection?.connectionId;
        if (closingConnId) {
          const freshBeforeDisc = get();
          const otherUsesConn = freshBeforeDisc.tabs.some(
            (t) => t.id !== tabId && t.connection?.connectionId === closingConnId,
          );
          if (!otherUsesConn) {
            try {
              await ipc.disconnectSource(closingConnId);
            } catch {
              // Best-effort cleanup
            }
          }
        }

        // P0 fix: re-read fresh `get()` AFTER all awaits so concurrent tab edits/adds are NEVER lost!
        const fresh = get();
        if (fresh.tabs.length <= 1) {
          return;
        }
        const savedCurrent = snapshotActiveTabFromState(fresh);
        const syncedTabs = fresh.tabs.map((t) =>
          t.id === fresh.activeTabId ? savedCurrent : t,
        );
        const closedIdx = syncedTabs.findIndex((t) => t.id === tabId);
        const remaining = syncedTabs.filter((t) => t.id !== tabId);
        if (remaining.length === 0) {
          return;
        }

        if (fresh.activeTabId === tabId) {
          const nextActive = remaining[Math.max(0, closedIdx - 1)] ?? remaining[0];
          if (nextActive) {
            useStagingStore.getState().loadSnapshot(nextActive.staging);
            set({
              tabs: remaining,
              ...hydrateStateFromTab(nextActive),
            });
            persistTabsLayoutSafe(remaining, nextActive.id);
            return;
          }
        }

        set({ tabs: remaining });
        persistTabsLayoutSafe(remaining, fresh.activeTabId);
      },

      duplicateTab(tabId) {
        const state = get();
        const savedCurrent = snapshotActiveTabFromState(state);
        const syncedTabs = state.tabs.map((t) =>
          t.id === state.activeTabId ? savedCurrent : t,
        );
        const src = syncedTabs.find((t) => t.id === tabId) ?? savedCurrent;
        tabCounter += 1;
        const copy: WorkspaceTab = {
          ...createWorkspaceTab(
            `tab-${tabCounter}-${Date.now()}`,
            `${src.title} (copy)`,
            src.paradigm,
            src.sql,
          ),
          docMode: src.docMode,
          docDatabase: src.docDatabase,
          docCollection: src.docCollection,
          docFilterJson: src.docFilterJson,
          docProjectionJson: src.docProjectionJson,
          docSortJson: src.docSortJson,
          docPipelineJson: src.docPipelineJson,
          docLimit: src.docLimit,
          kvPattern: src.kvPattern,
          kvDelimiter: src.kvDelimiter,
        };
        const updatedTabs = [...syncedTabs, copy];
        useStagingStore.getState().loadSnapshot(copy.staging);
        set({
          tabs: updatedTabs,
          ...hydrateStateFromTab(copy),
        });
        persistTabsLayoutSafe(updatedTabs, copy.id);
        return copy.id;
      },

      switchTab(tabId) {
        const state = get();
        if (state.activeTabId === tabId) {
          return;
        }
        const target = state.tabs.find((t) => t.id === tabId);
        if (!target) {
          return;
        }
        const savedCurrent = snapshotActiveTabFromState(state);
        const updatedTabs = state.tabs.map((t) =>
          t.id === state.activeTabId ? savedCurrent : t,
        );
        useStagingStore.getState().loadSnapshot(target.staging);
        set({
          tabs: updatedTabs,
          ...hydrateStateFromTab(target),
        });
        persistTabsLayoutSafe(updatedTabs, target.id);
      },

      renameTab(tabId, title) {
        const trimmed = title.trim();
        if (!trimmed) {
          return;
        }
        set((state) => {
          const nextTabs = state.tabs.map((t) =>
            t.id === tabId ? { ...t, title: trimmed } : t,
          );
          persistTabsLayoutSafe(nextTabs, state.activeTabId);
          return { tabs: nextTabs };
        });
      },

      restoreWorkspaceTabs() {
        try {
          if (typeof window === "undefined" || !window.localStorage) return;
          const raw = window.localStorage.getItem(PERSISTED_TABS_KEY);
          if (!raw) return;
          const parsed = JSON.parse(raw) as {
            activeTabId?: string;
            tabs?: Array<{ id: string; title: string; paradigm: ActiveParadigm; sql: string }>;
          };
          if (!Array.isArray(parsed.tabs) || parsed.tabs.length === 0) return;
          const restored = parsed.tabs.map((t, idx) =>
            createWorkspaceTab(
              t.id || `tab-restored-${idx + 1}`,
              t.title || `Query ${idx + 1}`,
              t.paradigm === "document" || t.paradigm === "key_value"
                ? t.paradigm
                : "relational",
              typeof t.sql === "string" ? t.sql : DEFAULT_SQL,
            ),
          );
          tabCounter = Math.max(tabCounter, restored.length);
          const active =
            restored.find((t) => t.id === parsed.activeTabId) ?? restored[0];
          if (!active) return;
          useStagingStore.getState().loadSnapshot(active.staging);
          set({
            tabs: restored,
            ...hydrateStateFromTab(active),
          });
        } catch {
          // Ignore malformed persisted layout
        }
      },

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
        const state = get();
        applyTabPatch(state.activeTabId, { paradigm: activeParadigm });
      },

      setFilePath(filePath) {
        set({ filePath });
      },

      setEnvironment(environment) {
        const forcedRo = isReadOnlyForcedByPolicy(environment, get().securityPolicy);
        set((state) => ({
          environment,
          readOnly: forcedRo ? true : state.readOnly,
        }));
      },

      setReadOnly(readOnly) {
        const state = get();
        const env = state.connection?.environment ?? state.environment;
        if (isReadOnlyForcedByPolicy(env, state.securityPolicy) && !readOnly) {
          return;
        }
        if (state.connection) {
          void get().toggleConnectedReadOnly(readOnly);
          return;
        }
        set({ readOnly });
      },

      setProfileName(profileName) {
        set({ profileName });
      },

      updateConnectionForm(patch) {
        set(patch);
      },

      setSql(sql) {
        const prev = get();
        const patch: Partial<WorkspaceTab> = {
          sql,
          ...(prev.sql !== sql ? { pendingConfirmation: null } : {}),
        };
        applyTabPatch(prev.activeTabId, patch);
        const after = get();
        scheduleTabPersistence(after.tabs, after.activeTabId);
      },

      flushWorkspaceTabs() {
        if (tabPersistTimer !== null) {
          clearTimeout(tabPersistTimer);
          tabPersistTimer = null;
        }
        if (ipc === tauriIpcClient) {
          const cur = get();
          persistTabsLayoutSafe(cur.tabs, cur.activeTabId);
        }
      },

      clearError() {
        applyTabPatch(get().activeTabId, { errorMessage: null });
      },

      dismissConfirmation() {
        applyTabPatch(get().activeTabId, { pendingConfirmation: null });
      },

      dismissDocConfirmation() {
        applyTabPatch(get().activeTabId, { pendingDocConfirmation: null });
      },

      setDocMode(docMode) {
        applyTabPatch(get().activeTabId, { docMode });
      },

      setDocDatabase(docDatabase) {
        applyTabPatch(get().activeTabId, { docDatabase });
      },

      setDocCollection(docCollection) {
        applyTabPatch(get().activeTabId, { docCollection });
      },

      setDocFilterJson(docFilterJson) {
        applyTabPatch(get().activeTabId, { docFilterJson });
      },

      setDocProjectionJson(docProjectionJson) {
        applyTabPatch(get().activeTabId, { docProjectionJson });
      },

      setDocSortJson(docSortJson) {
        applyTabPatch(get().activeTabId, { docSortJson });
      },

      setDocPipelineJson(docPipelineJson) {
        applyTabPatch(get().activeTabId, { docPipelineJson });
      },

      setDocLimit(docLimit) {
        applyTabPatch(get().activeTabId, { docLimit });
      },

      setKvDelimiter(kvDelimiter) {
        applyTabPatch(get().activeTabId, {
          kvDelimiter,
          kvNextCursor: 0,
          kvNextCursorToken: null,
          kvScanComplete: false,
        });
      },

      setKvPattern(kvPattern) {
        applyTabPatch(get().activeTabId, {
          kvPattern,
          kvNextCursor: 0,
          kvNextCursorToken: null,
          kvScanComplete: false,
        });
      },

      setKvScanAppend(kvScanAppend) {
        applyTabPatch(get().activeTabId, { kvScanAppend });
      },

      clearKvCliOutput() {
        applyTabPatch(get().activeTabId, { kvCliOutput: [] });
      },

      dismissKvConfirmation() {
        applyTabPatch(get().activeTabId, { pendingKvConfirmation: null });
      },

      clearExplainPlan() {
        applyTabPatch(get().activeTabId, { explainPlan: null });
      },

      async connect() {
        const originTabId = get().activeTabId;
        const originTab = getTabById(originTabId);
        if (originTab?.connection) {
          await get().disconnect();
        }
        const current = get();
        const effectiveReadOnly =
          current.readOnly ||
          isReadOnlyForcedByPolicy(current.environment, current.securityPolicy);
        const opSeq = bumpTabSeq(originTabId, "connect");

        applyTabPatch(
          originTabId,
          { isConnecting: true, errorMessage: null },
          { readOnly: effectiveReadOnly },
        );

        const targetParadigm = defaultParadigmForEngine(current.engine);
        const isSqlNetwork =
          current.engine === "postgres" ||
          current.engine === "mysql" ||
          current.engine === "maria_db" ||
          current.engine === "ti_db";
        const isKvEngine = current.engine === "redis" || current.engine === "valkey";
        const connectedMeta: ConnectedSecurityMeta = {
          engine: current.engine,
          tls:
            (isSqlNetwork && current.tlsEnabled) ||
            (current.engine === "mongo_db" && current.mongoTlsEnabled) ||
            (isKvEngine && current.redisTlsEnabled),
          ssh: isSqlNetwork && current.sshEnabled,
        };

        // Hydrate cached schema instantly before network handshake if a saved profile is selected.
        if (targetParadigm === "relational" && current.selectedProfileId && ipc.getCachedSchema) {
          try {
            const cached = await ipc.getCachedSchema(current.selectedProfileId);
            if (cached && getTabSeq(originTabId, "connect") === opSeq) {
              applyTabPatch(originTabId, { schema: cached });
            }
          } catch {
            // Non-fatal cache hydration miss
          }
        }

        try {
          let resp: ConnectResponse;
          switch (current.engine) {
            case "sqlite": {
              const normalizedPath = normalizeSqlitePath(current.filePath) || ":memory:";
              resp = await ipc.connectSqlite({
                filePath: normalizedPath,
                ...(current.selectedProfileId ? { profileId: current.selectedProfileId } : {}),
                environment: current.environment,
                readOnly: effectiveReadOnly,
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
                readOnly: effectiveReadOnly,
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
                readOnly: effectiveReadOnly,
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
                readOnly: effectiveReadOnly,
                ...(staleReadSecs !== undefined ? { staleReadSecs } : {}),
                ...(current.spannerReadTimestamp.trim()
                  ? { readTimestampRfc3339: current.spannerReadTimestamp.trim() }
                  : {}),
                ...(current.spannerAccessToken.trim()
                  ? { accessToken: current.spannerAccessToken.trim() }
                  : {}),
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
                readOnly: effectiveReadOnly,
                preferSecondaryRead: current.mongoPreferSecondaryRead,
                ...(current.mongoTlsEnabled ? { tlsEnabled: true } : {}),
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
                  ...(current.redisUsername.trim()
                    ? { username: current.redisUsername.trim() }
                    : {}),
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
                readOnly: effectiveReadOnly,
              };
              resp = await ipc.connectRedis(req);
              break;
            }
          }

          if (getTabSeq(originTabId, "connect") !== opSeq || !getTabById(originTabId)) {
            void ipc.disconnectSource(resp.connectionId).catch(() => undefined);
            return;
          }

          const initialDb =
            current.engine === "mongo_db"
              ? current.mongoDefaultDatabase.trim() || "admin"
              : current.engine === "redis" || current.engine === "valkey"
                ? current.redisTopologyMode === "standalone"
                  ? parseRedisUrlDbIndex(current.redisUrl)
                  : "0"
                : current.engine === "sqlite"
                  ? "main"
                  : current.database.trim() || null;

          applyTabPatch(
            originTabId,
            {
              connection: resp,
              connectedMeta,
              paradigm: targetParadigm,
              activeDatabase: initialDb,
              isConnecting: false,
            },
            get().activeTabId === originTabId
              ? { readOnly: resp.readOnly, environment: resp.environment }
              : undefined,
          );

          if (targetParadigm === "document") {
            await get().refreshCollections();
          } else if (targetParadigm === "key_value") {
            await get().scanKvKeys(0);
          } else {
            await get().refreshSchema();
          }
          void get().refreshDatabases();
        } catch (err) {
          if (getTabSeq(originTabId, "connect") !== opSeq) return;
          applyTabPatch(originTabId, {
            isConnecting: false,
            errorMessage: formatError(err),
          });
        }
      },

      async launchDemoDatabase(opts) {
        const originTabId = get().activeTabId;
        const originTab = getTabById(originTabId);
        if (originTab?.connection) {
          await get().disconnect();
        }
        const opSeq = bumpTabSeq(originTabId, "connect");
        applyTabPatch(originTabId, { isConnecting: true, errorMessage: null });

        try {
          let resp;
          if (ipc.connectDemoSqlite) {
            resp = await ipc.connectDemoSqlite(opts);
          } else {
            // Minimal offline fallback for unit tests without connectDemoSqlite mock
            const conn = await ipc.connectSqlite({
              filePath: ":memory:",
              environment: "development",
              readOnly: Boolean(opts?.readOnly),
            });
            const schema = await (ipc.introspectSchema ?? ipc.introspectSqlite)(conn.connectionId);
            resp = {
              connection: conn,
              schema,
              starterSql:
                "SELECT id, order_number, status, total_amount FROM orders ORDER BY id DESC LIMIT 50;",
              seededQueryCount: 5,
              demoPath: ":memory:",
            };
          }

          if (getTabSeq(originTabId, "connect") !== opSeq || !getTabById(originTabId)) {
            void ipc.disconnectSource(resp.connection.connectionId).catch(() => undefined);
            return false;
          }

          const currentTab = getTabById(originTabId);
          const shouldRename =
            !currentTab ||
            currentTab.title === "Query 1" ||
            currentTab.title.startsWith("Tab ");

          applyTabPatch(
            originTabId,
            {
              ...(shouldRename ? { title: "Demo SQLite" } : {}),
              connection: resp.connection,
              connectedMeta: { tls: false, ssh: false, engine: "sqlite" },
              paradigm: "relational",
              schema: resp.schema,
              databases: ["main"],
              activeDatabase: "main",
              sql: resp.starterSql,
              targetTableName: "orders",
              isConnecting: false,
              errorMessage: null,
            },
            get().activeTabId === originTabId
              ? {
                  engine: "sqlite",
                  filePath: resp.demoPath,
                  environment: resp.connection.environment,
                  readOnly: resp.connection.readOnly,
                  selectedProfileId: null,
                }
              : undefined,
          );
          if (get().activeTabId === originTabId) {
            useStagingStore.getState().setTableName("orders");
          }

          void get().loadSavedQueries();
          await get().executeQuery(false);
          useToastStore
            .getState()
            .pushToast(
              `Demo SQLite database ready (${resp.seededQueryCount} showcase queries loaded)`,
              "success",
              4000,
            );
          return true;
        } catch (err) {
          if (getTabSeq(originTabId, "connect") !== opSeq) return false;
          applyTabPatch(originTabId, {
            isConnecting: false,
            errorMessage: formatError(err),
          });
          return false;
        }
      },

      async loadSqlitePathHints() {
        if (!ipc.getSqlitePathHints) {
          return null;
        }
        try {
          const hints = await ipc.getSqlitePathHints();
          set({ sqlitePathHints: hints });
          return hints;
        } catch {
          return null;
        }
      },

      async disconnect() {
        const originTabId = get().activeTabId;
        bumpTabSeq(originTabId, "connect");
        bumpTabSeq(originTabId, "query");
        bumpTabSeq(originTabId, "page");
        bumpTabSeq(originTabId, "doc");
        bumpTabSeq(originTabId, "kvScan");
        bumpTabSeq(originTabId, "kvVal");

        const originTab = getTabById(originTabId);
        const conn = originTab?.connection ?? null;
        await get().closeResultSession();
        await get().closeNdjsonSession();

        if (conn) {
          try {
            await ipc.disconnectSource(conn.connectionId);
          } catch {
            // Best-effort cleanup on disconnect
          }
        }

        if (get().activeTabId === originTabId) {
          useStagingStore.getState().clearAll();
          useStagingStore.getState().setTableName("untitled_table");
        }

        applyTabPatch(originTabId, {
          connection: null,
          connectedMeta: null,
          schema: null,
          databases: [],
          activeDatabase: null,
          isConnecting: false,
          isExecuting: false,
          isLoadingPage: false,
          activeRequestId: null,
          resultSets: [],
          activeResultIndex: 0,
          resultMeta: null,
          pageData: null,
          pageOffset: 0,
          pageCache: {},
          pageCacheOrder: [],
          explainPlan: null,
          pendingConfirmation: null,
          staging: createEmptyStagingSnapshot("untitled_table"),
          docDatabases: [],
          collections: [],
          docDatabase: "",
          docCollection: "",
          docSessionId: null,
          docTotalItems: 0,
          docPageOffset: 0,
          documents: [],
          docElapsedMs: null,
          isDocLoading: false,
          activeDocRequestId: null,
          pendingDocConfirmation: null,
          kvTree: [],
          kvKeyMetadata: {},
          kvNextCursor: 0,
          kvNextCursorToken: null,
          kvScanComplete: false,
          kvSelectedValue: null,
          kvCliOutput: [],
          isKvLoading: false,
          pendingKvConfirmation: null,
        });
      },

      async pingActiveConnection() {
        const originTabId = get().activeTabId;
        const conn = get().connection;
        if (!conn || !ipc.pingConnection) {
          return null;
        }
        const targetConnId = conn.connectionId;
        try {
          const health = await ipc.pingConnection(targetConnId);
          // P1 #9 guard: never resurrect a disconnected connection if user disconnected mid-ping
          const currentTab = getTabById(originTabId);
          if (!currentTab?.connection || currentTab.connection.connectionId !== targetConnId) {
            return null;
          }
          applyTabPatch(originTabId, {
            connection: { ...currentTab.connection, health },
            errorMessage: null,
          });
          useToastStore
            .getState()
            .pushToast(`Connection healthy (${health.latency_ms} ms)`, "success");
          return health;
        } catch (err) {
          const currentTab = getTabById(originTabId);
          if (!currentTab?.connection || currentTab.connection.connectionId !== targetConnId) {
            return null;
          }
          const msg = formatError(err);
          applyTabPatch(originTabId, { errorMessage: msg });
          useToastStore.getState().pushToast(`Ping failed: ${msg}`, "error");
          return null;
        }
      },

      async toggleConnectedReadOnly(nextReadOnly) {
        const originTabId = get().activeTabId;
        const { connection, securityPolicy } = get();
        if (!connection) {
          set({ readOnly: nextReadOnly });
          return;
        }
        if (isReadOnlyForcedByPolicy(connection.environment, securityPolicy) && !nextReadOnly) {
          useToastStore
            .getState()
            .pushToast("Read-Only is enforced on Production by enterprise policy.", "warning");
          return;
        }
        if (!ipc.setConnectionReadOnly) {
          useToastStore
            .getState()
            .pushToast("Disconnect and reconnect to change Read-Only mode.", "info");
          return;
        }
        const targetConnId = connection.connectionId;
        try {
          const resp = await ipc.setConnectionReadOnly(targetConnId, nextReadOnly);
          // P1 #9 guard: never resurrect a disconnected connection
          const currentTab = getTabById(originTabId);
          if (!currentTab?.connection || currentTab.connection.connectionId !== targetConnId) {
            return;
          }
          applyTabPatch(
            originTabId,
            {
              connection: { ...currentTab.connection, readOnly: resp.readOnly },
              errorMessage: null,
            },
            get().activeTabId === originTabId ? { readOnly: resp.readOnly } : undefined,
          );
          useToastStore
            .getState()
            .pushToast(
              resp.readOnly
                ? "Session switched to Read-Only (RO)"
                : "Session switched to Read-Write (RW)",
              "info",
            );
        } catch (err) {
          applyTabPatch(originTabId, { errorMessage: formatError(err) });
        }
      },

      async refreshSchema(forceInvalidate = false) {
        const originTabId = get().activeTabId;
        const conn = get().connection;
        if (!conn) {
          return;
        }
        const targetConnId = conn.connectionId;
        applyTabPatch(originTabId, { isRefreshingSchema: true });
        try {
          if (forceInvalidate && ipc.invalidateSchemaCache) {
            await ipc.invalidateSchemaCache(targetConnId);
          }
          const introspect = ipc.introspectSchema ?? ipc.introspectSqlite;
          const schema = await introspect(targetConnId);
          const currentTab = getTabById(originTabId);
          if (!currentTab?.connection || currentTab.connection.connectionId !== targetConnId) {
            return;
          }
          applyTabPatch(originTabId, { schema, isRefreshingSchema: false });
        } catch (err) {
          applyTabPatch(originTabId, {
            isRefreshingSchema: false,
            errorMessage: formatError(err),
          });
        }
      },

      async refreshDatabases() {
        const originTabId = get().activeTabId;
        const conn = get().connection;
        if (!conn) {
          return;
        }
        const targetConnId = conn.connectionId;
        try {
          let dbs: string[] = [];
          if (conn.engine === "sqlite" || conn.engine === "cloud_spanner") {
            dbs = conn.engine === "sqlite" ? ["main"] : [];
          } else if (conn.engine === "mongo_db" && ipc.listDocumentDatabases) {
            dbs = await ipc.listDocumentDatabases(targetConnId);
          } else if (ipc.listDatabases) {
            dbs = await ipc.listDatabases(targetConnId);
          } else if (conn.engine === "redis" || conn.engine === "valkey") {
            dbs = ["0"];
          }
          const currentTab = getTabById(originTabId);
          if (!currentTab?.connection || currentTab.connection.connectionId !== targetConnId) {
            return;
          }
          applyTabPatch(originTabId, {
            databases: dbs,
            ...(conn.engine === "mongo_db" ? { docDatabases: dbs } : {}),
          });
        } catch {
          // Non-fatal; drivers that don't support listing databases cleanly omit switcher options
        }
      },

      async switchDatabase(database) {
        const originTabId = get().activeTabId;
        const conn = get().connection;
        if (!conn || !database.trim()) {
          return false;
        }
        const targetConnId = conn.connectionId;
        try {
          if (ipc.switchDatabase) {
            const resp = await ipc.switchDatabase(targetConnId, database.trim());
            const currentTab = getTabById(originTabId);
            if (!currentTab?.connection || currentTab.connection.connectionId !== targetConnId) {
              return false;
            }
            applyTabPatch(originTabId, {
              activeDatabase: resp.database,
              ...(conn.engine === "mongo_db" ? { docDatabase: resp.database } : {}),
              errorMessage: null,
            });
          } else {
            applyTabPatch(originTabId, {
              activeDatabase: database.trim(),
              ...(conn.engine === "mongo_db" ? { docDatabase: database.trim() } : {}),
            });
          }

          if (conn.engine === "mongo_db") {
            await get().refreshCollections(database.trim());
          } else if (conn.engine === "redis" || conn.engine === "valkey") {
            applyTabPatch(originTabId, {
              kvNextCursor: 0,
              kvNextCursorToken: null,
              kvScanComplete: false,
              kvSelectedValue: null,
            });
            await get().scanKvKeys(0);
          } else {
            await get().refreshSchema(true);
          }
          useToastStore.getState().pushToast(`Switched database to "${database.trim()}"`, "success");
          return true;
        } catch (err) {
          applyTabPatch(originTabId, { errorMessage: formatError(err) });
          return false;
        }
      },

      async getTableDdl(namespace, table) {
        const { connection } = get();
        if (!connection || !ipc.getTableDdl) {
          return null;
        }
        try {
          const resp = await ipc.getTableDdl({
            connectionId: connection.connectionId,
            ...(namespace ? { namespace } : {}),
            table,
          });
          return resp.ddl;
        } catch (err) {
          applyTabPatch(get().activeTabId, { errorMessage: formatError(err) });
          return null;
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

      async saveCurrentProfile(clearSecrets) {
        if (!ipc.saveProfile) {
          applyTabPatch(get().activeTabId, {
            errorMessage: "Profile persistence IPC is not available.",
          });
          return;
        }
        const req = buildConnectionConfigFromState(get(), clearSecrets);
        try {
          await ipc.saveProfile(req);
          set({
            selectedProfileId: req.profile.profile_id,
            profileName: req.profile.name,
          });
          applyTabPatch(get().activeTabId, { errorMessage: null });
          await get().loadProfiles();
          useToastStore.getState().pushToast(`Saved profile "${req.profile.name}"`, "success");
        } catch (err) {
          applyTabPatch(get().activeTabId, { errorMessage: formatError(err) });
        }
      },

      async duplicateProfile(profile) {
        if (!ipc.saveProfile) {
          return;
        }
        const copy: ConnectionConfig = {
          ...profile,
          profile_id: generateUuid(),
          name: `${profile.name} (Copy)`,
        };
        try {
          await ipc.saveProfile({ profile: copy });
          await get().loadProfiles();
          get().selectProfile(copy);
          useToastStore.getState().pushToast(`Duplicated profile "${copy.name}"`, "success");
        } catch (err) {
          applyTabPatch(get().activeTabId, { errorMessage: formatError(err) });
        }
      },

      selectProfile(profile) {
        const forcedRo = isReadOnlyForcedByPolicy(profile.environment, get().securityPolicy);
        const basePatch: Partial<SessionState> = {
          selectedProfileId: profile.profile_id,
          profileName: profile.name,
          engine: profile.engine,
          environment: profile.environment,
          readOnly: forcedRo ? true : profile.read_only,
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
          spannerAccessToken: "",
          spannerReadTimestamp: "",
          mongoTlsEnabled: false,
          redisPassword: "",
          redisTlsEnabled: false,
          errorMessage: null,
        };

        const extraOpts = tryParseJsonRecord(profile.extra_options_json);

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
              tlsAcceptInvalidCerts: Boolean(extraOpts?.["tlsAcceptInvalidCerts"]),
              tlsCaCertPem:
                typeof extraOpts?.["tlsCaCertPem"] === "string" ? extraOpts["tlsCaCertPem"] : "",
              tlsClientCertPem:
                typeof extraOpts?.["tlsClientCertPem"] === "string"
                  ? extraOpts["tlsClientCertPem"]
                  : "",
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
              spannerReadTimestamp:
                typeof extraOpts?.["readTimestampRfc3339"] === "string"
                  ? extraOpts["readTimestampRfc3339"]
                  : "",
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
              mongoTlsEnabled: profile.tls_enabled,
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
              redisUrl:
                mode === "standalone"
                  ? (profile.host ?? "redis://127.0.0.1:6379")
                  : "redis://127.0.0.1:6379",
              redisNodes: mode !== "standalone" ? (profile.host ?? "") : "redis://127.0.0.1:6379",
              redisSentinelServiceName: serviceName,
              redisUsername: profile.username ?? "",
              redisTlsEnabled: profile.tls_enabled,
            });
            break;
          }
        }

        if (
          defaultParadigmForEngine(profile.engine) === "relational" &&
          !get().connection &&
          ipc.getCachedSchema
        ) {
          const originTabId = get().activeTabId;
          void ipc
            .getCachedSchema(profile.profile_id)
            .then((cached) => {
              if (
                cached &&
                get().selectedProfileId === profile.profile_id &&
                !getTabById(originTabId)?.connection
              ) {
                applyTabPatch(originTabId, { schema: cached });
              }
            })
            .catch(() => {
              // Ignore cache miss
            });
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
          useToastStore.getState().pushToast("Profile deleted", "info");
        } catch (err) {
          applyTabPatch(get().activeTabId, { errorMessage: formatError(err) });
        }
      },

      async loadAppSettings() {
        try {
          const settings = ipc.getAppSettings ? await ipc.getAppSettings() : null;
          const policy = ipc.getEffectiveSecurityPolicy
            ? await ipc.getEffectiveSecurityPolicy()
            : null;
          if (settings) {
            applyThemeToDocument(settings.theme);
            set({
              appSettings: settings,
              pageSize:
                settings.default_page_size > 0 ? settings.default_page_size : DEFAULT_PAGE_SIZE,
              docPageSize:
                settings.default_page_size > 0 ? settings.default_page_size : DEFAULT_PAGE_SIZE,
            });
          }
          if (policy) {
            set((state) => ({
              securityPolicy: policy,
              readOnly: isReadOnlyForcedByPolicy(state.environment, policy)
                ? true
                : state.readOnly,
            }));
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
          set({ appSettings: nextSettings });
          applyTabPatch(get().activeTabId, { errorMessage: null });
          if (ipc.getEffectiveSecurityPolicy) {
            const policy = await ipc.getEffectiveSecurityPolicy();
            set({ securityPolicy: policy });
          }
          useToastStore
            .getState()
            .pushToast(enabled ? "Air-Gapped mode enabled" : "Air-Gapped mode disabled", "info");
        } catch (err) {
          applyTabPatch(get().activeTabId, { errorMessage: formatError(err) });
        }
      },

      async setTheme(theme) {
        const { appSettings } = get();
        const nextSettings: AppSettings = {
          ...appSettings,
          theme,
        };
        applyThemeToDocument(theme);
        set({ appSettings: nextSettings });
        if (ipc.updateAppSettings) {
          try {
            await ipc.updateAppSettings(nextSettings);
          } catch (err) {
            applyTabPatch(get().activeTabId, { errorMessage: formatError(err) });
          }
        }
      },

      async checkForUpdates() {
        if (!ipc.checkForUpdates) {
          return null;
        }
        set({ securityCheckError: null });
        try {
          const status = await ipc.checkForUpdates();
          set({ updateCheckStatus: status, securityCheckError: null });
          return status;
        } catch (err) {
          const msg = formatError(err);
          set({ securityCheckError: msg });
          applyTabPatch(get().activeTabId, { errorMessage: msg });
          return null;
        }
      },

      async loadQueryHistory(search, limit = 100, allProfiles = false) {
        if (!ipc.listQueryHistory) {
          return;
        }
        try {
          const profileId = allProfiles
            ? undefined
            : (get().connection?.profileId ?? get().selectedProfileId ?? undefined);
          const entries = await ipc.listQueryHistory({
            ...(profileId ? { profileId } : {}),
            ...(search?.trim() ? { search: search.trim() } : {}),
            limit,
          });
          set({ queryHistory: entries });
        } catch (err) {
          applyTabPatch(get().activeTabId, { errorMessage: formatError(err) });
        }
      },

      async clearQueryHistory(allProfiles = false) {
        if (!ipc.clearQueryHistory) {
          return;
        }
        try {
          const profileId = allProfiles
            ? undefined
            : (get().connection?.profileId ?? get().selectedProfileId ?? undefined);
          await ipc.clearQueryHistory(profileId);
          set({ queryHistory: [] });
          useToastStore.getState().pushToast("Query history cleared", "info");
        } catch (err) {
          applyTabPatch(get().activeTabId, { errorMessage: formatError(err) });
        }
      },

      async loadSavedQueries(opts) {
        if (!ipc.listSavedQueries) {
          return;
        }
        try {
          const [queries, folders] = await Promise.all([
            ipc.listSavedQueries({
              ...(opts?.folder ? { folder: opts.folder } : {}),
              ...(opts?.search?.trim() ? { search: opts.search.trim() } : {}),
              ...(opts?.tag?.trim() ? { tag: opts.tag.trim() } : {}),
              limit: 200,
            }),
            ipc.listSavedQueryFolders ? ipc.listSavedQueryFolders().catch(() => []) : Promise.resolve([]),
          ]);
          set({ savedQueries: queries, savedQueryFolders: folders });
        } catch (err) {
          applyTabPatch(get().activeTabId, { errorMessage: formatError(err) });
        }
      },

      async saveQuerySnippet(input) {
        if (!ipc.saveQuerySnippet) {
          return null;
        }
        try {
          const saved = await ipc.saveQuerySnippet(input);
          await get().loadSavedQueries();
          useToastStore.getState().pushToast(`Saved snippet "${saved.title}"`, "success");
          return saved;
        } catch (err) {
          applyTabPatch(get().activeTabId, { errorMessage: formatError(err) });
          return null;
        }
      },

      async deleteQuerySnippet(id) {
        if (!ipc.deleteQuerySnippet) {
          return false;
        }
        try {
          const ok = await ipc.deleteQuerySnippet(id);
          await get().loadSavedQueries();
          if (ok) {
            useToastStore.getState().pushToast("Snippet deleted", "info");
          }
          return ok;
        } catch (err) {
          applyTabPatch(get().activeTabId, { errorMessage: formatError(err) });
          return false;
        }
      },

      async loadKnownHosts() {
        if (!ipc.listKnownHosts) {
          return;
        }
        set({ knownHostsError: null });
        try {
          const knownHosts = await ipc.listKnownHosts();
          set({ knownHosts, knownHostsError: null });
        } catch (err) {
          const msg = formatError(err);
          set({ knownHostsError: msg });
          applyTabPatch(get().activeTabId, { errorMessage: msg });
        }
      },

      async trustKnownHost(host, fingerprint, options) {
        if (!ipc.trustKnownHost || !host.trim() || !fingerprint.trim()) {
          return false;
        }
        set({ knownHostsError: null });
        try {
          await ipc.trustKnownHost(host.trim(), fingerprint.trim(), options);
          await get().loadKnownHosts();
          useToastStore.getState().pushToast(`Trusted SSH host "${host.trim()}"`, "success");
          return true;
        } catch (err) {
          const msg = formatError(err);
          set({ knownHostsError: msg });
          applyTabPatch(get().activeTabId, { errorMessage: msg });
          return false;
        }
      },

      async removeKnownHost(hostPort) {
        if (!ipc.removeKnownHost) {
          return;
        }
        set({ knownHostsError: null });
        try {
          await ipc.removeKnownHost(hostPort);
          await get().loadKnownHosts();
          useToastStore.getState().pushToast(`Removed SSH host key for ${hostPort}`, "info");
        } catch (err) {
          const msg = formatError(err);
          set({ knownHostsError: msg });
          applyTabPatch(get().activeTabId, { errorMessage: msg });
        }
      },

      async loadServerDiagnostics() {
        const conn = get().connection;
        if (!conn) {
          return;
        }
        set({ diagnosticsError: null });
        const errors: string[] = [];
        const [procs, metrics] = await Promise.all([
          ipc.listServerProcesses
            ? ipc.listServerProcesses(conn.connectionId).catch((err) => {
                errors.push(`Processes: ${formatError(err)}`);
                return [] as ServerProcessEntry[];
              })
            : Promise.resolve([] as ServerProcessEntry[]),
          ipc.getServerMetrics
            ? ipc.getServerMetrics(conn.connectionId).catch((err) => {
                errors.push(`Metrics: ${formatError(err)}`);
                return null;
              })
            : Promise.resolve(null),
        ]);
        set({
          serverProcesses: procs,
          serverMetrics: metrics,
          diagnosticsError: errors.length > 0 ? errors.join(" · ") : null,
        });
      },

      async killServerProcess(processId, confirmedDangerous = false) {
        const conn = get().connection;
        if (!conn || !ipc.killServerProcess) {
          return false;
        }
        set({ diagnosticsError: null });
        try {
          const resp = await ipc.killServerProcess(
            conn.connectionId,
            processId,
            confirmedDangerous,
          );
          if (resp.killed) {
            useToastStore.getState().pushToast(`Terminated process ${processId}`, "info");
            await get().loadServerDiagnostics();
          }
          return resp.killed;
        } catch (err) {
          const msg = formatError(err);
          set({ diagnosticsError: msg });
          applyTabPatch(get().activeTabId, { errorMessage: msg });
          return false;
        }
      },

      async extractSqlParams(sqlText) {
        if (!sqlText.trim()) {
          return [];
        }
        if (ipc.extractSqlParams) {
          try {
            const dialect = engineToSqlDialect(
              get().connection?.engine ?? get().engine,
              get().spannerDialect,
            );
            return await ipc.extractSqlParams(sqlText, dialect);
          } catch {
            return extractSqlParamsLocal(sqlText);
          }
        }
        return extractSqlParamsLocal(sqlText);
      },

      async executeQuery(confirmedDangerous = false) {
        const state = get();
        if (confirmedDangerous && state.pendingConfirmation?.isExplain) {
          await get().explainActiveSql(
            Boolean(state.pendingConfirmation.explainAnalyze),
            true,
            state.pendingConfirmation.params,
          );
          return;
        }
        // P0 safety invariant: when confirming a pending dangerous SQL warning, ALWAYS execute
        // the exact reviewed `pendingConfirmation.sql`, never re-read modified live editor text.
        const sqlToExecute =
          confirmedDangerous && state.pendingConfirmation
            ? state.pendingConfirmation.sql
            : state.sql;
        const params =
          confirmedDangerous && state.pendingConfirmation?.params
            ? state.pendingConfirmation.params
            : undefined;
        await get().executeSqlText(sqlToExecute, {
          confirmedDangerous,
          ...(params ? { params } : {}),
        });
      },

      async executeSqlText(sqlText, options) {
        const originTabId = get().activeTabId;
        const originTab = getTabById(originTabId);
        const confirmedDangerous = options?.confirmedDangerous ?? false;
        const conn = originTab?.connection ?? null;
        const pageSize = get().pageSize;
        const schema = originTab?.schema ?? null;

        if (!conn) {
          const msg = "Connect to a relational database before running a query.";
          applyTabPatch(originTabId, { errorMessage: msg });
          return { ok: false, error: msg };
        }
        if (!sqlText.trim()) {
          return { ok: false };
        }

        if (options?.updateEditor) {
          applyTabPatch(originTabId, { sql: sqlText });
        }

        await get().closeResultSession();
        const opId = bumpTabSeq(originTabId, "query");
        const requestId = generateUuid();

        applyTabPatch(originTabId, {
          isExecuting: true,
          activeRequestId: requestId,
          errorMessage: null,
          pendingConfirmation: null,
          explainPlan: null,
        });

        try {
          const resp = await ipc.executeSql({
            connectionId: conn.connectionId,
            sql: sqlText,
            confirmedDangerous,
            requestId,
            ...(options?.params && Object.keys(options.params).length > 0
              ? { params: options.params }
              : {}),
          });

          // P0 Multi-Tab & Race Guard: check originTabId's sequence & live connection
          const liveTab = getTabById(originTabId);
          if (
            opId !== getTabSeq(originTabId, "query") ||
            !liveTab?.connection ||
            liveTab.connection.connectionId !== conn.connectionId
          ) {
            if (resp.result.session_id) {
              void ipc.closeResultSession(resp.result.session_id).catch(() => undefined);
            }
            if (resp.results) {
              for (const rs of resp.results) {
                if (rs.resultId) {
                  void ipc.closeResultSession(rs.resultId).catch(() => undefined);
                }
              }
            }
            return { ok: false };
          }

          const resultsList: StatementResultMeta[] =
            resp.results && resp.results.length > 0
              ? resp.results
              : [queryMetaToStatementResult(resp.result, 0, sqlText.trim().slice(0, 80))];

          const activeIdx = Math.max(0, resultsList.length - 1);
          const primaryStmt = resultsList[activeIdx];
          const primaryMeta = primaryStmt ? statementResultToQueryMeta(primaryStmt) : resp.result;

          // Update target table ONLY on originTabId's staging snapshot (never contaminating another active tab!)
          const inferred = inferTargetTableFromSql(sqlText, schema);
          let nextStagingPatch: Partial<WorkspaceTab> = {};
          if (inferred) {
            if (get().activeTabId === originTabId) {
              const staging = useStagingStore.getState();
              if (staging.tableName !== inferred.tableName) {
                staging.clearAll();
                staging.setTableName(inferred.tableName);
              }
              nextStagingPatch = {
                targetTableName: inferred.tableName,
                staging: staging.exportSnapshot(),
              };
            } else {
              const prevStaging = liveTab.staging;
              const nextStaging =
                prevStaging.tableName !== inferred.tableName
                  ? createEmptyStagingSnapshot(inferred.tableName)
                  : prevStaging;
              nextStagingPatch = {
                targetTableName: inferred.tableName,
                staging: nextStaging,
              };
            }
          }

          // Keep isExecuting true until initial Arrow page fetch & decode finishes.
          if (primaryMeta.is_result_set && primaryMeta.session_id) {
            const bytes = await ipc.fetchArrowPage(primaryMeta.session_id, 0, pageSize);
            const decoded = await decodeArrowIpcBytesLazy(bytes);
            const afterDecodeTab = getTabById(originTabId);
            if (
              opId !== getTabSeq(originTabId, "query") ||
              !afterDecodeTab?.connection ||
              afterDecodeTab.connection.connectionId !== conn.connectionId
            ) {
              return { ok: false };
            }
            const lru = insertLruPage({}, [], 0, decoded);
            applyTabPatch(originTabId, {
              ...nextStagingPatch,
              resultSets: resultsList,
              activeResultIndex: activeIdx,
              resultMeta: primaryMeta,
              pageOffset: 0,
              pageData: decoded,
              pageCache: lru.pageCache,
              pageCacheOrder: lru.pageCacheOrder,
              isExecuting: false,
              activeRequestId: null,
            });
          } else {
            applyTabPatch(originTabId, {
              ...nextStagingPatch,
              resultSets: resultsList,
              activeResultIndex: activeIdx,
              resultMeta: primaryMeta,
              pageOffset: 0,
              pageData: null,
              pageCache: {},
              pageCacheOrder: [],
              isExecuting: false,
              activeRequestId: null,
            });
            if (get().activeTabId === originTabId) {
              await get().refreshSchema();
            }
          }
          return { ok: true };
        } catch (err) {
          if (opId !== getTabSeq(originTabId, "query")) {
            return { ok: false };
          }
          if (isIpcError(err) && err.code === "CONFIRMATION_REQUIRED") {
            const curTab = getTabById(originTabId);
            applyTabPatch(originTabId, {
              isExecuting: false,
              activeRequestId: null,
              pendingConfirmation: {
                sql: sqlText,
                reason: err.message,
                isDirectSql: sqlText !== (curTab?.sql ?? ""),
                ...(options?.params ? { params: options.params } : {}),
              },
            });
            return { ok: false, needsConfirmation: true, error: err.message };
          }
          const msg = formatError(err);
          applyTabPatch(originTabId, {
            isExecuting: false,
            activeRequestId: null,
            errorMessage: msg,
          });
          return { ok: false, error: msg };
        }
      },

      async formatActiveSql() {
        const originTabId = get().activeTabId;
        const { sql, connection, engine, spannerDialect } = get();
        if (!sql.trim()) {
          return;
        }
        const dialect = engineToSqlDialect(connection?.engine ?? engine, spannerDialect);
        if (ipc.formatSql) {
          try {
            const resp = await ipc.formatSql({ sql, dialect });
            applyTabPatch(originTabId, { sql: resp.formatted, pendingConfirmation: null });
            useToastStore.getState().pushToast("SQL formatted", "success");
            return;
          } catch (err) {
            applyTabPatch(originTabId, { errorMessage: formatError(err) });
            return;
          }
        }
        applyTabPatch(originTabId, { sql: fallbackFormatSql(sql), pendingConfirmation: null });
        useToastStore.getState().pushToast("SQL formatted", "success");
      },

      async explainActiveSql(analyze = false, confirmedDangerous = false, params) {
        const originTabId = get().activeTabId;
        const { connection, sql, pageSize } = get();
        if (!connection || !sql.trim()) {
          return;
        }
        const targetConnId = connection.connectionId;
        const opId = bumpTabSeq(originTabId, "query");
        const requestId = generateUuid();

        applyTabPatch(originTabId, {
          isExecuting: true,
          activeRequestId: requestId,
          errorMessage: null,
          pendingConfirmation: null,
        });

        // Prefer Round-2 structured ExplainPlanResult when available
        if (ipc.explainSqlStructured) {
          try {
            const plan = await ipc.explainSqlStructured({
              connectionId: targetConnId,
              sql,
              analyze,
              confirmedDangerous,
              requestId,
              ...(params && Object.keys(params).length > 0 ? { params } : {}),
            });
            if (opId !== getTabSeq(originTabId, "query")) {
              return;
            }
            applyTabPatch(originTabId, {
              explainPlan: plan,
              isExecuting: false,
              activeRequestId: null,
            });
            return;
          } catch (err) {
            if (opId !== getTabSeq(originTabId, "query")) return;
            if (isIpcError(err) && err.code === "CONFIRMATION_REQUIRED") {
              applyTabPatch(originTabId, {
                isExecuting: false,
                activeRequestId: null,
                pendingConfirmation: {
                  sql,
                  reason: err.message,
                  isExplain: true,
                  explainAnalyze: analyze,
                  ...(params ? { params } : {}),
                },
              });
              return;
            }
            if (!isIpcError(err) || err.code !== "UNSUPPORTED") {
              applyTabPatch(originTabId, {
                isExecuting: false,
                activeRequestId: null,
                errorMessage: formatError(err),
              });
              return;
            }
            // Fall through to tabular EXPLAIN if structured explain is unsupported
          }
        }

        if (!ipc.explainSql) {
          const prefix = analyze ? "EXPLAIN ANALYZE " : "EXPLAIN ";
          await get().executeSqlText(`${prefix}${sql.trim()}`, { confirmedDangerous });
          return;
        }

        await get().closeResultSession();
        try {
          const resp = await ipc.explainSql({
            connectionId: targetConnId,
            sql,
            analyze,
            confirmedDangerous,
            requestId,
          });
          if (opId !== getTabSeq(originTabId, "query")) {
            if (resp.result.session_id) {
              void ipc.closeResultSession(resp.result.session_id).catch(() => undefined);
            }
            return;
          }
          const primaryMeta = resp.result;
          let decoded: DecodedArrowPage | null = null;
          if (primaryMeta.is_result_set && primaryMeta.session_id) {
            const bytes = await ipc.fetchArrowPage(primaryMeta.session_id, 0, pageSize);
            decoded = await decodeArrowIpcBytesLazy(bytes);
          }
          if (opId !== getTabSeq(originTabId, "query")) {
            if (primaryMeta.session_id) {
              void ipc.closeResultSession(primaryMeta.session_id).catch(() => undefined);
            }
            return;
          }
          const lru = decoded ? insertLruPage({}, [], 0, decoded) : { pageCache: {}, pageCacheOrder: [] };
          applyTabPatch(originTabId, {
            resultSets: [
              queryMetaToStatementResult(primaryMeta, 0, `EXPLAIN ${sql.trim().slice(0, 60)}`),
            ],
            activeResultIndex: 0,
            resultMeta: primaryMeta,
            pageOffset: 0,
            pageData: decoded,
            pageCache: lru.pageCache,
            pageCacheOrder: lru.pageCacheOrder,
            isExecuting: false,
            activeRequestId: null,
          });
        } catch (err) {
          if (opId !== getTabSeq(originTabId, "query")) return;
          if (isIpcError(err) && err.code === "CONFIRMATION_REQUIRED") {
            applyTabPatch(originTabId, {
              isExecuting: false,
              activeRequestId: null,
              pendingConfirmation: {
                sql,
                reason: err.message,
                isExplain: true,
                explainAnalyze: analyze,
              },
            });
            return;
          }
          applyTabPatch(originTabId, {
            isExecuting: false,
            activeRequestId: null,
            errorMessage: formatError(err),
          });
        }
      },

      async selectResultSet(index) {
        const originTabId = get().activeTabId;
        const { resultSets, pageSize } = get();
        const target = resultSets[index];
        if (!target) {
          return;
        }
        const targetMeta = statementResultToQueryMeta(target);
        const opId = bumpTabSeq(originTabId, "page");
        applyTabPatch(originTabId, {
          activeResultIndex: index,
          resultMeta: targetMeta,
          pageOffset: 0,
          pageCache: {},
          pageCacheOrder: [],
          isLoadingPage: Boolean(targetMeta.is_result_set && targetMeta.session_id),
        });
        if (targetMeta.is_result_set && targetMeta.session_id) {
          try {
            const bytes = await ipc.fetchArrowPage(targetMeta.session_id, 0, pageSize);
            const decoded = await decodeArrowIpcBytesLazy(bytes);
            if (opId !== getTabSeq(originTabId, "page")) return;
            const lru = insertLruPage({}, [], 0, decoded);
            applyTabPatch(originTabId, {
              pageData: decoded,
              pageCache: lru.pageCache,
              pageCacheOrder: lru.pageCacheOrder,
              isLoadingPage: false,
              errorMessage: null,
            });
          } catch (err) {
            if (opId !== getTabSeq(originTabId, "page")) return;
            applyTabPatch(originTabId, { isLoadingPage: false, errorMessage: formatError(err) });
          }
        } else {
          applyTabPatch(originTabId, { pageData: null, isLoadingPage: false });
        }
      },

      async loadPage(offset) {
        const originTabId = get().activeTabId;
        const { resultMeta, pageSize } = get();
        if (!resultMeta?.session_id) {
          return;
        }
        const clamped = Math.max(0, Math.min(offset, Math.max(0, resultMeta.total_rows - 1)));
        const opId = bumpTabSeq(originTabId, "page");
        applyTabPatch(originTabId, { isLoadingPage: true });
        try {
          const bytes = await ipc.fetchArrowPage(resultMeta.session_id, clamped, pageSize);
          const decoded = await decodeArrowIpcBytesLazy(bytes);
          if (opId !== getTabSeq(originTabId, "page")) {
            return;
          }
          const tab = getTabById(originTabId);
          const pageIdx = Math.floor(clamped / Math.max(1, pageSize));
          const lru = insertLruPage(
            tab?.pageCache ?? {},
            tab?.pageCacheOrder ?? [],
            pageIdx,
            decoded,
          );
          applyTabPatch(originTabId, {
            pageOffset: clamped,
            pageData: decoded,
            pageCache: lru.pageCache,
            pageCacheOrder: lru.pageCacheOrder,
            isLoadingPage: false,
            errorMessage: null,
          });
        } catch (err) {
          if (opId !== getTabSeq(originTabId, "page")) {
            return;
          }
          applyTabPatch(originTabId, { isLoadingPage: false, errorMessage: formatError(err) });
        }
      },

      async fetchPageIntoCache(pageIndex) {
        const originTabId = get().activeTabId;
        const tab = getTabById(originTabId);
        const sessionId = tab?.resultMeta?.session_id;
        const totalRows = tab?.resultMeta?.total_rows ?? 0;
        const pageSize = get().pageSize;
        if (!sessionId || pageIndex < 0 || pageIndex * pageSize >= totalRows) {
          return null;
        }
        const existing = tab.pageCache[pageIndex];
        if (existing) {
          return existing;
        }
        try {
          const bytes = await ipc.fetchArrowPage(sessionId, pageIndex * pageSize, pageSize);
          const decoded = await decodeArrowIpcBytesLazy(bytes);
          const freshTab = getTabById(originTabId);
          if (!freshTab || freshTab.resultMeta?.session_id !== sessionId) {
            return null;
          }
          const lru = insertLruPage(
            freshTab.pageCache,
            freshTab.pageCacheOrder,
            pageIndex,
            decoded,
          );
          applyTabPatch(originTabId, {
            pageCache: lru.pageCache,
            pageCacheOrder: lru.pageCacheOrder,
          });
          return decoded;
        } catch {
          return null;
        }
      },

      async computeColumnStats(columnIndex, topK = 10) {
        const sessionId = get().resultMeta?.session_id;
        if (!sessionId || !ipc.computeColumnStats) {
          return null;
        }
        try {
          return await ipc.computeColumnStats(sessionId, columnIndex, topK);
        } catch (err) {
          const msg = formatError(err);
          applyTabPatch(get().activeTabId, { errorMessage: msg });
          throw new Error(msg);
        }
      },

      async exportCurrentResult(format, scope, options) {
        const { resultMeta, pageData, connection, engine, spannerDialect } = get();
        const targetEngine = connection?.engine ?? engine;
        const tableName = options?.tableName ?? useStagingStore.getState().tableName;
        const csvFormulaGuard = Boolean(options?.csvFormulaGuard);

        if (scope === "all" && resultMeta?.session_id && ipc.exportResultSession) {
          try {
            const resp = await ipc.exportResultSession({
              resultId: resultMeta.session_id,
              format,
              tableName,
              dialect: engineToSqlDialect(targetEngine, spannerDialect),
              csvFormulaGuard,
            });
            downloadTextFile(resp.content, `cairn-export-all.${format}`);
            useToastStore
              .getState()
              .pushToast(
                `Exported all ${resp.rowsExported.toLocaleString()} rows (${format.toUpperCase()})`,
                "success",
              );
            return;
          } catch (err) {
            applyTabPatch(get().activeTabId, { errorMessage: formatError(err) });
            return;
          }
        }

        if (!pageData) {
          return;
        }
        const content = exportArrowPage(pageData, format, {
          engine: targetEngine,
          spannerDialect,
          tableName,
          csvFormulaGuard,
        });
        downloadTextFile(content, `cairn-export-page.${format}`);
        useToastStore
          .getState()
          .pushToast(
            `Exported ${pageData.rowCount.toLocaleString()} page rows (${format.toUpperCase()})`,
            "success",
          );
      },

      async exportCurrentResultToFile(format, fileName, options) {
        const { resultMeta, connection, engine, spannerDialect } = get();
        if (!resultMeta?.session_id || !ipc.exportResultToFile) {
          return null;
        }
        const targetEngine = connection?.engine ?? engine;
        const tableName = options?.tableName ?? useStagingStore.getState().tableName;
        try {
          const safeFileName = sanitizeExportFileName(fileName, format);
          const resp = await ipc.exportResultToFile({
            resultId: resultMeta.session_id,
            format,
            fileName: safeFileName,
            tableName,
            dialect: engineToSqlDialect(targetEngine, spannerDialect),
            csvFormulaGuard: Boolean(options?.csvFormulaGuard),
          });
          useToastStore
            .getState()
            .pushToast(
              `Saved ${resp.rowsExported.toLocaleString()} rows to ${resp.path}`,
              "success",
              5000,
            );
          return resp.path;
        } catch (err) {
          applyTabPatch(get().activeTabId, { errorMessage: formatError(err) });
          return null;
        }
      },

      async previewImportContent(content, format) {
        if (!ipc.previewImportContent) {
          return null;
        }
        set({ importPreviewError: null });
        try {
          return await ipc.previewImportContent(content, format, 10);
        } catch (err) {
          const msg = formatError(err);
          set({ importPreviewError: msg });
          applyTabPatch(get().activeTabId, { errorMessage: msg });
          throw new Error(msg);
        }
      },

      async importDataToTable(req) {
        const conn = get().connection;
        if (!conn || !ipc.importDataToTable) {
          return { error: "Relational import IPC is unavailable." };
        }
        try {
          const outcome = await ipc.importDataToTable({
            ...req,
            connectionId: conn.connectionId,
          });
          useToastStore
            .getState()
            .pushToast(
              `Imported ${outcome.rowsImported.toLocaleString()} rows in ${outcome.elapsedMs} ms`,
              "success",
            );
          return { outcome };
        } catch (err) {
          if (isIpcError(err) && err.code === "CONFIRMATION_REQUIRED") {
            return { needsConfirmation: true, error: err.message };
          }
          return { error: formatError(err) };
        }
      },

      async importDocuments(req) {
        const conn = get().connection;
        if (!conn || !ipc.importDocuments) {
          return { error: "Document import IPC is unavailable." };
        }
        try {
          const outcome = await ipc.importDocuments({
            ...req,
            connectionId: conn.connectionId,
          });
          useToastStore
            .getState()
            .pushToast(
              `Imported ${outcome.rowsImported.toLocaleString()} documents in ${outcome.elapsedMs} ms`,
              "success",
            );
          return { outcome };
        } catch (err) {
          if (isIpcError(err) && err.code === "CONFIRMATION_REQUIRED") {
            return { needsConfirmation: true, error: err.message };
          }
          return { error: formatError(err) };
        }
      },

      async cancelActiveQuery() {
        const { activeRequestId } = get();
        if (!activeRequestId) {
          return;
        }
        try {
          await ipc.cancelQuery(activeRequestId);
          useToastStore.getState().pushToast("Query cancellation requested", "info");
        } catch (err) {
          applyTabPatch(get().activeTabId, { errorMessage: formatError(err) });
        }
      },

      async closeResultSession() {
        const originTabId = get().activeTabId;
        const { resultMeta, resultSets } = get();
        const sessionIds = new Set<string>();
        if (resultMeta?.session_id) {
          sessionIds.add(resultMeta.session_id);
        }
        for (const rs of resultSets) {
          if (rs.resultId) {
            sessionIds.add(rs.resultId);
          }
        }
        for (const sid of sessionIds) {
          try {
            await ipc.closeResultSession(sid);
          } catch {
            // Best-effort cleanup
          }
        }
        applyTabPatch(originTabId, {
          resultSets: [],
          activeResultIndex: 0,
          resultMeta: null,
          pageData: null,
          pageOffset: 0,
          pageCache: {},
          pageCacheOrder: [],
        });
      },

      async refreshCollections(databaseOverride) {
        const originTabId = get().activeTabId;
        const conn = get().connection;
        if (!conn || !ipc.listCollections) {
          return;
        }
        const targetConnId = conn.connectionId;
        applyTabPatch(originTabId, { isDocLoading: true, errorMessage: null });
        try {
          const [collections, databases] = await Promise.all([
            databaseOverride !== undefined && databaseOverride !== null
              ? ipc.listCollections(targetConnId, databaseOverride)
              : ipc.listCollections(targetConnId),
            ipc.listDocumentDatabases
              ? ipc.listDocumentDatabases(targetConnId).catch(() => [])
              : Promise.resolve([]),
          ]);
          const liveTab = getTabById(originTabId);
          if (!liveTab?.connection || liveTab.connection.connectionId !== targetConnId) {
            return;
          }
          const currentCol = liveTab.docCollection;
          const first = collections[0];
          const hasCurrent = collections.some(
            (c) => c.name === currentCol && c.database === liveTab.docDatabase,
          );
          applyTabPatch(originTabId, {
            collections,
            docDatabases: databases,
            databases: databases.length > 0 ? databases : liveTab.databases,
            isDocLoading: false,
            ...(!hasCurrent && first
              ? { docDatabase: first.database, docCollection: first.name }
              : {}),
          });
        } catch (err) {
          applyTabPatch(originTabId, { isDocLoading: false, errorMessage: formatError(err) });
        }
      },

      async executeDocumentFind(confirmedDangerous = false) {
        const originTabId = get().activeTabId;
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
          applyTabPatch(originTabId, {
            errorMessage: "Connect to MongoDB before running a document query.",
          });
          return;
        }
        if (!ipc.executeDocumentFind || !ipc.fetchNdjsonPage) {
          applyTabPatch(originTabId, { errorMessage: "Document IPC client is not available." });
          return;
        }
        if (!docCollection.trim()) {
          applyTabPatch(originTabId, { errorMessage: "Select or enter a collection name." });
          return;
        }

        const targetConnId = connection.connectionId;
        await get().closeNdjsonSession();
        const opId = bumpTabSeq(originTabId, "doc");
        const requestId = generateUuid();
        applyTabPatch(originTabId, {
          isDocLoading: true,
          activeDocRequestId: requestId,
          pendingDocConfirmation: null,
          errorMessage: null,
        });

        try {
          const meta = await ipc.executeDocumentFind({
            connectionId: targetConnId,
            database: docDatabase.trim() || "admin",
            collection: docCollection.trim(),
            filterJson: docFilterJson.trim() || "{}",
            ...(docProjectionJson.trim() ? { projectionJson: docProjectionJson.trim() } : {}),
            ...(docSortJson.trim() ? { sortJson: docSortJson.trim() } : {}),
            ...(docLimit > 0 ? { limit: docLimit } : {}),
            ...(confirmedDangerous ? { confirmedDangerous: true } : {}),
            requestId,
          });

          const liveTab = getTabById(originTabId);
          if (
            opId !== getTabSeq(originTabId, "doc") ||
            !liveTab?.connection ||
            liveTab.connection.connectionId !== targetConnId
          ) {
            if (ipc.closeNdjsonSession) {
              void ipc.closeNdjsonSession(meta.sessionId).catch(() => undefined);
            }
            return;
          }

          const docs =
            meta.totalItems > 0 ? await ipc.fetchNdjsonPage(meta.sessionId, 0, docPageSize) : [];

          if (opId !== getTabSeq(originTabId, "doc")) {
            return;
          }

          applyTabPatch(originTabId, {
            docSessionId: meta.sessionId,
            docTotalItems: meta.totalItems,
            docElapsedMs: meta.elapsedMs,
            docPageOffset: 0,
            documents: docs,
            isDocLoading: false,
            activeDocRequestId: null,
          });
        } catch (err) {
          if (opId !== getTabSeq(originTabId, "doc")) return;
          if (isIpcError(err) && err.code === "CONFIRMATION_REQUIRED") {
            applyTabPatch(originTabId, {
              isDocLoading: false,
              activeDocRequestId: null,
              pendingDocConfirmation: { kind: "find", reason: err.message },
            });
            return;
          }
          applyTabPatch(originTabId, {
            isDocLoading: false,
            activeDocRequestId: null,
            errorMessage: formatError(err),
          });
        }
      },

      async executeDocumentAggregate(confirmedDangerous = false) {
        const originTabId = get().activeTabId;
        const { connection, docDatabase, docCollection, docPipelineJson, docPageSize } = get();
        if (!connection) {
          applyTabPatch(originTabId, {
            errorMessage: "Connect to MongoDB before running an aggregation pipeline.",
          });
          return;
        }
        if (!ipc.executeDocumentAggregate || !ipc.fetchNdjsonPage) {
          applyTabPatch(originTabId, {
            errorMessage: "Aggregation Pipeline IPC is not available.",
          });
          return;
        }
        if (!docCollection.trim()) {
          applyTabPatch(originTabId, { errorMessage: "Select or enter a collection name." });
          return;
        }

        const targetConnId = connection.connectionId;
        await get().closeNdjsonSession();
        const opId = bumpTabSeq(originTabId, "doc");
        const requestId = generateUuid();
        applyTabPatch(originTabId, {
          isDocLoading: true,
          activeDocRequestId: requestId,
          pendingDocConfirmation: null,
          errorMessage: null,
        });

        try {
          const meta = await ipc.executeDocumentAggregate({
            connectionId: targetConnId,
            database: docDatabase.trim() || "admin",
            collection: docCollection.trim(),
            pipelineJson: docPipelineJson.trim() || "[]",
            confirmedDangerous,
            requestId,
          });

          const liveTab = getTabById(originTabId);
          if (
            opId !== getTabSeq(originTabId, "doc") ||
            !liveTab?.connection ||
            liveTab.connection.connectionId !== targetConnId
          ) {
            if (ipc.closeNdjsonSession) {
              void ipc.closeNdjsonSession(meta.sessionId).catch(() => undefined);
            }
            return;
          }

          const docs =
            meta.totalItems > 0 ? await ipc.fetchNdjsonPage(meta.sessionId, 0, docPageSize) : [];

          if (opId !== getTabSeq(originTabId, "doc")) {
            return;
          }

          applyTabPatch(originTabId, {
            docSessionId: meta.sessionId,
            docTotalItems: meta.totalItems,
            docElapsedMs: meta.elapsedMs,
            docPageOffset: 0,
            documents: docs,
            isDocLoading: false,
            activeDocRequestId: null,
          });
        } catch (err) {
          if (opId !== getTabSeq(originTabId, "doc")) return;
          if (isIpcError(err) && err.code === "CONFIRMATION_REQUIRED") {
            applyTabPatch(originTabId, {
              isDocLoading: false,
              activeDocRequestId: null,
              pendingDocConfirmation: {
                kind: "aggregate",
                pipelineJson: docPipelineJson,
                reason: err.message,
              },
            });
            return;
          }
          applyTabPatch(originTabId, {
            isDocLoading: false,
            activeDocRequestId: null,
            errorMessage: formatError(err),
          });
        }
      },

      async cancelDocumentQuery() {
        const { activeDocRequestId } = get();
        if (!activeDocRequestId) {
          return;
        }
        try {
          await ipc.cancelQuery(activeDocRequestId);
          useToastStore.getState().pushToast("Document query cancellation requested", "info");
        } catch (err) {
          applyTabPatch(get().activeTabId, { errorMessage: formatError(err) });
        }
      },

      async insertDocument(documentJson, confirmedDangerous = false) {
        const originTabId = get().activeTabId;
        const { connection, docDatabase, docCollection } = get();
        if (!connection || !ipc.insertDocument || !docCollection.trim()) {
          return false;
        }
        applyTabPatch(originTabId, { pendingDocConfirmation: null, errorMessage: null });
        try {
          const resp = await ipc.insertDocument({
            connectionId: connection.connectionId,
            database: docDatabase.trim() || "admin",
            collection: docCollection.trim(),
            documentJson,
            confirmedDangerous,
          });
          useToastStore.getState().pushToast(`Inserted document (${resp.insertedId})`, "success");
          await get().executeDocumentFind();
          return true;
        } catch (err) {
          if (isIpcError(err) && err.code === "CONFIRMATION_REQUIRED") {
            applyTabPatch(originTabId, {
              pendingDocConfirmation: { kind: "insert", documentJson, reason: err.message },
            });
            return false;
          }
          applyTabPatch(originTabId, { errorMessage: formatError(err) });
          return false;
        }
      },

      async replaceDocument(filterJson, replacementJson, confirmedDangerous = false) {
        const originTabId = get().activeTabId;
        const { connection, docDatabase, docCollection } = get();
        if (!connection || !ipc.replaceDocument || !docCollection.trim()) {
          return false;
        }
        applyTabPatch(originTabId, { pendingDocConfirmation: null, errorMessage: null });
        try {
          const resp = await ipc.replaceDocument({
            connectionId: connection.connectionId,
            database: docDatabase.trim() || "admin",
            collection: docCollection.trim(),
            filterJson,
            replacementJson,
            confirmedDangerous,
          });
          useToastStore
            .getState()
            .pushToast(`Updated ${resp.modifiedCount} document(s)`, "success");
          await get().executeDocumentFind();
          return true;
        } catch (err) {
          if (isIpcError(err) && err.code === "CONFIRMATION_REQUIRED") {
            applyTabPatch(originTabId, {
              pendingDocConfirmation: {
                kind: "replace",
                filterJson,
                replacementJson,
                reason: err.message,
              },
            });
            return false;
          }
          applyTabPatch(originTabId, { errorMessage: formatError(err) });
          return false;
        }
      },

      async deleteDocument(filterJson, confirmedDangerous = false) {
        const originTabId = get().activeTabId;
        const { connection, docDatabase, docCollection } = get();
        if (!connection || !ipc.deleteDocument || !docCollection.trim()) {
          return false;
        }
        applyTabPatch(originTabId, { pendingDocConfirmation: null, errorMessage: null });
        try {
          const resp = await ipc.deleteDocument({
            connectionId: connection.connectionId,
            database: docDatabase.trim() || "admin",
            collection: docCollection.trim(),
            filterJson,
            confirmedDangerous,
          });
          useToastStore
            .getState()
            .pushToast(`Deleted ${resp.deletedCount} document(s)`, "info");
          await get().executeDocumentFind();
          return true;
        } catch (err) {
          if (isIpcError(err) && err.code === "CONFIRMATION_REQUIRED") {
            applyTabPatch(originTabId, {
              pendingDocConfirmation: { kind: "delete", filterJson, reason: err.message },
            });
            return false;
          }
          applyTabPatch(originTabId, { errorMessage: formatError(err) });
          return false;
        }
      },

      async confirmPendingDocAction() {
        const pending = get().pendingDocConfirmation;
        if (!pending) return;
        applyTabPatch(get().activeTabId, { pendingDocConfirmation: null });
        switch (pending.kind) {
          case "find":
            await get().executeDocumentFind(true);
            break;
          case "aggregate":
            await get().executeDocumentAggregate(true);
            break;
          case "insert":
            await get().insertDocument(pending.documentJson, true);
            break;
          case "replace":
            await get().replaceDocument(pending.filterJson, pending.replacementJson, true);
            break;
          case "delete":
            await get().deleteDocument(pending.filterJson, true);
            break;
        }
      },

      async loadDocumentPage(offset) {
        const originTabId = get().activeTabId;
        const { docSessionId, docTotalItems, docPageSize } = get();
        if (!docSessionId || !ipc.fetchNdjsonPage) {
          return;
        }
        const win = computeBoundedPageWindow(docTotalItems, offset, docPageSize);
        const opId = bumpTabSeq(originTabId, "doc");
        applyTabPatch(originTabId, { isDocLoading: true, errorMessage: null });
        try {
          const docs = await ipc.fetchNdjsonPage(docSessionId, win.offset, win.count);
          if (opId !== getTabSeq(originTabId, "doc")) {
            return;
          }
          applyTabPatch(originTabId, {
            docPageOffset: win.offset,
            documents: docs,
            isDocLoading: false,
          });
        } catch (err) {
          if (opId !== getTabSeq(originTabId, "doc")) return;
          applyTabPatch(originTabId, { isDocLoading: false, errorMessage: formatError(err) });
        }
      },

      async exportCurrentDocuments(format, scope, csvFormulaGuard = false) {
        const { docSessionId, documents } = get();
        if (scope === "all" && docSessionId && ipc.exportNdjsonSession) {
          try {
            const resp = await ipc.exportNdjsonSession({
              resultId: docSessionId,
              format,
              csvFormulaGuard,
            });
            downloadTextFile(resp.content, `cairn-documents-all.${format}`);
            useToastStore
              .getState()
              .pushToast(
                `Exported all ${resp.rowsExported.toLocaleString()} documents (${format.toUpperCase()})`,
                "success",
              );
            return;
          } catch (err) {
            applyTabPatch(get().activeTabId, { errorMessage: formatError(err) });
            return;
          }
        }
        if (documents.length === 0) {
          return;
        }
        const content = exportDocuments(documents, format, csvFormulaGuard);
        downloadTextFile(content, `cairn-documents-page.${format}`);
        useToastStore
          .getState()
          .pushToast(
            `Exported ${documents.length.toLocaleString()} page documents (${format.toUpperCase()})`,
            "success",
          );
      },

      async exportCurrentDocumentsToFile(format, fileName, csvFormulaGuard = false) {
        const { docSessionId } = get();
        if (!docSessionId || !ipc.exportNdjsonToFile) {
          return null;
        }
        try {
          const safeFileName = sanitizeExportFileName(fileName, format);
          const resp = await ipc.exportNdjsonToFile({
            resultId: docSessionId,
            format,
            fileName: safeFileName,
            csvFormulaGuard,
          });
          useToastStore
            .getState()
            .pushToast(
              `Saved ${resp.rowsExported.toLocaleString()} documents to ${resp.path}`,
              "success",
              5000,
            );
          return resp.path;
        } catch (err) {
          applyTabPatch(get().activeTabId, { errorMessage: formatError(err) });
          return null;
        }
      },

      async closeNdjsonSession() {
        const originTabId = get().activeTabId;
        const prevSession = get().docSessionId;
        if (prevSession && ipc.closeNdjsonSession) {
          try {
            await ipc.closeNdjsonSession(prevSession);
          } catch {
            // Best-effort cleanup
          }
        }
        applyTabPatch(originTabId, {
          docSessionId: null,
          docTotalItems: 0,
          docPageOffset: 0,
          documents: [],
          docElapsedMs: null,
        });
      },

      async scanKvKeys(cursor = 0, cursorTokenOverride) {
        const originTabId = get().activeTabId;
        const {
          connection,
          kvPattern,
          kvCount,
          kvDelimiter,
          kvScanAppend,
          kvKeyMetadata,
          kvNextCursorToken,
        } = get();
        if (!connection || !ipc.scanKvKeys) {
          return;
        }
        const targetConnId = connection.connectionId;
        const opId = bumpTabSeq(originTabId, "kvScan");
        const activeToken =
          cursorTokenOverride !== undefined
            ? cursorTokenOverride
            : cursor === 0
              ? null
              : kvNextCursorToken;

        applyTabPatch(originTabId, { isKvLoading: true, errorMessage: null });
        try {
          const resp = activeToken
            ? await ipc.scanKvKeys(
                targetConnId,
                cursor,
                kvPattern.trim() || null,
                kvCount > 0 ? kvCount : DEFAULT_KV_SCAN_COUNT,
                kvDelimiter || ":",
                activeToken,
              )
            : await ipc.scanKvKeys(
                targetConnId,
                cursor,
                kvPattern.trim() || null,
                kvCount > 0 ? kvCount : DEFAULT_KV_SCAN_COUNT,
                kvDelimiter || ":",
              );

          const liveTab = getTabById(originTabId);
          if (
            opId !== getTabSeq(originTabId, "kvScan") ||
            !liveTab?.connection ||
            liveTab.connection.connectionId !== targetConnId
          ) {
            return;
          }
          const isContinuation = cursor > 0 || Boolean(activeToken);
          const nextMeta: Record<string, KvKeySummary> =
            kvScanAppend && isContinuation ? { ...kvKeyMetadata } : {};
          for (const k of resp.page.keys) {
            nextMeta[k.key] = k;
          }
          const nextTree =
            kvScanAppend && isContinuation
              ? buildClientPrefixTree(Object.keys(nextMeta), kvDelimiter || ":")
              : resp.tree;

          const nextToken = resp.page.next_cursor_token ?? null;
          const scanDone =
            nextToken !== null
              ? nextToken === "0" || nextToken === ""
              : resp.page.next_cursor === 0;

          applyTabPatch(originTabId, {
            kvTree: nextTree,
            kvKeyMetadata: nextMeta,
            kvNextCursor: resp.page.next_cursor,
            kvNextCursorToken: nextToken,
            kvScanComplete: scanDone,
            isKvLoading: false,
          });
        } catch (err) {
          if (opId !== getTabSeq(originTabId, "kvScan")) return;
          applyTabPatch(originTabId, { isKvLoading: false, errorMessage: formatError(err) });
        }
      },

      async selectKvKey(key) {
        const originTabId = get().activeTabId;
        const conn = get().connection;
        if (!conn || !ipc.getKvValue) {
          return;
        }
        const targetConnId = conn.connectionId;
        const opId = bumpTabSeq(originTabId, "kvVal");
        applyTabPatch(originTabId, { isKvLoading: true, errorMessage: null });
        try {
          const entry = await ipc.getKvValue(targetConnId, key);
          const liveTab = getTabById(originTabId);
          if (
            opId !== getTabSeq(originTabId, "kvVal") ||
            !liveTab?.connection ||
            liveTab.connection.connectionId !== targetConnId
          ) {
            return;
          }
          applyTabPatch(originTabId, { kvSelectedValue: entry, isKvLoading: false });
        } catch (err) {
          if (opId !== getTabSeq(originTabId, "kvVal")) return;
          applyTabPatch(originTabId, { isKvLoading: false, errorMessage: formatError(err) });
        }
      },

      async runKvCommand(parts, confirmedDangerous = false) {
        const originTabId = get().activeTabId;
        const conn = get().connection;
        if (!conn || !ipc.executeKvCommand || parts.length === 0) {
          return;
        }
        applyTabPatch(originTabId, { pendingKvConfirmation: null, errorMessage: null });
        try {
          const outcome = await ipc.executeKvCommand({
            connectionId: conn.connectionId,
            command: parts,
            ...(confirmedDangerous ? { confirmedDangerous: true } : {}),
          });
          const liveTab = getTabById(originTabId);
          applyTabPatch(originTabId, {
            kvCliOutput: [
              ...(liveTab?.kvCliOutput ?? []),
              `> ${parts.join(" ")}`,
              `${outcome.reply_text} (${outcome.elapsed_ms} ms)`,
            ],
          });
        } catch (err) {
          if (isIpcError(err) && err.code === "CONFIRMATION_REQUIRED") {
            applyTabPatch(originTabId, {
              pendingKvConfirmation: {
                kind: "command",
                command: parts,
                reason: err.message,
              },
            });
            return;
          }
          const msg = formatError(err);
          const liveTab = getTabById(originTabId);
          applyTabPatch(originTabId, {
            errorMessage: msg,
            kvCliOutput: [
              ...(liveTab?.kvCliOutput ?? []),
              `> ${parts.join(" ")}`,
              `ERROR: ${msg}`,
            ],
          });
        }
      },

      async setKvValue(key, valueType, valueJson, ttlSeconds, confirmedDangerous = false) {
        const originTabId = get().activeTabId;
        const conn = get().connection;
        if (!conn || !ipc.setKvValue || !key.trim()) {
          return false;
        }
        applyTabPatch(originTabId, { pendingKvConfirmation: null, errorMessage: null });
        try {
          await ipc.setKvValue({
            connectionId: conn.connectionId,
            key: key.trim(),
            valueType,
            valueJson,
            ttlSeconds,
            confirmedDangerous,
          });
          useToastStore.getState().pushToast(`Saved key "${key.trim()}"`, "success");
          await get().scanKvKeys(0);
          await get().selectKvKey(key.trim());
          return true;
        } catch (err) {
          if (isIpcError(err) && err.code === "CONFIRMATION_REQUIRED") {
            applyTabPatch(originTabId, {
              pendingKvConfirmation: {
                kind: "set",
                command: ["SET", key.trim()],
                reason: err.message,
                key: key.trim(),
                valueType,
                valueJson,
                ttlSeconds,
              },
            });
            return false;
          }
          applyTabPatch(originTabId, { errorMessage: formatError(err) });
          return false;
        }
      },

      async updateKvTtl(key, ttlSeconds, confirmedDangerous = false) {
        const originTabId = get().activeTabId;
        const conn = get().connection;
        if (!conn || !ipc.updateKvTtl) {
          return false;
        }
        applyTabPatch(originTabId, { pendingKvConfirmation: null, errorMessage: null });
        try {
          await ipc.updateKvTtl({
            connectionId: conn.connectionId,
            key,
            ttlSeconds,
            confirmedDangerous,
          });
          useToastStore
            .getState()
            .pushToast(
              ttlSeconds === null
                ? `Removed expiration on "${key}" (PERSIST)`
                : `Updated TTL for "${key}" to ${ttlSeconds}s`,
              "success",
            );
          await get().selectKvKey(key);
          return true;
        } catch (err) {
          if (isIpcError(err) && err.code === "CONFIRMATION_REQUIRED") {
            applyTabPatch(originTabId, {
              pendingKvConfirmation: {
                kind: "ttl",
                command: [ttlSeconds === null ? "PERSIST" : "EXPIRE", key],
                reason: err.message,
                key,
                ttlSeconds,
              },
            });
            return false;
          }
          applyTabPatch(originTabId, { errorMessage: formatError(err) });
          return false;
        }
      },

      async deleteKvKeys(keys, confirmedDangerous = false) {
        const originTabId = get().activeTabId;
        const conn = get().connection;
        const selected = get().kvSelectedValue;
        if (!conn || !ipc.deleteKvKeys || keys.length === 0) {
          return false;
        }
        applyTabPatch(originTabId, { pendingKvConfirmation: null, errorMessage: null });
        try {
          const resp = await ipc.deleteKvKeys({
            connectionId: conn.connectionId,
            keys,
            confirmedDangerous,
          });
          if (selected && keys.includes(selected.key)) {
            applyTabPatch(originTabId, { kvSelectedValue: null });
          }
          useToastStore.getState().pushToast(`Deleted ${resp.deletedCount} key(s)`, "info");
          await get().scanKvKeys(0);
          return true;
        } catch (err) {
          if (isIpcError(err) && err.code === "CONFIRMATION_REQUIRED") {
            applyTabPatch(originTabId, {
              pendingKvConfirmation: {
                kind: "delete",
                command: ["DEL", ...keys],
                reason: err.message,
                keys,
              },
            });
            return false;
          }
          applyTabPatch(originTabId, { errorMessage: formatError(err) });
          return false;
        }
      },

      async confirmPendingKvAction() {
        const pending = get().pendingKvConfirmation;
        if (!pending) return;
        applyTabPatch(get().activeTabId, { pendingKvConfirmation: null });
        if (pending.kind === "set" && pending.key && pending.valueType && pending.valueJson !== undefined) {
          await get().setKvValue(
            pending.key,
            pending.valueType,
            pending.valueJson,
            pending.ttlSeconds ?? null,
            true,
          );
        } else if (pending.kind === "ttl" && pending.key) {
          await get().updateKvTtl(pending.key, pending.ttlSeconds ?? null, true);
        } else if (pending.kind === "delete" && pending.keys) {
          await get().deleteKvKeys(pending.keys, true);
        } else {
          await get().runKvCommand(pending.command, true);
        }
      },
    };
  });

  return store;
}

export const useSessionStore = createSessionStore();
