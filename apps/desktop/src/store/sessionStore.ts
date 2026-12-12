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
  type CredentialKindKey,
  type DecodedArrowPage,
  type EffectiveSecurityPolicy,
  type EngineId,
  type EnvironmentTag,
  type HealthStatus,
  type KnownHostEntry,
  type KvKeySummary,
  type KvTreeNode,
  type KvValueEntry,
  type KvValueType,
  type QueryHistoryEntry,
  type QueryResultMeta,
  type RedisTopologyConfig,
  type RelationalSchema,
  type SaveProfileRequest,
  type SshConnectInput,
  type StatementResultMeta,
  type TlsConfig,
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

export type ActiveParadigm = "relational" | "document" | "key_value";
export type SpannerDialect = "google_sql" | "postgres";
export type RedisTopologyMode = "standalone" | "cluster" | "sentinel";
export type DocumentQueryMode = "find" | "aggregate";
export type CairnTheme = "dark" | "light";

export interface PendingConfirmation {
  sql: string;
  reason: string;
  /** When true, confirmed SQL originated from an out-of-editor action (e.g. Staging Diff commit or Run Selection). */
  isDirectSql?: boolean;
}

export interface PendingKvConfirmation {
  command: string[];
  reason: string;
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

  // Relational SQL state
  sql: string;
  resultSets: StatementResultMeta[];
  activeResultIndex: number;
  resultMeta: QueryResultMeta | null;
  pageOffset: number;
  pageData: DecodedArrowPage | null;
  pendingConfirmation: PendingConfirmation | null;
  errorMessage: string | null;
  targetTableName: string;
  staging: StagingSnapshot;

  // Document state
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

  // Key-Value state
  kvTree: KvTreeNode[];
  kvKeyMetadata: Record<string, KvKeySummary>;
  kvNextCursor: number;
  kvScanComplete: boolean;
  kvScanAppend: boolean;
  kvPattern: string;
  kvDelimiter: string;
  kvSelectedValue: KvValueEntry | null;
  kvCliOutput: string[];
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

  // Saved profiles, settings, security policy, history, known hosts
  profiles: ConnectionConfig[];
  selectedProfileId: string | null;
  profileName: string;
  appSettings: AppSettings;
  securityPolicy: EffectiveSecurityPolicy | null;
  queryHistory: QueryHistoryEntry[];
  knownHosts: KnownHostEntry[];

  // Active connection & Relational SQL state (active tab mirror)
  connection: ConnectResponse | null;
  schema: RelationalSchema | null;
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
  pendingConfirmation: PendingConfirmation | null;
  errorMessage: string | null;

  // Document (MongoDB) state (active tab mirror)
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

  // Key-Value (Redis / Valkey) state (active tab mirror)
  kvTree: KvTreeNode[];
  kvKeyMetadata: Record<string, KvKeySummary>;
  kvNextCursor: number;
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

  // Lifecycle & Profile / Settings actions
  connect(): Promise<void>;
  disconnect(): Promise<void>;
  pingActiveConnection(): Promise<HealthStatus | null>;
  toggleConnectedReadOnly(nextReadOnly: boolean): Promise<void>;
  refreshSchema(forceInvalidate?: boolean): Promise<void>;
  getTableDdl(namespace: string | undefined, table: string): Promise<string | null>;
  loadProfiles(): Promise<void>;
  saveCurrentProfile(): Promise<void>;
  duplicateProfile(profile: ConnectionConfig): Promise<void>;
  selectProfile(profile: ConnectionConfig): void;
  clearSelectedProfile(): void;
  deleteProfile(profileId: string): Promise<void>;
  loadAppSettings(): Promise<void>;
  toggleAirGapped(enabled: boolean): Promise<void>;
  setTheme(theme: CairnTheme): Promise<void>;
  loadQueryHistory(search?: string, limit?: number): Promise<void>;
  clearQueryHistory(): Promise<void>;
  loadKnownHosts(): Promise<void>;
  removeKnownHost(hostPort: string): Promise<void>;

  // Relational SQL actions
  executeQuery(confirmedDangerous?: boolean): Promise<void>;
  executeSqlText(
    sqlText: string,
    options?: { confirmedDangerous?: boolean; updateEditor?: boolean },
  ): Promise<ExecuteSqlTextResult>;
  formatActiveSql(): Promise<void>;
  explainActiveSql(analyze?: boolean): Promise<void>;
  selectResultSet(index: number): Promise<void>;
  loadPage(offset: number): Promise<void>;
  exportCurrentResult(
    format: ExportFormat,
    scope: "page" | "all",
    options?: { tableName?: string; csvFormulaGuard?: boolean },
  ): Promise<void>;
  cancelActiveQuery(): Promise<void>;
  closeResultSession(): Promise<void>;

  // Document actions
  refreshCollections(): Promise<void>;
  executeDocumentFind(): Promise<void>;
  executeDocumentAggregate(confirmedDangerous?: boolean): Promise<void>;
  cancelDocumentQuery(): Promise<void>;
  insertDocument(documentJson: string, confirmedDangerous?: boolean): Promise<boolean>;
  replaceDocument(
    filterJson: string,
    replacementJson: string,
    confirmedDangerous?: boolean,
  ): Promise<boolean>;
  deleteDocument(filterJson: string, confirmedDangerous?: boolean): Promise<boolean>;
  loadDocumentPage(offset: number): Promise<void>;
  exportCurrentDocuments(
    format: "json" | "ndjson" | "csv",
    scope: "page" | "all",
    csvFormulaGuard?: boolean,
  ): Promise<void>;
  closeNdjsonSession(): Promise<void>;

  // Key-Value actions
  scanKvKeys(cursor?: number): Promise<void>;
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
}

const DEFAULT_SQL = "SELECT 1 AS id, 'cairn ready' AS status, 9007199254740993 AS big_int;";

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
    sql,
    resultSets: [],
    activeResultIndex: 0,
    resultMeta: null,
    pageOffset: 0,
    pageData: null,
    pendingConfirmation: null,
    errorMessage: null,
    targetTableName: "untitled_table",
    staging: createEmptyStagingSnapshot("untitled_table"),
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
    kvTree: [],
    kvKeyMetadata: {},
    kvNextCursor: 0,
    kvScanComplete: false,
    kvScanAppend: false,
    kvPattern: "",
    kvDelimiter: ":",
    kvSelectedValue: null,
    kvCliOutput: [],
    pendingKvConfirmation: null,
  };
}

function snapshotActiveTabFromState(state: SessionState): WorkspaceTab {
  const existing = state.tabs.find((t) => t.id === state.activeTabId);
  return {
    id: state.activeTabId,
    title: existing?.title ?? "Query 1",
    paradigm: state.activeParadigm,
    sql: state.sql,
    resultSets: state.resultSets,
    activeResultIndex: state.activeResultIndex,
    resultMeta: state.resultMeta,
    pageOffset: state.pageOffset,
    pageData: state.pageData,
    pendingConfirmation: state.pendingConfirmation,
    errorMessage: state.errorMessage,
    targetTableName: useStagingStore.getState().tableName,
    staging: useStagingStore.getState().exportSnapshot(),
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
    kvTree: state.kvTree,
    kvKeyMetadata: state.kvKeyMetadata,
    kvNextCursor: state.kvNextCursor,
    kvScanComplete: state.kvScanComplete,
    kvScanAppend: state.kvScanAppend,
    kvPattern: state.kvPattern,
    kvDelimiter: state.kvDelimiter,
    kvSelectedValue: state.kvSelectedValue,
    kvCliOutput: state.kvCliOutput,
    pendingKvConfirmation: state.pendingKvConfirmation,
  };
}

function hydrateStateFromTab(tab: WorkspaceTab): Partial<SessionState> {
  return {
    activeTabId: tab.id,
    activeParadigm: tab.paradigm,
    sql: tab.sql,
    resultSets: tab.resultSets,
    activeResultIndex: tab.activeResultIndex,
    resultMeta: tab.resultMeta,
    pageOffset: tab.pageOffset,
    pageData: tab.pageData,
    pendingConfirmation: tab.pendingConfirmation,
    errorMessage: tab.errorMessage,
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
    kvTree: tab.kvTree,
    kvKeyMetadata: tab.kvKeyMetadata,
    kvNextCursor: tab.kvNextCursor,
    kvScanComplete: tab.kvScanComplete,
    kvScanAppend: tab.kvScanAppend,
    kvPattern: tab.kvPattern,
    kvDelimiter: tab.kvDelimiter,
    kvSelectedValue: tab.kvSelectedValue,
    kvCliOutput: tab.kvCliOutput,
    pendingKvConfirmation: tab.pendingKvConfirmation,
  };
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
  let queryOpSeq = 0;
  let pageOpSeq = 0;
  let docOpSeq = 0;
  let kvScanOpSeq = 0;
  let kvValueOpSeq = 0;

  const initialTab = createWorkspaceTab("tab-1", "Query 1", "relational", DEFAULT_SQL);

  return create<SessionState>((set, get) => ({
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
    queryHistory: [],
    knownHosts: [],

    connection: null,
    schema: null,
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

    kvTree: [],
    kvKeyMetadata: {},
    kvNextCursor: 0,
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
      return newTab.id;
    },

    async closeTab(tabId) {
      const state = get();
      if (state.tabs.length <= 1) {
        return;
      }
      const savedCurrent = snapshotActiveTabFromState(state);
      const syncedTabs = state.tabs.map((t) => (t.id === state.activeTabId ? savedCurrent : t));
      const closing = syncedTabs.find((t) => t.id === tabId);
      const remaining = syncedTabs.filter((t) => t.id !== tabId);

      // Clean up any Arrow or NDJSON result sessions owned by the closed tab
      if (closing) {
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
      }

      if (state.activeTabId === tabId) {
        const closedIdx = syncedTabs.findIndex((t) => t.id === tabId);
        const nextActive = remaining[Math.max(0, closedIdx - 1)] ?? remaining[0];
        if (nextActive) {
          useStagingStore.getState().loadSnapshot(nextActive.staging);
          set({
            tabs: remaining,
            ...hydrateStateFromTab(nextActive),
          });
          return;
        }
      }
      set({ tabs: remaining });
    },

    duplicateTab(tabId) {
      const state = get();
      const savedCurrent = snapshotActiveTabFromState(state);
      const syncedTabs = state.tabs.map((t) => (t.id === state.activeTabId ? savedCurrent : t));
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
      useStagingStore.getState().loadSnapshot(copy.staging);
      set({
        tabs: [...syncedTabs, copy],
        ...hydrateStateFromTab(copy),
      });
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
      const updatedTabs = state.tabs.map((t) => (t.id === state.activeTabId ? savedCurrent : t));
      useStagingStore.getState().loadSnapshot(target.staging);
      set({
        tabs: updatedTabs,
        ...hydrateStateFromTab(target),
      });
    },

    renameTab(tabId, title) {
      const trimmed = title.trim();
      if (!trimmed) {
        return;
      }
      set((state) => ({
        tabs: state.tabs.map((t) => (t.id === tabId ? { ...t, title: trimmed } : t)),
      }));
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
      set((state) => ({
        activeParadigm,
        tabs: state.tabs.map((t) =>
          t.id === state.activeTabId ? { ...t, paradigm: activeParadigm } : t,
        ),
      }));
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
      const clearConfirm = prev.sql !== sql ? { pendingConfirmation: null } : {};
      set({ sql, ...clearConfirm });
    },

    clearError() {
      set({ errorMessage: null });
    },

    dismissConfirmation() {
      set({ pendingConfirmation: null });
    },

    setDocMode(docMode) {
      set({ docMode });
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

    setDocPipelineJson(docPipelineJson) {
      set({ docPipelineJson });
    },

    setDocLimit(docLimit) {
      set({ docLimit });
    },

    setKvDelimiter(kvDelimiter) {
      set({ kvDelimiter, kvNextCursor: 0, kvScanComplete: false });
    },

    setKvPattern(kvPattern) {
      set({ kvPattern, kvNextCursor: 0, kvScanComplete: false });
    },

    setKvScanAppend(kvScanAppend) {
      set({ kvScanAppend });
    },

    clearKvCliOutput() {
      set({ kvCliOutput: [] });
    },

    dismissKvConfirmation() {
      set({ pendingKvConfirmation: null });
    },

    async connect() {
      const state = get();
      if (state.connection) {
        await get().disconnect();
      }
      const current = get();
      const effectiveReadOnly =
        current.readOnly || isReadOnlyForcedByPolicy(current.environment, current.securityPolicy);
      set({ isConnecting: true, errorMessage: null, readOnly: effectiveReadOnly });

      const targetParadigm = defaultParadigmForEngine(current.engine);

      // Hydrate cached schema instantly before network handshake if a saved profile is selected.
      if (targetParadigm === "relational" && current.selectedProfileId && ipc.getCachedSchema) {
        try {
          const cached = await ipc.getCachedSchema(current.selectedProfileId);
          if (cached) {
            set({ schema: cached });
          }
        } catch {
          // Non-fatal cache hydration miss
        }
      }

      try {
        let resp: ConnectResponse;
        switch (current.engine) {
          case "sqlite": {
            resp = await ipc.connectSqlite({
              filePath: current.filePath,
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
              readOnly: effectiveReadOnly,
            };
            resp = await ipc.connectRedis(req);
            break;
          }
        }

        set({
          connection: resp,
          readOnly: resp.readOnly,
          environment: resp.environment,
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
      // Bump all operation sequence counters so any in-flight IPC results are dropped.
      queryOpSeq += 1;
      pageOpSeq += 1;
      docOpSeq += 1;
      kvScanOpSeq += 1;
      kvValueOpSeq += 1;

      const { connection, tabs, activeTabId } = get();
      await get().closeResultSession();
      await get().closeNdjsonSession();

      // Also clean up sessions held in background tabs
      for (const tab of tabs) {
        if (tab.id === activeTabId) continue;
        if (tab.resultMeta?.session_id) {
          try {
            await ipc.closeResultSession(tab.resultMeta.session_id);
          } catch {
            // Best-effort cleanup
          }
        }
        for (const rs of tab.resultSets) {
          if (rs.resultId) {
            try {
              await ipc.closeResultSession(rs.resultId);
            } catch {
              // Best-effort cleanup
            }
          }
        }
        if (tab.docSessionId && ipc.closeNdjsonSession) {
          try {
            await ipc.closeNdjsonSession(tab.docSessionId);
          } catch {
            // Best-effort cleanup
          }
        }
      }

      if (connection) {
        try {
          await ipc.disconnectSource(connection.connectionId);
        } catch {
          // Best-effort cleanup on disconnect
        }
      }

      useStagingStore.getState().clearAll();
      useStagingStore.getState().setTableName("untitled_table");

      set((state) => ({
        connection: null,
        schema: null,
        isExecuting: false,
        isLoadingPage: false,
        activeRequestId: null,
        resultSets: [],
        activeResultIndex: 0,
        resultMeta: null,
        pageData: null,
        pageOffset: 0,
        pendingConfirmation: null,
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
        kvTree: [],
        kvKeyMetadata: {},
        kvNextCursor: 0,
        kvScanComplete: false,
        kvSelectedValue: null,
        kvCliOutput: [],
        isKvLoading: false,
        pendingKvConfirmation: null,
        tabs: state.tabs.map((t) => ({
          ...t,
          resultSets: [],
          activeResultIndex: 0,
          resultMeta: null,
          pageData: null,
          pageOffset: 0,
          pendingConfirmation: null,
          staging: createEmptyStagingSnapshot("untitled_table"),
          docSessionId: null,
          docTotalItems: 0,
          docPageOffset: 0,
          documents: [],
          docElapsedMs: null,
          kvTree: [],
          kvKeyMetadata: {},
          kvNextCursor: 0,
          kvScanComplete: false,
          kvSelectedValue: null,
          pendingKvConfirmation: null,
        })),
      }));
    },

    async pingActiveConnection() {
      const { connection } = get();
      if (!connection || !ipc.pingConnection) {
        return null;
      }
      try {
        const health = await ipc.pingConnection(connection.connectionId);
        set({
          connection: { ...connection, health },
          errorMessage: null,
        });
        useToastStore
          .getState()
          .pushToast(`Connection healthy (${health.latency_ms} ms)`, "success");
        return health;
      } catch (err) {
        const msg = formatError(err);
        set({ errorMessage: msg });
        useToastStore.getState().pushToast(`Ping failed: ${msg}`, "error");
        return null;
      }
    },

    async toggleConnectedReadOnly(nextReadOnly) {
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
      try {
        const resp = await ipc.setConnectionReadOnly(connection.connectionId, nextReadOnly);
        set({
          readOnly: resp.readOnly,
          connection: { ...connection, readOnly: resp.readOnly },
          errorMessage: null,
        });
        useToastStore
          .getState()
          .pushToast(
            resp.readOnly ? "Session switched to Read-Only (RO)" : "Session switched to Read-Write (RW)",
            "info",
          );
      } catch (err) {
        set({ errorMessage: formatError(err) });
      }
    },

    async refreshSchema(forceInvalidate = false) {
      const { connection } = get();
      if (!connection) {
        return;
      }
      set({ isRefreshingSchema: true });
      try {
        if (forceInvalidate && ipc.invalidateSchemaCache) {
          await ipc.invalidateSchemaCache(connection.connectionId);
        }
        const introspect = ipc.introspectSchema ?? ipc.introspectSqlite;
        const schema = await introspect(connection.connectionId);
        set({ schema, isRefreshingSchema: false });
      } catch (err) {
        set({ isRefreshingSchema: false, errorMessage: formatError(err) });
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
        set({ errorMessage: formatError(err) });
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
        useToastStore.getState().pushToast(`Saved profile "${req.profile.name}"`, "success");
      } catch (err) {
        set({ errorMessage: formatError(err) });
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
        set({ errorMessage: formatError(err) });
      }
    },

    selectProfile(profile) {
      const forcedRo = isReadOnlyForcedByPolicy(profile.environment, get().securityPolicy);
      // Reset ALL TLS/SSH/secret fields first so zero secrets or PEM certs leak across profiles.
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

      // Opportunistically pre-hydrate cached schema for instant editor autocomplete.
      if (
        defaultParadigmForEngine(profile.engine) === "relational" &&
        !get().connection &&
        ipc.getCachedSchema
      ) {
        void ipc
          .getCachedSchema(profile.profile_id)
          .then((cached) => {
            if (cached && get().selectedProfileId === profile.profile_id && !get().connection) {
              set({ schema: cached });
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
            readOnly: isReadOnlyForcedByPolicy(state.environment, policy) ? true : state.readOnly,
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
        set({ appSettings: nextSettings, errorMessage: null });
        if (ipc.getEffectiveSecurityPolicy) {
          const policy = await ipc.getEffectiveSecurityPolicy();
          set({ securityPolicy: policy });
        }
        useToastStore
          .getState()
          .pushToast(enabled ? "Air-Gapped mode enabled" : "Air-Gapped mode disabled", "info");
      } catch (err) {
        set({ errorMessage: formatError(err) });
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
          set({ errorMessage: formatError(err) });
        }
      }
    },

    async loadQueryHistory(search, limit = 100) {
      if (!ipc.listQueryHistory) {
        return;
      }
      try {
        const profileId = get().connection?.profileId ?? get().selectedProfileId ?? undefined;
        const entries = await ipc.listQueryHistory({
          ...(profileId ? { profileId } : {}),
          ...(search?.trim() ? { search: search.trim() } : {}),
          limit,
        });
        set({ queryHistory: entries });
      } catch (err) {
        set({ errorMessage: formatError(err) });
      }
    },

    async clearQueryHistory() {
      if (!ipc.clearQueryHistory) {
        return;
      }
      try {
        const profileId = get().connection?.profileId ?? get().selectedProfileId ?? undefined;
        await ipc.clearQueryHistory(profileId);
        set({ queryHistory: [] });
        useToastStore.getState().pushToast("Query history cleared", "info");
      } catch (err) {
        set({ errorMessage: formatError(err) });
      }
    },

    async loadKnownHosts() {
      if (!ipc.listKnownHosts) {
        return;
      }
      try {
        const knownHosts = await ipc.listKnownHosts();
        set({ knownHosts });
      } catch (err) {
        set({ errorMessage: formatError(err) });
      }
    },

    async removeKnownHost(hostPort) {
      if (!ipc.removeKnownHost) {
        return;
      }
      try {
        await ipc.removeKnownHost(hostPort);
        await get().loadKnownHosts();
        useToastStore.getState().pushToast(`Removed SSH host key for ${hostPort}`, "info");
      } catch (err) {
        set({ errorMessage: formatError(err) });
      }
    },

    async executeQuery(confirmedDangerous = false) {
      const state = get();
      // P0 safety invariant: when confirming a pending dangerous SQL warning, ALWAYS execute
      // the exact reviewed `pendingConfirmation.sql`, never re-read modified live editor text.
      const sqlToExecute =
        confirmedDangerous && state.pendingConfirmation
          ? state.pendingConfirmation.sql
          : state.sql;
      await get().executeSqlText(sqlToExecute, { confirmedDangerous });
    },

    async executeSqlText(sqlText, options) {
      const confirmedDangerous = options?.confirmedDangerous ?? false;
      const { connection, pageSize, schema } = get();
      if (!connection) {
        const msg = "Connect to a relational database before running a query.";
        set({ errorMessage: msg });
        return { ok: false, error: msg };
      }
      if (!sqlText.trim()) {
        return { ok: false };
      }

      if (options?.updateEditor) {
        set({ sql: sqlText });
      }

      await get().closeResultSession();
      queryOpSeq += 1;
      const opId = queryOpSeq;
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
          sql: sqlText,
          confirmedDangerous,
          requestId,
        });

        // Guard against stale response if user disconnected or launched a newer query.
        if (opId !== queryOpSeq || !get().connection) {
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

        // Infer target table from executed SQL for staging diff & SQL export.
        const inferred = inferTargetTableFromSql(sqlText, schema);
        if (inferred) {
          const staging = useStagingStore.getState();
          if (staging.tableName !== inferred.tableName) {
            staging.clearAll();
            staging.setTableName(inferred.tableName);
          }
        }

        // Keep isExecuting true until initial Arrow page fetch & decode finishes.
        if (primaryMeta.is_result_set && primaryMeta.session_id) {
          const bytes = await ipc.fetchArrowPage(primaryMeta.session_id, 0, pageSize);
          const decoded = await decodeArrowIpcBytesLazy(bytes);
          if (opId !== queryOpSeq || !get().connection) {
            return { ok: false };
          }
          set({
            resultSets: resultsList,
            activeResultIndex: activeIdx,
            resultMeta: primaryMeta,
            pageOffset: 0,
            pageData: decoded,
            isExecuting: false,
            activeRequestId: null,
          });
        } else {
          set({
            resultSets: resultsList,
            activeResultIndex: activeIdx,
            resultMeta: primaryMeta,
            pageOffset: 0,
            pageData: null,
            isExecuting: false,
            activeRequestId: null,
          });
          await get().refreshSchema();
        }
        return { ok: true };
      } catch (err) {
        if (opId !== queryOpSeq) {
          return { ok: false };
        }
        if (isIpcError(err) && err.code === "CONFIRMATION_REQUIRED") {
          set({
            isExecuting: false,
            activeRequestId: null,
            pendingConfirmation: {
              sql: sqlText,
              reason: err.message,
              isDirectSql: sqlText !== get().sql,
            },
          });
          return { ok: false, needsConfirmation: true, error: err.message };
        }
        const msg = formatError(err);
        set({
          isExecuting: false,
          activeRequestId: null,
          errorMessage: msg,
        });
        return { ok: false, error: msg };
      }
    },

    async formatActiveSql() {
      const { sql, connection, engine, spannerDialect } = get();
      if (!sql.trim()) {
        return;
      }
      const dialect = engineToSqlDialect(connection?.engine ?? engine, spannerDialect);
      if (ipc.formatSql) {
        try {
          const resp = await ipc.formatSql({ sql, dialect });
          set({ sql: resp.formatted, pendingConfirmation: null });
          useToastStore.getState().pushToast("SQL formatted", "success");
          return;
        } catch (err) {
          set({ errorMessage: formatError(err) });
          return;
        }
      }
      set({ sql: fallbackFormatSql(sql), pendingConfirmation: null });
      useToastStore.getState().pushToast("SQL formatted", "success");
    },

    async explainActiveSql(analyze = false) {
      const { connection, sql, pageSize } = get();
      if (!connection || !sql.trim()) {
        return;
      }
      if (!ipc.explainSql) {
        const prefix = analyze ? "EXPLAIN ANALYZE " : "EXPLAIN ";
        await get().executeSqlText(`${prefix}${sql.trim()}`);
        return;
      }
      await get().closeResultSession();
      queryOpSeq += 1;
      const opId = queryOpSeq;
      set({ isExecuting: true, errorMessage: null, pendingConfirmation: null });
      try {
        const resp = await ipc.explainSql({
          connectionId: connection.connectionId,
          sql,
          analyze,
          confirmedDangerous: false,
        });
        if (opId !== queryOpSeq) return;
        const primaryMeta = resp.result;
        let decoded: DecodedArrowPage | null = null;
        if (primaryMeta.is_result_set && primaryMeta.session_id) {
          const bytes = await ipc.fetchArrowPage(primaryMeta.session_id, 0, pageSize);
          decoded = await decodeArrowIpcBytesLazy(bytes);
        }
        if (opId !== queryOpSeq) return;
        set({
          resultSets: [
            queryMetaToStatementResult(primaryMeta, 0, `EXPLAIN ${sql.trim().slice(0, 60)}`),
          ],
          activeResultIndex: 0,
          resultMeta: primaryMeta,
          pageOffset: 0,
          pageData: decoded,
          isExecuting: false,
          activeRequestId: null,
        });
      } catch (err) {
        if (opId !== queryOpSeq) return;
        set({ isExecuting: false, errorMessage: formatError(err) });
      }
    },

    async selectResultSet(index) {
      const { resultSets, pageSize } = get();
      const target = resultSets[index];
      if (!target) {
        return;
      }
      const targetMeta = statementResultToQueryMeta(target);
      pageOpSeq += 1;
      const opId = pageOpSeq;
      set({
        activeResultIndex: index,
        resultMeta: targetMeta,
        pageOffset: 0,
        isLoadingPage: Boolean(targetMeta.is_result_set && targetMeta.session_id),
      });
      if (targetMeta.is_result_set && targetMeta.session_id) {
        try {
          const bytes = await ipc.fetchArrowPage(targetMeta.session_id, 0, pageSize);
          const decoded = await decodeArrowIpcBytesLazy(bytes);
          if (opId !== pageOpSeq) return;
          set({ pageData: decoded, isLoadingPage: false, errorMessage: null });
        } catch (err) {
          if (opId !== pageOpSeq) return;
          set({ isLoadingPage: false, errorMessage: formatError(err) });
        }
      } else {
        set({ pageData: null, isLoadingPage: false });
      }
    },

    async loadPage(offset) {
      const { resultMeta, pageSize } = get();
      if (!resultMeta?.session_id) {
        return;
      }
      const clamped = Math.max(0, Math.min(offset, Math.max(0, resultMeta.total_rows - 1)));
      pageOpSeq += 1;
      const opId = pageOpSeq;
      set({ isLoadingPage: true });
      try {
        const bytes = await ipc.fetchArrowPage(resultMeta.session_id, clamped, pageSize);
        const decoded = await decodeArrowIpcBytesLazy(bytes);
        if (opId !== pageOpSeq) {
          return;
        }
        set({ pageOffset: clamped, pageData: decoded, isLoadingPage: false, errorMessage: null });
      } catch (err) {
        if (opId !== pageOpSeq) {
          return;
        }
        set({ isLoadingPage: false, errorMessage: formatError(err) });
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
          set({ errorMessage: formatError(err) });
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

    async cancelActiveQuery() {
      const { activeRequestId } = get();
      if (!activeRequestId) {
        return;
      }
      try {
        await ipc.cancelQuery(activeRequestId);
        useToastStore.getState().pushToast("Query cancellation requested", "info");
      } catch (err) {
        set({ errorMessage: formatError(err) });
      }
    },

    async closeResultSession() {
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
      set({
        resultSets: [],
        activeResultIndex: 0,
        resultMeta: null,
        pageData: null,
        pageOffset: 0,
      });
    },

    async refreshCollections() {
      const { connection } = get();
      if (!connection || !ipc.listCollections) {
        return;
      }
      set({ isDocLoading: true, errorMessage: null });
      try {
        const [collections, databases] = await Promise.all([
          ipc.listCollections(connection.connectionId),
          ipc.listDocumentDatabases
            ? ipc.listDocumentDatabases(connection.connectionId).catch(() => [])
            : Promise.resolve([]),
        ]);
        const currentCol = get().docCollection;
        const first = collections[0];
        const hasCurrent = collections.some(
          (c) => c.name === currentCol && c.database === get().docDatabase,
        );
        set({
          collections,
          docDatabases: databases,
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
      docOpSeq += 1;
      const opId = docOpSeq;
      const requestId = generateUuid();
      set({ isDocLoading: true, activeDocRequestId: requestId, errorMessage: null });

      try {
        const meta = await ipc.executeDocumentFind({
          connectionId: connection.connectionId,
          database: docDatabase.trim() || "admin",
          collection: docCollection.trim(),
          filterJson: docFilterJson.trim() || "{}",
          ...(docProjectionJson.trim() ? { projectionJson: docProjectionJson.trim() } : {}),
          ...(docSortJson.trim() ? { sortJson: docSortJson.trim() } : {}),
          ...(docLimit > 0 ? { limit: docLimit } : {}),
          requestId,
        });

        if (opId !== docOpSeq || !get().connection) {
          if (ipc.closeNdjsonSession) {
            void ipc.closeNdjsonSession(meta.sessionId).catch(() => undefined);
          }
          return;
        }

        const docs =
          meta.totalItems > 0 ? await ipc.fetchNdjsonPage(meta.sessionId, 0, docPageSize) : [];

        if (opId !== docOpSeq || !get().connection) {
          return;
        }

        set({
          docSessionId: meta.sessionId,
          docTotalItems: meta.totalItems,
          docElapsedMs: meta.elapsedMs,
          docPageOffset: 0,
          documents: docs,
          isDocLoading: false,
          activeDocRequestId: null,
        });
      } catch (err) {
        if (opId !== docOpSeq) return;
        set({ isDocLoading: false, activeDocRequestId: null, errorMessage: formatError(err) });
      }
    },

    async executeDocumentAggregate(confirmedDangerous = false) {
      const { connection, docDatabase, docCollection, docPipelineJson, docPageSize } = get();
      if (!connection) {
        set({ errorMessage: "Connect to MongoDB before running an aggregation pipeline." });
        return;
      }
      if (!ipc.executeDocumentAggregate || !ipc.fetchNdjsonPage) {
        set({ errorMessage: "Aggregation Pipeline IPC is not available." });
        return;
      }
      if (!docCollection.trim()) {
        set({ errorMessage: "Select or enter a collection name." });
        return;
      }

      await get().closeNdjsonSession();
      docOpSeq += 1;
      const opId = docOpSeq;
      const requestId = generateUuid();
      set({ isDocLoading: true, activeDocRequestId: requestId, errorMessage: null });

      try {
        const meta = await ipc.executeDocumentAggregate({
          connectionId: connection.connectionId,
          database: docDatabase.trim() || "admin",
          collection: docCollection.trim(),
          pipelineJson: docPipelineJson.trim() || "[]",
          confirmedDangerous,
          requestId,
        });

        if (opId !== docOpSeq || !get().connection) {
          if (ipc.closeNdjsonSession) {
            void ipc.closeNdjsonSession(meta.sessionId).catch(() => undefined);
          }
          return;
        }

        const docs =
          meta.totalItems > 0 ? await ipc.fetchNdjsonPage(meta.sessionId, 0, docPageSize) : [];

        if (opId !== docOpSeq || !get().connection) {
          return;
        }

        set({
          docSessionId: meta.sessionId,
          docTotalItems: meta.totalItems,
          docElapsedMs: meta.elapsedMs,
          docPageOffset: 0,
          documents: docs,
          isDocLoading: false,
          activeDocRequestId: null,
        });
      } catch (err) {
        if (opId !== docOpSeq) return;
        set({ isDocLoading: false, activeDocRequestId: null, errorMessage: formatError(err) });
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
        set({ errorMessage: formatError(err) });
      }
    },

    async insertDocument(documentJson, confirmedDangerous = false) {
      const { connection, docDatabase, docCollection } = get();
      if (!connection || !ipc.insertDocument || !docCollection.trim()) {
        return false;
      }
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
        set({ errorMessage: formatError(err) });
        return false;
      }
    },

    async replaceDocument(filterJson, replacementJson, confirmedDangerous = false) {
      const { connection, docDatabase, docCollection } = get();
      if (!connection || !ipc.replaceDocument || !docCollection.trim()) {
        return false;
      }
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
        set({ errorMessage: formatError(err) });
        return false;
      }
    },

    async deleteDocument(filterJson, confirmedDangerous = false) {
      const { connection, docDatabase, docCollection } = get();
      if (!connection || !ipc.deleteDocument || !docCollection.trim()) {
        return false;
      }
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
        set({ errorMessage: formatError(err) });
        return false;
      }
    },

    async loadDocumentPage(offset) {
      const { docSessionId, docTotalItems, docPageSize } = get();
      if (!docSessionId || !ipc.fetchNdjsonPage) {
        return;
      }
      const win = computeBoundedPageWindow(docTotalItems, offset, docPageSize);
      docOpSeq += 1;
      const opId = docOpSeq;
      set({ isDocLoading: true, errorMessage: null });
      try {
        const docs = await ipc.fetchNdjsonPage(docSessionId, win.offset, win.count);
        if (opId !== docOpSeq) {
          return;
        }
        set({
          docPageOffset: win.offset,
          documents: docs,
          isDocLoading: false,
        });
      } catch (err) {
        if (opId !== docOpSeq) return;
        set({ isDocLoading: false, errorMessage: formatError(err) });
      }
    },

    async exportCurrentDocuments(format, scope, csvFormulaGuard = false) {
      const { docSessionId, documents } = get();
      if (scope === "all" && docSessionId && ipc.exportNdjsonSession) {
        try {
          const resp = await ipc.exportNdjsonSession({
            resultId: docSessionId,
            format,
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
          set({ errorMessage: formatError(err) });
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
      const { connection, kvPattern, kvCount, kvDelimiter, kvScanAppend, kvKeyMetadata } = get();
      if (!connection || !ipc.scanKvKeys) {
        return;
      }
      kvScanOpSeq += 1;
      const opId = kvScanOpSeq;
      set({ isKvLoading: true, errorMessage: null });
      try {
        const resp = await ipc.scanKvKeys(
          connection.connectionId,
          cursor,
          kvPattern.trim() || null,
          kvCount > 0 ? kvCount : DEFAULT_KV_SCAN_COUNT,
          kvDelimiter || ":",
        );
        if (opId !== kvScanOpSeq || !get().connection) {
          return;
        }
        const nextMeta: Record<string, KvKeySummary> =
          kvScanAppend && cursor > 0 ? { ...kvKeyMetadata } : {};
        for (const k of resp.page.keys) {
          nextMeta[k.key] = k;
        }
        const nextTree =
          kvScanAppend && cursor > 0
            ? buildClientPrefixTree(Object.keys(nextMeta), kvDelimiter || ":")
            : resp.tree;

        set({
          kvTree: nextTree,
          kvKeyMetadata: nextMeta,
          kvNextCursor: resp.page.next_cursor,
          kvScanComplete: resp.page.next_cursor === 0,
          isKvLoading: false,
        });
      } catch (err) {
        if (opId !== kvScanOpSeq) return;
        set({ isKvLoading: false, errorMessage: formatError(err) });
      }
    },

    async selectKvKey(key) {
      const { connection } = get();
      if (!connection || !ipc.getKvValue) {
        return;
      }
      kvValueOpSeq += 1;
      const opId = kvValueOpSeq;
      set({ isKvLoading: true, errorMessage: null });
      try {
        const entry = await ipc.getKvValue(connection.connectionId, key);
        if (opId !== kvValueOpSeq || !get().connection) {
          return;
        }
        set({ kvSelectedValue: entry, isKvLoading: false });
      } catch (err) {
        if (opId !== kvValueOpSeq) return;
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

    async setKvValue(key, valueType, valueJson, ttlSeconds, confirmedDangerous = false) {
      const { connection } = get();
      if (!connection || !ipc.setKvValue || !key.trim()) {
        return false;
      }
      set({ errorMessage: null });
      try {
        await ipc.setKvValue({
          connectionId: connection.connectionId,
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
        set({ errorMessage: formatError(err) });
        return false;
      }
    },

    async updateKvTtl(key, ttlSeconds, confirmedDangerous = false) {
      const { connection } = get();
      if (!connection || !ipc.updateKvTtl) {
        return false;
      }
      set({ errorMessage: null });
      try {
        await ipc.updateKvTtl({
          connectionId: connection.connectionId,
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
        set({ errorMessage: formatError(err) });
        return false;
      }
    },

    async deleteKvKeys(keys, confirmedDangerous = false) {
      const { connection, kvSelectedValue } = get();
      if (!connection || !ipc.deleteKvKeys || keys.length === 0) {
        return false;
      }
      set({ errorMessage: null });
      try {
        const resp = await ipc.deleteKvKeys({
          connectionId: connection.connectionId,
          keys,
          confirmedDangerous,
        });
        if (kvSelectedValue && keys.includes(kvSelectedValue.key)) {
          set({ kvSelectedValue: null });
        }
        useToastStore.getState().pushToast(`Deleted ${resp.deletedCount} key(s)`, "info");
        await get().scanKvKeys(0);
        return true;
      } catch (err) {
        set({ errorMessage: formatError(err) });
        return false;
      }
    },
  }));
}

export const useSessionStore = createSessionStore();
