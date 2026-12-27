import { create } from "zustand";

import { type LocaleId, normalizeLocaleId, useI18nStore } from "../i18n";
import { copyTextWithToast } from "../utils/clipboard";
import {
  type ActiveDbSession,
  type ActiveSessionsResponse,
  type AiAssistRequest,
  type AiAssistResponse,
  type AiChatEntry,
  type AiChatMessage,
  type AiConfigView,
  type AiConnectionTestResult,
  type AiProviderId,
  type AiSuggestedQuery,
  type AiTaskKind,
  type AppSettings,
  type AwsProfileSummary,
  type AzureDeviceLoginChallenge,
  type CairnIpcClient,
  type CloudAuthConfig,
  type CloudAuthMode,
  type CloudConnectionPreset,
  type CloudDiscoveredResource,
  type CloudDiscoveryReport,
  type CloudProvider,
  type CollectionMeta,
  type ColumnStats,
  type ConnectAthenaRequest,
  type ConnectBigqueryRequest,
  type ConnectCassandraRequest,
  type ConnectClickhouseRequest,
  type ConnectCosmosdbRequest,
  type ConnectCouchdbRequest,
  type ConnectDuckdbRequest,
  type ConnectDynamodbRequest,
  type ConnectElasticsearchRequest,
  type ConnectFirestoreRequest,
  type ConnectLibsqlRequest,
  type ConnectMemcachedRequest,
  type ConnectMysqlRequest,
  type ConnectOracleRequest,
  type ConnectPostgresRequest,
  type ConnectRedisRequest,
  type ConnectResponse,
  type ConnectSnowflakeRequest,
  type ConnectSpannerSidecarRequest,
  type ConnectSqlServerRequest,
  type ConnectionConfig,
  type CredentialKindKey,
  type DatabaseSearchRequest,
  type DatabaseSearchResponse,
  type DbObjectsResponse,
  type DecodedArrowPage,
  type DiffSchemasIpcRequest,
  type DiscoverCloudResourcesRequest,
  type EffectiveSecurityPolicy,
  type EngineId,
  type EnvironmentTag,
  type ExplainPlanResult,
  type GcpAdcDetection,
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
  type PollAzureDeviceLoginRequest,
  type PollAzureDeviceLoginResponse,
  type QueryHistoryEntry,
  type QueryParamSpec,
  type QueryResultMeta,
  type RedisTopologyConfig,
  type RelationalSchema,
  type SaveAiConfigRequest,
  type SaveProfileRequest,
  type SaveQuerySnippetInput,
  type SavedQuery,
  type SchemaDiffReport,
  type ServerMetricsSnapshot,
  type ServerProcessEntry,
  type SqlitePathHints,
  type SshConnectInput,
  type StartAzureDeviceLoginRequest,
  type StatementResultMeta,
  type TableInfoSummary,
  type TableMeta,
  type TestAiConnectionRequest,
  type TestConnectionRequest,
  type TlsConfig,
  type UpdateChannel,
  type UpdateCheckStatus,
  type UpdateProgressEvent,
  buildPreviewAiConfig,
  decodeArrowIpcBytesLazy,
  diffSchemasLocal,
  isIpcError,
  isTauriRuntime,
  listenUpdateProgress,
  searchSchemaObjectsLocal,
  tauriIpcClient,
} from "../ipc/tauriClient";
import { computeBoundedPageWindow } from "../utils/documentUtils";
import {
  type ConnectionColorTag,
  engineToParadigm,
  getBeginTransactionSql,
  getEngineMeta,
  mergeProfileExtra,
  parseProfileExtra,
} from "../utils/engineCatalog";
import type { BackendExportFormat, ExportFormat } from "../utils/exportData";
import { quoteSqlIdentifier } from "../utils/exportData";
import {
  type LiveTemplate,
  type SavedWorkspaceSnapshot,
  deleteSavedWorkspace as deleteSavedWorkspaceStorage,
  listLiveTemplates,
  listSavedWorkspaces,
  saveWorkspaceSnapshot,
} from "../utils/liveTemplates";
import { clearLocalHistory, recordLocalHistorySnapshot } from "../utils/localHistory";
import {
  type SqlExecutionMode,
  extractResultTabName,
} from "../utils/sqlExecutionScope";
import {
  type LocalDdlOperation,
  type LocalTableSchemaDiff,
  buildDdlSqlLocal,
  buildSelectLimitSql,
  diffTableSchemasLocal,
  engineToSqlDialect,
  extractSqlParamsLocal,
  extractStatementAtOffset,
  fallbackFormatSql,
  findTableMeta,
  inferTargetTableFromSql,
  redactKvCommandForDisplay,
  redactSqlForClientStorage,
  utf8ByteOffsetToUtf16Index,
} from "../utils/sqlUtils";
import {
  applyRedisTlsScheme,
  injectUriCredentials,
  sanitizeUriList,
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
export const MAX_CACHED_ARROW_PAGES = 6;
export const MAX_TOTAL_CACHED_GRID_ROWS = 4_000;
export const MAX_PINNED_RESULTS_PER_TAB = 5;
export const MAX_RESULT_SNAPSHOTS_PER_TAB = 4;
export const MAX_PINNED_ROWS = 2000;
export const MAX_AUTO_SNAPSHOT_ROWS = 200;
export const MAX_ACTIVITY_CONSOLE_ENTRIES = 200;
export const MAX_ACTIVITY_RAW_SQL_CHARS = 16_000;
export const MAX_KV_CLI_LINES = 200;
export const MAX_KV_LOADED_KEYS = 10_000;
export const MAX_QUERY_HISTORY_ENTRIES = 200;
export const MAX_FK_HISTORY = 10;
export const MAX_AI_MESSAGES_PER_TAB = 24;

export type AiDrawerMode = "assistant" | "settings";

export interface SendAiAssistInput {
  taskKind: AiTaskKind;
  prompt: string;
  currentSql?: string | null | undefined;
  errorMessage?: string | null | undefined;
  explainPlanSummary?: string | null | undefined;
  includeSchemaContext?: boolean | undefined;
  noAutoRun?: boolean | undefined;
}

export interface RunAiAdvisorContext {
  prompt: string;
  currentSql?: string | null | undefined;
  explainPlanSummary?: string | null | undefined;
  migrationDdl?: string | null | undefined;
  tableName?: string | null | undefined;
  includeSchemaContext?: boolean | undefined;
}

export interface RunInlineAiEditRequest {
  prompt: string;
  currentSql: string;
  selectedText?: string | undefined;
  from?: number | undefined;
  to?: number | undefined;
  includeSchemaContext?: boolean | undefined;
}

export interface InlineAiEditResult {
  proposedSql: string;
  summary?: string | undefined;
  model?: string | undefined;
  rowsSent: number;
}

export type ActiveParadigm = "relational" | "document" | "key_value";
export type WorkspaceMode = "content" | "structure" | "relations" | "info" | "er" | "query";
export type SqlEditorViewMode = "editor" | "notebook";
export type TransactionMode = "auto" | "manual";
export type SpannerDialect = "google_sql" | "postgres";
export type RedisTopologyMode = "standalone" | "cluster" | "sentinel";
export type DocumentQueryMode = "find" | "aggregate";
export type CairnTheme = "dark" | "light";

export interface ConnectedSecurityMeta {
  tls: boolean;
  ssh: boolean;
  engine: EngineId;
  profileId?: string | null;
  connectionName?: string;
  targetSummaryRedacted?: string;
  colorTag?: ConnectionColorTag;
}

export interface ActiveTableRef {
  namespace: string | null;
  name: string;
}

export interface FkBreadcrumbEntry {
  tableName: string;
  sql: string;
  label: string;
}

export interface PinnedResultSnapshot {
  id: string;
  label: string;
  sqlPreview: string;
  capturedAtMs: number;
  pageData: DecodedArrowPage;
  totalRows: number;
  truncated: boolean;
}

export interface NamedResultSnapshot {
  id: string;
  label: string;
  sqlPreview: string;
  capturedAtMs: number;
  pageData: DecodedArrowPage;
  totalRows: number;
  elapsedMs: number;
  truncated: boolean;
}

export interface ActivityLogEntry {
  id: string;
  timestampMs: number;
  tabId: string;
  engine: EngineId;
  category: "query" | "connection" | "ddl" | "document" | "kv" | "export";
  status: "ok" | "error";
  summary: string;
  /** Full redacted SQL preserved for loading back into the editor without truncation. */
  rawSql?: string;
  detail?: string;
  elapsedMs?: number;
  rowCount?: number | null;
}

export interface PendingConfirmation {
  sql: string;
  reason: string;
  /** When true, confirmed SQL originated from an out-of-editor action (e.g. Staging Diff commit or Run Selection). */
  isDirectSql?: boolean;
  /** P0 #2: When true, confirmed SQL originated from Staging Diff commit so staging clears on confirmed success. */
  fromStaging?: boolean;
  /** When true, confirmation is for an EXPLAIN / EXPLAIN ANALYZE operation. */
  isExplain?: boolean;
  explainAnalyze?: boolean;
  params?: Record<string, ParamBindValue>;
}

/**
 * M4: Snapshots reviewed target `database`, `collection`, and query/mutation payload so
 * `confirmPendingDocAction` ALWAYS replays the exact reviewed operation (zero TOCTOU).
 */
export type PendingDocConfirmation =
  | {
      kind: "aggregate";
      database?: string;
      collection?: string;
      pipelineJson: string;
      reason: string;
    }
  | {
      kind: "insert";
      database?: string;
      collection?: string;
      documentJson: string;
      reason: string;
    }
  | {
      kind: "replace";
      database?: string;
      collection?: string;
      filterJson: string;
      replacementJson: string;
      reason: string;
    }
  | {
      kind: "delete";
      database?: string;
      collection?: string;
      filterJson: string;
      reason: string;
    }
  | {
      kind: "find";
      database?: string;
      collection?: string;
      filterJson?: string;
      projectionJson?: string;
      sortJson?: string;
      limit?: number;
      reason: string;
    };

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
  pageData?: DecodedArrowPage | null;
  resultMeta?: QueryResultMeta | null;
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
  activeSchema: string | null;
  isConnecting: boolean;
  isExecuting: boolean;
  isLoadingPage: boolean;
  isRefreshingSchema: boolean;
  activeRequestId: string | null;

  // Relational workspace modes
  workspaceMode: WorkspaceMode;
  sqlViewMode: SqlEditorViewMode;
  sqlExecutionMode: SqlExecutionMode;
  txMode: TransactionMode;
  inManualTx: boolean;
  activeTable: ActiveTableRef | null;
  tableInfo: TableInfoSummary | null;
  isLoadingTableInfo: boolean;
  fkNavHistory: FkBreadcrumbEntry[];
  pinnedResults: PinnedResultSnapshot[];
  resultSnapshots: NamedResultSnapshot[];

  // Relational SQL state
  sql: string;
  sqlDirty?: boolean;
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
  profileFolder?: string;
  profileColorTag?: ConnectionColorTag;
  profileFavorite?: boolean;
  host?: string;
  port?: string;
  database?: string;
  username?: string;
  password?: string;
  endpointUrl?: string;
  cloudApiToken?: string;
  awsRegion?: string;
  awsAccessKeyId?: string;
  awsSecretAccessKey?: string;
  awsSessionToken?: string;
  bigqueryProjectId?: string;
  bigqueryDataset?: string;
  bigqueryLocation?: string;
  bigqueryEndpointUrl?: string;
  esAuthMode?: "none" | "basic" | "api_key" | "bearer";
  cassandraKeyspace?: string;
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
  // 6 New Engines form fields
  snowflakeAccount?: string;
  snowflakeWarehouse?: string;
  snowflakeSchema?: string;
  snowflakeRole?: string;
  snowflakeAuthMode?: "token" | "private_key" | "password";
  snowflakePrivateKeyPem?: string;
  athenaWorkgroup?: string;
  athenaCatalog?: string;
  athenaOutputLocation?: string;
  oracleOrdsSchema?: string;
  oracleAuthMode?: "basic" | "bearer";
  cosmosAuthMode?: "master_key" | "entra_id";
  cosmosMasterKey?: string;
  firestoreProjectId?: string;
  firestoreDatabase?: string;
  firestoreEmulatorUrl?: string;
  firestoreAuthMode?: "gcp_adc" | "service_account" | "bearer";
  // Cloud IAM non-secret & transient secret fields
  cloudProvider?: CloudProvider | "";
  cloudAuthMode?: CloudAuthMode;
  awsProfile?: string;
  awsRoleArn?: string;
  gcpProjectId?: string;
  gcpCloudSqlInstance?: string;
  gcpServiceAccountJson?: string;
  azureTenantId?: string;
  azureClientId?: string;
  azureSubscriptionId?: string;
  azureScope?: string;
  azureClientSecret?: string;
  azureSessionTokenId?: string;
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
  profileFolder: string;
  profileColorTag: ConnectionColorTag;
  profileFavorite: boolean;
  host: string;
  port: string;
  database: string;
  username: string;
  password: string;
  endpointUrl: string;
  cloudApiToken: string;
  awsRegion: string;
  awsAccessKeyId: string;
  awsSecretAccessKey: string;
  awsSessionToken: string;
  bigqueryProjectId: string;
  bigqueryDataset: string;
  bigqueryLocation: string;
  bigqueryEndpointUrl: string;
  esAuthMode: "none" | "basic" | "api_key" | "bearer";
  cassandraKeyspace: string;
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

  // 6 New Engines form fields
  snowflakeAccount: string;
  snowflakeWarehouse: string;
  snowflakeSchema: string;
  snowflakeRole: string;
  snowflakeAuthMode: "token" | "private_key" | "password";
  snowflakePrivateKeyPem: string;
  athenaWorkgroup: string;
  athenaCatalog: string;
  athenaOutputLocation: string;
  oracleOrdsSchema: string;
  oracleAuthMode: "basic" | "bearer";
  cosmosAuthMode: "master_key" | "entra_id";
  cosmosMasterKey: string;
  firestoreProjectId: string;
  firestoreDatabase: string;
  firestoreEmulatorUrl: string;
  firestoreAuthMode: "gcp_adc" | "service_account" | "bearer";

  // Cloud IAM Auth form fields (secrets live strictly in transient fields & OS Keychain)
  cloudProvider: CloudProvider | "";
  cloudAuthMode: CloudAuthMode;
  awsProfile: string;
  awsRoleArn: string;
  gcpProjectId: string;
  gcpCloudSqlInstance: string;
  gcpServiceAccountJson: string;
  azureTenantId: string;
  azureClientId: string;
  azureSubscriptionId: string;
  azureScope: string;
  azureClientSecret: string;
  azureSessionTokenId: string;

  // Saved profiles, settings, security policy, history, snippets, diagnostics
  profiles: ConnectionConfig[];
  selectedProfileId: string | null;
  profileName: string;
  appSettings: AppSettings;
  appSettingsLoaded: boolean;
  securityPolicy: EffectiveSecurityPolicy | null;
  updateCheckStatus: UpdateCheckStatus | null;
  updateBannerDismissed: boolean;
  updateInstallState: "idle" | "downloading" | "verifying" | "ready" | "error";
  updateProgress: UpdateProgressEvent | null;
  updateInstallError: string | null;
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
  activityConsole: ActivityLogEntry[];

  // Active tab mirrors
  connection: ConnectResponse | null;
  connectedMeta: ConnectedSecurityMeta | null;
  schema: RelationalSchema | null;
  databases: string[];
  activeDatabase: string | null;
  activeSchema: string | null;
  workspaceMode: WorkspaceMode;
  sqlViewMode: SqlEditorViewMode;
  sqlExecutionMode: SqlExecutionMode;
  txMode: TransactionMode;
  inManualTx: boolean;
  activeTable: ActiveTableRef | null;
  tableInfo: TableInfoSummary | null;
  isLoadingTableInfo: boolean;
  fkNavHistory: FkBreadcrumbEntry[];
  pinnedResults: PinnedResultSnapshot[];
  resultSnapshots: NamedResultSnapshot[];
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

  // Pro Workbench state (DB objects, live sessions, live templates, saved workspaces)
  dbObjectsByConnection: Record<string, DbObjectsResponse>;
  dbObjectsLoadingByConnection: Record<string, boolean>;
  activeSessions: ActiveDbSession[];
  activeSessionsWarnings: string[];
  isLoadingActiveSessions: boolean;
  activeSessionsError: string | null;
  liveTemplates: LiveTemplate[];
  savedWorkspaces: SavedWorkspaceSnapshot[];

  // BYOK AI Assistant state
  aiDrawerOpen: boolean;
  aiDrawerMode: AiDrawerMode;
  aiDraftPrompt: string;
  aiConfig: AiConfigView | null;
  aiMessagesByTab: Record<string, AiChatEntry[]>;
  aiLoading: boolean;
  aiError: string | null;
  aiAutoRunReadOnly: boolean;
  aiIncludeSchema: boolean;
  aiRequireSchemaApproval: boolean;
  aiSchemaApprovedForSession: boolean;
  aiAlwaysAllowReadOnlyExec: boolean;
  aiTestResult: AiConnectionTestResult | null;
  aiTestingConnection: boolean;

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
  setWorkspaceMode(mode: WorkspaceMode): void;
  setSqlViewMode(mode: SqlEditorViewMode): void;
  setSqlExecutionMode(mode: SqlExecutionMode): void;
  setTxMode(mode: TransactionMode, onOpenTx?: "rollback" | "commit"): Promise<void>;
  commitManualTx(): Promise<boolean>;
  rollbackManualTx(): Promise<boolean>;
  switchSchema(schemaName: string): Promise<boolean>;
  setActiveTable(table: ActiveTableRef | null): void;
  openTable(namespace: string | null, tableName: string, mode?: WorkspaceMode): Promise<void>;
  loadTableInfo(namespace: string | null, tableName: string): Promise<TableInfoSummary | null>;
  pushFkHistory(entry: FkBreadcrumbEntry): void;
  popFkHistory(): Promise<void>;
  pinCurrentResult(label?: string): void;
  unpinResult(id: string): void;
  renameResultSnapshot(id: string, nextLabel: string): void;
  removeResultSnapshot(id: string): void;
  clearActivityConsole(): void;

  // Lifecycle & Profile / Settings / Security actions
  connect(): Promise<void>;
  connectInNewTab(profile?: ConnectionConfig): Promise<void>;
  testConnection(): Promise<HealthStatus | null>;
  launchDemoDatabase(opts?: { reset?: boolean; readOnly?: boolean }): Promise<boolean>;
  loadSqlitePathHints(): Promise<SqlitePathHints | null>;
  disconnect(): Promise<void>;
  pingActiveConnection(): Promise<HealthStatus | null>;
  toggleConnectedReadOnly(nextReadOnly: boolean): Promise<void>;
  refreshSchema(forceInvalidate?: boolean, tabIdOverride?: string): Promise<void>;
  refreshDatabases(tabIdOverride?: string): Promise<void>;
  switchDatabase(database: string): Promise<boolean>;
  getTableDdl(
    namespace: string | undefined,
    table: string,
    options?: { throwOnError?: boolean; tabIdOverride?: string },
  ): Promise<string | null>;
  buildDdlSql(op: LocalDdlOperation): Promise<string>;
  diffTableSchemas(
    source: TableMeta,
    target: TableMeta,
    targetNamespace?: string | null,
    engineOverride?: EngineId,
  ): Promise<LocalTableSchemaDiff>;
  exportSqlDumpToFile(
    namespace: string | null,
    table: string,
    fileName?: string,
  ): Promise<string | null>;
  loadProfiles(): Promise<void>;
  saveCurrentProfile(clearSecrets?: CredentialKindKey[]): Promise<void>;
  duplicateProfile(profile: ConnectionConfig): Promise<void>;
  exportProfilesJson(): Promise<string | null>;
  importProfilesJson(json: string): Promise<number>;
  selectProfile(profile: ConnectionConfig): void;
  clearSelectedProfile(): void;
  deleteProfile(profileId: string): Promise<void>;
  loadAppSettings(): Promise<void>;
  toggleAirGapped(enabled: boolean): Promise<void>;
  setTheme(theme: CairnTheme): Promise<void>;
  setLocale(locale: LocaleId): Promise<void>;
  setUiZoom(zoomPercent: number): Promise<void>;
  zoomIn(): Promise<void>;
  zoomOut(): Promise<void>;
  resetZoom(): Promise<void>;
  checkForUpdates(options?: { silent?: boolean }): Promise<UpdateCheckStatus | null>;
  installAvailableUpdate(): Promise<boolean>;
  relaunchApp(): Promise<void>;
  dismissUpdateBanner(): void;
  openUpdateBanner(): void;
  skipUpdateVersion(version: string): Promise<void>;
  saveUpdatePreferences(patch: {
    auto_check_updates?: boolean;
    update_channel?: UpdateChannel;
    update_feed_url?: string | null;
    skipped_update_version?: string | null;
  }): Promise<{ ok: boolean; error?: string }>;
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
  executeQuery(confirmedDangerous?: boolean, tabIdOverride?: string): Promise<void>;
  runStatementAtCursor(byteOffset: number): Promise<void>;
  executeSqlText(
    sqlText: string,
    options?: {
      confirmedDangerous?: boolean;
      updateEditor?: boolean;
      fromStaging?: boolean;
      tabIdOverride?: string;
      params?: Record<string, ParamBindValue>;
      skipAutoBeginTx?: boolean;
    },
  ): Promise<ExecuteSqlTextResult>;
  formatActiveSql(): Promise<void>;
  explainActiveSql(
    analyze?: boolean,
    confirmedDangerous?: boolean,
    params?: Record<string, ParamBindValue>,
    options?: { tabIdOverride?: string; sqlOverride?: string },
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
    format: BackendExportFormat,
    fileName: string,
    options?: { tableName?: string; csvFormulaGuard?: boolean },
  ): Promise<string | null>;
  diffSchemas(request: DiffSchemasIpcRequest): Promise<SchemaDiffReport>;
  searchDatabase(request: DatabaseSearchRequest): Promise<DatabaseSearchResponse>;
  previewImportContent(content: string, format?: string): Promise<ImportPreview | null>;
  importDataToTable(
    req: Omit<ImportDataToTableRequest, "connectionId">,
  ): Promise<{ outcome?: ImportOutcome; needsConfirmation?: boolean; error?: string }>;
  importDocuments(
    req: Omit<ImportDocumentsRequest, "connectionId">,
  ): Promise<{ outcome?: ImportOutcome; needsConfirmation?: boolean; error?: string }>;
  cancelActiveQuery(): Promise<void>;
  closeResultSession(tabIdOverride?: string): Promise<void>;

  // Document actions
  refreshCollections(databaseOverride?: string | null, tabIdOverride?: string): Promise<void>;
  executeDocumentFind(confirmedDangerous?: boolean): Promise<void>;
  executeDocumentAggregate(confirmedDangerous?: boolean): Promise<void>;
  cancelDocumentQuery(): Promise<void>;
  insertDocument(
    documentJson: string,
    confirmedDangerous?: boolean,
    targetOverride?: { database?: string; collection?: string },
  ): Promise<boolean>;
  replaceDocument(
    filterJson: string,
    replacementJson: string,
    confirmedDangerous?: boolean,
    targetOverride?: { database?: string; collection?: string },
  ): Promise<boolean>;
  deleteDocument(
    filterJson: string,
    confirmedDangerous?: boolean,
    targetOverride?: { database?: string; collection?: string },
  ): Promise<boolean>;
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
  closeNdjsonSession(tabIdOverride?: string): Promise<void>;

  // Key-Value actions
  scanKvKeys(cursor?: number, cursorToken?: string | null, tabIdOverride?: string): Promise<void>;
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

  // BYOK AI Assistant actions
  openAiDrawer(mode?: AiDrawerMode, presetPrompt?: string): void;
  closeAiDrawer(): void;
  setAiDrawerMode(mode: AiDrawerMode): void;
  setAiDraftPrompt(draft: string): void;
  setAiAutoRunReadOnly(enabled: boolean): void;
  setAiIncludeSchema(enabled: boolean): void;
  setAiRequireSchemaApproval(required: boolean): void;
  approveAiSchemaForSession(): void;
  setAiAlwaysAllowReadOnlyExec(enabled: boolean): void;
  loadAiConfig(): Promise<AiConfigView | null>;
  saveAiConfig(request: SaveAiConfigRequest): Promise<AiConfigView | null>;
  clearAiCredentials(provider: AiProviderId): Promise<AiConfigView | null>;
  testAiConnection(request?: TestAiConnectionRequest): Promise<AiConnectionTestResult | null>;
  sendAiAssist(req: SendAiAssistInput): Promise<AiAssistResponse | null>;
  clearAiHistory(tabIdOverride?: string): void;
  applyAiQueryToEditor(query: AiSuggestedQuery, autoRun?: boolean): Promise<void>;
  runAiAdvisor(
    mode: "index_advisor" | "migration_review",
    context: RunAiAdvisorContext,
  ): Promise<AiAssistResponse | null>;
  runInlineAiEdit(req: RunInlineAiEditRequest): Promise<InlineAiEditResult | null>;

  // Pro Workbench actions
  refreshDbObjects(
    connectionId?: string,
    schema?: string | null,
  ): Promise<DbObjectsResponse | null>;
  refreshActiveSessions(connectionId?: string): Promise<ActiveSessionsResponse | null>;
  refreshLiveTemplates(): void;
  saveCurrentWorkspace(name: string): SavedWorkspaceSnapshot | null;
  hasUnsavedWorkspaceChanges(): boolean;
  restoreSavedWorkspace(
    id: string,
    options?: boolean | { confirmed?: boolean },
  ): boolean;
  deleteSavedWorkspace(id: string): boolean;

  // Cloud IAM & Cloud Explorer actions
  applyCloudPreset(preset: CloudConnectionPreset, discovered?: CloudDiscoveredResource): void;
  listAwsProfiles(): Promise<AwsProfileSummary[]>;
  detectGcpAdc(): Promise<GcpAdcDetection | null>;
  startAzureDeviceLogin(req: StartAzureDeviceLoginRequest): Promise<AzureDeviceLoginChallenge>;
  pollAzureDeviceLogin(req: PollAzureDeviceLoginRequest): Promise<PollAzureDeviceLoginResponse>;
  discoverCloudResources(req: DiscoverCloudResourcesRequest): Promise<CloudDiscoveryReport>;
}

const DEFAULT_SQL = "SELECT 1 AS id, 'cairn ready' AS status, 9007199254740993 AS big_int;";
const PERSISTED_TABS_KEY = "cairn:workspace_tabs_v1";

const DEFAULT_PORTS: Partial<Record<EngineId, string>> = {
  postgres: "5432",
  cockroach_db: "26257",
  redshift: "5439",
  mysql: "3306",
  maria_db: "3306",
  ti_db: "4000",
  sql_server: "1433",
  oracle: "443",
  click_house: "8123",
  libsql: "443",
  cassandra: "9042",
  snowflake: "443",
  athena: "443",
  mongo_db: "27017",
  elasticsearch: "9200",
  dynamo_db: "443",
  couch_db: "5984",
  cosmos_db: "443",
  firestore: "443",
  redis: "6379",
  valkey: "6379",
  memcached: "11211",
};

const KNOWN_DEFAULT_PORT_VALUES = new Set(Object.values(DEFAULT_PORTS));

/** H3: Clears all transient plaintext secret inputs from in-memory store state. */
const EMPTY_SECRET_PATCH: Partial<SessionState> = {
  password: "",
  tlsClientKeyPem: "",
  sshPassword: "",
  sshPrivateKeyPem: "",
  sshPassphrase: "",
  spannerAccessToken: "",
  redisPassword: "",
  cloudApiToken: "",
  awsSecretAccessKey: "",
  awsSessionToken: "",
  snowflakePrivateKeyPem: "",
  cosmosMasterKey: "",
  gcpServiceAccountJson: "",
  azureClientSecret: "",
};

function buildTargetSummaryRedacted(state: SessionState): string {
  switch (state.engine) {
    case "sqlite":
      return normalizeSqlitePath(state.filePath) || ":memory:";
    case "duck_db":
      return state.endpointUrl.trim()
        ? sanitizeUriPassword(state.endpointUrl.trim())
        : normalizeSqlitePath(state.filePath) || ":memory:";
    case "snowflake":
      return `${state.snowflakeAccount.trim() || state.host.trim() || "account"}${state.database.trim() ? `/${state.database.trim()}` : ""}`;
    case "athena":
      return `athena:${state.awsRegion.trim() || "us-east-1"}${state.athenaWorkgroup.trim() ? `/${state.athenaWorkgroup.trim()}` : ""}`;
    case "oracle":
      return sanitizeUriPassword(state.endpointUrl.trim() || "https://localhost/ords");
    case "cosmos_db":
      return `${sanitizeUriPassword(state.endpointUrl.trim() || "https://account.documents.azure.com")}${state.database.trim() ? `/${state.database.trim()}` : ""}`;
    case "firestore":
      return `${state.firestoreProjectId.trim() || state.gcpProjectId.trim() || "project"}/${state.firestoreDatabase.trim() || "(default)"}`;
    case "cloud_spanner":
      return `${state.spannerProjectId.trim() || "project"}/${state.spannerInstanceId.trim() || "instance"}/${state.spannerDatabaseId.trim() || "db"}`;
    case "big_query":
      return `${state.bigqueryProjectId.trim() || state.spannerProjectId.trim() || "project"}${state.bigqueryDataset.trim() ? `.${state.bigqueryDataset.trim()}` : ""}`;
    case "libsql":
    case "elasticsearch":
    case "couch_db":
      return sanitizeUriPassword(state.endpointUrl.trim() || `${state.host}:${state.port}`);
    case "dynamo_db":
      return state.endpointUrl.trim()
        ? sanitizeUriPassword(state.endpointUrl.trim())
        : `aws:${state.awsRegion.trim() || "us-east-1"}`;
    case "mongo_db":
      return sanitizeUriPassword(state.mongoUri.trim() || "mongodb://127.0.0.1:27017");
    case "redis":
    case "valkey":
      return state.redisTopologyMode === "standalone"
        ? sanitizeUriPassword(state.redisUrl.trim() || "redis://127.0.0.1:6379")
        : sanitizeUriList(state.redisNodes) || `${state.engine} (${state.redisTopologyMode})`;
    case "cassandra":
      return `${state.host.trim() || "127.0.0.1"}:${state.port || "9042"}${state.cassandraKeyspace.trim() ? `/${state.cassandraKeyspace.trim()}` : ""}`;
    case "memcached":
      return `${state.host.trim() || "127.0.0.1"}:${state.port || "11211"}`;
    default:
      return `${state.host.trim() || "127.0.0.1"}:${state.port || DEFAULT_PORTS[state.engine] || ""}${state.database.trim() ? `/${state.database.trim()}` : ""}`;
  }
}

function pushFileSavedToast(message: string, savedPath: string): void {
  useToastStore.getState().pushToast(message, "success", 6000, {
    label: "Copy Path",
    onClick: () => {
      void copyTextWithToast(savedPath, "Copied path", 2000);
    },
  });
}

function extractHostFromUri(rawUri: string): string | null {
  const trimmed = rawUri.trim();
  if (!trimmed) return null;
  try {
    const parsed = new URL(trimmed);
    return parsed.hostname || null;
  } catch {
    // Fallback for multi-host mongodb://a:27017,b:27017/db
    const m = /^[a-zA-Z][a-zA-Z0-9+.-]*:\/\/(?:[^@/\s]+@)?([^:/?\s,]+)/.exec(trimmed);
    return m?.[1] ?? null;
  }
}

function defaultDatabaseForPgEngine(engine: EngineId): string {
  if (engine === "cockroach_db") return "defaultdb";
  if (engine === "redshift") return "dev";
  return "postgres";
}

function buildRedisTopology(current: SessionState): RedisTopologyConfig {
  if (current.redisTopologyMode === "cluster") {
    const nodes = splitNodeList(current.redisNodes).map((u) =>
      applyRedisTlsScheme(
        injectUriCredentials(u, current.redisUsername, current.redisPassword, true),
        current.redisTlsEnabled,
      ),
    );
    return { mode: "cluster", nodes };
  }
  if (current.redisTopologyMode === "sentinel") {
    const sentinels = splitNodeList(current.redisNodes).map((u) =>
      applyRedisTlsScheme(u, current.redisTlsEnabled),
    );
    return {
      mode: "sentinel",
      sentinels,
      service_name: current.redisSentinelServiceName.trim() || "mymaster",
      ...(current.redisUsername.trim() ? { username: current.redisUsername.trim() } : {}),
      ...(current.redisPassword ? { password: current.redisPassword } : {}),
    };
  }
  const url = applyRedisTlsScheme(
    injectUriCredentials(
      current.redisUrl || "redis://127.0.0.1:6379",
      current.redisUsername,
      current.redisPassword,
      true,
    ),
    current.redisTlsEnabled,
  );
  return { mode: "standalone", url };
}

function resolveEsAuthMode(
  current: SessionState,
): "none" | "basic" | "api_key" | "bearer" | undefined {
  if (current.cloudApiToken.trim().length > 0) {
    return "api_key";
  }
  if (current.username.trim().length > 0 || current.password.length > 0) {
    return "basic";
  }
  // When reconnecting a saved profile whose in-memory token was cleared per H3,
  // omit/preserve saved esAuthMode so Rust resolves the OS Keychain ApiToken slot!
  if (current.selectedProfileId) {
    return current.esAuthMode !== "none" ? current.esAuthMode : undefined;
  }
  return "none";
}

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

export const UI_ZOOM_DEFAULT = 100;
export const UI_ZOOM_MIN = 75;
export const UI_ZOOM_MAX = 175;
export const UI_ZOOM_STEP = 10;

export function clampUiZoomPercent(raw: number | undefined | null): number {
  if (typeof raw !== "number" || !Number.isFinite(raw)) {
    return UI_ZOOM_DEFAULT;
  }
  return Math.min(UI_ZOOM_MAX, Math.max(UI_ZOOM_MIN, Math.round(raw)));
}

export function applyUiZoomToDocument(zoomPercent: number, nativeWebviewZoom: boolean): void {
  if (typeof document === "undefined") {
    return;
  }
  const clamped = clampUiZoomPercent(zoomPercent);
  const root = document.documentElement;
  root.dataset.uiZoom = String(clamped);
  // In native Tauri windows, `set_ui_zoom` scales the WebView natively at the OS engine level
  // so we keep root font-size untouched to avoid double-scaling or CodeMirror coordinate drift.
  // In non-Tauri preview/test contexts, apply a clean root percentage fallback.
  if (nativeWebviewZoom) {
    root.style.fontSize = "";
  } else {
    root.style.fontSize = clamped === UI_ZOOM_DEFAULT ? "" : `${clamped}%`;
  }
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

const PREVIEW_SETTINGS_STORAGE_KEY = "cairn.preview.settings.v1";

function readPreviewSettings(): Partial<AppSettings> {
  if (typeof window === "undefined") {
    return {};
  }
  const out: Partial<AppSettings> = {};
  try {
    const storedTheme = window.localStorage.getItem("cairn:theme");
    if (storedTheme === "dark" || storedTheme === "light") {
      out.theme = storedTheme;
    }
    const storedLocale = window.localStorage.getItem("cairn:locale");
    if (storedLocale) {
      out.locale = storedLocale;
    }
    const raw = window.localStorage.getItem(PREVIEW_SETTINGS_STORAGE_KEY);
    if (!raw) {
      return out;
    }
    const parsed = JSON.parse(raw) as Record<string, unknown>;
    if (typeof parsed["air_gapped"] === "boolean") {
      out.air_gapped = parsed["air_gapped"];
    }
    if (parsed["theme"] === "dark" || parsed["theme"] === "light") {
      out.theme = parsed["theme"];
    }
    if (typeof parsed["locale"] === "string") {
      out.locale = parsed["locale"];
    }
    if (typeof parsed["auto_check_updates"] === "boolean") {
      out.auto_check_updates = parsed["auto_check_updates"];
    }
    if (parsed["update_channel"] === "stable" || parsed["update_channel"] === "beta") {
      out.update_channel = parsed["update_channel"];
    }
    if (typeof parsed["update_feed_url"] === "string" || parsed["update_feed_url"] === null) {
      out.update_feed_url = parsed["update_feed_url"];
    }
    if (
      typeof parsed["skipped_update_version"] === "string" ||
      parsed["skipped_update_version"] === null
    ) {
      out.skipped_update_version = parsed["skipped_update_version"];
    }
    return out;
  } catch {
    return out;
  }
}

function writePreviewSettings(settings: AppSettings): void {
  if (typeof window === "undefined") {
    return;
  }
  try {
    window.localStorage.setItem(
      PREVIEW_SETTINGS_STORAGE_KEY,
      JSON.stringify({
        air_gapped: settings.air_gapped,
        theme: settings.theme,
        locale: settings.locale ?? null,
        auto_check_updates: settings.auto_check_updates ?? true,
        update_channel: settings.update_channel ?? "stable",
        update_feed_url: settings.update_feed_url ?? null,
        skipped_update_version: settings.skipped_update_version ?? null,
      }),
    );
  } catch {
    // Ignore storage quota or private-browsing errors
  }
}

export function buildLocalPreviewSecurityPolicy(
  settings: Pick<AppSettings, "air_gapped">,
): EffectiveSecurityPolicy {
  return {
    airGapped: Boolean(settings.air_gapped),
    updaterEnabled: !settings.air_gapped,
    requireSignedVersion: true,
    enforceReadOnlyProduction: false,
    managedByEnterprisePolicy: false,
    telemetryEnabled: false,
  };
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

/**
 * Build strictly non-secret `CloudAuthConfig` matching Rust `cairn_core::CloudAuthConfig`.
 * Secrets (AWS secret/session keys, GCP Service Account JSON, Azure client secrets,
 * Snowflake private key PEM, Cosmos master keys) MUST NEVER appear in this object.
 */
export function buildCloudAuthConfig(state: SessionState): CloudAuthConfig | undefined {
  const clean = (val: string | undefined | null): string | null => {
    const trimmed = (val ?? "").trim();
    return trimmed.length > 0 ? trimmed : null;
  };

  let provider: CloudProvider | null = state.cloudProvider || null;
  let authMode: CloudAuthMode = state.cloudAuthMode || "none";

  if (!provider && authMode !== "none") {
    if (authMode.startsWith("aws_")) provider = "aws";
    else if (authMode.startsWith("gcp_")) provider = "gcp";
    else if (authMode.startsWith("azure_")) provider = "azure";
  }

  // Ensure cloud-native engines retain their non-secret metadata cleanly
  const isAthena = state.engine === "athena";
  const isSnowflake = state.engine === "snowflake";
  const isOracle = state.engine === "oracle";
  const isCosmos = state.engine === "cosmos_db";
  const isFirestore = state.engine === "firestore";

  if (isAthena && !provider) provider = "aws";
  if (isCosmos && state.cosmosAuthMode === "entra_id" && !provider) {
    provider = "azure";
    if (authMode === "none") authMode = "azure_entra_device_code";
  }
  if (isFirestore && !provider && state.firestoreAuthMode !== "bearer") {
    provider = "gcp";
    if (authMode === "none") authMode = "gcp_adc";
  }

  const cfg: CloudAuthConfig = {
    provider,
    auth_mode: authMode,
    aws_profile: provider === "aws" || isAthena ? clean(state.awsProfile) : null,
    aws_region:
      provider === "aws" || isAthena || state.engine === "dynamo_db"
        ? clean(state.awsRegion)
        : null,
    aws_role_arn: provider === "aws" || isAthena ? clean(state.awsRoleArn) : null,
    gcp_project_id:
      provider === "gcp" || isFirestore
        ? clean(state.gcpProjectId || state.firestoreProjectId || state.bigqueryProjectId || state.spannerProjectId)
        : null,
    gcp_cloud_sql_instance: provider === "gcp" ? clean(state.gcpCloudSqlInstance) : null,
    azure_tenant_id: provider === "azure" ? clean(state.azureTenantId) : null,
    azure_client_id: provider === "azure" ? clean(state.azureClientId) : null,
    azure_subscription_id: provider === "azure" ? clean(state.azureSubscriptionId) : null,
    azure_scope: provider === "azure" ? clean(state.azureScope) : null,
    snowflake_account: isSnowflake ? clean(state.snowflakeAccount) : null,
    snowflake_warehouse: isSnowflake ? clean(state.snowflakeWarehouse) : null,
    snowflake_role: isSnowflake ? clean(state.snowflakeRole) : null,
    athena_workgroup: isAthena ? clean(state.athenaWorkgroup) : null,
    athena_output_location: isAthena ? clean(state.athenaOutputLocation) : null,
    athena_catalog: isAthena ? clean(state.athenaCatalog) : null,
    cosmos_database: isCosmos ? clean(state.database) : null,
    firestore_database: isFirestore ? clean(state.firestoreDatabase) : null,
    oracle_ords_schema: isOracle ? clean(state.oracleOrdsSchema) : null,
  };

  const hasAny =
    cfg.provider !== null ||
    cfg.auth_mode !== "none" ||
    Object.entries(cfg).some(([k, v]) => k !== "auth_mode" && v !== null && v !== undefined);

  return hasAny ? cfg : undefined;
}

function buildConnectionConfigFromState(
  state: SessionState,
  clearSecrets?: CredentialKindKey[],
): SaveProfileRequest {
  const profileId = state.selectedProfileId ?? generateUuid();
  const fallbackName = (() => {
    const meta = getEngineMeta(state.engine);
    switch (state.engine) {
      case "sqlite":
        return `SQLite (${state.filePath || ":memory:"})`;
      case "duck_db":
        return `DuckDB (${state.endpointUrl.trim() ? sanitizeUriPassword(state.endpointUrl.trim()) : state.filePath || ":memory:"})`;
      case "snowflake":
        return `Snowflake (${state.snowflakeAccount.trim() || "account"})`;
      case "athena":
        return `Athena (${state.awsRegion.trim() || "us-east-1"}/${state.athenaWorkgroup.trim() || "primary"})`;
      case "oracle":
        return `Oracle (${sanitizeUriPassword(state.endpointUrl.trim() || "ords")})`;
      case "cosmos_db":
        return `Cosmos DB (${state.database.trim() || sanitizeUriPassword(state.endpointUrl.trim()) || "account"})`;
      case "firestore":
        return `Firestore (${state.firestoreProjectId.trim() || state.gcpProjectId.trim() || "project"})`;
      case "cloud_spanner":
        return `Spanner (${state.spannerProjectId}/${state.spannerDatabaseId})`;
      case "big_query":
        return `BigQuery (${state.bigqueryProjectId || state.spannerProjectId || "project"})`;
      case "mongo_db":
        return `MongoDB (${state.mongoDefaultDatabase || state.host})`;
      case "redis":
      case "valkey":
        return `${meta.label} (${state.redisTopologyMode})`;
      case "dynamo_db":
        return `DynamoDB (${state.awsRegion || "us-east-1"})`;
      case "libsql":
      case "elasticsearch":
      case "couch_db":
        return `${meta.shortLabel} (${sanitizeUriPassword(state.endpointUrl.trim() || state.host)})`;
      default:
        return `${meta.shortLabel} (${state.host}:${state.port}${state.database ? `/${state.database}` : ""})`;
    }
  })();

  const name = state.profileName.trim() || fallbackName;
  const uiExtra: Record<string, unknown> = {};
  if (state.profileColorTag) uiExtra["colorTag"] = state.profileColorTag;
  if (state.profileFolder.trim()) uiExtra["folder"] = state.profileFolder.trim();
  if (state.profileFavorite) uiExtra["favorite"] = true;

  const cloudAuth = buildCloudAuthConfig(state);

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
    ...(Object.keys(uiExtra).length > 0 ? { extra_options_json: JSON.stringify(uiExtra) } : {}),
    ...(cloudAuth ? { cloud_auth: cloudAuth } : {}),
  };

  let secretPassword: string | undefined;
  const extraSecrets: Partial<Record<CredentialKindKey, string>> = {};

  switch (state.engine) {
    case "sqlite":
      base.file_path = state.filePath || ":memory:";
      break;
    case "duck_db": {
      const ep = sanitizeUriPassword(state.endpointUrl.trim());
      base.file_path = ep ? null : state.filePath || ":memory:";
      base.host = ep || null;
      base.tls_enabled = ep ? ep.toLowerCase().startsWith("https://") : false;
      if (ep) {
        base.extra_options_json = mergeProfileExtra(base.extra_options_json, {
          endpointUrl: ep,
          ...(base.tls_enabled
            ? {
                tlsAcceptInvalidCerts: state.tlsAcceptInvalidCerts,
                tlsCaCertPem: state.tlsCaCertPem.trim() || null,
              }
            : {}),
        });
      }
      if (state.cloudApiToken.trim()) {
        extraSecrets.api_token = state.cloudApiToken.trim();
      }
      break;
    }
    case "snowflake": {
      const account = state.snowflakeAccount.trim();
      base.host = account || null;
      base.port = 443;
      base.database = state.database.trim() || null;
      base.username = state.username.trim() || null;
      base.tls_enabled = true;
      base.extra_options_json = mergeProfileExtra(base.extra_options_json, {
        snowflakeAccount: account || null,
        snowflakeWarehouse: state.snowflakeWarehouse.trim() || null,
        snowflakeSchema: state.snowflakeSchema.trim() || null,
        snowflakeRole: state.snowflakeRole.trim() || null,
        snowflakeAuthMode: state.snowflakeAuthMode,
      });
      if (state.password) {
        secretPassword = state.password;
      }
      if (state.cloudApiToken.trim()) {
        extraSecrets.api_token = state.cloudApiToken.trim();
      }
      if (state.snowflakePrivateKeyPem.trim()) {
        extraSecrets.snowflake_private_key_pem = state.snowflakePrivateKeyPem.trim();
      }
      break;
    }
    case "athena": {
      base.host = state.endpointUrl.trim() ? sanitizeUriPassword(state.endpointUrl.trim()) : null;
      base.port = 443;
      base.database = state.database.trim() || null;
      base.tls_enabled = true;
      base.extra_options_json = mergeProfileExtra(base.extra_options_json, {
        awsRegion: state.awsRegion.trim() || "us-east-1",
        athenaWorkgroup: state.athenaWorkgroup.trim() || "primary",
        athenaCatalog: state.athenaCatalog.trim() || "AwsDataCatalog",
        athenaOutputLocation: state.athenaOutputLocation.trim() || null,
      });
      break;
    }
    case "oracle": {
      const sanitizedEndpoint = sanitizeUriPassword(state.endpointUrl.trim());
      base.host = sanitizedEndpoint || null;
      base.port = 443;
      base.database = state.oracleOrdsSchema.trim() || null;
      base.username = state.username.trim() || null;
      base.tls_enabled =
        state.tlsEnabled || sanitizedEndpoint.toLowerCase().startsWith("https://");
      base.extra_options_json = mergeProfileExtra(base.extra_options_json, {
        ...(sanitizedEndpoint ? { endpointUrl: sanitizedEndpoint } : {}),
        oracleOrdsSchema: state.oracleOrdsSchema.trim() || null,
        oracleAuthMode: state.oracleAuthMode,
        ...(base.tls_enabled
          ? {
              tlsAcceptInvalidCerts: state.tlsAcceptInvalidCerts,
              tlsCaCertPem: state.tlsCaCertPem.trim() || null,
            }
          : {}),
      });
      if (state.password) {
        secretPassword = state.password;
      }
      if (state.cloudApiToken.trim()) {
        extraSecrets.api_token = state.cloudApiToken.trim();
      }
      break;
    }
    case "cosmos_db": {
      const sanitizedEndpoint = sanitizeUriPassword(state.endpointUrl.trim());
      base.host = sanitizedEndpoint || null;
      base.port = 443;
      base.database = state.database.trim() || null;
      base.tls_enabled = sanitizedEndpoint
        ? !sanitizedEndpoint.toLowerCase().startsWith("http://")
        : true;
      base.extra_options_json = mergeProfileExtra(base.extra_options_json, {
        ...(sanitizedEndpoint ? { endpointUrl: sanitizedEndpoint } : {}),
        cosmosAuthMode: state.cosmosAuthMode,
        ...(base.tls_enabled
          ? {
              tlsAcceptInvalidCerts: state.tlsAcceptInvalidCerts,
              tlsCaCertPem: state.tlsCaCertPem.trim() || null,
            }
          : {}),
      });
      if (state.cosmosMasterKey.trim()) {
        extraSecrets.cosmos_master_key = state.cosmosMasterKey.trim();
      }
      break;
    }
    case "firestore": {
      const projectId = state.firestoreProjectId.trim() || state.gcpProjectId.trim();
      const emulator = state.firestoreEmulatorUrl.trim()
        ? sanitizeUriPassword(state.firestoreEmulatorUrl.trim())
        : null;
      base.host = emulator;
      base.port = 443;
      base.database = `${projectId}/${state.firestoreDatabase.trim() || "(default)"}`;
      base.tls_enabled = emulator ? emulator.toLowerCase().startsWith("https://") : true;
      base.extra_options_json = mergeProfileExtra(base.extra_options_json, {
        firestoreProjectId: projectId || null,
        firestoreDatabase: state.firestoreDatabase.trim() || "(default)",
        ...(emulator ? { firestoreEmulatorUrl: emulator } : {}),
        firestoreAuthMode: state.firestoreAuthMode,
      });
      if (state.cloudApiToken.trim()) {
        extraSecrets.api_token = state.cloudApiToken.trim();
      }
      break;
    }
    case "postgres":
    case "cockroach_db":
    case "redshift":
    case "mysql":
    case "maria_db":
    case "ti_db":
    case "sql_server":
    case "click_house":
    case "cassandra": {
      base.host = state.host.trim() || null;
      base.port = parseOptionalInt(state.port) ?? null;
      base.database =
        state.engine === "cassandra"
          ? state.cassandraKeyspace.trim() || state.database.trim() || null
          : state.database.trim() || null;
      base.username = state.username.trim() || null;
      base.tls_enabled = state.tlsEnabled;
      base.ssh_enabled = state.sshEnabled;
      if (state.sshEnabled) {
        const sshPin = {
          sshHost: state.sshHost.trim(),
          sshPort: parseOptionalInt(state.sshPort) ?? 22,
          sshUsername: state.sshUsername.trim(),
          sshTrustOnFirstUse: state.sshTrustOnFirstUse,
        };
        base.file_path = JSON.stringify(sshPin);
        base.extra_options_json = mergeProfileExtra(base.extra_options_json, sshPin);
      }
      if (state.tlsEnabled) {
        base.extra_options_json = mergeProfileExtra(base.extra_options_json, {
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
        base.extra_options_json = mergeProfileExtra(base.extra_options_json, {
          readTimestampRfc3339: state.spannerReadTimestamp.trim(),
        });
      }
      if (state.spannerAccessToken.trim()) {
        extraSecrets.cloud_credential = state.spannerAccessToken.trim();
      }
      break;
    }
    case "big_query": {
      const bqEndpoint = (state.bigqueryEndpointUrl.trim() || state.endpointUrl.trim());
      const bqProject = state.bigqueryProjectId.trim() || state.spannerProjectId.trim();
      base.host = bqEndpoint ? sanitizeUriPassword(bqEndpoint) : null;
      base.database = `${bqProject}${state.bigqueryDataset.trim() ? `/${state.bigqueryDataset.trim()}` : ""}`;
      base.tls_enabled = bqEndpoint ? !bqEndpoint.toLowerCase().startsWith("http://") : true;
      base.extra_options_json = mergeProfileExtra(base.extra_options_json, {
        ...(state.bigqueryLocation.trim() ? { location: state.bigqueryLocation.trim() } : {}),
        ...(bqEndpoint ? { endpointUrl: sanitizeUriPassword(bqEndpoint) } : {}),
        ...(base.tls_enabled
          ? {
              tlsAcceptInvalidCerts: state.tlsAcceptInvalidCerts,
              tlsCaCertPem: state.tlsCaCertPem.trim() || null,
            }
          : {}),
      });
      if (state.cloudApiToken.trim()) {
        extraSecrets.cloud_credential = state.cloudApiToken.trim();
      }
      break;
    }
    case "libsql":
    case "elasticsearch":
    case "couch_db": {
      const sanitizedEndpoint = sanitizeUriPassword(state.endpointUrl.trim());
      base.host = sanitizedEndpoint || null;
      base.database = state.database.trim() || null;
      base.username = state.username.trim() || null;
      base.tls_enabled =
        state.tlsEnabled || sanitizedEndpoint.toLowerCase().startsWith("https://");
      const inferredEsAuth: "none" | "basic" | "api_key" | "bearer" =
        state.cloudApiToken.trim().length > 0
          ? "api_key"
          : state.username.trim().length > 0 || state.password.length > 0
            ? "basic"
            : state.esAuthMode;
      base.extra_options_json = mergeProfileExtra(base.extra_options_json, {
        ...(sanitizedEndpoint ? { endpointUrl: sanitizedEndpoint } : {}),
        ...(state.engine === "elasticsearch" ? { esAuthMode: inferredEsAuth } : {}),
        ...(base.tls_enabled
          ? {
              tlsAcceptInvalidCerts: state.tlsAcceptInvalidCerts,
              tlsCaCertPem: state.tlsCaCertPem.trim() || null,
              tlsClientCertPem: state.tlsClientCertPem.trim() || null,
            }
          : {}),
      });
      if (state.password) {
        secretPassword = state.password;
      }
      if (state.cloudApiToken.trim()) {
        extraSecrets.api_token = state.cloudApiToken.trim();
      }
      break;
    }
    case "dynamo_db": {
      const sanitizedEndpoint = state.endpointUrl.trim()
        ? sanitizeUriPassword(state.endpointUrl.trim())
        : null;
      base.host = sanitizedEndpoint;
      base.database = state.awsRegion.trim() || "us-east-1";
      base.username = state.awsAccessKeyId.trim() || null;
      // Derive TLS flag from endpoint scheme so DynamoDB Local (`http://localhost:8000`) is never locked out.
      base.tls_enabled = sanitizedEndpoint
        ? !sanitizedEndpoint.toLowerCase().startsWith("http://")
        : true;
      if (base.tls_enabled) {
        base.extra_options_json = mergeProfileExtra(base.extra_options_json, {
          tlsAcceptInvalidCerts: state.tlsAcceptInvalidCerts,
          tlsCaCertPem: state.tlsCaCertPem.trim() || null,
        });
      }
      // Align Keychain secret slots with Rust `build_dynamodb_driver` (`commands.rs:6583-6614`):
      // CloudCredential = secret_access_key, ApiToken = session_token.
      if (state.awsSecretAccessKey.trim()) {
        extraSecrets.cloud_credential = state.awsSecretAccessKey.trim();
      }
      if (state.awsSessionToken.trim()) {
        extraSecrets.api_token = state.awsSessionToken.trim();
      }
      break;
    }
    case "mongo_db": {
      const sanitizedUri = sanitizeUriPassword(state.mongoUri.trim());
      const parsedHost = extractHostFromUri(sanitizedUri);
      base.host = parsedHost ?? (state.host.trim() || null);
      base.port = parseOptionalInt(state.port) ?? 27017;
      base.database = state.mongoDefaultDatabase.trim() || null;
      base.username = state.username.trim() || null;
      base.tls_enabled =
        state.mongoTlsEnabled || sanitizedUri.toLowerCase().startsWith("mongodb+srv://");
      base.file_path = JSON.stringify({
        uri: sanitizedUri,
        preferSecondaryRead: state.mongoPreferSecondaryRead,
        defaultMaxTimeMs: parseOptionalInt(state.mongoMaxTimeMs) ?? null,
      });
      base.extra_options_json = mergeProfileExtra(base.extra_options_json, {
        connectionUri: sanitizedUri,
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
    case "memcached": {
      base.host = state.host.trim() || "127.0.0.1";
      base.port = parseOptionalInt(state.port) ?? 11211;
      base.tls_enabled = state.tlsEnabled;
      if (state.tlsEnabled) {
        base.extra_options_json = mergeProfileExtra(base.extra_options_json, {
          tlsAcceptInvalidCerts: state.tlsAcceptInvalidCerts,
          tlsCaCertPem: state.tlsCaCertPem.trim() || null,
        });
      }
      break;
    }
  }

  // Cloud IAM transient secrets ALWAYS go strictly into dedicated OS Keychain slots (never cloud_auth!)
  if (state.awsAccessKeyId.trim()) {
    extraSecrets.aws_access_key_id = state.awsAccessKeyId.trim();
  }
  if (state.awsSecretAccessKey.trim()) {
    extraSecrets.aws_secret_access_key = state.awsSecretAccessKey.trim();
  }
  if (state.awsSessionToken.trim()) {
    extraSecrets.aws_session_token = state.awsSessionToken.trim();
  }
  if (state.gcpServiceAccountJson.trim()) {
    extraSecrets.gcp_service_account_json = state.gcpServiceAccountJson.trim();
  }
  if (state.azureClientSecret.trim()) {
    extraSecrets.azure_client_secret = state.azureClientSecret.trim();
  }

  return {
    profile: base,
    ...(secretPassword ? { password: secretPassword } : {}),
    ...(Object.keys(extraSecrets).length > 0 ? { secrets: extraSecrets } : {}),
    ...(clearSecrets && clearSecrets.length > 0 ? { clearSecrets } : {}),
  };
}

function defaultParadigmForEngine(engine: EngineId): ActiveParadigm {
  return engineToParadigm(engine);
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
    ...(rs.isStreaming !== undefined ? { is_streaming: rs.isStreaming } : {}),
    ...(rs.streamError !== undefined ? { stream_error: rs.streamError } : {}),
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
    ...(meta.is_streaming !== undefined ? { isStreaming: meta.is_streaming } : {}),
    ...(meta.stream_error !== undefined ? { streamError: meta.stream_error } : {}),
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
    activeSchema: null,
    isConnecting: false,
    isExecuting: false,
    isLoadingPage: false,
    isRefreshingSchema: false,
    activeRequestId: null,
    workspaceMode: "query",
    sqlViewMode: "editor",
    sqlExecutionMode: "full_script",
    txMode: "auto",
    inManualTx: false,
    activeTable: null,
    tableInfo: null,
    isLoadingTableInfo: false,
    fkNavHistory: [],
    pinnedResults: [],
    resultSnapshots: [],
    sql,
    sqlDirty: false,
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
    activeSchema: state.activeSchema,
    isConnecting: state.isConnecting,
    isExecuting: state.isExecuting,
    isLoadingPage: state.isLoadingPage,
    isRefreshingSchema: state.isRefreshingSchema,
    activeRequestId: state.activeRequestId,
    workspaceMode: state.workspaceMode,
    sqlViewMode: state.sqlViewMode,
    sqlExecutionMode: state.sqlExecutionMode,
    txMode: state.txMode,
    inManualTx: state.inManualTx,
    activeTable: state.activeTable,
    tableInfo: state.tableInfo,
    isLoadingTableInfo: state.isLoadingTableInfo,
    fkNavHistory: state.fkNavHistory,
    pinnedResults: state.pinnedResults,
    resultSnapshots: state.resultSnapshots,
    sql: state.sql,
    sqlDirty: Boolean(existing?.sqlDirty),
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
    activeSchema: tab.activeSchema,
    isConnecting: tab.isConnecting,
    isExecuting: tab.isExecuting,
    isLoadingPage: tab.isLoadingPage,
    isRefreshingSchema: tab.isRefreshingSchema,
    activeRequestId: tab.activeRequestId,
    workspaceMode: tab.workspaceMode,
    sqlViewMode: tab.sqlViewMode,
    sqlExecutionMode: tab.sqlExecutionMode,
    txMode: tab.txMode,
    inManualTx: tab.inManualTx,
    activeTable: tab.activeTable,
    tableInfo: tab.tableInfo,
    isLoadingTableInfo: tab.isLoadingTableInfo,
    fkNavHistory: tab.fkNavHistory,
    pinnedResults: tab.pinnedResults,
    resultSnapshots: tab.resultSnapshots,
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
    // Security (H3): redact embedded SQL secrets/URIs before storing tab drafts in localStorage.
    const payload = {
      activeTabId,
      tabs: tabs.slice(0, 20).map((t) => ({
        id: t.id,
        title: t.title,
        paradigm: t.paradigm,
        sql: redactSqlForClientStorage(t.sql).slice(0, 16_000),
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

function touchLruPage(order: number[], pageIndex: number): number[] {
  if (order[order.length - 1] === pageIndex) {
    return order;
  }
  const next = order.filter((idx) => idx !== pageIndex);
  next.push(pageIndex);
  return next;
}

function countTabCachedRows(tab: WorkspaceTab): number {
  const seen = new Set<DecodedArrowPage>();
  let total = 0;
  if (tab.pageData) {
    seen.add(tab.pageData);
    total += tab.pageData.rows.length;
  }
  for (const page of Object.values(tab.pageCache)) {
    if (!seen.has(page)) {
      seen.add(page);
      total += page.rows.length;
    }
  }
  return total;
}

/**
 * Aggressively trim decoded Arrow row caches on inactive background tabs:
 * 1. Evict multi-page `pageCache` buffers from background tabs that have a live local Arrow IPC spill file.
 * 2. If total cached grid rows across all tabs still exceed `maxTotalRows`, evict `pageData` from
 *    background tabs with a live Arrow spill file (transparently re-fetched on `switchTab`).
 */
export function evictBackgroundTabCaches(
  tabs: WorkspaceTab[],
  activeTabId: string,
  maxTotalRows = MAX_TOTAL_CACHED_GRID_ROWS,
): WorkspaceTab[] {
  let changed = false;
  const trimmed = tabs.map((t) => {
    if (t.id === activeTabId) {
      return t;
    }
    const canRefetch = Boolean(t.resultMeta?.is_result_set && t.resultMeta?.session_id);
    if (canRefetch && (t.pageCacheOrder.length > 0 || Object.keys(t.pageCache).length > 0)) {
      changed = true;
      return {
        ...t,
        pageCache: {},
        pageCacheOrder: [],
      };
    }
    return t;
  });

  let totalRows = trimmed.reduce((sum, t) => sum + countTabCachedRows(t), 0);
  if (totalRows <= maxTotalRows) {
    return changed ? trimmed : tabs;
  }

  const finalTabs = trimmed.map((t) => {
    if (totalRows <= maxTotalRows || t.id === activeTabId) {
      return t;
    }
    const canRefetch = Boolean(t.resultMeta?.is_result_set && t.resultMeta?.session_id);
    if (canRefetch && t.pageData) {
      totalRows -= t.pageData.rows.length;
      changed = true;
      return {
        ...t,
        pageData: null,
        pageCache: {},
        pageCacheOrder: [],
      };
    }
    return t;
  });

  return changed ? finalTabs : tabs;
}

function stripLeadingSqlComments(sql: string): string {
  let s = sql.trimStart();
  let progressed = true;
  while (progressed) {
    progressed = false;
    if (s.startsWith("--")) {
      const nl = s.indexOf("\n");
      s = nl === -1 ? "" : s.slice(nl + 1).trimStart();
      progressed = true;
    } else if (s.startsWith("/*")) {
      const end = s.indexOf("*/");
      s = end === -1 ? "" : s.slice(end + 2).trimStart();
      progressed = true;
    }
  }
  return s;
}

function classifyLeadingTxStatement(sql: string): "begin" | "commit" | "rollback" | null {
  const s = stripLeadingSqlComments(sql);
  if (/^(?:BEGIN(?:\s+(?:TRANSACTION|TRAN|WORK|DEFERRED|IMMEDIATE|EXCLUSIVE))?|START\s+TRANSACTION)\b/i.test(s)) {
    return "begin";
  }
  if (/^COMMIT(?:\s+(?:TRANSACTION|TRAN|WORK))?\b/i.test(s)) {
    return "commit";
  }
  if (/^ROLLBACK(?:\s+(?:TRANSACTION|TRAN|WORK))?\b/i.test(s)) {
    return "rollback";
  }
  return null;
}

function isStandaloneTxControl(sql: string): "begin" | "commit" | "rollback" | null {
  const s = stripLeadingSqlComments(sql).replace(/;\s*$/, "").trim();
  if (/^(?:BEGIN(?:\s+(?:TRANSACTION|TRAN|WORK|DEFERRED|IMMEDIATE|EXCLUSIVE))?|START\s+TRANSACTION)$/i.test(s)) {
    return "begin";
  }
  if (/^COMMIT(?:\s+(?:TRANSACTION|TRAN|WORK))?$/i.test(s)) {
    return "commit";
  }
  if (/^ROLLBACK(?:\s+(?:TRANSACTION|TRAN|WORK))?$/i.test(s)) {
    return "rollback";
  }
  return null;
}

/**
 * Build a strictly alternating `[user, assistant, ...]` conversation history payload for
 * Anthropic / Bedrock / OpenAI / Gemini providers:
 * - Excludes failed turns (`failed === true`) and any trailing unanswered `user` turn.
 * - Guarantees no consecutive identical roles and always starts with `user` and ends with `assistant`
 *   so appending the next user prompt never triggers consecutive-role HTTP 400 errors.
 */
export function buildAlternatingAiHistory(
  entries: readonly AiChatEntry[],
  maxMessages = 12,
): AiChatMessage[] {
  const alternating: AiChatMessage[] = [];
  for (const entry of entries) {
    if (entry.failed) {
      continue;
    }
    const content = entry.content.trim();
    if (!content) {
      continue;
    }
    const lastRole = alternating[alternating.length - 1]?.role;
    if (entry.role === "user") {
      if (lastRole === "user") {
        // Replace an earlier unanswered user turn rather than emitting consecutive user messages
        alternating[alternating.length - 1] = { role: "user", content };
      } else {
        alternating.push({ role: "user", content });
      }
    } else if (entry.role === "assistant") {
      // Only accept an assistant turn that pairs with a preceding user turn
      if (lastRole === "user") {
        alternating.push({ role: "assistant", content });
      }
    }
  }

  // Drop any trailing unanswered user turn before appending the new user prompt
  while (alternating.length > 0 && alternating[alternating.length - 1]?.role === "user") {
    alternating.pop();
  }

  const limit = Math.max(0, maxMessages);
  const sliced = limit > 0 ? alternating.slice(-limit) : [];
  // Ensure sliced window begins with `user` (required by Anthropic / Bedrock / Gemini)
  while (sliced.length > 0 && sliced[0]?.role !== "user") {
    sliced.shift();
  }
  return sliced;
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
  const streamPollTimers = new Map<string, ReturnType<typeof setTimeout>>();
  let tabPersistTimer: ReturnType<typeof setTimeout> | null = null;
  // Use native IPC inside live Tauri desktop webviews or when tests inject a mock client;
  // fall back to localStorage preview state cleanly when running dist in a plain browser.
  const canInvokeNativeIpc = (): boolean => ipc !== tauriIpcClient || isTauriRuntime();

  const stopStreamPoll = (tabId: string) => {
    const existing = streamPollTimers.get(tabId);
    if (existing !== undefined) {
      clearTimeout(existing);
      streamPollTimers.delete(tabId);
    }
  };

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
            sqlDirty: _sd,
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

    const appendActivity = (entry: Omit<ActivityLogEntry, "id" | "timestampMs">) => {
      const nextEntry: ActivityLogEntry = {
        ...entry,
        id: `act-${Date.now()}-${Math.random().toString(16).slice(2, 8)}`,
        timestampMs: Date.now(),
        summary: redactSqlForClientStorage(entry.summary).slice(0, 240),
        ...(entry.rawSql !== undefined
          ? {
              rawSql: redactSqlForClientStorage(entry.rawSql).slice(
                0,
                MAX_ACTIVITY_RAW_SQL_CHARS,
              ),
            }
          : {}),
        ...(entry.detail !== undefined
          ? { detail: redactSqlForClientStorage(entry.detail).slice(0, 1000) }
          : {}),
      };
      set((state) => ({
        activityConsole: [...state.activityConsole.slice(-(MAX_ACTIVITY_CONSOLE_ENTRIES - 1)), nextEntry],
      }));
    };

    return {
      tabs: [initialTab],
      activeTabId: initialTab.id,

      engine: "sqlite",
      activeParadigm: "relational",
      filePath: ":memory:",
      environment: "development",
      readOnly: false,

      profileFolder: "",
      profileColorTag: "terracotta",
      profileFavorite: false,
      host: "127.0.0.1",
      port: "5432",
      database: "",
      username: "",
      password: "",
      endpointUrl: "",
      cloudApiToken: "",
      awsRegion: "us-east-1",
      awsAccessKeyId: "",
      awsSecretAccessKey: "",
      awsSessionToken: "",
      bigqueryProjectId: "",
      bigqueryDataset: "",
      bigqueryLocation: "",
      bigqueryEndpointUrl: "",
      esAuthMode: "none",
      cassandraKeyspace: "",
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

      snowflakeAccount: "",
      snowflakeWarehouse: "",
      snowflakeSchema: "PUBLIC",
      snowflakeRole: "",
      snowflakeAuthMode: "token",
      snowflakePrivateKeyPem: "",
      athenaWorkgroup: "primary",
      athenaCatalog: "AwsDataCatalog",
      athenaOutputLocation: "",
      oracleOrdsSchema: "",
      oracleAuthMode: "basic",
      cosmosAuthMode: "master_key",
      cosmosMasterKey: "",
      firestoreProjectId: "",
      firestoreDatabase: "(default)",
      firestoreEmulatorUrl: "",
      firestoreAuthMode: "gcp_adc",

      cloudProvider: "",
      cloudAuthMode: "none",
      awsProfile: "",
      awsRoleArn: "",
      gcpProjectId: "",
      gcpCloudSqlInstance: "",
      gcpServiceAccountJson: "",
      azureTenantId: "",
      azureClientId: "",
      azureSubscriptionId: "",
      azureScope: "",
      azureClientSecret: "",
      azureSessionTokenId: "",

      profiles: [],
      selectedProfileId: null,
      profileName: "",
      appSettings: {
        air_gapped: false,
        default_page_size: DEFAULT_PAGE_SIZE,
        theme: "dark",
        ui_zoom_percent: UI_ZOOM_DEFAULT,
        auto_check_updates: true,
        update_channel: "stable",
        update_feed_url: null,
        skipped_update_version: null,
      },
      appSettingsLoaded: false,
      securityPolicy: null,
      updateCheckStatus: null,
      updateBannerDismissed: false,
      updateInstallState: "idle",
      updateProgress: null,
      updateInstallError: null,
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
      activityConsole: [],

      connection: null,
      connectedMeta: null,
      schema: null,
      databases: [],
      activeDatabase: null,
      activeSchema: null,
      workspaceMode: "query",
      sqlViewMode: "editor",
      sqlExecutionMode: "full_script",
      txMode: "auto",
      inManualTx: false,
      activeTable: null,
      tableInfo: null,
      isLoadingTableInfo: false,
      fkNavHistory: [],
      pinnedResults: [],
      resultSnapshots: [],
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

      dbObjectsByConnection: {},
      dbObjectsLoadingByConnection: {},
      activeSessions: [],
      activeSessionsWarnings: [],
      isLoadingActiveSessions: false,
      activeSessionsError: null,
      liveTemplates: listLiveTemplates(),
      savedWorkspaces: listSavedWorkspaces(),

      aiDrawerOpen: false,
      aiDrawerMode: "assistant",
      aiDraftPrompt: "",
      aiConfig: null,
      aiMessagesByTab: {},
      aiLoading: false,
      aiError: null,
      aiAutoRunReadOnly: false,
      aiIncludeSchema: true,
      aiRequireSchemaApproval: true,
      aiSchemaApprovedForSession: false,
      aiAlwaysAllowReadOnlyExec: false,
      aiTestResult: null,
      aiTestingConnection: false,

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

        const updatedTabs = evictBackgroundTabCaches(
          state.tabs
            .map((t) => (t.id === state.activeTabId ? savedCurrent : t))
            .concat(newTab),
          newTab.id,
        );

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
        stopStreamPoll(tabId);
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

        // Prune closed tab sequence entries so tabOpSeqs never grows unboundedly
        for (const key of Array.from(tabOpSeqs.keys())) {
          if (key.startsWith(`${tabId}:`)) {
            tabOpSeqs.delete(key);
          }
        }

        // Prune closed tab AI conversation history & unshared DB object metadata so closed tabs never leak memory
        const nextAiMessagesByTab = { ...fresh.aiMessagesByTab };
        delete nextAiMessagesByTab[tabId];
        clearLocalHistory(tabId);

        const nextDbObjectsByConnection = { ...fresh.dbObjectsByConnection };
        const nextDbObjectsLoading = { ...fresh.dbObjectsLoadingByConnection };
        if (
          closingConnId &&
          !remaining.some((t) => t.connection?.connectionId === closingConnId)
        ) {
          delete nextDbObjectsByConnection[closingConnId];
          delete nextDbObjectsLoading[closingConnId];
        }

        if (fresh.activeTabId === tabId) {
          const nextActive = remaining[Math.max(0, closedIdx - 1)] ?? remaining[0];
          if (nextActive) {
            const trimmedRemaining = evictBackgroundTabCaches(remaining, nextActive.id);
            const hydratedNext =
              trimmedRemaining.find((t) => t.id === nextActive.id) ?? nextActive;
            useStagingStore.getState().loadSnapshot(hydratedNext.staging);
            set({
              tabs: trimmedRemaining,
              aiMessagesByTab: nextAiMessagesByTab,
              dbObjectsByConnection: nextDbObjectsByConnection,
              dbObjectsLoadingByConnection: nextDbObjectsLoading,
              ...hydrateStateFromTab(hydratedNext),
            });
            persistTabsLayoutSafe(trimmedRemaining, hydratedNext.id);
            if (
              !hydratedNext.pageData &&
              hydratedNext.resultMeta?.is_result_set &&
              hydratedNext.resultMeta?.session_id
            ) {
              void get().loadPage(hydratedNext.pageOffset);
            }
            return;
          }
        }

        set({
          tabs: remaining,
          aiMessagesByTab: nextAiMessagesByTab,
          dbObjectsByConnection: nextDbObjectsByConnection,
          dbObjectsLoadingByConnection: nextDbObjectsLoading,
        });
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
        const updatedTabs = evictBackgroundTabCaches([...syncedTabs, copy], copy.id);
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
        const updatedTabs = evictBackgroundTabCaches(
          state.tabs.map((t) => (t.id === state.activeTabId ? savedCurrent : t)),
          target.id,
        );
        const hydratedTarget = updatedTabs.find((t) => t.id === target.id) ?? target;
        useStagingStore.getState().loadSnapshot(hydratedTarget.staging);
        set({
          tabs: updatedTabs,
          ...hydrateStateFromTab(hydratedTarget),
        });
        persistTabsLayoutSafe(updatedTabs, hydratedTarget.id);
        // Transparently re-fetch page from local Arrow IPC file if evicted while in background
        if (
          !hydratedTarget.pageData &&
          hydratedTarget.resultMeta?.is_result_set &&
          hydratedTarget.resultMeta?.session_id
        ) {
          void get().loadPage(hydratedTarget.pageOffset);
        }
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
        // Security (H3): clear in-memory secret inputs when switching engines
        set({ ...EMPTY_SECRET_PATCH, engine, port: nextPort });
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
          ...(prev.sql !== sql ? { pendingConfirmation: null, sqlDirty: true } : {}),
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

      setWorkspaceMode(workspaceMode) {
        applyTabPatch(get().activeTabId, { workspaceMode });
      },

      setSqlViewMode(sqlViewMode) {
        applyTabPatch(get().activeTabId, { sqlViewMode });
      },

      setSqlExecutionMode(sqlExecutionMode) {
        applyTabPatch(get().activeTabId, { sqlExecutionMode });
      },

      async setTxMode(txMode, onOpenTx = "rollback") {
        const originTabId = get().activeTabId;
        const tab = getTabById(originTabId);
        if (!tab) return;
        if (txMode === "manual") {
          if (tab.connection) {
            const beginSql = getBeginTransactionSql(tab.connection.engine);
            if (!beginSql) {
              useToastStore
                .getState()
                .pushToast("Manual transactions are not supported for this engine", "warning");
              applyTabPatch(originTabId, { txMode: "auto", inManualTx: false });
              return;
            }
            applyTabPatch(originTabId, { txMode: "manual" });
            if (!tab.inManualTx) {
              const res = await get().executeSqlText(beginSql, {
                tabIdOverride: originTabId,
                skipAutoBeginTx: true,
              });
              if (res.ok) {
                applyTabPatch(originTabId, { inManualTx: true });
              }
            }
            return;
          }
          applyTabPatch(originTabId, { txMode: "manual", inManualTx: false });
          return;
        }
        // Switching Manual -> Auto: cleanly close any open transaction instead of stranding it
        if (tab.connection && tab.inManualTx) {
          const closeSql = onOpenTx === "commit" ? "COMMIT;" : "ROLLBACK;";
          const res = await get().executeSqlText(closeSql, {
            tabIdOverride: originTabId,
            skipAutoBeginTx: true,
          });
          if (!res.ok) {
            return;
          }
          applyTabPatch(originTabId, { txMode: "auto", inManualTx: false });
          useToastStore
            .getState()
            .pushToast(
              onOpenTx === "commit"
                ? "Transaction committed; switched to Auto-commit"
                : "Open transaction rolled back; switched to Auto-commit",
              "info",
            );
          return;
        }
        applyTabPatch(originTabId, { txMode: "auto", inManualTx: false });
      },

      async commitManualTx() {
        const originTabId = get().activeTabId;
        const tab = getTabById(originTabId);
        if (!tab?.connection) return false;
        const res = await get().executeSqlText("COMMIT;", {
          tabIdOverride: originTabId,
          skipAutoBeginTx: true,
        });
        if (res.ok) {
          applyTabPatch(originTabId, { inManualTx: false });
          useToastStore
            .getState()
            .pushToast(
              tab.txMode === "manual"
                ? "Transaction committed — next query will start a new transaction"
                : "Transaction committed",
              "success",
            );
          return true;
        }
        return false;
      },

      async rollbackManualTx() {
        const originTabId = get().activeTabId;
        const tab = getTabById(originTabId);
        if (!tab?.connection) return false;
        const res = await get().executeSqlText("ROLLBACK;", {
          tabIdOverride: originTabId,
          skipAutoBeginTx: true,
        });
        if (res.ok) {
          applyTabPatch(originTabId, { inManualTx: false });
          useToastStore
            .getState()
            .pushToast(
              tab.txMode === "manual"
                ? "Transaction rolled back — next query will start a new transaction"
                : "Transaction rolled back",
              "info",
            );
          return true;
        }
        return false;
      },

      async switchSchema(schemaName) {
        const originTabId = get().activeTabId;
        const trimmed = schemaName.trim();
        if (!trimmed) return false;
        const tab = getTabById(originTabId);
        applyTabPatch(originTabId, { activeSchema: trimmed });
        const conn = tab?.connection;
        if (!conn) return true;
        const quoted = quoteSqlIdentifier(trimmed, conn.engine, get().spannerDialect);
        if (
          conn.engine === "postgres" ||
          conn.engine === "cockroach_db" ||
          conn.engine === "redshift"
        ) {
          await get().executeSqlText(`SET search_path TO ${quoted};`, {
            tabIdOverride: originTabId,
          });
        } else if (
          conn.engine === "mysql" ||
          conn.engine === "maria_db" ||
          conn.engine === "ti_db"
        ) {
          await get().executeSqlText(`USE ${quoted};`, { tabIdOverride: originTabId });
        }
        useToastStore.getState().pushToast(`Active schema: ${trimmed}`, "info");
        return true;
      },

      setActiveTable(activeTable) {
        applyTabPatch(get().activeTabId, { activeTable, tableInfo: null });
      },

      async openTable(namespace, tableName, mode = "content") {
        const originTabId = get().activeTabId;
        const tab = getTabById(originTabId);
        const targetEngine = tab?.connection?.engine ?? get().engine;
        const qualified =
          namespace && namespace !== "main" && namespace !== "public"
            ? `${namespace}.${tableName}`
            : tableName;

        applyTabPatch(originTabId, {
          activeTable: { namespace, name: tableName },
          workspaceMode: mode,
          tableInfo: null,
        });

        if (mode === "info") {
          await get().loadTableInfo(namespace, tableName);
          return;
        }
        if (mode === "content") {
          const previewSql = buildSelectLimitSql({
            engine: targetEngine,
            tableName: qualified,
            spannerDialect: get().spannerDialect,
            limit: 200,
          });
          await get().executeSqlText(previewSql, {
            updateEditor: true,
            tabIdOverride: originTabId,
          });
        }
      },

      async loadTableInfo(namespace, tableName) {
        const originTabId = get().activeTabId;
        const tab = getTabById(originTabId);
        const conn = tab?.connection;
        if (!conn) return null;
        const targetConnId = conn.connectionId;
        applyTabPatch(originTabId, { isLoadingTableInfo: true });
        try {
          if (ipc.getTableInfo) {
            const info = await ipc.getTableInfo({
              connectionId: targetConnId,
              namespace,
              table: tableName,
            });
            const live = getTabById(originTabId);
            if (!live?.connection || live.connection.connectionId !== targetConnId) {
              return null;
            }
            applyTabPatch(originTabId, { tableInfo: info, isLoadingTableInfo: false });
            return info;
          }
          // Fallback summary using DDL + cached schema
          const ddl = await get().getTableDdl(namespace ?? undefined, tableName);
          const fallbackInfo: TableInfoSummary = {
            namespace,
            tableName,
            tableType: "table",
            engineName: getEngineMeta(conn.engine).label,
            ddl,
          };
          applyTabPatch(originTabId, { tableInfo: fallbackInfo, isLoadingTableInfo: false });
          return fallbackInfo;
        } catch (err) {
          applyTabPatch(originTabId, {
            isLoadingTableInfo: false,
            errorMessage: formatError(err),
          });
          return null;
        }
      },

      pushFkHistory(entry) {
        const originTabId = get().activeTabId;
        const tab = getTabById(originTabId);
        const prev = tab?.fkNavHistory ?? [];
        const next = [...prev.slice(-(MAX_FK_HISTORY - 1)), entry];
        applyTabPatch(originTabId, { fkNavHistory: next });
      },

      async popFkHistory() {
        const originTabId = get().activeTabId;
        const tab = getTabById(originTabId);
        const history = tab?.fkNavHistory ?? [];
        if (history.length === 0) return;
        const last = history[history.length - 1];
        const remaining = history.slice(0, -1);
        const restoredMeta = last ? findTableMeta(tab?.schema, last.tableName) : null;
        applyTabPatch(originTabId, {
          fkNavHistory: remaining,
          ...(last
            ? {
                activeTable: restoredMeta
                  ? { namespace: restoredMeta.namespace || null, name: restoredMeta.table.name }
                  : { namespace: null, name: last.tableName },
                tableInfo: null,
              }
            : {}),
        });
        if (last) {
          useStagingStore.getState().setTableName(last.tableName);
          await get().executeSqlText(last.sql, {
            updateEditor: true,
            tabIdOverride: originTabId,
          });
        }
      },

      pinCurrentResult(label) {
        const originTabId = get().activeTabId;
        const tab = getTabById(originTabId);
        if (!tab?.pageData) return;
        const existing = tab.pinnedResults;
        const cappedRows = tab.pageData.rows.slice(0, MAX_PINNED_ROWS);
        const truncated = tab.pageData.rows.length > MAX_PINNED_ROWS;
        const snapshot: PinnedResultSnapshot = {
          id: `pin-${Date.now()}-${Math.random().toString(16).slice(2, 6)}`,
          label: label?.trim() || `Pinned #${existing.length + 1}`,
          sqlPreview: redactSqlForClientStorage(tab.sql.trim()).slice(0, 80),
          capturedAtMs: Date.now(),
          pageData: {
            columns: tab.pageData.columns,
            rows: cappedRows,
            rowCount: cappedRows.length,
          },
          totalRows: tab.resultMeta?.total_rows ?? cappedRows.length,
          truncated,
        };
        const next = [...existing.slice(-(MAX_PINNED_RESULTS_PER_TAB - 1)), snapshot];
        applyTabPatch(originTabId, { pinnedResults: next });
        useToastStore
          .getState()
          .pushToast(
            truncated
              ? `Pinned first ${MAX_PINNED_ROWS.toLocaleString()} rows as "${snapshot.label}"`
              : `Pinned result as "${snapshot.label}"`,
            "info",
          );
      },

      unpinResult(id) {
        const originTabId = get().activeTabId;
        const tab = getTabById(originTabId);
        if (!tab) return;
        applyTabPatch(originTabId, {
          pinnedResults: tab.pinnedResults.filter((p) => p.id !== id),
        });
      },

      renameResultSnapshot(id, nextLabel) {
        const trimmed = nextLabel.trim();
        if (!trimmed) return;
        const originTabId = get().activeTabId;
        const tab = getTabById(originTabId);
        if (!tab) return;
        applyTabPatch(originTabId, {
          resultSnapshots: tab.resultSnapshots.map((s) =>
            s.id === id ? { ...s, label: trimmed.slice(0, 64) } : s,
          ),
        });
      },

      removeResultSnapshot(id) {
        const originTabId = get().activeTabId;
        const tab = getTabById(originTabId);
        if (!tab) return;
        applyTabPatch(originTabId, {
          resultSnapshots: tab.resultSnapshots.filter((s) => s.id !== id),
        });
      },

      clearActivityConsole() {
        set({ activityConsole: [] });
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
        const engineMeta = getEngineMeta(current.engine);
        const isSqlNetwork =
          current.engine === "postgres" ||
          current.engine === "cockroach_db" ||
          current.engine === "redshift" ||
          current.engine === "mysql" ||
          current.engine === "maria_db" ||
          current.engine === "ti_db" ||
          current.engine === "sql_server" ||
          current.engine === "click_house" ||
          current.engine === "cassandra";
        const isKvEngine = current.engine === "redis" || current.engine === "valkey";
        const targetSummaryRedacted = buildTargetSummaryRedacted(current);
        const connectedMeta: ConnectedSecurityMeta = {
          engine: current.engine,
          tls:
            (isSqlNetwork && current.tlsEnabled) ||
            (current.engine === "mongo_db" && current.mongoTlsEnabled) ||
            (isKvEngine && current.redisTlsEnabled) ||
            ((current.engine === "libsql" ||
              current.engine === "elasticsearch" ||
              current.engine === "couch_db") &&
              current.tlsEnabled) ||
            current.engine === "big_query" ||
            current.engine === "dynamo_db" ||
            current.engine === "snowflake" ||
            current.engine === "athena" ||
            (current.engine === "oracle" &&
              (current.tlsEnabled || current.endpointUrl.toLowerCase().startsWith("https://"))) ||
            (current.engine === "cosmos_db" &&
              !current.endpointUrl.toLowerCase().startsWith("http://")) ||
            (current.engine === "firestore" &&
              !current.firestoreEmulatorUrl.toLowerCase().startsWith("http://")),
          ssh: isSqlNetwork && current.sshEnabled,
          profileId: current.selectedProfileId,
          connectionName:
            current.profileName.trim() || `${engineMeta.shortLabel} · ${targetSummaryRedacted}`,
          targetSummaryRedacted,
          colorTag: current.profileColorTag,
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
          const cloudAuth = buildCloudAuthConfig(current);
          const sharedCloudSecrets = {
            ...(current.awsAccessKeyId.trim()
              ? { awsAccessKeyId: current.awsAccessKeyId.trim() }
              : {}),
            ...(current.awsSecretAccessKey.trim()
              ? { awsSecretAccessKey: current.awsSecretAccessKey.trim() }
              : {}),
            ...(current.awsSessionToken.trim()
              ? { awsSessionToken: current.awsSessionToken.trim() }
              : {}),
            ...(current.gcpServiceAccountJson.trim()
              ? { gcpServiceAccountJson: current.gcpServiceAccountJson.trim() }
              : {}),
            ...(current.azureClientSecret.trim()
              ? { azureClientSecret: current.azureClientSecret.trim() }
              : {}),
            ...(current.azureSessionTokenId.trim()
              ? { azureSessionTokenId: current.azureSessionTokenId.trim() }
              : {}),
          };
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
            case "duck_db": {
              if (!ipc.connectDuckdb) {
                throw new Error("DuckDB IPC client is not available.");
              }
              const tls = buildTlsConfig(current);
              const ep = current.endpointUrl.trim();
              const req: ConnectDuckdbRequest = {
                ...(current.selectedProfileId ? { profileId: current.selectedProfileId } : {}),
                ...(ep
                  ? { endpointUrl: ep }
                  : { filePath: normalizeSqlitePath(current.filePath) || ":memory:" }),
                ...(current.cloudApiToken.trim() ? { authToken: current.cloudApiToken.trim() } : {}),
                environment: current.environment,
                readOnly: effectiveReadOnly,
                ...(tls ? { tls } : {}),
              };
              resp = await ipc.connectDuckdb(req);
              break;
            }
            case "snowflake": {
              if (!ipc.connectSnowflake) {
                throw new Error("Snowflake IPC client is not available.");
              }
              const tls = buildTlsConfig(current);
              const req: ConnectSnowflakeRequest = {
                ...(current.selectedProfileId ? { profileId: current.selectedProfileId } : {}),
                account: current.snowflakeAccount.trim(),
                ...(current.snowflakeWarehouse.trim()
                  ? { warehouse: current.snowflakeWarehouse.trim() }
                  : {}),
                ...(current.database.trim() ? { database: current.database.trim() } : {}),
                ...(current.snowflakeSchema.trim() ? { schema: current.snowflakeSchema.trim() } : {}),
                ...(current.snowflakeRole.trim() ? { role: current.snowflakeRole.trim() } : {}),
                ...(current.username.trim() ? { username: current.username.trim() } : {}),
                ...(current.password ? { password: current.password } : {}),
                ...(current.cloudApiToken.trim() ? { authToken: current.cloudApiToken.trim() } : {}),
                ...(current.snowflakePrivateKeyPem.trim()
                  ? { privateKeyPem: current.snowflakePrivateKeyPem.trim() }
                  : {}),
                ...(cloudAuth ? { cloudAuth } : {}),
                environment: current.environment,
                readOnly: effectiveReadOnly,
                ...(tls ? { tls } : {}),
              };
              resp = await ipc.connectSnowflake(req);
              break;
            }
            case "athena": {
              if (!ipc.connectAthena) {
                throw new Error("Amazon Athena IPC client is not available.");
              }
              const tls = buildTlsConfig(current);
              const req: ConnectAthenaRequest = {
                ...(current.selectedProfileId ? { profileId: current.selectedProfileId } : {}),
                region: current.awsRegion.trim() || "us-east-1",
                ...(current.athenaWorkgroup.trim()
                  ? { workgroup: current.athenaWorkgroup.trim() }
                  : {}),
                ...(current.athenaCatalog.trim() ? { catalog: current.athenaCatalog.trim() } : {}),
                ...(current.database.trim() ? { database: current.database.trim() } : {}),
                ...(current.athenaOutputLocation.trim()
                  ? { outputLocation: current.athenaOutputLocation.trim() }
                  : {}),
                ...(current.awsProfile.trim() ? { awsProfile: current.awsProfile.trim() } : {}),
                ...(current.awsAccessKeyId.trim()
                  ? { accessKeyId: current.awsAccessKeyId.trim() }
                  : {}),
                ...(current.awsSecretAccessKey.trim()
                  ? { secretAccessKey: current.awsSecretAccessKey.trim() }
                  : {}),
                ...(current.awsSessionToken.trim()
                  ? { sessionToken: current.awsSessionToken.trim() }
                  : {}),
                ...(current.endpointUrl.trim() ? { endpointUrl: current.endpointUrl.trim() } : {}),
                ...(cloudAuth ? { cloudAuth } : {}),
                environment: current.environment,
                readOnly: effectiveReadOnly,
                ...(tls ? { tls } : {}),
              };
              resp = await ipc.connectAthena(req);
              break;
            }
            case "oracle": {
              if (!ipc.connectOracle) {
                throw new Error("Oracle ORDS IPC client is not available.");
              }
              const tls = buildTlsConfig(current);
              const req: ConnectOracleRequest = {
                ...(current.selectedProfileId ? { profileId: current.selectedProfileId } : {}),
                endpointUrl: current.endpointUrl.trim() || "https://127.0.0.1/ords",
                ...(current.oracleOrdsSchema.trim()
                  ? { schema: current.oracleOrdsSchema.trim() }
                  : {}),
                authMode: current.oracleAuthMode,
                ...(current.username.trim() ? { username: current.username.trim() } : {}),
                ...(current.password ? { password: current.password } : {}),
                ...(current.cloudApiToken.trim()
                  ? { bearerToken: current.cloudApiToken.trim() }
                  : {}),
                ...(cloudAuth ? { cloudAuth } : {}),
                environment: current.environment,
                readOnly: effectiveReadOnly,
                ...(tls ? { tls } : {}),
              };
              resp = await ipc.connectOracle(req);
              break;
            }
            case "cosmos_db": {
              if (!ipc.connectCosmosdb) {
                throw new Error("Azure Cosmos DB IPC client is not available.");
              }
              const tls = buildTlsConfig(current);
              const req: ConnectCosmosdbRequest = {
                ...(current.selectedProfileId ? { profileId: current.selectedProfileId } : {}),
                endpointUrl: current.endpointUrl.trim(),
                database: current.database.trim(),
                authMode: current.cosmosAuthMode,
                ...(current.cosmosMasterKey.trim()
                  ? { masterKey: current.cosmosMasterKey.trim() }
                  : {}),
                ...(current.cloudApiToken.trim()
                  ? { accessToken: current.cloudApiToken.trim() }
                  : {}),
                ...(current.azureClientSecret.trim()
                  ? { azureClientSecret: current.azureClientSecret.trim() }
                  : {}),
                ...(current.azureSessionTokenId.trim()
                  ? { azureSessionTokenId: current.azureSessionTokenId.trim() }
                  : {}),
                ...(cloudAuth ? { cloudAuth } : {}),
                environment: current.environment,
                readOnly: effectiveReadOnly,
                ...(tls ? { tls } : {}),
              };
              resp = await ipc.connectCosmosdb(req);
              break;
            }
            case "firestore": {
              if (!ipc.connectFirestore) {
                throw new Error("Cloud Firestore IPC client is not available.");
              }
              const tls = buildTlsConfig(current);
              const req: ConnectFirestoreRequest = {
                ...(current.selectedProfileId ? { profileId: current.selectedProfileId } : {}),
                projectId: current.firestoreProjectId.trim() || current.gcpProjectId.trim(),
                databaseId: current.firestoreDatabase.trim() || "(default)",
                ...(current.firestoreEmulatorUrl.trim()
                  ? { emulatorUrl: current.firestoreEmulatorUrl.trim() }
                  : {}),
                authMode: current.firestoreAuthMode,
                ...(current.cloudApiToken.trim()
                  ? { accessToken: current.cloudApiToken.trim() }
                  : {}),
                ...(current.gcpServiceAccountJson.trim()
                  ? { serviceAccountJson: current.gcpServiceAccountJson.trim() }
                  : {}),
                ...(cloudAuth ? { cloudAuth } : {}),
                environment: current.environment,
                readOnly: effectiveReadOnly,
                ...(tls ? { tls } : {}),
              };
              resp = await ipc.connectFirestore(req);
              break;
            }
            case "postgres":
            case "cockroach_db":
            case "redshift": {
              if (!ipc.connectPostgres) {
                throw new Error(`${engineMeta.label} IPC client is not available.`);
              }
              const tls = buildTlsConfig(current);
              const ssh = buildSshConfig(current);
              const port = parseOptionalInt(current.port);
              const req: ConnectPostgresRequest = {
                ...(current.selectedProfileId ? { profileId: current.selectedProfileId } : {}),
                ...(current.engine !== "postgres" ? { engine: current.engine } : {}),
                host: current.host.trim() || "127.0.0.1",
                ...(port !== undefined ? { port } : {}),
                database: current.database.trim() || defaultDatabaseForPgEngine(current.engine),
                username: current.username.trim(),
                ...(current.password ? { password: current.password } : {}),
                environment: current.environment,
                readOnly: effectiveReadOnly,
                ...(tls ? { tls } : {}),
                ...(ssh ? { ssh } : {}),
                ...(cloudAuth ? { cloudAuth, ...sharedCloudSecrets } : {}),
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
                ...(cloudAuth ? { cloudAuth, ...sharedCloudSecrets } : {}),
              };
              resp = await ipc.connectMysql(req);
              break;
            }
            case "sql_server": {
              if (!ipc.connectSqlServer) {
                throw new Error("SQL Server IPC client is not available.");
              }
              const tls = buildTlsConfig(current);
              const ssh = buildSshConfig(current);
              const port = parseOptionalInt(current.port);
              const req: ConnectSqlServerRequest = {
                ...(current.selectedProfileId ? { profileId: current.selectedProfileId } : {}),
                host: current.host.trim() || "127.0.0.1",
                ...(port !== undefined ? { port } : {}),
                ...(current.database.trim() ? { database: current.database.trim() } : {}),
                username: current.username.trim(),
                ...(current.password ? { password: current.password } : {}),
                environment: current.environment,
                readOnly: effectiveReadOnly,
                ...(tls ? { tls } : {}),
                ...(ssh ? { ssh } : {}),
                ...(cloudAuth ? { cloudAuth, ...sharedCloudSecrets } : {}),
              };
              resp = await ipc.connectSqlServer(req);
              break;
            }
            case "click_house": {
              if (!ipc.connectClickhouse) {
                throw new Error("ClickHouse IPC client is not available.");
              }
              const tls = buildTlsConfig(current);
              const ssh = buildSshConfig(current);
              const port = parseOptionalInt(current.port);
              const req: ConnectClickhouseRequest = {
                ...(current.selectedProfileId ? { profileId: current.selectedProfileId } : {}),
                host: current.host.trim() || "127.0.0.1",
                ...(port !== undefined ? { port } : {}),
                ...(current.database.trim() ? { database: current.database.trim() } : {}),
                ...(current.username.trim() ? { username: current.username.trim() } : {}),
                ...(current.password ? { password: current.password } : {}),
                environment: current.environment,
                readOnly: effectiveReadOnly,
                ...(tls ? { tls } : {}),
                ...(ssh ? { ssh } : {}),
              };
              resp = await ipc.connectClickhouse(req);
              break;
            }
            case "big_query": {
              if (!ipc.connectBigquery) {
                throw new Error("BigQuery IPC client is not available.");
              }
              const tls = buildTlsConfig(current);
              const bqProject = current.bigqueryProjectId.trim() || current.spannerProjectId.trim();
              const bqEndpoint = current.bigqueryEndpointUrl.trim() || current.endpointUrl.trim();
              const req: ConnectBigqueryRequest = {
                ...(current.selectedProfileId ? { profileId: current.selectedProfileId } : {}),
                projectId: bqProject,
                ...(current.bigqueryDataset.trim() ? { dataset: current.bigqueryDataset.trim() } : {}),
                ...(current.bigqueryLocation.trim()
                  ? { location: current.bigqueryLocation.trim() }
                  : {}),
                ...(bqEndpoint ? { endpointUrl: bqEndpoint } : {}),
                ...(current.cloudApiToken.trim() ? { accessToken: current.cloudApiToken.trim() } : {}),
                ...(cloudAuth ? { cloudAuth } : {}),
                ...(current.gcpServiceAccountJson.trim()
                  ? { gcpServiceAccountJson: current.gcpServiceAccountJson.trim() }
                  : {}),
                environment: current.environment,
                readOnly: effectiveReadOnly,
                ...(tls ? { tls } : {}),
              };
              resp = await ipc.connectBigquery(req);
              break;
            }
            case "libsql": {
              if (!ipc.connectLibsql) {
                throw new Error("LibSQL / Turso IPC client is not available.");
              }
              const tls = buildTlsConfig(current);
              const req: ConnectLibsqlRequest = {
                ...(current.selectedProfileId ? { profileId: current.selectedProfileId } : {}),
                url: current.endpointUrl.trim() || "http://127.0.0.1:8080",
                ...(current.cloudApiToken.trim() ? { authToken: current.cloudApiToken.trim() } : {}),
                environment: current.environment,
                readOnly: effectiveReadOnly,
                ...(tls ? { tls } : {}),
              };
              resp = await ipc.connectLibsql(req);
              break;
            }
            case "cassandra": {
              if (!ipc.connectCassandra) {
                throw new Error("Cassandra / ScyllaDB IPC client is not available.");
              }
              const tls = buildTlsConfig(current);
              const ssh = buildSshConfig(current);
              const port = parseOptionalInt(current.port);
              const req: ConnectCassandraRequest = {
                ...(current.selectedProfileId ? { profileId: current.selectedProfileId } : {}),
                host: current.host.trim() || "127.0.0.1",
                ...(port !== undefined ? { port } : {}),
                ...(current.cassandraKeyspace.trim() || current.database.trim()
                  ? { keyspace: current.cassandraKeyspace.trim() || current.database.trim() }
                  : {}),
                ...(current.username.trim() ? { username: current.username.trim() } : {}),
                ...(current.password ? { password: current.password } : {}),
                environment: current.environment,
                readOnly: effectiveReadOnly,
                ...(tls ? { tls } : {}),
                ...(ssh ? { ssh } : {}),
              };
              resp = await ipc.connectCassandra(req);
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
                ...(cloudAuth ? { cloudAuth } : {}),
                ...(current.gcpServiceAccountJson.trim()
                  ? { gcpServiceAccountJson: current.gcpServiceAccountJson.trim() }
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
            case "elasticsearch": {
              if (!ipc.connectElasticsearch) {
                throw new Error("Elasticsearch / OpenSearch IPC client is not available.");
              }
              const tls = buildTlsConfig(current);
              const authMode = resolveEsAuthMode(current);
              const hasApiKey = current.cloudApiToken.trim().length > 0;
              const req: ConnectElasticsearchRequest = {
                ...(current.selectedProfileId ? { profileId: current.selectedProfileId } : {}),
                endpointUrl: current.endpointUrl.trim() || "http://127.0.0.1:9200",
                ...(authMode !== undefined ? { authMode } : {}),
                ...(current.username.trim() ? { username: current.username.trim() } : {}),
                ...(current.password ? { password: current.password } : {}),
                ...(hasApiKey ? { apiKey: current.cloudApiToken.trim() } : {}),
                environment: current.environment,
                readOnly: effectiveReadOnly,
                ...(tls ? { tls } : {}),
              };
              resp = await ipc.connectElasticsearch(req);
              break;
            }
            case "dynamo_db": {
              if (!ipc.connectDynamodb) {
                throw new Error("DynamoDB IPC client is not available.");
              }
              const tls = buildTlsConfig(current);
              const req: ConnectDynamodbRequest = {
                ...(current.selectedProfileId ? { profileId: current.selectedProfileId } : {}),
                region: current.awsRegion.trim() || "us-east-1",
                accessKeyId: current.awsAccessKeyId.trim(),
                ...(current.endpointUrl.trim() ? { endpointUrl: current.endpointUrl.trim() } : {}),
                ...(current.awsSecretAccessKey.trim()
                  ? { secretAccessKey: current.awsSecretAccessKey.trim() }
                  : {}),
                ...(current.awsSessionToken.trim()
                  ? { sessionToken: current.awsSessionToken.trim() }
                  : {}),
                ...(cloudAuth ? { cloudAuth } : {}),
                environment: current.environment,
                readOnly: effectiveReadOnly,
                ...(tls ? { tls } : {}),
              };
              resp = await ipc.connectDynamodb(req);
              break;
            }
            case "couch_db": {
              if (!ipc.connectCouchdb) {
                throw new Error("CouchDB IPC client is not available.");
              }
              const tls = buildTlsConfig(current);
              const req: ConnectCouchdbRequest = {
                ...(current.selectedProfileId ? { profileId: current.selectedProfileId } : {}),
                endpointUrl: current.endpointUrl.trim() || "http://127.0.0.1:5984",
                ...(current.database.trim() ? { defaultDatabase: current.database.trim() } : {}),
                ...(current.username.trim() ? { username: current.username.trim() } : {}),
                ...(current.password ? { password: current.password } : {}),
                environment: current.environment,
                readOnly: effectiveReadOnly,
                ...(tls ? { tls } : {}),
              };
              resp = await ipc.connectCouchdb(req);
              break;
            }
            case "redis":
            case "valkey": {
              if (!ipc.connectRedis) {
                throw new Error("Redis/Valkey IPC client is not available.");
              }
              const topology = buildRedisTopology(current);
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
            case "memcached": {
              if (!ipc.connectMemcached) {
                throw new Error("Memcached IPC client is not available.");
              }
              const port = parseOptionalInt(current.port);
              const tls = buildTlsConfig(current);
              const req: ConnectMemcachedRequest = {
                ...(current.selectedProfileId ? { profileId: current.selectedProfileId } : {}),
                host: current.host.trim() || "127.0.0.1",
                ...(port !== undefined ? { port } : {}),
                environment: current.environment,
                readOnly: effectiveReadOnly,
                ...(tls ? { tls } : {}),
              };
              resp = await ipc.connectMemcached(req);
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
                  : current.engine === "cassandra"
                    ? current.cassandraKeyspace.trim() || current.database.trim() || null
                    : current.database.trim() || null;

          // Security (H3): clear plaintext transient secret fields after successful handshake
          applyTabPatch(
            originTabId,
            {
              connection: resp,
              connectedMeta,
              paradigm: targetParadigm,
              activeDatabase: initialDb,
              isConnecting: false,
            },
            {
              ...EMPTY_SECRET_PATCH,
              ...(get().activeTabId === originTabId
                ? { readOnly: resp.readOnly, environment: resp.environment }
                : {}),
            },
          );

          appendActivity({
            tabId: originTabId,
            engine: resp.engine,
            category: "connection",
            status: "ok",
            summary: `Connected to ${connectedMeta.connectionName ?? resp.engine}`,
            elapsedMs: resp.health.latency_ms,
          });

          // P0 #3: Always pass originTabId so post-connect hydration NEVER contaminates another active tab
          if (targetParadigm === "document") {
            await get().refreshCollections(undefined, originTabId);
          } else if (targetParadigm === "key_value") {
            await get().scanKvKeys(0, undefined, originTabId);
          } else {
            await get().refreshSchema(false, originTabId);
          }
          void get().refreshDatabases(originTabId);
        } catch (err) {
          if (getTabSeq(originTabId, "connect") !== opSeq) return;
          const msg = formatError(err);
          applyTabPatch(originTabId, {
            isConnecting: false,
            errorMessage: msg,
          });
          appendActivity({
            tabId: originTabId,
            engine: current.engine,
            category: "connection",
            status: "error",
            summary: `Connection failed (${engineMeta.shortLabel})`,
            detail: msg,
          });
        }
      },

      async connectInNewTab(profile) {
        if (profile) {
          get().selectProfile(profile);
        }
        const cur = get();
        const paradigm = defaultParadigmForEngine(cur.engine);
        const title = cur.profileName.trim() || getEngineMeta(cur.engine).shortLabel;
        get().addTab(paradigm, title);
        await get().connect();
      },

      async testConnection() {
        const current = get();
        if (!ipc.testConnection) {
          useToastStore.getState().pushToast("Test connection IPC is unavailable.", "warning");
          return null;
        }
        try {
          const port = parseOptionalInt(current.port);
          const tls = buildTlsConfig(current);
          const ssh = buildSshConfig(current);
          const effectiveReadOnly =
            current.readOnly || isReadOnlyForcedByPolicy(current.environment, current.securityPolicy);

          // Build internally tagged request matching Rust `TestConnectionRequest` (#146)
          const cloudAuth = buildCloudAuthConfig(current);
          const baseCommon: Record<string, unknown> = {
            engine: current.engine,
            ...(current.selectedProfileId ? { profileId: current.selectedProfileId } : {}),
            environment: current.environment,
            readOnly: effectiveReadOnly,
            ...(cloudAuth ? { cloudAuth } : {}),
          };

          let reqPayload: Record<string, unknown> = { ...baseCommon };
          switch (current.engine) {
            case "sqlite":
              reqPayload = {
                ...baseCommon,
                filePath: normalizeSqlitePath(current.filePath) || ":memory:",
              };
              break;
            case "duck_db":
              reqPayload = {
                ...baseCommon,
                ...(current.endpointUrl.trim()
                  ? { endpointUrl: current.endpointUrl.trim() }
                  : { filePath: normalizeSqlitePath(current.filePath) || ":memory:" }),
                ...(current.cloudApiToken.trim() ? { authToken: current.cloudApiToken.trim() } : {}),
                ...(tls ? { tls } : {}),
              };
              break;
            case "snowflake":
              reqPayload = {
                ...baseCommon,
                account: current.snowflakeAccount.trim(),
                ...(current.snowflakeWarehouse.trim()
                  ? { warehouse: current.snowflakeWarehouse.trim() }
                  : {}),
                ...(current.database.trim() ? { database: current.database.trim() } : {}),
                ...(current.snowflakeSchema.trim() ? { schema: current.snowflakeSchema.trim() } : {}),
                ...(current.snowflakeRole.trim() ? { role: current.snowflakeRole.trim() } : {}),
                ...(current.username.trim() ? { username: current.username.trim() } : {}),
                ...(current.password ? { password: current.password } : {}),
                ...(current.cloudApiToken.trim() ? { authToken: current.cloudApiToken.trim() } : {}),
                ...(current.snowflakePrivateKeyPem.trim()
                  ? { privateKeyPem: current.snowflakePrivateKeyPem.trim() }
                  : {}),
                ...(tls ? { tls } : {}),
              };
              break;
            case "athena":
              reqPayload = {
                ...baseCommon,
                region: current.awsRegion.trim() || "us-east-1",
                ...(current.athenaWorkgroup.trim()
                  ? { workgroup: current.athenaWorkgroup.trim() }
                  : {}),
                ...(current.athenaCatalog.trim() ? { catalog: current.athenaCatalog.trim() } : {}),
                ...(current.database.trim() ? { database: current.database.trim() } : {}),
                ...(current.athenaOutputLocation.trim()
                  ? { outputLocation: current.athenaOutputLocation.trim() }
                  : {}),
                ...(current.awsProfile.trim() ? { awsProfile: current.awsProfile.trim() } : {}),
                ...(current.awsAccessKeyId.trim()
                  ? { accessKeyId: current.awsAccessKeyId.trim() }
                  : {}),
                ...(current.awsSecretAccessKey.trim()
                  ? { secretAccessKey: current.awsSecretAccessKey.trim() }
                  : {}),
                ...(current.awsSessionToken.trim()
                  ? { sessionToken: current.awsSessionToken.trim() }
                  : {}),
                ...(tls ? { tls } : {}),
              };
              break;
            case "oracle":
              reqPayload = {
                ...baseCommon,
                endpointUrl: current.endpointUrl.trim() || "https://127.0.0.1/ords",
                ...(current.oracleOrdsSchema.trim()
                  ? { schema: current.oracleOrdsSchema.trim() }
                  : {}),
                authMode: current.oracleAuthMode,
                ...(current.username.trim() ? { username: current.username.trim() } : {}),
                ...(current.password ? { password: current.password } : {}),
                ...(current.cloudApiToken.trim()
                  ? { bearerToken: current.cloudApiToken.trim() }
                  : {}),
                ...(tls ? { tls } : {}),
              };
              break;
            case "cosmos_db":
              reqPayload = {
                ...baseCommon,
                endpointUrl: current.endpointUrl.trim(),
                database: current.database.trim(),
                authMode: current.cosmosAuthMode,
                ...(current.cosmosMasterKey.trim()
                  ? { masterKey: current.cosmosMasterKey.trim() }
                  : {}),
                ...(current.cloudApiToken.trim()
                  ? { accessToken: current.cloudApiToken.trim() }
                  : {}),
                ...(tls ? { tls } : {}),
              };
              break;
            case "firestore":
              reqPayload = {
                ...baseCommon,
                projectId: current.firestoreProjectId.trim() || current.gcpProjectId.trim(),
                databaseId: current.firestoreDatabase.trim() || "(default)",
                ...(current.firestoreEmulatorUrl.trim()
                  ? { emulatorUrl: current.firestoreEmulatorUrl.trim() }
                  : {}),
                authMode: current.firestoreAuthMode,
                ...(current.cloudApiToken.trim()
                  ? { accessToken: current.cloudApiToken.trim() }
                  : {}),
                ...(current.gcpServiceAccountJson.trim()
                  ? { serviceAccountJson: current.gcpServiceAccountJson.trim() }
                  : {}),
                ...(tls ? { tls } : {}),
              };
              break;
            case "postgres":
            case "cockroach_db":
            case "redshift":
              reqPayload = {
                ...baseCommon,
                host: current.host.trim() || "127.0.0.1",
                ...(port !== undefined ? { port } : {}),
                database: current.database.trim() || defaultDatabaseForPgEngine(current.engine),
                username: current.username.trim(),
                ...(current.password ? { password: current.password } : {}),
                ...(tls ? { tls } : {}),
                ...(ssh ? { ssh } : {}),
              };
              break;
            case "mysql":
            case "maria_db":
            case "ti_db":
            case "sql_server":
              reqPayload = {
                ...baseCommon,
                host: current.host.trim() || "127.0.0.1",
                ...(port !== undefined ? { port } : {}),
                ...(current.database.trim() ? { database: current.database.trim() } : {}),
                username: current.username.trim(),
                ...(current.password ? { password: current.password } : {}),
                ...(tls ? { tls } : {}),
                ...(ssh ? { ssh } : {}),
              };
              break;
            case "click_house":
              reqPayload = {
                ...baseCommon,
                host: current.host.trim() || "127.0.0.1",
                ...(port !== undefined ? { port } : {}),
                ...(current.database.trim() ? { database: current.database.trim() } : {}),
                ...(current.username.trim() ? { username: current.username.trim() } : {}),
                ...(current.password ? { password: current.password } : {}),
                ...(tls ? { tls } : {}),
                ...(ssh ? { ssh } : {}),
              };
              break;
            case "big_query": {
              const bqProject = current.bigqueryProjectId.trim() || current.spannerProjectId.trim();
              const bqEndpoint = current.bigqueryEndpointUrl.trim() || current.endpointUrl.trim();
              reqPayload = {
                ...baseCommon,
                projectId: bqProject,
                ...(current.bigqueryDataset.trim() ? { dataset: current.bigqueryDataset.trim() } : {}),
                ...(current.bigqueryLocation.trim()
                  ? { location: current.bigqueryLocation.trim() }
                  : {}),
                ...(bqEndpoint ? { endpointUrl: bqEndpoint } : {}),
                ...(current.cloudApiToken.trim()
                  ? { accessToken: current.cloudApiToken.trim() }
                  : {}),
                ...(tls ? { tls } : {}),
              };
              break;
            }
            case "libsql":
              reqPayload = {
                ...baseCommon,
                url: current.endpointUrl.trim() || "http://127.0.0.1:8080",
                ...(current.cloudApiToken.trim() ? { authToken: current.cloudApiToken.trim() } : {}),
                ...(tls ? { tls } : {}),
              };
              break;
            case "cassandra":
              reqPayload = {
                ...baseCommon,
                host: current.host.trim() || "127.0.0.1",
                ...(port !== undefined ? { port } : {}),
                ...(current.cassandraKeyspace.trim() || current.database.trim()
                  ? { keyspace: current.cassandraKeyspace.trim() || current.database.trim() }
                  : {}),
                ...(current.username.trim() ? { username: current.username.trim() } : {}),
                ...(current.password ? { password: current.password } : {}),
                ...(tls ? { tls } : {}),
                ...(ssh ? { ssh } : {}),
              };
              break;
            case "cloud_spanner":
              reqPayload = {
                ...baseCommon,
                projectId: current.spannerProjectId.trim(),
                instanceId: current.spannerInstanceId.trim(),
                databaseId: current.spannerDatabaseId.trim(),
                dialect: current.spannerDialect,
                ...(current.spannerEmulatorHost.trim()
                  ? { emulatorHost: current.spannerEmulatorHost.trim() }
                  : {}),
                ...(current.spannerAccessToken.trim()
                  ? { accessToken: current.spannerAccessToken.trim() }
                  : {}),
              };
              break;
            case "mongo_db":
              reqPayload = {
                ...baseCommon,
                connectionUri: injectUriCredentials(
                  current.mongoUri || "mongodb://127.0.0.1:27017",
                  current.username,
                  current.password,
                  false,
                ),
                defaultDatabase: current.mongoDefaultDatabase.trim() || "admin",
                ...(current.mongoTlsEnabled ? { tlsEnabled: true } : {}),
              };
              break;
            case "elasticsearch": {
              const authMode = resolveEsAuthMode(current);
              const hasKey = current.cloudApiToken.trim().length > 0;
              reqPayload = {
                ...baseCommon,
                endpointUrl: current.endpointUrl.trim() || "http://127.0.0.1:9200",
                ...(authMode !== undefined ? { authMode } : {}),
                ...(current.username.trim() ? { username: current.username.trim() } : {}),
                ...(current.password ? { password: current.password } : {}),
                ...(hasKey ? { apiKey: current.cloudApiToken.trim() } : {}),
                ...(tls ? { tls } : {}),
              };
              break;
            }
            case "dynamo_db":
              reqPayload = {
                ...baseCommon,
                region: current.awsRegion.trim() || "us-east-1",
                accessKeyId: current.awsAccessKeyId.trim(),
                ...(current.awsSecretAccessKey.trim()
                  ? { secretAccessKey: current.awsSecretAccessKey.trim() }
                  : {}),
                ...(current.awsSessionToken.trim()
                  ? { sessionToken: current.awsSessionToken.trim() }
                  : {}),
                ...(current.endpointUrl.trim() ? { endpointUrl: current.endpointUrl.trim() } : {}),
                ...(tls ? { tls } : {}),
              };
              break;
            case "couch_db":
              reqPayload = {
                ...baseCommon,
                endpointUrl: current.endpointUrl.trim() || "http://127.0.0.1:5984",
                ...(current.database.trim() ? { defaultDatabase: current.database.trim() } : {}),
                ...(current.username.trim() ? { username: current.username.trim() } : {}),
                ...(current.password ? { password: current.password } : {}),
                ...(tls ? { tls } : {}),
              };
              break;
            case "redis":
            case "valkey":
              reqPayload = {
                ...baseCommon,
                topology: buildRedisTopology(current),
              };
              break;
            case "memcached":
              reqPayload = {
                ...baseCommon,
                host: current.host.trim() || "127.0.0.1",
                ...(port !== undefined ? { port } : {}),
                ...(tls ? { tls } : {}),
              };
              break;
          }

          const res = await ipc.testConnection(reqPayload as TestConnectionRequest);
          const health: HealthStatus = {
            ok: res.ok,
            latency_ms: res.latencyMs,
            server_version: res.serverVersion,
            detail: res.message,
          };
          if (res.ok) {
            useToastStore
              .getState()
              .pushToast(
                `Connection OK (${health.latency_ms}ms${health.server_version ? ` · ${health.server_version}` : ""})`,
                "success",
              );
            appendActivity({
              tabId: current.activeTabId,
              engine: current.engine,
              category: "connection",
              status: "ok",
              summary: `Connection test OK (${getEngineMeta(current.engine).shortLabel})`,
              elapsedMs: health.latency_ms,
            });
          } else {
            const failMsg = res.message || "Connection test failed";
            useToastStore.getState().pushToast(`Connection test failed: ${failMsg}`, "error");
            appendActivity({
              tabId: current.activeTabId,
              engine: current.engine,
              category: "connection",
              status: "error",
              summary: `Connection test failed (${getEngineMeta(current.engine).shortLabel})`,
              detail: failMsg,
              elapsedMs: health.latency_ms,
            });
          }
          return health;
        } catch (err) {
          const msg = formatError(err);
          useToastStore.getState().pushToast(`Connection test failed: ${msg}`, "error");
          appendActivity({
            tabId: current.activeTabId,
            engine: current.engine,
            category: "connection",
            status: "error",
            summary: `Connection test failed (${getEngineMeta(current.engine).shortLabel})`,
            detail: msg,
          });
          return {
            ok: false,
            latency_ms: 0,
            server_version: null,
            detail: msg,
          };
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
              connectedMeta: {
                tls: false,
                ssh: false,
                engine: "sqlite",
                connectionName: "Demo SQLite",
                targetSummaryRedacted: resp.demoPath,
                colorTag: "sage",
              },
              paradigm: "relational",
              workspaceMode: "query",
              activeTable: { namespace: "main", name: "orders" },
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
          await get().executeQuery(false, originTabId);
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
        if (!ipc.getSqlitePathHints || !canInvokeNativeIpc()) {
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
        await get().closeResultSession(originTabId);
        await get().closeNdjsonSession(originTabId);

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

        const freshBeforeClear = get();
        const nextAiMessagesByTab = { ...freshBeforeClear.aiMessagesByTab };
        delete nextAiMessagesByTab[originTabId];
        clearLocalHistory(originTabId);

        const nextDbObjects = { ...freshBeforeClear.dbObjectsByConnection };
        const nextDbObjectsLoading = { ...freshBeforeClear.dbObjectsLoadingByConnection };
        const otherUsesConn =
          conn !== null &&
          freshBeforeClear.tabs.some(
            (t) => t.id !== originTabId && t.connection?.connectionId === conn.connectionId,
          );
        if (conn && !otherUsesConn) {
          delete nextDbObjects[conn.connectionId];
          delete nextDbObjectsLoading[conn.connectionId];
        }
        const anyOtherConnected = freshBeforeClear.tabs.some(
          (t) => t.id !== originTabId && t.connection !== null,
        );

        applyTabPatch(
          originTabId,
          {
            connection: null,
            connectedMeta: null,
            schema: null,
            databases: [],
            activeDatabase: null,
            activeSchema: null,
            workspaceMode: "query",
            txMode: "auto",
            inManualTx: false,
            activeTable: null,
            tableInfo: null,
            isLoadingTableInfo: false,
            fkNavHistory: [],
            pinnedResults: [],
            resultSnapshots: [],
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
          },
          {
            aiMessagesByTab: nextAiMessagesByTab,
            dbObjectsByConnection: nextDbObjects,
            dbObjectsLoadingByConnection: nextDbObjectsLoading,
            ...(!anyOtherConnected
              ? {
                  serverProcesses: [],
                  serverMetrics: null,
                  activeSessions: [],
                  activeSessionsWarnings: [],
                }
              : {}),
          },
        );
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

      async refreshSchema(forceInvalidate = false, tabIdOverride) {
        const originTabId = tabIdOverride ?? get().activeTabId;
        const tab = getTabById(originTabId);
        const conn = tab?.connection;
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
          const firstSchemaName = schema.namespaces[0]?.name || null;
          const nextActiveSchema =
            currentTab.activeSchema &&
            schema.namespaces.some((ns) => ns.name === currentTab.activeSchema)
              ? currentTab.activeSchema
              : firstSchemaName;
          applyTabPatch(originTabId, {
            schema,
            activeSchema: nextActiveSchema,
            isRefreshingSchema: false,
          });
        } catch (err) {
          applyTabPatch(originTabId, {
            isRefreshingSchema: false,
            errorMessage: formatError(err),
          });
        }
      },

      async refreshDatabases(tabIdOverride) {
        const originTabId = tabIdOverride ?? get().activeTabId;
        const tab = getTabById(originTabId);
        const conn = tab?.connection;
        if (!conn) {
          return;
        }
        const targetConnId = conn.connectionId;
        try {
          let dbs: string[] = [];
          if (conn.engine === "sqlite" || conn.engine === "cloud_spanner") {
            dbs = conn.engine === "sqlite" ? ["main"] : [];
          } else if (
            (conn.engine === "mongo_db" ||
              conn.engine === "couch_db" ||
              conn.engine === "cosmos_db" ||
              conn.engine === "firestore") &&
            ipc.listDocumentDatabases
          ) {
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
            ...(engineToParadigm(conn.engine) === "document" ? { docDatabases: dbs } : {}),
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
        const paradigm = engineToParadigm(conn.engine);
        try {
          if (ipc.switchDatabase) {
            const resp = await ipc.switchDatabase(targetConnId, database.trim());
            const currentTab = getTabById(originTabId);
            if (!currentTab?.connection || currentTab.connection.connectionId !== targetConnId) {
              return false;
            }
            applyTabPatch(originTabId, {
              activeDatabase: resp.database,
              ...(paradigm === "document" ? { docDatabase: resp.database } : {}),
              errorMessage: null,
            });
          } else {
            applyTabPatch(originTabId, {
              activeDatabase: database.trim(),
              ...(paradigm === "document" ? { docDatabase: database.trim() } : {}),
            });
          }

          if (paradigm === "document") {
            await get().refreshCollections(database.trim(), originTabId);
          } else if (paradigm === "key_value") {
            applyTabPatch(originTabId, {
              kvNextCursor: 0,
              kvNextCursorToken: null,
              kvScanComplete: false,
              kvSelectedValue: null,
            });
            await get().scanKvKeys(0, undefined, originTabId);
          } else {
            await get().refreshSchema(true, originTabId);
          }
          useToastStore.getState().pushToast(`Switched database to "${database.trim()}"`, "success");
          return true;
        } catch (err) {
          applyTabPatch(originTabId, { errorMessage: formatError(err) });
          return false;
        }
      },

      async getTableDdl(namespace, table, options) {
        const originTabId = options?.tabIdOverride ?? get().activeTabId;
        const conn = getTabById(originTabId)?.connection ?? null;
        if (!conn || !ipc.getTableDdl) {
          return null;
        }
        try {
          const resp = await ipc.getTableDdl({
            connectionId: conn.connectionId,
            ...(namespace ? { namespace } : {}),
            table,
          });
          return resp.ddl;
        } catch (err) {
          const formatted = formatError(err);
          if (options?.throwOnError) {
            throw new Error(formatted);
          }
          applyTabPatch(originTabId, { errorMessage: formatted });
          return null;
        }
      },

      async buildDdlSql(op) {
        const targetEngine = get().connection?.engine ?? get().engine;
        const dialect = engineToSqlDialect(targetEngine, get().spannerDialect);
        if (ipc.buildDdlSql) {
          try {
            // Map LocalDdlOperation to exact Rust `DdlAction` JSON schema (#143/#146)
            let action: Record<string, unknown>;
            switch (op.kind) {
              case "create_table":
                action = {
                  kind: "create_table",
                  namespace: op.namespace ?? null,
                  tableName: op.table,
                  columns: op.columns.map((c) => ({
                    name: c.name,
                    dataType: c.dataType,
                    nullable: c.nullable,
                    primaryKey: c.isPrimaryKey,
                    defaultValue: c.defaultExpr ?? null,
                  })),
                };
                break;
              case "add_column":
                action = {
                  kind: "add_column",
                  namespace: op.namespace ?? null,
                  tableName: op.table,
                  column: {
                    name: op.column.name,
                    dataType: op.column.dataType,
                    nullable: op.column.nullable,
                    primaryKey: op.column.isPrimaryKey,
                    defaultValue: op.column.defaultExpr ?? null,
                  },
                };
                break;
              case "drop_column":
                action = {
                  kind: "drop_column",
                  namespace: op.namespace ?? null,
                  tableName: op.table,
                  columnName: op.columnName,
                };
                break;
              case "create_index":
                action = {
                  kind: "create_index",
                  namespace: op.namespace ?? null,
                  tableName: op.table,
                  indexName: op.indexName,
                  columns: op.columns,
                  unique: op.unique,
                };
                break;
              case "drop_index":
                action = {
                  kind: "drop_index",
                  namespace: op.namespace ?? null,
                  tableName: op.table ?? null,
                  indexName: op.indexName,
                };
                break;
              case "truncate_table":
                action = {
                  kind: "truncate_table",
                  namespace: op.namespace ?? null,
                  tableName: op.table,
                };
                break;
              case "drop_table":
                action = {
                  kind: "drop_table",
                  namespace: op.namespace ?? null,
                  tableName: op.table,
                };
                break;
            }
            const resp = await ipc.buildDdlSql({ action, dialect });
            if (resp.sql.trim()) {
              return resp.sql;
            }
          } catch {
            // Fall back to local dialect-safe DDL builder
          }
        }
        return buildDdlSqlLocal(op, targetEngine, get().spannerDialect);
      },

      async diffTableSchemas(source, target, targetNamespace, engineOverride) {
        const targetEngine = engineOverride ?? get().connection?.engine ?? get().engine;
        const local = diffTableSchemasLocal(
          source,
          target,
          targetEngine,
          targetNamespace,
          get().spannerDialect,
        );
        if (ipc.diffTableSchemas) {
          try {
            // Rust `diff_table_schemas(source, target)` generates `ALTER TABLE source` to match `target`.
            // In cairn's Schema Diff UI, `source` is desired and `target` is the table to migrate.
            const resp = await ipc.diffTableSchemas({
              sourceTable: target,
              targetTable: source,
              dialect: engineToSqlDialect(targetEngine, get().spannerDialect),
            });
            const normalizedSql = Array.isArray(resp.migrationSql)
              ? resp.migrationSql.map((s) => s.trim()).filter((s) => s.length > 0)
              : typeof resp.migrationSql === "string" && resp.migrationSql.trim().length > 0
                ? resp.migrationSql
                    .split(/\r?\n/)
                    .map((line) => line.trim())
                    .filter((line) => line.length > 0)
                : [];
            if (normalizedSql.length > 0) {
              return { ...local, migrationSql: normalizedSql };
            }
          } catch {
            // Use local schema diff
          }
        }
        return local;
      },

      async exportSqlDumpToFile(namespace, table, fileName) {
        const conn = get().connection;
        if (!conn) return null;
        const safeName = sanitizeExportFileName(fileName ?? `${table}-dump.sql`, "sql");
        const qualified =
          namespace && namespace !== "main" && namespace !== "public"
            ? `${namespace}.${table}`
            : table;
        if (ipc.exportSqlDumpToFile) {
          try {
            const resp = await ipc.exportSqlDumpToFile({
              connectionId: conn.connectionId,
              tables: [qualified],
              includeData: true,
              fileName: safeName,
            });
            pushFileSavedToast(
              `Saved SQL dump (${resp.rowsExported.toLocaleString()} rows) to ${resp.path}`,
              resp.path,
            );
            appendActivity({
              tabId: get().activeTabId,
              engine: conn.engine,
              category: "export",
              status: "ok",
              summary: `Exported SQL dump for ${table}`,
              detail: resp.path,
              rowCount: resp.rowsExported,
            });
            return resp.path;
          } catch (err) {
            applyTabPatch(get().activeTabId, { errorMessage: formatError(err) });
            return null;
          }
        }
        // Fallback: combine DDL + current page SQL inserts into a browser download
        const ddl = (await get().getTableDdl(namespace ?? undefined, table)) ?? "";
        const page = get().pageData;
        const { downloadTextFile, exportArrowPage } = await import("../utils/exportData");
        const inserts = page
          ? exportArrowPage(page, "sql", {
              tableName:
                namespace && namespace !== "main" && namespace !== "public"
                  ? `${namespace}.${table}`
                  : table,
              engine: conn.engine,
              spannerDialect: get().spannerDialect,
            })
          : "";
        const dump = [ddl, inserts].filter(Boolean).join("\n\n");
        downloadTextFile(dump, safeName, "application/sql;charset=utf-8");
        useToastStore.getState().pushToast(`Downloaded SQL dump ${safeName}`, "success");
        return safeName;
      },

      async loadProfiles() {
        if (!ipc.listProfiles || !canInvokeNativeIpc()) {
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
          // Security (H3): clear plaintext secret inputs from memory immediately after keychain persistence
          set({
            ...EMPTY_SECRET_PATCH,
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

      async exportProfilesJson() {
        try {
          const { downloadTextFile } = await import("../utils/exportData");
          if (ipc.exportProfilesJson) {
            const resp = await ipc.exportProfilesJson();
            downloadTextFile(resp.json, "cairn-profiles.json", "application/json;charset=utf-8");
            useToastStore
              .getState()
              .pushToast(`Exported ${resp.count} non-secret connection profiles`, "success");
            return resp.json;
          }
          // Non-secret client fallback (never includes passwords/tokens)
          const safeProfiles = get().profiles.map((p) => ({
            ...p,
            host: p.host ? sanitizeUriPassword(p.host) : null,
          }));
          const json = JSON.stringify({ version: 1, profiles: safeProfiles }, null, 2);
          downloadTextFile(json, "cairn-profiles.json", "application/json;charset=utf-8");
          useToastStore
            .getState()
            .pushToast(`Exported ${safeProfiles.length} non-secret connection profiles`, "success");
          return json;
        } catch (err) {
          applyTabPatch(get().activeTabId, { errorMessage: formatError(err) });
          return null;
        }
      },

      async importProfilesJson(json) {
        if (!json.trim()) return 0;
        try {
          if (ipc.importProfilesJson) {
            const resp = await ipc.importProfilesJson(json);
            await get().loadProfiles();
            useToastStore
              .getState()
              .pushToast(`Imported ${resp.importedCount} connection profile(s)`, "success");
            return resp.importedCount;
          }
          if (!ipc.saveProfile) return 0;
          const parsed = JSON.parse(json) as { profiles?: ConnectionConfig[] } | ConnectionConfig[];
          const list = Array.isArray(parsed)
            ? parsed
            : Array.isArray(parsed?.profiles)
              ? parsed.profiles
              : [];
          let count = 0;
          for (const item of list) {
            if (!item || typeof item.name !== "string" || typeof item.engine !== "string") continue;
            await ipc.saveProfile({
              profile: {
                ...item,
                profile_id: item.profile_id || generateUuid(),
                host: item.host ? sanitizeUriPassword(item.host) : null,
              },
            });
            count += 1;
          }
          await get().loadProfiles();
          useToastStore
            .getState()
            .pushToast(`Imported ${count} connection profile(s)`, "success");
          return count;
        } catch (err) {
          applyTabPatch(get().activeTabId, { errorMessage: formatError(err) });
          return 0;
        }
      },

      selectProfile(profile) {
        const forcedRo = isReadOnlyForcedByPolicy(profile.environment, get().securityPolicy);
        const uiMeta = parseProfileExtra(profile.extra_options_json);
        const basePatch: Partial<SessionState> = {
          ...EMPTY_SECRET_PATCH,
          selectedProfileId: profile.profile_id,
          profileName: profile.name,
          profileFolder: typeof uiMeta.folder === "string" ? uiMeta.folder : "",
          profileColorTag: uiMeta.colorTag ?? "terracotta",
          profileFavorite: Boolean(uiMeta.favorite),
          engine: profile.engine,
          environment: profile.environment,
          readOnly: forcedRo ? true : profile.read_only,
          tlsEnabled: false,
          tlsAcceptInvalidCerts: false,
          tlsCaCertPem: "",
          tlsClientCertPem: "",
          sshEnabled: false,
          sshHost: "",
          sshPort: "22",
          sshUsername: "",
          sshTrustOnFirstUse: false,
          spannerReadTimestamp: "",
          mongoTlsEnabled: false,
          redisTlsEnabled: false,
          endpointUrl: "",
          bigqueryProjectId: "",
          bigqueryDataset: "",
          bigqueryLocation: "",
          bigqueryEndpointUrl: "",
          esAuthMode: "none",
          cassandraKeyspace: "",
          awsRegion: profile.cloud_auth?.aws_region ?? "us-east-1",
          awsAccessKeyId: "",
          snowflakeAccount: profile.cloud_auth?.snowflake_account ?? "",
          snowflakeWarehouse: profile.cloud_auth?.snowflake_warehouse ?? "",
          snowflakeSchema: "PUBLIC",
          snowflakeRole: profile.cloud_auth?.snowflake_role ?? "",
          snowflakeAuthMode: "token",
          athenaWorkgroup: profile.cloud_auth?.athena_workgroup ?? "primary",
          athenaCatalog: profile.cloud_auth?.athena_catalog ?? "AwsDataCatalog",
          athenaOutputLocation: profile.cloud_auth?.athena_output_location ?? "",
          oracleOrdsSchema: profile.cloud_auth?.oracle_ords_schema ?? "",
          oracleAuthMode: "basic",
          cosmosAuthMode:
            profile.cloud_auth?.provider === "azure" ? "entra_id" : "master_key",
          firestoreProjectId: profile.cloud_auth?.gcp_project_id ?? "",
          firestoreDatabase: profile.cloud_auth?.firestore_database ?? "(default)",
          firestoreEmulatorUrl: "",
          firestoreAuthMode: "gcp_adc",
          cloudProvider: profile.cloud_auth?.provider ?? "",
          cloudAuthMode: profile.cloud_auth?.auth_mode ?? "none",
          awsProfile: profile.cloud_auth?.aws_profile ?? "",
          awsRoleArn: profile.cloud_auth?.aws_role_arn ?? "",
          gcpProjectId: profile.cloud_auth?.gcp_project_id ?? "",
          gcpCloudSqlInstance: profile.cloud_auth?.gcp_cloud_sql_instance ?? "",
          azureTenantId: profile.cloud_auth?.azure_tenant_id ?? "",
          azureClientId: profile.cloud_auth?.azure_client_id ?? "",
          azureSubscriptionId: profile.cloud_auth?.azure_subscription_id ?? "",
          azureScope: profile.cloud_auth?.azure_scope ?? "",
          azureSessionTokenId: "",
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
          case "duck_db": {
            const ep =
              typeof extraOpts?.["endpointUrl"] === "string"
                ? extraOpts["endpointUrl"]
                : (profile.host ?? "");
            set({
              ...basePatch,
              filePath: profile.file_path ?? ":memory:",
              endpointUrl: ep,
              tlsEnabled: profile.tls_enabled,
              tlsAcceptInvalidCerts: Boolean(extraOpts?.["tlsAcceptInvalidCerts"]),
              tlsCaCertPem:
                typeof extraOpts?.["tlsCaCertPem"] === "string" ? extraOpts["tlsCaCertPem"] : "",
            });
            break;
          }
          case "snowflake": {
            const rawAuth = extraOpts?.["snowflakeAuthMode"];
            set({
              ...basePatch,
              snowflakeAccount:
                profile.cloud_auth?.snowflake_account ??
                (typeof extraOpts?.["snowflakeAccount"] === "string"
                  ? extraOpts["snowflakeAccount"]
                  : (profile.host ?? "")),
              snowflakeWarehouse:
                profile.cloud_auth?.snowflake_warehouse ??
                (typeof extraOpts?.["snowflakeWarehouse"] === "string"
                  ? extraOpts["snowflakeWarehouse"]
                  : ""),
              snowflakeSchema:
                typeof extraOpts?.["snowflakeSchema"] === "string"
                  ? extraOpts["snowflakeSchema"]
                  : "PUBLIC",
              snowflakeRole:
                profile.cloud_auth?.snowflake_role ??
                (typeof extraOpts?.["snowflakeRole"] === "string"
                  ? extraOpts["snowflakeRole"]
                  : ""),
              snowflakeAuthMode:
                rawAuth === "private_key" || rawAuth === "password" ? rawAuth : "token",
              database: profile.database ?? "",
              username: profile.username ?? "",
              tlsEnabled: true,
            });
            break;
          }
          case "athena": {
            set({
              ...basePatch,
              endpointUrl: profile.host ?? "",
              database: profile.database ?? "",
              awsRegion:
                profile.cloud_auth?.aws_region ??
                (typeof extraOpts?.["awsRegion"] === "string"
                  ? extraOpts["awsRegion"]
                  : "us-east-1"),
              athenaWorkgroup:
                profile.cloud_auth?.athena_workgroup ??
                (typeof extraOpts?.["athenaWorkgroup"] === "string"
                  ? extraOpts["athenaWorkgroup"]
                  : "primary"),
              athenaCatalog:
                profile.cloud_auth?.athena_catalog ??
                (typeof extraOpts?.["athenaCatalog"] === "string"
                  ? extraOpts["athenaCatalog"]
                  : "AwsDataCatalog"),
              athenaOutputLocation:
                profile.cloud_auth?.athena_output_location ??
                (typeof extraOpts?.["athenaOutputLocation"] === "string"
                  ? extraOpts["athenaOutputLocation"]
                  : ""),
              tlsEnabled: true,
            });
            break;
          }
          case "oracle": {
            const rawAuth = extraOpts?.["oracleAuthMode"];
            set({
              ...basePatch,
              endpointUrl:
                typeof extraOpts?.["endpointUrl"] === "string"
                  ? extraOpts["endpointUrl"]
                  : (profile.host ?? ""),
              oracleOrdsSchema:
                profile.cloud_auth?.oracle_ords_schema ??
                (typeof extraOpts?.["oracleOrdsSchema"] === "string"
                  ? extraOpts["oracleOrdsSchema"]
                  : (profile.database ?? "")),
              oracleAuthMode: rawAuth === "bearer" ? "bearer" : "basic",
              username: profile.username ?? "",
              tlsEnabled: profile.tls_enabled,
              tlsAcceptInvalidCerts: Boolean(extraOpts?.["tlsAcceptInvalidCerts"]),
              tlsCaCertPem:
                typeof extraOpts?.["tlsCaCertPem"] === "string" ? extraOpts["tlsCaCertPem"] : "",
            });
            break;
          }
          case "cosmos_db": {
            const rawAuth = extraOpts?.["cosmosAuthMode"];
            set({
              ...basePatch,
              endpointUrl:
                typeof extraOpts?.["endpointUrl"] === "string"
                  ? extraOpts["endpointUrl"]
                  : (profile.host ?? ""),
              database: profile.cloud_auth?.cosmos_database ?? profile.database ?? "",
              cosmosAuthMode:
                rawAuth === "entra_id" || profile.cloud_auth?.provider === "azure"
                  ? "entra_id"
                  : "master_key",
              tlsEnabled: profile.tls_enabled,
              tlsAcceptInvalidCerts: Boolean(extraOpts?.["tlsAcceptInvalidCerts"]),
              tlsCaCertPem:
                typeof extraOpts?.["tlsCaCertPem"] === "string" ? extraOpts["tlsCaCertPem"] : "",
            });
            break;
          }
          case "firestore": {
            const parts = (profile.database ?? "").split("/");
            const rawAuth = extraOpts?.["firestoreAuthMode"];
            set({
              ...basePatch,
              firestoreProjectId:
                profile.cloud_auth?.gcp_project_id ??
                (typeof extraOpts?.["firestoreProjectId"] === "string"
                  ? extraOpts["firestoreProjectId"]
                  : (parts[0] ?? "")),
              firestoreDatabase:
                profile.cloud_auth?.firestore_database ??
                (typeof extraOpts?.["firestoreDatabase"] === "string"
                  ? extraOpts["firestoreDatabase"]
                  : (parts[1] || "(default)")),
              firestoreEmulatorUrl:
                typeof extraOpts?.["firestoreEmulatorUrl"] === "string"
                  ? extraOpts["firestoreEmulatorUrl"]
                  : (profile.host ?? ""),
              firestoreAuthMode:
                rawAuth === "service_account" || rawAuth === "bearer" ? rawAuth : "gcp_adc",
              tlsEnabled: profile.tls_enabled,
            });
            break;
          }
          case "postgres":
          case "cockroach_db":
          case "redshift":
          case "mysql":
          case "maria_db":
          case "ti_db":
          case "sql_server":
          case "click_house":
          case "cassandra": {
            const sshMeta = extraOpts?.["sshHost"]
              ? extraOpts
              : tryParseJsonRecord(profile.file_path);
            set({
              ...basePatch,
              host: profile.host ?? "127.0.0.1",
              port:
                profile.port !== null
                  ? String(profile.port)
                  : (DEFAULT_PORTS[profile.engine] ?? "5432"),
              database: profile.database ?? "",
              cassandraKeyspace: profile.engine === "cassandra" ? (profile.database ?? "") : "",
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
          case "big_query": {
            const parts = (profile.database ?? "").split("/");
            const bqEp =
              typeof extraOpts?.["endpointUrl"] === "string"
                ? extraOpts["endpointUrl"]
                : (profile.host ?? "");
            set({
              ...basePatch,
              bigqueryProjectId: parts[0] ?? "",
              bigqueryDataset: parts[1] ?? "",
              bigqueryLocation:
                typeof extraOpts?.["location"] === "string" ? extraOpts["location"] : "",
              bigqueryEndpointUrl: bqEp,
              endpointUrl: bqEp,
              tlsEnabled: profile.tls_enabled,
              tlsAcceptInvalidCerts: Boolean(extraOpts?.["tlsAcceptInvalidCerts"]),
              tlsCaCertPem:
                typeof extraOpts?.["tlsCaCertPem"] === "string" ? extraOpts["tlsCaCertPem"] : "",
            });
            break;
          }
          case "libsql":
          case "elasticsearch":
          case "couch_db": {
            const rawAuth = extraOpts?.["esAuthMode"];
            const esAuthMode: "none" | "basic" | "api_key" | "bearer" =
              rawAuth === "basic" || rawAuth === "api_key" || rawAuth === "bearer"
                ? rawAuth
                : "none";
            set({
              ...basePatch,
              endpointUrl:
                typeof extraOpts?.["endpointUrl"] === "string"
                  ? extraOpts["endpointUrl"]
                  : (profile.host ?? ""),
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
              esAuthMode,
            });
            break;
          }
          case "dynamo_db": {
            set({
              ...basePatch,
              endpointUrl: profile.host ?? "",
              awsRegion: profile.database ?? "us-east-1",
              awsAccessKeyId: profile.username ?? "",
              tlsEnabled: profile.tls_enabled,
              tlsAcceptInvalidCerts: Boolean(extraOpts?.["tlsAcceptInvalidCerts"]),
              tlsCaCertPem:
                typeof extraOpts?.["tlsCaCertPem"] === "string" ? extraOpts["tlsCaCertPem"] : "",
            });
            break;
          }
          case "mongo_db": {
            const meta = tryParseJsonRecord(profile.file_path);
            const uri =
              typeof extraOpts?.["connectionUri"] === "string"
                ? extraOpts["connectionUri"]
                : typeof meta?.["uri"] === "string"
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
              mongoPreferSecondaryRead: Boolean(
                extraOpts?.["preferSecondaryRead"] ?? meta?.["preferSecondaryRead"],
              ),
              mongoMaxTimeMs:
                typeof extraOpts?.["defaultMaxTimeMs"] === "number"
                  ? String(extraOpts["defaultMaxTimeMs"])
                  : typeof meta?.["defaultMaxTimeMs"] === "number"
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
          case "memcached": {
            set({
              ...basePatch,
              host: profile.host ?? "127.0.0.1",
              port: profile.port !== null ? String(profile.port) : "11211",
              tlsEnabled: profile.tls_enabled,
              tlsAcceptInvalidCerts: Boolean(extraOpts?.["tlsAcceptInvalidCerts"]),
              tlsCaCertPem:
                typeof extraOpts?.["tlsCaCertPem"] === "string" ? extraOpts["tlsCaCertPem"] : "",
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
        set({
          ...EMPTY_SECRET_PATCH,
          selectedProfileId: null,
          profileName: "",
          profileFolder: "",
          profileColorTag: "terracotta",
          profileFavorite: false,
          bigqueryProjectId: "",
          bigqueryEndpointUrl: "",
          esAuthMode: "none",
          snowflakeAccount: "",
          snowflakeWarehouse: "",
          snowflakeSchema: "PUBLIC",
          snowflakeRole: "",
          snowflakeAuthMode: "token",
          athenaWorkgroup: "primary",
          athenaCatalog: "AwsDataCatalog",
          athenaOutputLocation: "",
          oracleOrdsSchema: "",
          oracleAuthMode: "basic",
          cosmosAuthMode: "master_key",
          firestoreProjectId: "",
          firestoreDatabase: "(default)",
          firestoreEmulatorUrl: "",
          firestoreAuthMode: "gcp_adc",
          cloudProvider: "",
          cloudAuthMode: "none",
          awsProfile: "",
          awsRoleArn: "",
          gcpProjectId: "",
          gcpCloudSqlInstance: "",
          azureTenantId: "",
          azureClientId: "",
          azureSubscriptionId: "",
          azureScope: "",
          azureSessionTokenId: "",
        });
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
        if (!canInvokeNativeIpc()) {
          const current = get().appSettings;
          const preview = readPreviewSettings();
          const merged: AppSettings = {
            ...current,
            ui_zoom_percent: UI_ZOOM_DEFAULT,
            auto_check_updates: true,
            update_channel: "stable",
            update_feed_url: null,
            skipped_update_version: null,
            ...preview,
          };
          const clampedZoom = clampUiZoomPercent(merged.ui_zoom_percent);
          merged.ui_zoom_percent = clampedZoom;
          applyThemeToDocument(merged.theme);
          applyUiZoomToDocument(clampedZoom, false);
          const normalizedLocale = normalizeLocaleId(merged.locale);
          if (normalizedLocale) {
            useI18nStore.getState().setLocale(normalizedLocale);
          }
          set({
            appSettings: merged,
            appSettingsLoaded: true,
            securityPolicy: buildLocalPreviewSecurityPolicy(merged),
          });
          return;
        }
        try {
          const settings = ipc.getAppSettings ? await ipc.getAppSettings() : null;
          const policy = ipc.getEffectiveSecurityPolicy
            ? await ipc.getEffectiveSecurityPolicy()
            : null;
          if (settings) {
            const clampedZoom = clampUiZoomPercent(settings.ui_zoom_percent);
            applyThemeToDocument(settings.theme);
            applyUiZoomToDocument(clampedZoom, Boolean(ipc.setUiZoom));
            if (ipc.setUiZoom) {
              void ipc.setUiZoom(clampedZoom).catch(() => {});
            }
            const normalizedLocale = normalizeLocaleId(settings.locale);
            if (normalizedLocale) {
              useI18nStore.getState().setLocale(normalizedLocale);
            }
            set({
              appSettings: {
                auto_check_updates: true,
                update_channel: "stable",
                update_feed_url: null,
                skipped_update_version: null,
                ...settings,
                ui_zoom_percent: clampedZoom,
              },
              appSettingsLoaded: true,
              pageSize:
                settings.default_page_size > 0 ? settings.default_page_size : DEFAULT_PAGE_SIZE,
              docPageSize:
                settings.default_page_size > 0 ? settings.default_page_size : DEFAULT_PAGE_SIZE,
            });
          } else {
            set({ appSettingsLoaded: true });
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
          set({ appSettingsLoaded: true });
          // Ignore non-Tauri test environments during initial mount hydration
        }
      },

      async toggleAirGapped(enabled) {
        const { appSettings, securityPolicy } = get();
        if (securityPolicy?.managedByEnterprisePolicy) {
          return;
        }
        const nextSettings: AppSettings = {
          ...appSettings,
          air_gapped: enabled,
        };
        if (!canInvokeNativeIpc()) {
          writePreviewSettings(nextSettings);
          set((state) => ({
            appSettings: nextSettings,
            securityPolicy: buildLocalPreviewSecurityPolicy(nextSettings),
            ...(state.aiConfig
              ? { aiConfig: buildPreviewAiConfig(enabled) }
              : {}),
          }));
          useToastStore
            .getState()
            .pushToast(enabled ? "Air-Gapped mode enabled" : "Air-Gapped mode disabled", "info");
          return;
        }
        if (!ipc.updateAppSettings) {
          return;
        }
        try {
          await ipc.updateAppSettings(nextSettings);
          set({ appSettings: nextSettings });
          applyTabPatch(get().activeTabId, { errorMessage: null });
          if (ipc.getEffectiveSecurityPolicy) {
            const policy = await ipc.getEffectiveSecurityPolicy();
            set({ securityPolicy: policy });
          }
          if (get().aiConfig) {
            void get().loadAiConfig();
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
        if (!canInvokeNativeIpc()) {
          writePreviewSettings(nextSettings);
          return;
        }
        if (ipc.updateAppSettings) {
          try {
            await ipc.updateAppSettings(nextSettings);
          } catch {
            // Keep theme applied cleanly without injecting a tab errorMessage that dismisses WelcomeWorkspace
          }
        }
      },

      async setLocale(locale) {
        useI18nStore.getState().setLocale(locale);
        const { appSettings } = get();
        const nextSettings: AppSettings = {
          ...appSettings,
          locale,
        };
        set({ appSettings: nextSettings });
        if (!canInvokeNativeIpc()) {
          writePreviewSettings(nextSettings);
          return;
        }
        if (ipc.updateAppSettings) {
          try {
            await ipc.updateAppSettings(nextSettings);
          } catch {
            // Keep UI locale applied even when offline / mock IPC
          }
        }
      },

      async setUiZoom(zoomPercent) {
        const clamped = clampUiZoomPercent(zoomPercent);
        const { appSettings } = get();
        const nextSettings: AppSettings = {
          ...appSettings,
          ui_zoom_percent: clamped,
        };
        const nativeMode = canInvokeNativeIpc() && Boolean(ipc.setUiZoom);
        applyUiZoomToDocument(clamped, nativeMode);
        set({ appSettings: nextSettings });
        if (!canInvokeNativeIpc()) {
          writePreviewSettings(nextSettings);
          return;
        }
        if (ipc.setUiZoom) {
          try {
            await ipc.setUiZoom(clamped);
          } catch {
            // Fallback gracefully without disrupting the workspace
          }
        }
        if (ipc.updateAppSettings) {
          try {
            await ipc.updateAppSettings(nextSettings);
          } catch {
            // Keep zoom applied cleanly in current session
          }
        }
      },

      async zoomIn() {
        const cur = clampUiZoomPercent(get().appSettings.ui_zoom_percent);
        await get().setUiZoom(cur + UI_ZOOM_STEP);
      },

      async zoomOut() {
        const cur = clampUiZoomPercent(get().appSettings.ui_zoom_percent);
        await get().setUiZoom(cur - UI_ZOOM_STEP);
      },

      async resetZoom() {
        await get().setUiZoom(UI_ZOOM_DEFAULT);
      },

      async checkForUpdates(options) {
        const silent = Boolean(options?.silent);
        if (!canInvokeNativeIpc()) {
          const airGapped = Boolean(get().appSettings.air_gapped);
          const previewStatus: UpdateCheckStatus = {
            allowed: !airGapped,
            updateAvailable: false,
            currentVersion: "0.3.1",
            latestVersion: null,
            reason: airGapped
              ? "Update checks are disabled while Air-Gapped mode is active."
              : "Desktop runtime required for signed update checks (browser preview).",
            airGapped,
            managedByEnterprisePolicy: false,
            requireSignedVersion: true,
            mode: "disabled",
            canAutoInstall: false,
          };
          set({ updateCheckStatus: previewStatus, securityCheckError: null });
          return previewStatus;
        }
        if (!ipc.checkForUpdates) {
          return null;
        }
        if (!silent) {
          set({ securityCheckError: null });
        }
        try {
          const status = await ipc.checkForUpdates();
          const skipped = get().appSettings.skipped_update_version ?? null;
          const isSkipped = Boolean(status.latestVersion && skipped === status.latestVersion);
          set((state) => ({
            updateCheckStatus: status,
            securityCheckError: null,
            updateBannerDismissed: status.updateAvailable
              ? silent && isSkipped
                ? true
                : false
              : state.updateBannerDismissed,
          }));
          return status;
        } catch (err) {
          if (silent) {
            return null;
          }
          const msg = formatError(err);
          set({ securityCheckError: msg });
          applyTabPatch(get().activeTabId, { errorMessage: msg });
          return null;
        }
      },

      async installAvailableUpdate() {
        if (!ipc.installAvailableUpdate) {
          return false;
        }
        const status = get().updateCheckStatus;
        if (!status?.allowed || !status.canAutoInstall) {
          return false;
        }
        set({
          updateInstallState: "downloading",
          updateBannerDismissed: false,
          updateInstallError: null,
          updateProgress: {
            downloadedBytes: 0,
            totalBytes: null,
            percent: 0,
            stage: "downloading",
          },
        });
        let unlisten: (() => void) | null = null;
        try {
          const subscribe = ipc.listenUpdateProgress ?? listenUpdateProgress;
          unlisten = await subscribe((ev) => {
            set({
              updateProgress: ev,
              updateInstallState: ev.stage === "verifying" ? "verifying" : "downloading",
            });
          });
          const res = await ipc.installAvailableUpdate();
          if (res.installed) {
            set({
              updateInstallState: "ready",
              updateBannerDismissed: false,
              updateInstallError: null,
              updateProgress: {
                downloadedBytes: get().updateProgress?.downloadedBytes ?? 0,
                totalBytes: get().updateProgress?.totalBytes ?? null,
                percent: 100,
                stage: "ready",
              },
            });
            return true;
          }
          set({ updateInstallState: "idle" });
          return false;
        } catch (err) {
          const msg = formatError(err);
          set({
            updateInstallState: "error",
            updateInstallError: msg,
          });
          useToastStore.getState().pushToast(msg, "error", 5000);
          return false;
        } finally {
          try {
            unlisten?.();
          } catch {
            // Ignore cleanup failure
          }
        }
      },

      async relaunchApp() {
        if (ipc.relaunchApp) {
          try {
            await ipc.relaunchApp();
          } catch (err) {
            const msg = formatError(err);
            set({ updateInstallError: msg });
            useToastStore.getState().pushToast(msg, "error", 5000);
          }
        }
      },

      dismissUpdateBanner() {
        set({ updateBannerDismissed: true });
      },

      openUpdateBanner() {
        set({ updateBannerDismissed: false });
      },

      async skipUpdateVersion(version) {
        const trimmed = version.trim();
        set({ updateBannerDismissed: true });
        await get().saveUpdatePreferences({
          skipped_update_version: trimmed || null,
        });
      },

      async saveUpdatePreferences(patch) {
        const current = get().appSettings;
        let normalizedFeedUrl: string | null | undefined =
          patch.update_feed_url !== undefined ? patch.update_feed_url : current.update_feed_url;
        if (typeof normalizedFeedUrl === "string") {
          const trimmed = normalizedFeedUrl.trim();
          if (!trimmed) {
            normalizedFeedUrl = null;
          } else {
            if (
              !trimmed.startsWith("https://") ||
              /\s/.test(trimmed) ||
              trimmed.includes("?") ||
              trimmed.includes("#") ||
              trimmed.slice("https://".length).split("/")[0]?.includes("@")
            ) {
              return {
                ok: false,
                error: "Update feed URL must be a valid https:// origin without credentials or query params.",
              };
            }
            normalizedFeedUrl = trimmed.replace(/\/+$/, "");
          }
        }

        const nextSettings: AppSettings = {
          ...current,
          ...(patch.auto_check_updates !== undefined
            ? { auto_check_updates: patch.auto_check_updates }
            : {}),
          ...(patch.update_channel !== undefined ? { update_channel: patch.update_channel } : {}),
          ...(patch.update_feed_url !== undefined
            ? { update_feed_url: normalizedFeedUrl ?? null }
            : {}),
          ...(patch.skipped_update_version !== undefined
            ? { skipped_update_version: patch.skipped_update_version }
            : {}),
        };

        if (!canInvokeNativeIpc()) {
          writePreviewSettings(nextSettings);
          set({ appSettings: nextSettings });
          return { ok: true };
        }
        if (ipc.updateAppSettings) {
          try {
            await ipc.updateAppSettings(nextSettings);
          } catch (err) {
            return { ok: false, error: formatError(err) };
          }
        }
        set({ appSettings: nextSettings });
        return { ok: true };
      },

      async loadQueryHistory(search, limit = 100, allProfiles = false) {
        if (!ipc.listQueryHistory) {
          return;
        }
        try {
          const profileId = allProfiles
            ? undefined
            : (get().connection?.profileId ?? get().selectedProfileId ?? undefined);
          const cappedLimit = Math.max(1, Math.min(limit, MAX_QUERY_HISTORY_ENTRIES));
          const entries = await ipc.listQueryHistory({
            ...(profileId ? { profileId } : {}),
            ...(search?.trim() ? { search: search.trim() } : {}),
            limit: cappedLimit,
          });
          set({ queryHistory: entries.slice(0, MAX_QUERY_HISTORY_ENTRIES) });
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
        const targetConnId = conn.connectionId;
        set({ diagnosticsError: null });
        const errors: string[] = [];
        const [procs, metrics] = await Promise.all([
          ipc.listServerProcesses
            ? ipc.listServerProcesses(targetConnId).catch((err) => {
                errors.push(`Processes: ${formatError(err)}`);
                return [] as ServerProcessEntry[];
              })
            : Promise.resolve([] as ServerProcessEntry[]),
          ipc.getServerMetrics
            ? ipc.getServerMetrics(targetConnId).catch((err) => {
                errors.push(`Metrics: ${formatError(err)}`);
                return null;
              })
            : Promise.resolve(null),
        ]);
        // P0 #3: ignore stale diagnostics if user disconnected or switched connections mid-flight
        if (get().connection?.connectionId !== targetConnId) {
          return;
        }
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

      async executeQuery(confirmedDangerous = false, tabIdOverride) {
        const originTabId = tabIdOverride ?? get().activeTabId;
        const tab = getTabById(originTabId);
        const pending = tab?.pendingConfirmation ?? null;
        if (confirmedDangerous && pending?.isExplain) {
          await get().explainActiveSql(
            Boolean(pending.explainAnalyze),
            true,
            pending.params,
            { tabIdOverride: originTabId, sqlOverride: pending.sql },
          );
          return;
        }
        // P0 safety invariant: when confirming a pending dangerous SQL warning, ALWAYS execute
        // the exact reviewed `pendingConfirmation.sql`, never re-read modified live editor text.
        const sqlToExecute =
          confirmedDangerous && pending ? pending.sql : (tab?.sql ?? get().sql);
        const params = confirmedDangerous && pending?.params ? pending.params : undefined;
        await get().executeSqlText(sqlToExecute, {
          confirmedDangerous,
          ...(confirmedDangerous && pending?.fromStaging ? { fromStaging: true } : {}),
          tabIdOverride: originTabId,
          ...(params ? { params } : {}),
        });
      },

      async runStatementAtCursor(byteOffset) {
        const originTabId = get().activeTabId;
        const tab = getTabById(originTabId);
        const sql = tab?.sql ?? get().sql;
        if (!sql.trim()) return;
        const dialect = engineToSqlDialect(
          tab?.connection?.engine ?? get().engine,
          get().spannerDialect,
        );
        let stmtSql: string | null = null;
        if (ipc.getStatementAtCursor) {
          try {
            const resp = await ipc.getStatementAtCursor(sql, byteOffset, dialect);
            if (resp?.sql.trim()) {
              stmtSql = resp.sql;
            }
          } catch {
            // Fall back to local extractor
          }
        }
        if (!stmtSql) {
          // Convert UTF-8 byte offset back to UTF-16 code-unit index for CJK/emoji safety!
          const utf16Offset = utf8ByteOffsetToUtf16Index(sql, byteOffset);
          stmtSql = extractStatementAtOffset(sql, utf16Offset)?.sql ?? sql;
        }
        await get().executeSqlText(stmtSql, { tabIdOverride: originTabId });
      },

      async executeSqlText(sqlText, options) {
        const originTabId = options?.tabIdOverride ?? get().activeTabId;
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

        // Capture deduplicated, redacted SQL snapshot in Local History on execution
        recordLocalHistorySnapshot(originTabId, sqlText, "execute", {
          tabTitle: originTab?.title,
        });

        await get().closeResultSession(originTabId);
        const opId = bumpTabSeq(originTabId, "query");
        const requestId = generateUuid();

        applyTabPatch(originTabId, {
          isExecuting: true,
          activeRequestId: requestId,
          errorMessage: null,
          pendingConfirmation: null,
          explainPlan: null,
        });

        const closeLeakedRespSessions = (
          respObj: {
            result: { session_id: string | null };
            results?: StatementResultMeta[] | undefined;
          },
          extraSessionId?: string | null,
        ) => {
          const ids = new Set<string>();
          if (respObj.result.session_id) ids.add(respObj.result.session_id);
          if (extraSessionId) ids.add(extraSessionId);
          if (respObj.results) {
            for (const rs of respObj.results) {
              if (rs.resultId) ids.add(rs.resultId);
            }
          }
          for (const sid of ids) {
            void ipc.closeResultSession(sid).catch(() => undefined);
          }
        };

        try {
          // Tx: Manual invariant — after COMMIT or ROLLBACK while still in manual mode,
          // automatically begin a new transaction before running the next non-tx-control query
          // so Tx: Manual NEVER silently reverts to auto-commit!
          const preTab = getTabById(originTabId);
          if (
            !options?.skipAutoBeginTx &&
            preTab?.txMode === "manual" &&
            !preTab.inManualTx &&
            classifyLeadingTxStatement(sqlText) === null
          ) {
            const beginSql = getBeginTransactionSql(conn.engine);
            if (beginSql) {
              await ipc.executeSql({
                connectionId: conn.connectionId,
                sql: beginSql,
                confirmedDangerous: false,
                requestId: generateUuid(),
              });
              const afterBeginTab = getTabById(originTabId);
              if (
                opId !== getTabSeq(originTabId, "query") ||
                !afterBeginTab?.connection ||
                afterBeginTab.connection.connectionId !== conn.connectionId
              ) {
                return { ok: false };
              }
              applyTabPatch(originTabId, { inManualTx: true });
            }
          }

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
            closeLeakedRespSessions(resp);
            return { ok: false };
          }

          const standaloneTx = isStandaloneTxControl(sqlText);
          const txStatePatch: Partial<WorkspaceTab> =
            standaloneTx === "commit" || standaloneTx === "rollback"
              ? { inManualTx: false }
              : standaloneTx === "begin" && liveTab.txMode === "manual"
                ? { inManualTx: true }
                : {};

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

          // P0 #2: If this execution was a Staging Diff commit (including confirmed Production commits),
          // clear the origin tab's staging buffer upon success so it can never be double-committed!
          if (options?.fromStaging) {
            if (get().activeTabId === originTabId) {
              useStagingStore.getState().clearAll();
              nextStagingPatch = {
                ...nextStagingPatch,
                staging: useStagingStore.getState().exportSnapshot(),
              };
            } else {
              nextStagingPatch = {
                ...nextStagingPatch,
                staging: createEmptyStagingSnapshot(
                  nextStagingPatch.targetTableName ?? liveTab.targetTableName,
                ),
              };
            }
          }

          // Keep isExecuting true until initial Arrow page fetch & decode finishes.
          let decodedForReturn: DecodedArrowPage | null = null;
          if (primaryMeta.is_result_set && primaryMeta.session_id) {
            const bytes = await ipc.fetchArrowPage(primaryMeta.session_id, 0, pageSize);
            const decoded = await decodeArrowIpcBytesLazy(bytes);
            const afterDecodeTab = getTabById(originTabId);
            if (
              opId !== getTabSeq(originTabId, "query") ||
              !afterDecodeTab?.connection ||
              afterDecodeTab.connection.connectionId !== conn.connectionId
            ) {
              // Close all Rust ArrowPageHandle spill sessions so interrupted queries never leak FDs/temp files!
              closeLeakedRespSessions(resp, primaryMeta.session_id);
              return { ok: false };
            }
            decodedForReturn = decoded;
            const lru = insertLruPage({}, [], 0, decoded);
            const existingSnaps = afterDecodeTab.resultSnapshots;
            const cappedRows = decoded.rows.slice(0, MAX_AUTO_SNAPSHOT_ROWS);
            const snapLabel = extractResultTabName(sqlText, existingSnaps.length);
            const nextSnap: NamedResultSnapshot = {
              id: `res-${Date.now()}-${Math.random().toString(16).slice(2, 6)}`,
              label: snapLabel,
              sqlPreview: redactSqlForClientStorage(sqlText.trim()).slice(0, 96),
              capturedAtMs: Date.now(),
              pageData: {
                columns: decoded.columns,
                rows: cappedRows,
                rowCount: cappedRows.length,
              },
              totalRows: primaryMeta.total_rows,
              elapsedMs: primaryMeta.elapsed_ms,
              truncated: decoded.rows.length > MAX_AUTO_SNAPSHOT_ROWS,
            };
            const nextSnapshots = [
              ...existingSnaps.slice(-(MAX_RESULT_SNAPSHOTS_PER_TAB - 1)),
              nextSnap,
            ];
            applyTabPatch(originTabId, {
              ...nextStagingPatch,
              ...txStatePatch,
              resultSets: resultsList,
              activeResultIndex: activeIdx,
              resultMeta: primaryMeta,
              pageOffset: 0,
              pageData: decoded,
              pageCache: lru.pageCache,
              pageCacheOrder: lru.pageCacheOrder,
              resultSnapshots: nextSnapshots,
              isExecuting: false,
              activeRequestId: primaryMeta.is_streaming ? requestId : null,
            });
            set((s) => {
              const evicted = evictBackgroundTabCaches(s.tabs, s.activeTabId);
              return evicted === s.tabs ? s : { tabs: evicted };
            });

            // When progressive streaming is active, poll lightweight session status at 250ms
            // intervals so total_rows grows smoothly until background spill finishes or stops.
            if (primaryMeta.is_streaming && primaryMeta.session_id && ipc.getResultSessionStatus) {
              const streamSessionId = primaryMeta.session_id;
              const pollFn = ipc.getResultSessionStatus;
              const scheduleNext = () => {
                stopStreamPoll(originTabId);
                const timer = setTimeout(() => {
                  streamPollTimers.delete(originTabId);
                  void (async () => {
                    const liveTab = getTabById(originTabId);
                    if (
                      !liveTab ||
                      liveTab.resultMeta?.session_id !== streamSessionId ||
                      !liveTab.resultMeta.is_streaming
                    ) {
                      return;
                    }
                    try {
                      const status = await pollFn(streamSessionId);
                      const latestTab = getTabById(originTabId);
                      if (!latestTab || latestTab.resultMeta?.session_id !== streamSessionId) {
                        return;
                      }
                      const unchanged =
                        latestTab.resultMeta.total_rows === status.totalRows &&
                        latestTab.resultMeta.elapsed_ms === status.elapsedMs &&
                        Boolean(latestTab.resultMeta.is_streaming) === status.isStreaming &&
                        (latestTab.resultMeta.stream_error ?? null) === (status.error ?? null);
                      if (!unchanged) {
                        const updatedMeta: QueryResultMeta = {
                          ...latestTab.resultMeta,
                          total_rows: status.totalRows,
                          elapsed_ms: status.elapsedMs,
                          is_streaming: status.isStreaming,
                          stream_error: status.error,
                        };
                        const updatedSets = latestTab.resultSets.map((rs) =>
                          rs.resultId === streamSessionId
                            ? {
                                ...rs,
                                totalRows: status.totalRows,
                                elapsedMs: status.elapsedMs,
                                isStreaming: status.isStreaming,
                                streamError: status.error,
                              }
                            : rs,
                        );
                        applyTabPatch(originTabId, {
                          resultMeta: updatedMeta,
                          resultSets: updatedSets,
                          ...(!status.isStreaming && latestTab.activeRequestId === requestId
                            ? { activeRequestId: null }
                            : {}),
                        });
                      }
                      if (status.isStreaming) {
                        scheduleNext();
                      }
                    } catch {
                      // Session closed or evicted while polling; stop cleanly.
                      const latestTab = getTabById(originTabId);
                      if (latestTab && latestTab.resultMeta?.session_id === streamSessionId) {
                        applyTabPatch(originTabId, {
                          resultMeta: {
                            ...latestTab.resultMeta,
                            is_streaming: false,
                          },
                          ...(latestTab.activeRequestId === requestId
                            ? { activeRequestId: null }
                            : {}),
                        });
                      }
                    }
                  })();
                }, 250);
                streamPollTimers.set(originTabId, timer);
              };
              scheduleNext();
            }
          } else {
            applyTabPatch(originTabId, {
              ...nextStagingPatch,
              ...txStatePatch,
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
            await get().refreshSchema(false, originTabId);
          }

          appendActivity({
            tabId: originTabId,
            engine: conn.engine,
            category: /^\s*(CREATE|ALTER|DROP|TRUNCATE)\b/i.test(sqlText) ? "ddl" : "query",
            status: "ok",
            summary: sqlText.trim().replace(/\s+/g, " ").slice(0, 140),
            rawSql: redactSqlForClientStorage(sqlText),
            elapsedMs: primaryMeta.elapsed_ms,
            rowCount: primaryMeta.is_result_set ? primaryMeta.total_rows : primaryMeta.rows_affected,
          });
          return { ok: true, pageData: decodedForReturn, resultMeta: primaryMeta };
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
                ...(options?.fromStaging ? { fromStaging: true } : {}),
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
          appendActivity({
            tabId: originTabId,
            engine: conn.engine,
            category: "query",
            status: "error",
            summary: sqlText.trim().replace(/\s+/g, " ").slice(0, 140),
            rawSql: redactSqlForClientStorage(sqlText),
            detail: msg,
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

      async explainActiveSql(analyze = false, confirmedDangerous = false, params, options) {
        const originTabId = options?.tabIdOverride ?? get().activeTabId;
        const originTab = getTabById(originTabId);
        const connection = originTab?.connection ?? null;
        const sql = options?.sqlOverride ?? originTab?.sql ?? get().sql;
        const pageSize = get().pageSize;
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
          await get().executeSqlText(`${prefix}${sql.trim()}`, {
            confirmedDangerous,
            tabIdOverride: originTabId,
            ...(params && Object.keys(params).length > 0 ? { params } : {}),
          });
          return;
        }

        await get().closeResultSession(originTabId);
        try {
          const resp = await ipc.explainSql({
            connectionId: targetConnId,
            sql,
            analyze,
            confirmedDangerous,
            requestId,
            ...(params && Object.keys(params).length > 0 ? { params } : {}),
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
                ...(params ? { params } : {}),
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
          pageData: null,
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
            applyTabPatch(originTabId, {
              pageData: null,
              pageCache: {},
              pageCacheOrder: [],
              isLoadingPage: false,
              errorMessage: formatError(err),
            });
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
          const touchedOrder = touchLruPage(tab.pageCacheOrder, pageIndex);
          if (touchedOrder !== tab.pageCacheOrder) {
            applyTabPatch(originTabId, { pageCacheOrder: touchedOrder });
          }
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
        // Security (M7): Formula guard defaults to ON
        const csvFormulaGuard = options?.csvFormulaGuard ?? true;
        const isBackendFmt = (fmt: ExportFormat): fmt is BackendExportFormat =>
          fmt === "csv" || fmt === "json" || fmt === "ndjson" || fmt === "sql";

        if (
          isBackendFmt(format) &&
          scope === "all" &&
          resultMeta?.session_id &&
          ipc.exportResultSession
        ) {
          try {
            const resp = await ipc.exportResultSession({
              resultId: resultMeta.session_id,
              format,
              tableName,
              dialect: engineToSqlDialect(targetEngine, spannerDialect),
              csvFormulaGuard,
            });
            const { downloadTextFile } = await import("../utils/exportData");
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
          useToastStore
            .getState()
            .pushToast("Run a query first to export results.", "warning", 2500);
          return;
        }

        let effectivePage = pageData;
        if (
          (format === "xlsx" || format === "md") &&
          scope === "all" &&
          resultMeta?.session_id &&
          resultMeta.total_rows > pageData.rowCount &&
          ipc.fetchArrowPage
        ) {
          try {
            const maxRows = Math.min(resultMeta.total_rows, 50_000);
            const allRows: (string | null)[][] = [];
            const chunkSize = 2000;
            for (let off = 0; off < maxRows; off += chunkSize) {
              const bytes = await ipc.fetchArrowPage(
                resultMeta.session_id,
                off,
                Math.min(chunkSize, maxRows - off),
              );
              const decoded = await decodeArrowIpcBytesLazy(bytes);
              if (decoded.rows.length === 0) break;
              allRows.push(...decoded.rows);
            }
            if (allRows.length > 0) {
              effectivePage = {
                columns: pageData.columns,
                rows: allRows,
                rowCount: allRows.length,
              };
            }
          } catch {
            // Fall back cleanly to currently loaded page
          }
        }

        const safeBase = sanitizeExportFileName(tableName || `cairn-export-${scope}`, format).replace(
          new RegExp(`\\.${format}$`, "i"),
          "",
        );

        if (format === "xlsx") {
          const { downloadBinaryFile, exportArrowPageXlsx } = await import("../utils/exportData");
          const bytes = exportArrowPageXlsx(effectivePage, tableName || "Sheet1");
          downloadBinaryFile(bytes, `${safeBase}.xlsx`);
          useToastStore
            .getState()
            .pushToast(
              `Exported ${effectivePage.rowCount.toLocaleString()} rows (XLSX)`,
              "success",
            );
          return;
        }

        const { downloadTextFile, exportArrowPage } = await import("../utils/exportData");
        const content = exportArrowPage(effectivePage, format, {
          engine: targetEngine,
          spannerDialect,
          tableName,
          csvFormulaGuard,
        });
        downloadTextFile(
          content,
          `${safeBase}.${format}`,
          format === "md" ? "text/markdown;charset=utf-8" : "text/plain;charset=utf-8",
        );
        useToastStore
          .getState()
          .pushToast(
            `Exported ${effectivePage.rowCount.toLocaleString()} ${scope === "all" ? "" : "page "}rows (${format.toUpperCase()})`,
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
            csvFormulaGuard: options?.csvFormulaGuard ?? true,
          });
          pushFileSavedToast(
            `Saved ${resp.rowsExported.toLocaleString()} rows to ${resp.path}`,
            resp.path,
          );
          return resp.path;
        } catch (err) {
          applyTabPatch(get().activeTabId, { errorMessage: formatError(err) });
          return null;
        }
      },

      async diffSchemas(request) {
        if (ipc.diffSchemasIpc) {
          return await ipc.diffSchemasIpc(request);
        }
        return diffSchemasLocal(
          request.sourceSnapshot ?? { namespaces: [] },
          request.targetSnapshot ?? { namespaces: [] },
          request.dialect ?? "postgres",
          Boolean(request.includeDestructive),
        );
      },

      async searchDatabase(request) {
        if (ipc.searchDatabaseFulltext && (isTauriRuntime() || ipc !== tauriIpcClient)) {
          return await ipc.searchDatabaseFulltext(request);
        }
        return searchSchemaObjectsLocal(get().schema, request.query, {
          scope: request.scope ?? "all",
          caseSensitive: Boolean(request.caseSensitive),
          maxTotalMatches: request.maxTotalMatches ?? 200,
        });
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

      async closeResultSession(tabIdOverride) {
        const originTabId = tabIdOverride ?? get().activeTabId;
        stopStreamPoll(originTabId);
        const targetTab = getTabById(originTabId);
        const resultMeta = targetTab?.resultMeta ?? null;
        const resultSets = targetTab?.resultSets ?? [];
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

      async refreshCollections(databaseOverride, tabIdOverride) {
        const originTabId = tabIdOverride ?? get().activeTabId;
        const tab = getTabById(originTabId);
        const conn = tab?.connection;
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
        const state = get();
        const snap =
          confirmedDangerous && state.pendingDocConfirmation?.kind === "find"
            ? state.pendingDocConfirmation
            : null;
        const connection = state.connection;
        const docDatabase = snap?.database ?? state.docDatabase;
        const docCollection = snap?.collection ?? state.docCollection;
        const docFilterJson = snap?.filterJson ?? state.docFilterJson;
        const docProjectionJson = snap?.projectionJson ?? state.docProjectionJson;
        const docSortJson = snap?.sortJson ?? state.docSortJson;
        const docLimit = snap?.limit ?? state.docLimit;
        const docPageSize = state.docPageSize;
        if (!connection) {
          applyTabPatch(originTabId, {
            errorMessage: "Connect to a document database before running a document query.",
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
        const resolvedDb = docDatabase.trim() || "admin";
        const resolvedCol = docCollection.trim();
        await get().closeNdjsonSession();
        const opId = bumpTabSeq(originTabId, "doc");
        const requestId = generateUuid();
        applyTabPatch(originTabId, {
          isDocLoading: true,
          activeDocRequestId: requestId,
          pendingDocConfirmation: null,
          errorMessage: null,
        });

        let createdSessionId: string | null = null;
        const closeLeakedDocSession = (sid: string | null) => {
          if (!sid) return;
          if (ipc.closeNdjsonSession) {
            void ipc.closeNdjsonSession(sid).catch(() => undefined);
          } else if (ipc.closeResultSession) {
            void ipc.closeResultSession(sid).catch(() => undefined);
          }
        };

        try {
          const meta = await ipc.executeDocumentFind({
            connectionId: targetConnId,
            database: resolvedDb,
            collection: resolvedCol,
            filterJson: docFilterJson.trim() || "{}",
            ...(docProjectionJson.trim() ? { projectionJson: docProjectionJson.trim() } : {}),
            ...(docSortJson.trim() ? { sortJson: docSortJson.trim() } : {}),
            ...(docLimit > 0 ? { limit: docLimit } : {}),
            ...(confirmedDangerous ? { confirmedDangerous: true } : {}),
            requestId,
          });
          createdSessionId = meta.sessionId;

          const liveTab = getTabById(originTabId);
          if (
            opId !== getTabSeq(originTabId, "doc") ||
            !liveTab?.connection ||
            liveTab.connection.connectionId !== targetConnId
          ) {
            closeLeakedDocSession(createdSessionId);
            createdSessionId = null;
            return;
          }

          const docs =
            meta.totalItems > 0 ? await ipc.fetchNdjsonPage(meta.sessionId, 0, docPageSize) : [];

          const afterFetchTab = getTabById(originTabId);
          if (
            opId !== getTabSeq(originTabId, "doc") ||
            !afterFetchTab?.connection ||
            afterFetchTab.connection.connectionId !== targetConnId
          ) {
            closeLeakedDocSession(createdSessionId);
            createdSessionId = null;
            return;
          }

          createdSessionId = null;
          applyTabPatch(originTabId, {
            docSessionId: meta.sessionId,
            docTotalItems: meta.totalItems,
            docElapsedMs: meta.elapsedMs,
            docPageOffset: 0,
            documents: docs,
            isDocLoading: false,
            activeDocRequestId: null,
          });
          appendActivity({
            tabId: originTabId,
            engine: connection.engine,
            category: "document",
            status: "ok",
            summary: `find ${resolvedDb}.${resolvedCol} ${docFilterJson.trim().slice(0, 80)}`,
            elapsedMs: meta.elapsedMs,
            rowCount: meta.totalItems,
          });
        } catch (err) {
          if (createdSessionId) {
            closeLeakedDocSession(createdSessionId);
            createdSessionId = null;
          }
          if (opId !== getTabSeq(originTabId, "doc")) return;
          if (isIpcError(err) && err.code === "CONFIRMATION_REQUIRED") {
            applyTabPatch(originTabId, {
              isDocLoading: false,
              activeDocRequestId: null,
              pendingDocConfirmation: {
                kind: "find",
                database: resolvedDb,
                collection: resolvedCol,
                filterJson: docFilterJson,
                projectionJson: docProjectionJson,
                sortJson: docSortJson,
                limit: docLimit,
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

      async executeDocumentAggregate(confirmedDangerous = false) {
        const originTabId = get().activeTabId;
        const state = get();
        const snap =
          confirmedDangerous && state.pendingDocConfirmation?.kind === "aggregate"
            ? state.pendingDocConfirmation
            : null;
        const connection = state.connection;
        const docDatabase = snap?.database ?? state.docDatabase;
        const docCollection = snap?.collection ?? state.docCollection;
        const docPipelineJson = snap?.pipelineJson ?? state.docPipelineJson;
        const docPageSize = state.docPageSize;
        if (!connection) {
          applyTabPatch(originTabId, {
            errorMessage: "Connect to a document database before running an aggregation pipeline.",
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
        const resolvedDb = docDatabase.trim() || "admin";
        const resolvedCol = docCollection.trim();
        await get().closeNdjsonSession();
        const opId = bumpTabSeq(originTabId, "doc");
        const requestId = generateUuid();
        applyTabPatch(originTabId, {
          isDocLoading: true,
          activeDocRequestId: requestId,
          pendingDocConfirmation: null,
          errorMessage: null,
        });

        let createdSessionId: string | null = null;
        const closeLeakedDocSession = (sid: string | null) => {
          if (!sid) return;
          if (ipc.closeNdjsonSession) {
            void ipc.closeNdjsonSession(sid).catch(() => undefined);
          } else if (ipc.closeResultSession) {
            void ipc.closeResultSession(sid).catch(() => undefined);
          }
        };

        try {
          const meta = await ipc.executeDocumentAggregate({
            connectionId: targetConnId,
            database: resolvedDb,
            collection: resolvedCol,
            pipelineJson: docPipelineJson.trim() || "[]",
            confirmedDangerous,
            requestId,
          });
          createdSessionId = meta.sessionId;

          const liveTab = getTabById(originTabId);
          if (
            opId !== getTabSeq(originTabId, "doc") ||
            !liveTab?.connection ||
            liveTab.connection.connectionId !== targetConnId
          ) {
            closeLeakedDocSession(createdSessionId);
            createdSessionId = null;
            return;
          }

          const docs =
            meta.totalItems > 0 ? await ipc.fetchNdjsonPage(meta.sessionId, 0, docPageSize) : [];

          const afterFetchTab = getTabById(originTabId);
          if (
            opId !== getTabSeq(originTabId, "doc") ||
            !afterFetchTab?.connection ||
            afterFetchTab.connection.connectionId !== targetConnId
          ) {
            closeLeakedDocSession(createdSessionId);
            createdSessionId = null;
            return;
          }

          createdSessionId = null;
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
          if (createdSessionId) {
            closeLeakedDocSession(createdSessionId);
            createdSessionId = null;
          }
          if (opId !== getTabSeq(originTabId, "doc")) return;
          if (isIpcError(err) && err.code === "CONFIRMATION_REQUIRED") {
            applyTabPatch(originTabId, {
              isDocLoading: false,
              activeDocRequestId: null,
              pendingDocConfirmation: {
                kind: "aggregate",
                database: resolvedDb,
                collection: resolvedCol,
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

      async insertDocument(documentJson, confirmedDangerous = false, targetOverride) {
        const originTabId = get().activeTabId;
        const { connection, docDatabase, docCollection } = get();
        const targetDb = (targetOverride?.database ?? docDatabase).trim() || "admin";
        const targetCol = (targetOverride?.collection ?? docCollection).trim();
        if (!connection || !ipc.insertDocument || !targetCol) {
          return false;
        }
        applyTabPatch(originTabId, { pendingDocConfirmation: null, errorMessage: null });
        try {
          const resp = await ipc.insertDocument({
            connectionId: connection.connectionId,
            database: targetDb,
            collection: targetCol,
            documentJson,
            confirmedDangerous,
          });
          useToastStore.getState().pushToast(`Inserted document (${resp.insertedId})`, "success");
          await get().executeDocumentFind();
          return true;
        } catch (err) {
          if (isIpcError(err) && err.code === "CONFIRMATION_REQUIRED") {
            applyTabPatch(originTabId, {
              pendingDocConfirmation: {
                kind: "insert",
                database: targetDb,
                collection: targetCol,
                documentJson,
                reason: err.message,
              },
            });
            return false;
          }
          applyTabPatch(originTabId, { errorMessage: formatError(err) });
          return false;
        }
      },

      async replaceDocument(filterJson, replacementJson, confirmedDangerous = false, targetOverride) {
        const originTabId = get().activeTabId;
        const { connection, docDatabase, docCollection } = get();
        const targetDb = (targetOverride?.database ?? docDatabase).trim() || "admin";
        const targetCol = (targetOverride?.collection ?? docCollection).trim();
        if (!connection || !ipc.replaceDocument || !targetCol) {
          return false;
        }
        applyTabPatch(originTabId, { pendingDocConfirmation: null, errorMessage: null });
        try {
          const resp = await ipc.replaceDocument({
            connectionId: connection.connectionId,
            database: targetDb,
            collection: targetCol,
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
                database: targetDb,
                collection: targetCol,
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

      async deleteDocument(filterJson, confirmedDangerous = false, targetOverride) {
        const originTabId = get().activeTabId;
        const { connection, docDatabase, docCollection } = get();
        const targetDb = (targetOverride?.database ?? docDatabase).trim() || "admin";
        const targetCol = (targetOverride?.collection ?? docCollection).trim();
        if (!connection || !ipc.deleteDocument || !targetCol) {
          return false;
        }
        applyTabPatch(originTabId, { pendingDocConfirmation: null, errorMessage: null });
        try {
          const resp = await ipc.deleteDocument({
            connectionId: connection.connectionId,
            database: targetDb,
            collection: targetCol,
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
              pendingDocConfirmation: {
                kind: "delete",
                database: targetDb,
                collection: targetCol,
                filterJson,
                reason: err.message,
              },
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
        const targetOverride =
          pending.database || pending.collection
            ? {
                ...(pending.database ? { database: pending.database } : {}),
                ...(pending.collection ? { collection: pending.collection } : {}),
              }
            : undefined;
        switch (pending.kind) {
          case "find":
            await get().executeDocumentFind(true);
            break;
          case "aggregate":
            await get().executeDocumentAggregate(true);
            break;
          case "insert":
            applyTabPatch(get().activeTabId, { pendingDocConfirmation: null });
            await get().insertDocument(pending.documentJson, true, targetOverride);
            break;
          case "replace":
            applyTabPatch(get().activeTabId, { pendingDocConfirmation: null });
            await get().replaceDocument(
              pending.filterJson,
              pending.replacementJson,
              true,
              targetOverride,
            );
            break;
          case "delete":
            applyTabPatch(get().activeTabId, { pendingDocConfirmation: null });
            await get().deleteDocument(pending.filterJson, true, targetOverride);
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

      async exportCurrentDocuments(format, scope, csvFormulaGuard = true) {
        const { docSessionId, documents } = get();
        if (scope === "all" && docSessionId && ipc.exportNdjsonSession) {
          try {
            const resp = await ipc.exportNdjsonSession({
              resultId: docSessionId,
              format,
              csvFormulaGuard,
            });
            const { downloadTextFile } = await import("../utils/exportData");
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
        const { downloadTextFile, exportDocuments } = await import("../utils/exportData");
        const content = exportDocuments(documents, format, csvFormulaGuard);
        downloadTextFile(content, `cairn-documents-page.${format}`);
        useToastStore
          .getState()
          .pushToast(
            `Exported ${documents.length.toLocaleString()} page documents (${format.toUpperCase()})`,
            "success",
          );
      },

      async exportCurrentDocumentsToFile(format, fileName, csvFormulaGuard = true) {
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
          pushFileSavedToast(
            `Saved ${resp.rowsExported.toLocaleString()} documents to ${resp.path}`,
            resp.path,
          );
          return resp.path;
        } catch (err) {
          applyTabPatch(get().activeTabId, { errorMessage: formatError(err) });
          return null;
        }
      },

      async closeNdjsonSession(tabIdOverride) {
        const originTabId = tabIdOverride ?? get().activeTabId;
        const prevSession = getTabById(originTabId)?.docSessionId ?? null;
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

      async scanKvKeys(cursor = 0, cursorTokenOverride, tabIdOverride) {
        const originTabId = tabIdOverride ?? get().activeTabId;
        const tab = getTabById(originTabId);
        const connection = tab?.connection;
        const kvPattern = tab?.kvPattern ?? get().kvPattern;
        const kvCount = get().kvCount;
        const kvDelimiter = tab?.kvDelimiter ?? get().kvDelimiter;
        const kvScanAppend = tab?.kvScanAppend ?? get().kvScanAppend;
        const kvKeyMetadata = tab?.kvKeyMetadata ?? get().kvKeyMetadata;
        const kvNextCursorToken = tab?.kvNextCursorToken ?? get().kvNextCursorToken;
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
          let currentCount = Object.keys(nextMeta).length;
          let cappedKeys = false;
          for (const k of resp.page.keys) {
            if (!(k.key in nextMeta)) {
              if (currentCount >= MAX_KV_LOADED_KEYS) {
                cappedKeys = true;
                break;
              }
              currentCount += 1;
            }
            nextMeta[k.key] = k;
          }
          if (cappedKeys) {
            useToastStore
              .getState()
              .pushToast(
                `Loaded key cache capped at ${MAX_KV_LOADED_KEYS.toLocaleString()} keys to conserve memory. Narrow the SCAN pattern to inspect specific prefixes.`,
                "warning",
              );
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
        const redactedDisplay = redactKvCommandForDisplay(parts);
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
              `> ${redactedDisplay}`,
              `${outcome.reply_text} (${outcome.elapsed_ms} ms)`,
            ].slice(-MAX_KV_CLI_LINES),
          });
          appendActivity({
            tabId: originTabId,
            engine: conn.engine,
            category: "kv",
            status: "ok",
            summary: redactedDisplay,
            elapsedMs: outcome.elapsed_ms,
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
              `> ${redactedDisplay}`,
              `ERROR: ${msg}`,
            ].slice(-MAX_KV_CLI_LINES),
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

      openAiDrawer(mode, presetPrompt) {
        set((state) => ({
          aiDrawerOpen: true,
          aiDrawerMode: mode ?? state.aiDrawerMode,
          aiError: null,
          ...(presetPrompt !== undefined ? { aiDraftPrompt: presetPrompt } : {}),
        }));
        void get().loadAiConfig();
      },

      closeAiDrawer() {
        set({ aiDrawerOpen: false });
      },

      setAiDrawerMode(mode) {
        set({ aiDrawerMode: mode, aiError: null });
      },

      setAiDraftPrompt(draft) {
        set({ aiDraftPrompt: draft });
      },

      setAiAutoRunReadOnly(enabled) {
        set({ aiAutoRunReadOnly: enabled });
      },

      setAiIncludeSchema(enabled) {
        set({ aiIncludeSchema: enabled });
      },

      setAiRequireSchemaApproval(required) {
        set({
          aiRequireSchemaApproval: required,
          ...(required ? { aiSchemaApprovedForSession: false } : {}),
        });
      },

      approveAiSchemaForSession() {
        set({ aiSchemaApprovedForSession: true });
      },

      setAiAlwaysAllowReadOnlyExec(enabled) {
        set({ aiAlwaysAllowReadOnlyExec: enabled });
      },

      async loadAiConfig() {
        const effectiveAirGapped = Boolean(
          get().securityPolicy?.airGapped || get().appSettings.air_gapped,
        );
        if (!canInvokeNativeIpc() || !ipc.getAiConfig) {
          const preview = buildPreviewAiConfig(effectiveAirGapped);
          set((state) => ({
            aiConfig: preview,
            aiIncludeSchema:
              state.aiConfig === null ? preview.includeSchemaContext : state.aiIncludeSchema,
          }));
          return preview;
        }
        try {
          const cfg = await ipc.getAiConfig();
          set((state) => ({
            aiConfig: cfg,
            aiIncludeSchema:
              state.aiConfig === null ? cfg.includeSchemaContext : state.aiIncludeSchema,
          }));
          return cfg;
        } catch (err) {
          set({ aiError: formatError(err) });
          return null;
        }
      },

      async saveAiConfig(request) {
        const effectiveAirGapped = Boolean(
          get().securityPolicy?.airGapped || get().appSettings.air_gapped,
        );
        set({ aiError: null, aiTestResult: null });
        try {
          const updated =
            canInvokeNativeIpc() && ipc.saveAiConfig
              ? await ipc.saveAiConfig(request)
              : await tauriIpcClient.saveAiConfig!(request).then((cfg) => ({
                  ...cfg,
                  airGapped: effectiveAirGapped,
                  blockedByAirGap:
                    effectiveAirGapped &&
                    !(
                      cfg.provider === "openai_compatible" &&
                      Boolean(cfg.baseUrl?.match(/^https?:\/\/(127\.0\.0\.1|localhost|\[::1\])(?::\d+)?/i))
                    ),
                }));
          set({
            aiConfig: updated,
            aiIncludeSchema: updated.includeSchemaContext,
          });
          return updated;
        } catch (err) {
          set({ aiError: formatError(err) });
          return null;
        }
      },

      async clearAiCredentials(provider) {
        const effectiveAirGapped = Boolean(
          get().securityPolicy?.airGapped || get().appSettings.air_gapped,
        );
        set({ aiError: null, aiTestResult: null });
        try {
          const updated =
            canInvokeNativeIpc() && ipc.clearAiCredentials
              ? await ipc.clearAiCredentials(provider)
              : await tauriIpcClient.clearAiCredentials!(provider).then((cfg) => ({
                  ...cfg,
                  airGapped: effectiveAirGapped,
                  blockedByAirGap:
                    effectiveAirGapped &&
                    !(
                      cfg.provider === "openai_compatible" &&
                      Boolean(cfg.baseUrl?.match(/^https?:\/\/(127\.0\.0\.1|localhost|\[::1\])(?::\d+)?/i))
                    ),
                }));
          set({ aiConfig: updated });
          return updated;
        } catch (err) {
          set({ aiError: formatError(err) });
          return null;
        }
      },

      async testAiConnection(request) {
        const state = get();
        const effectiveAirGapped = Boolean(
          state.securityPolicy?.airGapped || state.appSettings.air_gapped || state.aiConfig?.airGapped,
        );
        set({ aiTestingConnection: true, aiError: null, aiTestResult: null });
        try {
          const result =
            canInvokeNativeIpc() && ipc.testAiConnection
              ? await ipc.testAiConnection(request ?? null)
              : effectiveAirGapped
                ? {
                    ok: false,
                    provider: request?.provider ?? state.aiConfig?.provider ?? "anthropic",
                    model: request?.model ?? state.aiConfig?.effectiveModel ?? "",
                    latencyMs: 0,
                    detail: "AI requests to external providers are blocked in Air-Gapped offline mode.",
                  }
                : await tauriIpcClient.testAiConnection!(request ?? null);
          set({ aiTestResult: result, aiTestingConnection: false });
          return result;
        } catch (err) {
          const msg = formatError(err);
          set({
            aiTestingConnection: false,
            aiError: msg,
            aiTestResult: {
              ok: false,
              provider: request?.provider ?? state.aiConfig?.provider ?? "anthropic",
              model: request?.model ?? state.aiConfig?.effectiveModel ?? "",
              latencyMs: 0,
              detail: msg,
            },
          });
          return null;
        }
      },

      async sendAiAssist(req) {
        const trimmedPrompt = req.prompt.trim();
        if (!trimmedPrompt) {
          return null;
        }

        const state = get();
        const originTabId = state.activeTabId;
        const originTab = getTabById(originTabId);
        const effectiveAirGapped = Boolean(
          state.securityPolicy?.airGapped ||
            state.appSettings.air_gapped ||
            state.aiConfig?.airGapped,
        );
        const blockedByAirGap =
          effectiveAirGapped && (state.aiConfig ? state.aiConfig.blockedByAirGap : true);
        if (blockedByAirGap) {
          set({
            aiError: "AI requests to external providers are blocked in Air-Gapped offline mode.",
          });
          return null;
        }

        const existingMessages = state.aiMessagesByTab[originTabId] ?? [];
        const history: AiChatMessage[] = buildAlternatingAiHistory(existingMessages, 12);

        const userEntry: AiChatEntry = {
          id: `ai-u-${Date.now()}-${Math.random().toString(16).slice(2, 8)}`,
          role: "user",
          content: trimmedPrompt,
          taskKind: req.taskKind,
          timestampMs: Date.now(),
        };

        set((prev) => ({
          aiLoading: true,
          aiError: null,
          aiMessagesByTab: {
            ...prev.aiMessagesByTab,
            [originTabId]: [...(prev.aiMessagesByTab[originTabId] ?? []), userEntry].slice(
              -MAX_AI_MESSAGES_PER_TAB,
            ),
          },
        }));

        const activeSqlContext =
          req.currentSql !== undefined
            ? req.currentSql
            : originTab?.paradigm === "document"
              ? originTab.docMode === "aggregate"
                ? originTab.docPipelineJson
                : originTab.docFilterJson
              : originTab?.sql ?? null;

        const payload: AiAssistRequest = {
          sessionId: originTab?.connection?.connectionId ?? null,
          taskKind: req.taskKind,
          prompt: trimmedPrompt,
          history,
          currentSql: activeSqlContext,
          errorMessage: req.errorMessage ?? null,
          explainPlanSummary: req.explainPlanSummary ?? null,
          locale: useI18nStore.getState().locale,
          includeSchemaContext: req.includeSchemaContext ?? state.aiIncludeSchema,
        };

        try {
          const resp =
            canInvokeNativeIpc() && ipc.aiAssist
              ? await ipc.aiAssist(payload)
              : await tauriIpcClient.aiAssist!(payload);

          const assistantEntry: AiChatEntry = {
            id: `ai-a-${Date.now()}-${Math.random().toString(16).slice(2, 8)}`,
            role: "assistant",
            content: resp.reply,
            taskKind: req.taskKind,
            suggestedQueries: resp.suggestedQueries,
            provider: resp.provider,
            model: resp.model,
            usage: resp.usage ?? null,
            contextSummary: resp.contextSummary ?? null,
            timestampMs: Date.now(),
          };

          set((prev) => {
            const tabStillExists = prev.tabs.some((t) => t.id === originTabId);
            if (!tabStillExists) {
              return { aiLoading: false };
            }
            return {
              aiLoading: false,
              aiMessagesByTab: {
                ...prev.aiMessagesByTab,
                [originTabId]: [...(prev.aiMessagesByTab[originTabId] ?? []), assistantEntry].slice(
                  -MAX_AI_MESSAGES_PER_TAB,
                ),
              },
            };
          });

          // Safe auto-run: ONLY when explicitly enabled by user, task is generate_query,
          // exactly ONE suggested query is strictly read-only (safety === "read" && canAutoRunReadOnly),
          // and routed through applyAiQueryToEditor(..., true) so PreExecutionPolicy ALWAYS applies!
          const fresh = get();
          if (
            !req.noAutoRun &&
            fresh.aiAutoRunReadOnly &&
            req.taskKind === "generate_query" &&
            resp.suggestedQueries.length === 1
          ) {
            const onlyQuery = resp.suggestedQueries[0];
            if (
              onlyQuery &&
              onlyQuery.safety === "read" &&
              onlyQuery.canAutoRunReadOnly === true &&
              fresh.activeTabId === originTabId &&
              Boolean(fresh.connection)
            ) {
              await fresh.applyAiQueryToEditor(onlyQuery, true);
            }
          }

          return resp;
        } catch (err) {
          const msg = formatError(err);
          // Keep the error visible and mark the failed unanswered user turn so retries never send consecutive user roles
          set((prev) => {
            const tabMsgs = prev.aiMessagesByTab[originTabId];
            if (!tabMsgs) {
              return { aiLoading: false, aiError: msg };
            }
            return {
              aiLoading: false,
              aiError: msg,
              aiMessagesByTab: {
                ...prev.aiMessagesByTab,
                [originTabId]: tabMsgs.map((m) =>
                  m.id === userEntry.id ? { ...m, failed: true, errorText: msg } : m,
                ),
              },
            };
          });
          return null;
        }
      },

      clearAiHistory(tabIdOverride) {
        const targetId = tabIdOverride ?? get().activeTabId;
        set((state) => {
          const next = { ...state.aiMessagesByTab };
          delete next[targetId];
          return { aiMessagesByTab: next, aiError: null };
        });
      },

      async applyAiQueryToEditor(suggested, autoRun = false) {
        const state = get();
        const lang = (suggested.language || "").trim().toLowerCase();
        const queryText = suggested.query.trim();
        if (!queryText) return;

        const isDocLang =
          lang === "json" ||
          lang === "mongodb" ||
          lang === "mql" ||
          (state.activeParadigm === "document" && lang !== "sql" && lang !== "redis");
        const isKvLang =
          lang === "redis" ||
          lang === "valkey" ||
          lang === "memcached" ||
          (state.activeParadigm === "key_value" && lang !== "sql" && lang !== "json");

        if (isDocLang) {
          state.setActiveParadigm("document");
          if (queryText.startsWith("[")) {
            state.setDocMode("aggregate");
            state.setDocPipelineJson(queryText);
            if (autoRun) {
              await get().executeDocumentAggregate(false);
            }
          } else {
            state.setDocMode("find");
            state.setDocFilterJson(queryText);
            if (autoRun) {
              await get().executeDocumentFind(false);
            }
          }
          return;
        }

        if (isKvLang) {
          state.setActiveParadigm("key_value");
          const tokens: string[] = [];
          const regex = /"((?:\\.|[^"\\])*)"|'((?:\\.|[^'\\])*)'|(\S+)/g;
          let match: RegExpExecArray | null;
          while ((match = regex.exec(queryText)) !== null) {
            const tok = match[1] ?? match[2] ?? match[3];
            if (tok !== undefined) {
              tokens.push(tok);
            }
          }
          if (tokens.length > 0 && tokens[0]?.toUpperCase() === "SCAN") {
            const matchIdx = tokens.findIndex((t) => t.toUpperCase() === "MATCH");
            if (matchIdx !== -1 && tokens[matchIdx + 1]) {
              state.setKvPattern(tokens[matchIdx + 1]!);
            }
          }
          if (autoRun && tokens.length > 0) {
            await get().runKvCommand(tokens, false);
          }
          return;
        }

        // Default Relational SQL path: always go through executeSqlText with confirmedDangerous=false
        // so Read-Only mode, Production tag, and PreExecutionPolicy confirmation dialog ALWAYS apply.
        state.setActiveParadigm("relational");
        state.setWorkspaceMode("query");
        state.setSql(queryText);
        if (autoRun) {
          await get().executeSqlText(queryText, {
            confirmedDangerous: false,
            updateEditor: true,
          });
        }
      },

      applyCloudPreset(preset, discovered) {
        const ca = preset.cloudAuth;
        const extra = preset.extraOptions ?? {};
        const engine = preset.engine;
        const endpoint =
          discovered?.endpointUrl ??
          extra["endpointUrl"] ??
          (preset.host && /^https?:\/\//i.test(preset.host) ? preset.host : "");
        const defaultPort = DEFAULT_PORTS[engine] ?? "";

        const patch: Partial<SessionState> = {
          ...EMPTY_SECRET_PATCH,
          selectedProfileId: null,
          profileName: preset.name || discovered?.name || getEngineMeta(engine).label,
          engine,
          host: preset.host ?? "127.0.0.1",
          port: preset.port !== undefined && preset.port !== null ? String(preset.port) : defaultPort,
          database: preset.database ?? "",
          tlsEnabled: Boolean(preset.tlsEnabled),
          endpointUrl: endpoint,
          cloudProvider: ca?.provider ?? discovered?.provider ?? "",
          cloudAuthMode: ca?.auth_mode ?? "none",
          awsProfile: ca?.aws_profile ?? "",
          awsRegion: ca?.aws_region ?? discovered?.region ?? "us-east-1",
          awsRoleArn: ca?.aws_role_arn ?? "",
          gcpProjectId: ca?.gcp_project_id ?? "",
          gcpCloudSqlInstance: ca?.gcp_cloud_sql_instance ?? "",
          azureTenantId: ca?.azure_tenant_id ?? "",
          azureClientId: ca?.azure_client_id ?? "",
          azureSubscriptionId: ca?.azure_subscription_id ?? "",
          azureScope: ca?.azure_scope ?? "",
          athenaWorkgroup: ca?.athena_workgroup ?? "primary",
          athenaCatalog: ca?.athena_catalog ?? "AwsDataCatalog",
          athenaOutputLocation: ca?.athena_output_location ?? "",
          bigqueryProjectId:
            engine === "big_query" ? (ca?.gcp_project_id ?? "") : get().bigqueryProjectId,
          bigqueryDataset:
            engine === "big_query" ? (preset.database ?? "") : get().bigqueryDataset,
          spannerProjectId:
            engine === "cloud_spanner" ? (ca?.gcp_project_id ?? "") : get().spannerProjectId,
          spannerInstanceId:
            engine === "cloud_spanner"
              ? (extra["instanceId"] ?? discovered?.metadata?.["instance"] ?? "")
              : get().spannerInstanceId,
          spannerDatabaseId:
            engine === "cloud_spanner" ? (preset.database ?? "") : get().spannerDatabaseId,
          firestoreProjectId:
            engine === "firestore" ? (ca?.gcp_project_id ?? "") : get().firestoreProjectId,
          firestoreDatabase:
            engine === "firestore"
              ? (ca?.firestore_database ?? preset.database ?? "(default)")
              : get().firestoreDatabase,
          firestoreAuthMode: engine === "firestore" ? "gcp_adc" : get().firestoreAuthMode,
          cosmosAuthMode:
            engine === "cosmos_db"
              ? ca?.auth_mode && ca.auth_mode !== "none"
                ? "entra_id"
                : "master_key"
              : get().cosmosAuthMode,
          errorMessage: null,
        };

        set(patch);
      },

      async listAwsProfiles() {
        if (!ipc.listAwsProfiles) {
          return [];
        }
        try {
          return await ipc.listAwsProfiles();
        } catch {
          return [];
        }
      },

      async detectGcpAdc() {
        if (!ipc.detectGcpAdc) {
          return null;
        }
        try {
          return await ipc.detectGcpAdc();
        } catch {
          return null;
        }
      },

      async startAzureDeviceLogin(req) {
        if (!ipc.startAzureDeviceLogin) {
          throw new Error("Azure Entra ID device login IPC is not available.");
        }
        return ipc.startAzureDeviceLogin(req);
      },

      async pollAzureDeviceLogin(req) {
        if (!ipc.pollAzureDeviceLogin) {
          throw new Error("Azure Entra ID device login polling IPC is not available.");
        }
        return ipc.pollAzureDeviceLogin(req);
      },

      async discoverCloudResources(req) {
        const state = get();
        const airGapped = Boolean(state.securityPolicy?.airGapped || state.appSettings.air_gapped);
        if (airGapped) {
          throw new Error("Air-Gapped offline mode disables external cloud resource discovery.");
        }
        if (!ipc.discoverCloudResources) {
          throw new Error("Cloud Explorer discovery IPC is not available.");
        }
        return ipc.discoverCloudResources(req);
      },

      async refreshDbObjects(connectionId, schema) {
        const targetConnId = connectionId ?? get().connection?.connectionId;
        if (!targetConnId) {
          return null;
        }
        set((prev) => ({
          dbObjectsLoadingByConnection: {
            ...prev.dbObjectsLoadingByConnection,
            [targetConnId]: true,
          },
        }));
        try {
          const resp =
            canInvokeNativeIpc() && ipc.listDbObjectsIpc
              ? await ipc.listDbObjectsIpc({
                  connectionId: targetConnId,
                  schema: schema ?? null,
                })
              : await tauriIpcClient.listDbObjectsIpc!({
                  connectionId: targetConnId,
                  schema: schema ?? null,
                });
          set((prev) => ({
            dbObjectsByConnection: {
              ...prev.dbObjectsByConnection,
              [targetConnId]: resp,
            },
            dbObjectsLoadingByConnection: {
              ...prev.dbObjectsLoadingByConnection,
              [targetConnId]: false,
            },
          }));
          return resp;
        } catch (err) {
          set((prev) => ({
            dbObjectsLoadingByConnection: {
              ...prev.dbObjectsLoadingByConnection,
              [targetConnId]: false,
            },
          }));
          useToastStore
            .getState()
            .pushToast(`Could not load DB objects: ${formatError(err)}`, "warning");
          return null;
        }
      },

      async refreshActiveSessions(connectionId) {
        const targetConnId = connectionId ?? get().connection?.connectionId;
        if (!targetConnId) {
          set({
            activeSessions: [],
            activeSessionsWarnings: [],
            isLoadingActiveSessions: false,
            activeSessionsError: null,
          });
          return null;
        }
        set({ isLoadingActiveSessions: true, activeSessionsError: null });
        try {
          const resp =
            canInvokeNativeIpc() && ipc.listActiveSessionsIpc
              ? await ipc.listActiveSessionsIpc({ connectionId: targetConnId })
              : await tauriIpcClient.listActiveSessionsIpc!({ connectionId: targetConnId });
          set({
            activeSessions: resp.sessions,
            activeSessionsWarnings: resp.warnings,
            isLoadingActiveSessions: false,
            activeSessionsError: null,
          });
          return resp;
        } catch (err) {
          set({
            isLoadingActiveSessions: false,
            activeSessionsError: formatError(err),
          });
          return null;
        }
      },

      refreshLiveTemplates() {
        set({ liveTemplates: listLiveTemplates() });
      },

      saveCurrentWorkspace(name) {
        const trimmed = name.trim();
        if (!trimmed) {
          return null;
        }
        const state = get();
        const savedCurrent = snapshotActiveTabFromState(state);
        const syncedTabs = state.tabs.map((t) =>
          t.id === state.activeTabId ? { ...savedCurrent, sqlDirty: false } : { ...t, sqlDirty: false },
        );
        const activeIdx = Math.max(
          0,
          syncedTabs.findIndex((t) => t.id === state.activeTabId),
        );
        const snapshot = saveWorkspaceSnapshot({
          name: trimmed,
          activeTabIndex: activeIdx,
          tabs: syncedTabs.map((t) => ({
            title: t.title,
            sql: t.sql,
            viewMode: t.sqlViewMode,
          })),
        });
        set({ tabs: syncedTabs, savedWorkspaces: listSavedWorkspaces() });
        return snapshot;
      },

      hasUnsavedWorkspaceChanges() {
        if (useStagingStore.getState().pendingCount() > 0) {
          return true;
        }
        const state = get();
        const currentActive = snapshotActiveTabFromState(state);
        const syncedTabs = state.tabs.map((t) =>
          t.id === state.activeTabId ? currentActive : t,
        );
        return syncedTabs.some((t) => {
          if (t.sqlDirty) return true;
          const stagedCount =
            Object.keys(t.staging.updates).length +
            t.staging.inserts.length +
            Object.keys(t.staging.deletes).length;
          return stagedCount > 0;
        });
      },

      restoreSavedWorkspace(id, options) {
        const confirmed =
          typeof options === "boolean" ? options : Boolean(options?.confirmed);
        const list = listSavedWorkspaces();
        const snapshot =
          list.find((w) => w.id === id) ?? get().savedWorkspaces.find((w) => w.id === id);
        if (!snapshot || snapshot.tabs.length === 0) {
          return false;
        }
        if (!confirmed && get().hasUnsavedWorkspaceChanges()) {
          return false;
        }
        const state = get();
        const currentActive = snapshotActiveTabFromState(state);
        const restoredTabs: WorkspaceTab[] = snapshot.tabs.map((savedTab, idx) => {
          tabCounter += 1;
          const nextTab = createWorkspaceTab(
            `tab-${tabCounter}-${Date.now()}-${idx}`,
            savedTab.title,
            "relational",
            savedTab.sql,
          );
          nextTab.sqlViewMode = savedTab.viewMode === "notebook" ? "notebook" : "editor";
          nextTab.workspaceMode = "query";
          nextTab.sqlDirty = false;
          return nextTab;
        });

        const targetIdx = Math.max(
          0,
          Math.min(snapshot.activeTabIndex, restoredTabs.length - 1),
        );
        const activeRestored = restoredTabs[targetIdx]!;

        // Keep live connection/schema context on the active restored tab if currently connected
        if (currentActive.connection) {
          activeRestored.connection = currentActive.connection;
          activeRestored.connectedMeta = currentActive.connectedMeta;
          activeRestored.schema = currentActive.schema;
          activeRestored.databases = currentActive.databases;
          activeRestored.activeDatabase = currentActive.activeDatabase;
          activeRestored.activeSchema = currentActive.activeSchema;
        }

        useStagingStore.getState().loadSnapshot(activeRestored.staging);
        set({
          tabs: restoredTabs,
          savedWorkspaces: list,
          ...hydrateStateFromTab(activeRestored),
        });
        persistTabsLayoutSafe(restoredTabs, activeRestored.id);
        return true;
      },

      deleteSavedWorkspace(id) {
        const deleted = deleteSavedWorkspaceStorage(id);
        set({ savedWorkspaces: listSavedWorkspaces() });
        return deleted;
      },

      async runAiAdvisor(mode, context) {
        const trimmedPrompt = context.prompt.trim();
        if (!trimmedPrompt) {
          return null;
        }
        const state = get();
        const originTab = getTabById(state.activeTabId);
        const effectiveAirGapped = Boolean(
          state.securityPolicy?.airGapped ||
            state.appSettings.air_gapped ||
            state.aiConfig?.airGapped,
        );
        const blockedByAirGap =
          effectiveAirGapped && (state.aiConfig ? state.aiConfig.blockedByAirGap : true);
        if (blockedByAirGap) {
          set({
            aiError: "AI requests to external providers are blocked in Air-Gapped offline mode.",
          });
          return null;
        }

        const payload: AiAssistRequest = {
          sessionId: originTab?.connection?.connectionId ?? null,
          taskKind: mode,
          prompt: trimmedPrompt,
          history: [],
          currentSql: context.migrationDdl ?? context.currentSql ?? originTab?.sql ?? null,
          errorMessage: null,
          explainPlanSummary: context.explainPlanSummary ?? null,
          locale: useI18nStore.getState().locale,
          includeSchemaContext: context.includeSchemaContext ?? state.aiIncludeSchema,
        };

        try {
          const resp =
            canInvokeNativeIpc() && ipc.aiAssist
              ? await ipc.aiAssist(payload)
              : await tauriIpcClient.aiAssist!(payload);
          return {
            ...resp,
            contextSummary: {
              tablesIncluded: resp.contextSummary?.tablesIncluded ?? 0,
              columnsIncluded: resp.contextSummary?.columnsIncluded ?? 0,
              rowsSent: 0,
            },
          };
        } catch (err) {
          set({ aiError: formatError(err) });
          throw err;
        }
      },

      async runInlineAiEdit(req) {
        const trimmedPrompt = req.prompt.trim();
        if (!trimmedPrompt) {
          return null;
        }
        const state = get();
        const originTab = getTabById(state.activeTabId);
        const effectiveAirGapped = Boolean(
          state.securityPolicy?.airGapped ||
            state.appSettings.air_gapped ||
            state.aiConfig?.airGapped,
        );
        const blockedByAirGap =
          effectiveAirGapped && (state.aiConfig ? state.aiConfig.blockedByAirGap : true);
        if (blockedByAirGap) {
          set({
            aiError: "AI requests to external providers are blocked in Air-Gapped offline mode.",
          });
          return null;
        }

        const targetSql = req.selectedText?.trim() ? req.selectedText : req.currentSql;
        const payload: AiAssistRequest = {
          sessionId: originTab?.connection?.connectionId ?? null,
          taskKind: "inline_edit",
          prompt: trimmedPrompt,
          history: [],
          currentSql: targetSql || null,
          errorMessage: null,
          explainPlanSummary: null,
          locale: useI18nStore.getState().locale,
          includeSchemaContext: req.includeSchemaContext ?? state.aiIncludeSchema,
        };

        const resp =
          canInvokeNativeIpc() && ipc.aiAssist
            ? await ipc.aiAssist(payload)
            : await tauriIpcClient.aiAssist!(payload);

        let proposedSql = resp.suggestedQueries[0]?.query?.trim() ?? "";
        if (!proposedSql && resp.reply) {
          const fenceMatch = /```(?:sql|postgresql|postgres|mysql|sqlite)?\s*\n([\s\S]*?)```/i.exec(
            resp.reply,
          );
          if (fenceMatch?.[1]?.trim()) {
            proposedSql = fenceMatch[1].trim();
          } else {
            proposedSql = resp.reply.trim();
          }
        }
        if (!proposedSql) {
          return null;
        }
        return {
          proposedSql,
          summary: resp.suggestedQueries[0]?.summary ?? undefined,
          model: resp.model,
          rowsSent: 0,
        };
      },
    };
  });

  return store;
}

export const useSessionStore = createSessionStore();
