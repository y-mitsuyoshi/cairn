import { invoke } from "@tauri-apps/api/core";
import { tableFromIPC } from "apache-arrow";

import { parseNdjsonSlice } from "../utils/documentUtils";

export type EngineId =
  | "postgres"
  | "mysql"
  | "maria_db"
  | "ti_db"
  | "sqlite"
  | "cloud_spanner"
  | "mongo_db"
  | "redis"
  | "valkey";

export type EnvironmentTag = "development" | "staging" | "production";

export interface HealthStatus {
  ok: boolean;
  latency_ms: number;
  server_version: string | null;
  detail: string | null;
}

export interface TlsConfig {
  enabled: boolean;
  caCertPem?: string;
  clientCertPem?: string;
  clientKeyPem?: string;
  acceptInvalidCerts?: boolean;
}

export interface SshConnectInput {
  sshHost: string;
  sshPort?: number;
  username: string;
  password?: string;
  privateKeyPem?: string;
  passphrase?: string;
  trustOnFirstUse?: boolean;
}

export interface ConnectSqliteRequest {
  filePath?: string;
  profileId?: string;
  environment?: EnvironmentTag;
  readOnly?: boolean;
}

export interface ConnectPostgresRequest {
  profileId?: string;
  host: string;
  port?: number;
  database: string;
  username: string;
  password?: string;
  environment?: EnvironmentTag;
  readOnly?: boolean;
  tls?: TlsConfig;
  ssh?: SshConnectInput;
}

export interface ConnectMysqlRequest {
  profileId?: string;
  engine?: EngineId;
  host: string;
  port?: number;
  database?: string;
  username: string;
  password?: string;
  environment?: EnvironmentTag;
  readOnly?: boolean;
  tls?: TlsConfig;
  ssh?: SshConnectInput;
}

export interface ConnectSpannerSidecarRequest {
  profileId?: string;
  binaryPath?: string;
  expectedSha256?: string;
  projectId: string;
  instanceId: string;
  databaseId: string;
  dialect?: "google_sql" | "postgres";
  environment?: EnvironmentTag;
  readOnly?: boolean;
  staleReadSecs?: number;
  emulatorHost?: string;
}

export interface ConnectMongodbRequest {
  profileId?: string;
  connectionUri: string;
  defaultDatabase: string;
  environment?: EnvironmentTag;
  readOnly?: boolean;
  preferSecondaryRead?: boolean;
  defaultMaxTimeMs?: number;
}

export type RedisTopologyConfig =
  | { mode: "standalone"; url: string }
  | { mode: "cluster"; nodes: string[] }
  | {
      mode: "sentinel";
      sentinels: string[];
      service_name: string;
      username?: string;
      password?: string;
    };

export interface ConnectRedisRequest {
  profileId?: string;
  engine?: "redis" | "valkey";
  topology: RedisTopologyConfig;
  environment?: EnvironmentTag;
  readOnly?: boolean;
}

export interface ConnectionConfig {
  profile_id: string;
  name: string;
  engine: EngineId;
  environment: EnvironmentTag;
  read_only: boolean;
  host: string | null;
  port: number | null;
  database: string | null;
  username: string | null;
  file_path: string | null;
  tls_enabled: boolean;
  ssh_enabled: boolean;
}

export interface SaveProfileRequest {
  profile: ConnectionConfig;
  password?: string;
}

export interface AppSettings {
  air_gapped: boolean;
  default_page_size: number;
  theme: string;
}

export interface EffectiveSecurityPolicy {
  airGapped: boolean;
  updaterEnabled: boolean;
  requireSignedVersion: boolean;
  enforceReadOnlyProduction: boolean;
  managedByEnterprisePolicy: boolean;
  telemetryEnabled: boolean;
}

export interface ConnectResponse {
  connectionId: string;
  profileId?: string;
  engine: EngineId;
  environment: EnvironmentTag;
  readOnly: boolean;
  health: HealthStatus;
}

export interface ColumnMeta {
  name: string;
  data_type: string;
  nullable: boolean;
  is_primary_key: boolean;
  default_expr: string | null;
}

export interface IndexMeta {
  name: string;
  columns: string[];
  unique: boolean;
}

export interface TableMeta {
  name: string;
  kind: string;
  columns: ColumnMeta[];
  indexes: IndexMeta[];
}

export interface SchemaNamespace {
  name: string;
  tables: TableMeta[];
}

export interface RelationalSchema {
  namespaces: SchemaNamespace[];
}

export interface ColumnSummary {
  name: string;
  data_type: string;
  nullable: boolean;
}

export interface QueryResultMeta {
  session_id: string | null;
  columns: ColumnSummary[];
  total_rows: number;
  rows_affected: number | null;
  elapsed_ms: number;
  is_result_set: boolean;
}

export interface ExecuteSqlRequest {
  connectionId: string;
  sql: string;
  confirmedDangerous?: boolean;
  requestId?: string;
}

export interface ExecuteSqlResponse {
  requestId: string;
  result: QueryResultMeta;
}

export interface CollectionMeta {
  database: string;
  name: string;
  estimated_document_count: number | null;
}

export interface ExecuteDocumentFindRequest {
  connectionId: string;
  database: string;
  collection: string;
  filterJson: string;
  projectionJson?: string;
  sortJson?: string;
  limit?: number;
  maxTimeMs?: number;
}

export interface DocumentResultMeta {
  sessionId: string;
  totalItems: number;
  elapsedMs: number;
}

export type KvValueType =
  | "string"
  | "hash"
  | "list"
  | "set"
  | "z_set"
  | "stream"
  | "unknown";

export interface KvKeySummary {
  key: string;
  value_type: KvValueType | null;
  ttl_seconds: number | null;
}

export interface KvScanPage {
  next_cursor: number;
  keys: KvKeySummary[];
}

export interface KvTreeNode {
  segment: string;
  full_prefix: string;
  is_leaf_key: boolean;
  key_count: number;
  children: KvTreeNode[];
}

export interface KvScanResponse {
  page: KvScanPage;
  tree: KvTreeNode[];
}

export interface KvValueEntry {
  key: string;
  value_type: KvValueType;
  ttl_seconds: number | null;
  payload_json: string;
}

export interface ExecuteKvCommandRequest {
  connectionId: string;
  command: string[];
  confirmedDangerous?: boolean;
}

export interface KvCommandOutcome {
  reply_text: string;
  elapsed_ms: number;
}

export interface IpcError {
  code: string;
  message: string;
}

export function isIpcError(err: unknown): err is IpcError {
  if (typeof err !== "object" || err === null) {
    return false;
  }
  const candidate = err as Record<string, unknown>;
  return typeof candidate["code"] === "string" && typeof candidate["message"] === "string";
}

export interface DecodedArrowColumn {
  name: string;
  typeLabel: string;
}

export interface DecodedArrowPage {
  columns: DecodedArrowColumn[];
  rows: (string | null)[][];
  rowCount: number;
}

function formatBinaryHex(bytes: Uint8Array): string {
  const previewLen = Math.min(bytes.length, 32);
  let hex = "0x";
  for (let i = 0; i < previewLen; i += 1) {
    const byteVal = bytes[i] ?? 0;
    hex += byteVal.toString(16).padStart(2, "0");
  }
  if (bytes.length > previewLen) {
    hex += `… (${bytes.length} B)`;
  }
  return hex;
}

/**
 * Format an Apache Arrow scalar cell value to a lossless display string.
 * Preserves 64-bit `bigint` values verbatim (never converts to IEEE-754 `number`).
 */
export function formatArrowCell(value: unknown): string | null {
  if (value === null || value === undefined) {
    return null;
  }
  if (typeof value === "bigint") {
    return value.toString();
  }
  if (typeof value === "string") {
    return value;
  }
  if (typeof value === "number" || typeof value === "boolean") {
    return String(value);
  }
  if (value instanceof Uint8Array) {
    return formatBinaryHex(value);
  }
  if (ArrayBuffer.isView(value)) {
    const view = new Uint8Array(value.buffer, value.byteOffset, value.byteLength);
    return formatBinaryHex(view);
  }
  if (value instanceof Date) {
    return value.toISOString();
  }
  return JSON.stringify(value);
}

/**
 * Decode raw Apache Arrow IPC bytes received from Tauri Binary IPC (`tauri::ipc::Response`)
 * into column descriptors and formatted string cells without JSON serialization overhead.
 */
export function decodeArrowIpcBytes(bytes: ArrayBuffer | Uint8Array): DecodedArrowPage {
  const buffer = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
  if (buffer.byteLength === 0) {
    return { columns: [], rows: [], rowCount: 0 };
  }

  const table = tableFromIPC(buffer);
  const columns: DecodedArrowColumn[] = table.schema.fields.map((field) => ({
    name: field.name,
    typeLabel: String(field.type),
  }));

  const rowCount = table.numRows;
  const colVectors = columns.map((_, idx) => table.getChildAt(idx));
  const rows: (string | null)[][] = new Array(rowCount);

  for (let r = 0; r < rowCount; r += 1) {
    const rowValues: (string | null)[] = new Array(columns.length);
    for (let c = 0; c < columns.length; c += 1) {
      const vec = colVectors[c];
      const raw = vec ? vec.get(r) : null;
      rowValues[c] = formatArrowCell(raw);
    }
    rows[r] = rowValues;
  }

  return { columns, rows, rowCount };
}

export interface CairnIpcClient {
  connectSqlite(req: ConnectSqliteRequest): Promise<ConnectResponse>;
  connectPostgres?(req: ConnectPostgresRequest): Promise<ConnectResponse>;
  connectMysql?(req: ConnectMysqlRequest): Promise<ConnectResponse>;
  connectSpannerSidecar?(req: ConnectSpannerSidecarRequest): Promise<ConnectResponse>;
  connectMongodb?(req: ConnectMongodbRequest): Promise<ConnectResponse>;
  connectRedis?(req: ConnectRedisRequest): Promise<ConnectResponse>;
  disconnectSource(connectionId: string): Promise<void>;
  introspectSqlite(connectionId: string): Promise<RelationalSchema>;
  introspectSchema?(connectionId: string): Promise<RelationalSchema>;
  getCachedSchema?(profileId: string): Promise<RelationalSchema | null>;
  saveProfile?(req: SaveProfileRequest): Promise<void>;
  listProfiles?(): Promise<ConnectionConfig[]>;
  deleteProfile?(profileId: string): Promise<boolean>;
  getAppSettings?(): Promise<AppSettings>;
  updateAppSettings?(settings: AppSettings): Promise<void>;
  getEffectiveSecurityPolicy?(): Promise<EffectiveSecurityPolicy>;
  executeSql(req: ExecuteSqlRequest): Promise<ExecuteSqlResponse>;
  fetchArrowPage(sessionId: string, offset: number, limit: number): Promise<Uint8Array>;
  cancelQuery(requestId: string): Promise<void>;
  closeResultSession(sessionId: string): Promise<void>;
  listCollections?(connectionId: string): Promise<CollectionMeta[]>;
  executeDocumentFind?(req: ExecuteDocumentFindRequest): Promise<DocumentResultMeta>;
  fetchNdjsonPage?(
    sessionId: string,
    offset: number,
    limit: number,
  ): Promise<Record<string, unknown>[]>;
  closeNdjsonSession?(sessionId: string): Promise<void>;
  scanKvKeys?(
    connectionId: string,
    cursor: number,
    pattern: string | null,
    count: number,
    delimiter: string | null,
  ): Promise<KvScanResponse>;
  getKvValue?(connectionId: string, key: string): Promise<KvValueEntry>;
  executeKvCommand?(req: ExecuteKvCommandRequest): Promise<KvCommandOutcome>;
}

export const tauriIpcClient: CairnIpcClient = {
  connectSqlite(req) {
    return invoke<ConnectResponse>("connect_sqlite", { req });
  },
  connectPostgres(req) {
    return invoke<ConnectResponse>("connect_postgres", { req });
  },
  connectMysql(req) {
    return invoke<ConnectResponse>("connect_mysql", { req });
  },
  connectSpannerSidecar(req) {
    return invoke<ConnectResponse>("connect_spanner_sidecar", { req });
  },
  connectMongodb(req) {
    return invoke<ConnectResponse>("connect_mongodb", { req });
  },
  connectRedis(req) {
    return invoke<ConnectResponse>("connect_redis", { req });
  },
  disconnectSource(connectionId) {
    return invoke<void>("disconnect_source", { connectionId });
  },
  introspectSqlite(connectionId) {
    return invoke<RelationalSchema>("introspect_sqlite", { connectionId });
  },
  introspectSchema(connectionId) {
    return invoke<RelationalSchema>("introspect_schema", { connectionId });
  },
  getCachedSchema(profileId) {
    return invoke<RelationalSchema | null>("get_cached_schema", { profileId });
  },
  saveProfile(req) {
    return invoke<void>("save_profile", { req });
  },
  listProfiles() {
    return invoke<ConnectionConfig[]>("list_profiles");
  },
  deleteProfile(profileId) {
    return invoke<boolean>("delete_profile", { profileId });
  },
  getAppSettings() {
    return invoke<AppSettings>("get_app_settings");
  },
  updateAppSettings(settings) {
    return invoke<void>("update_app_settings", { settings });
  },
  getEffectiveSecurityPolicy() {
    return invoke<EffectiveSecurityPolicy>("get_effective_security_policy");
  },
  executeSql(req) {
    return invoke<ExecuteSqlResponse>("execute_sql", { req });
  },
  async fetchArrowPage(sessionId, offset, limit) {
    const raw = await invoke<ArrayBuffer | number[]>("fetch_arrow_page", {
      sessionId,
      offset,
      limit,
    });
    if (raw instanceof ArrayBuffer) {
      return new Uint8Array(raw);
    }
    return new Uint8Array(raw);
  },
  cancelQuery(requestId) {
    return invoke<void>("cancel_query", { requestId });
  },
  closeResultSession(sessionId) {
    return invoke<void>("close_result_session", { sessionId });
  },
  listCollections(connectionId) {
    return invoke<CollectionMeta[]>("list_collections", { connectionId });
  },
  executeDocumentFind(req) {
    return invoke<DocumentResultMeta>("execute_document_find", { req });
  },
  async fetchNdjsonPage(sessionId, offset, limit) {
    const raw = await invoke<ArrayBuffer | number[]>("fetch_ndjson_page", {
      sessionId,
      offset,
      limit,
    });
    const bytes = raw instanceof ArrayBuffer ? new Uint8Array(raw) : new Uint8Array(raw);
    const text = new TextDecoder().decode(bytes);
    return parseNdjsonSlice(text);
  },
  closeNdjsonSession(sessionId) {
    return invoke<void>("close_ndjson_session", { sessionId });
  },
  scanKvKeys(connectionId, cursor = 0, pattern = null, count = 200, delimiter = null) {
    return invoke<KvScanResponse>("scan_kv_keys", {
      connectionId,
      cursor,
      pattern,
      count,
      delimiter,
    });
  },
  getKvValue(connectionId, key) {
    return invoke<KvValueEntry>("get_kv_value", { connectionId, key });
  },
  executeKvCommand(req) {
    return invoke<KvCommandOutcome>("execute_kv_command", { req });
  },
};
