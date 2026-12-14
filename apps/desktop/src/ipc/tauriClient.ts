import { invoke } from "@tauri-apps/api/core";

import { parseNdjsonSlice } from "../utils/documentUtils";

export type EngineId =
  | "sqlite"
  | "postgres"
  | "mysql"
  | "maria_db"
  | "ti_db"
  | "cockroach_db"
  | "sql_server"
  | "oracle"
  | "cloud_spanner"
  | "click_house"
  | "big_query"
  | "redshift"
  | "libsql"
  | "cassandra"
  | "duck_db"
  | "snowflake"
  | "athena"
  | "mongo_db"
  | "elasticsearch"
  | "dynamo_db"
  | "couch_db"
  | "cosmos_db"
  | "firestore"
  | "redis"
  | "valkey"
  | "memcached";

export type CloudProvider = "aws" | "gcp" | "azure";

export type CloudAuthMode =
  | "none"
  | "aws_profile"
  | "aws_rds_iam"
  | "aws_sso"
  | "gcp_adc"
  | "gcp_cloud_sql_iam"
  | "azure_entra_client_secret"
  | "azure_entra_device_code"
  | "azure_cli";

/** Non-secret cloud IAM & cloud-engine metadata matching Rust `cairn_core::CloudAuthConfig`. */
export interface CloudAuthConfig {
  provider?: CloudProvider | null;
  auth_mode: CloudAuthMode;
  aws_profile?: string | null;
  aws_region?: string | null;
  aws_role_arn?: string | null;
  gcp_project_id?: string | null;
  gcp_cloud_sql_instance?: string | null;
  azure_tenant_id?: string | null;
  azure_client_id?: string | null;
  azure_subscription_id?: string | null;
  azure_scope?: string | null;
  snowflake_account?: string | null;
  snowflake_warehouse?: string | null;
  snowflake_role?: string | null;
  athena_workgroup?: string | null;
  athena_output_location?: string | null;
  athena_catalog?: string | null;
  cosmos_database?: string | null;
  firestore_database?: string | null;
  oracle_ords_schema?: string | null;
}

export interface AwsProfileSummary {
  name: string;
  region?: string | null;
  ssoStartUrl?: string | null;
  ssoRegion?: string | null;
  ssoAccountId?: string | null;
  ssoRoleName?: string | null;
  ssoSession?: string | null;
  roleArn?: string | null;
  sourceProfile?: string | null;
  hasStaticCredentials: boolean;
}

export type GcpAdcKind = "authorized_user" | "service_account";

export interface GcpAdcDetection {
  found: boolean;
  kind?: GcpAdcKind | null;
  source: string;
  projectId?: string | null;
  clientEmail?: string | null;
}

export interface StartAzureDeviceLoginRequest {
  tenantId: string;
  clientId: string;
  scope?: string;
}

export interface AzureDeviceLoginChallenge {
  deviceCodeHandle: string;
  userCode: string;
  verificationUri: string;
  expiresIn: number;
  interval: number;
  message: string;
}

export interface PollAzureDeviceLoginRequest {
  deviceCodeHandle: string;
  tenantId: string;
  clientId: string;
  profileId?: string;
  scope?: string;
}

export interface PollAzureDeviceLoginResponse {
  status: "pending" | "slow_down" | "issued";
  suggestedIntervalSecs?: number | null;
  expiresIn?: number | null;
  scope?: string | null;
  message?: string | null;
  savedToKeychain?: boolean;
  sessionTokenId?: string | null;
}

export interface CloudConnectionPreset {
  name: string;
  engine: EngineId;
  host?: string | null;
  port?: number | null;
  database?: string | null;
  tlsEnabled: boolean;
  cloudAuth: CloudAuthConfig;
  extraOptions: Record<string, string>;
}

export interface CloudDiscoveredResource {
  provider: CloudProvider;
  resourceKind: string;
  engine: EngineId;
  name: string;
  region?: string | null;
  host?: string | null;
  port?: number | null;
  database?: string | null;
  endpointUrl?: string | null;
  iamAuthSupported: boolean;
  status?: string | null;
  metadata: Record<string, string>;
  oneClickPreset: CloudConnectionPreset;
}

export interface CloudDiscoveryReport {
  provider: CloudProvider;
  resources: CloudDiscoveredResource[];
  warnings: string[];
}

export interface DiscoverCloudResourcesRequest {
  provider: CloudProvider;
  awsProfile?: string;
  awsRegion?: string;
  awsRoleArn?: string;
  awsAccessKeyId?: string;
  awsSecretAccessKey?: string;
  awsSessionToken?: string;
  gcpProjectId?: string;
  gcpServiceAccountJson?: string;
  azureTenantId?: string;
  azureClientId?: string;
  azureSubscriptionId?: string;
  azureClientSecret?: string;
  azureSessionTokenId?: string;
  azureAuthMode?: "device_code" | "client_secret" | "azure_cli";
  profileId?: string;
}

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

export interface ConnectDemoSqliteRequest {
  reset?: boolean;
  readOnly?: boolean;
}

export interface ConnectDemoSqliteResponse {
  connection: ConnectResponse;
  schema: RelationalSchema;
  starterSql: string;
  seededQueryCount: number;
  demoPath: string;
}

export interface SqlitePathHints {
  dataDir: string;
  scratchDbPath: string;
  demoDbPath: string;
}

export interface ConnectPostgresRequest {
  profileId?: string;
  engine?: "postgres" | "cockroach_db" | "redshift" | EngineId;
  host: string;
  port?: number;
  database: string;
  username: string;
  password?: string;
  environment?: EnvironmentTag;
  readOnly?: boolean;
  tls?: TlsConfig;
  ssh?: SshConnectInput;
  cloudAuth?: CloudAuthConfig;
  awsAccessKeyId?: string;
  awsSecretAccessKey?: string;
  awsSessionToken?: string;
  gcpServiceAccountJson?: string;
  azureClientSecret?: string;
  azureSessionTokenId?: string;
  connectTimeoutMs?: number;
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
  cloudAuth?: CloudAuthConfig;
  awsAccessKeyId?: string;
  awsSecretAccessKey?: string;
  awsSessionToken?: string;
  gcpServiceAccountJson?: string;
  azureClientSecret?: string;
  azureSessionTokenId?: string;
  connectTimeoutMs?: number;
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
  readTimestampRfc3339?: string;
  accessToken?: string;
  emulatorHost?: string;
  cloudAuth?: CloudAuthConfig;
  gcpServiceAccountJson?: string;
}

export interface ConnectClickhouseRequest {
  profileId?: string;
  host: string;
  port?: number;
  database?: string;
  username?: string;
  password?: string;
  environment?: EnvironmentTag;
  readOnly?: boolean;
  tls?: TlsConfig;
  ssh?: SshConnectInput;
  connectTimeoutMs?: number;
  ioTimeoutMs?: number;
}

export interface ConnectBigqueryRequest {
  profileId?: string;
  projectId: string;
  dataset?: string;
  location?: string;
  endpointUrl?: string;
  accessToken?: string;
  maximumBytesBilled?: number;
  environment?: EnvironmentTag;
  readOnly?: boolean;
  tls?: TlsConfig;
  cloudAuth?: CloudAuthConfig;
  gcpServiceAccountJson?: string;
  connectTimeoutMs?: number;
  ioTimeoutMs?: number;
}

export interface ConnectLibsqlRequest {
  profileId?: string;
  url: string;
  authToken?: string;
  environment?: EnvironmentTag;
  readOnly?: boolean;
  tls?: TlsConfig;
  connectTimeoutMs?: number;
  ioTimeoutMs?: number;
}

export interface ConnectCassandraRequest {
  profileId?: string;
  host: string;
  port?: number;
  keyspace?: string;
  username?: string;
  password?: string;
  consistency?: string;
  environment?: EnvironmentTag;
  readOnly?: boolean;
  tls?: TlsConfig;
  ssh?: SshConnectInput;
  connectTimeoutMs?: number;
}

export interface ConnectSqlServerRequest {
  profileId?: string;
  host: string;
  port?: number;
  database?: string;
  username: string;
  password?: string;
  accessToken?: string;
  environment?: EnvironmentTag;
  readOnly?: boolean;
  tls?: TlsConfig;
  tlsStrictTds8?: boolean;
  ssh?: SshConnectInput;
  cloudAuth?: CloudAuthConfig;
  awsAccessKeyId?: string;
  awsSecretAccessKey?: string;
  awsSessionToken?: string;
  gcpServiceAccountJson?: string;
  azureClientSecret?: string;
  azureSessionTokenId?: string;
  connectTimeoutMs?: number;
}

export interface ConnectMongodbRequest {
  profileId?: string;
  connectionUri: string;
  defaultDatabase: string;
  environment?: EnvironmentTag;
  readOnly?: boolean;
  preferSecondaryRead?: boolean;
  defaultMaxTimeMs?: number;
  tlsEnabled?: boolean;
  connectTimeoutMs?: number;
}

export interface ConnectElasticsearchRequest {
  profileId?: string;
  endpointUrl: string;
  authMode?: "none" | "basic" | "api_key" | "bearer";
  username?: string;
  password?: string;
  apiKey?: string;
  bearerToken?: string;
  environment?: EnvironmentTag;
  readOnly?: boolean;
  tls?: TlsConfig;
  connectTimeoutMs?: number;
  ioTimeoutMs?: number;
}

export interface ConnectDynamodbRequest {
  profileId?: string;
  region: string;
  endpointUrl?: string;
  accessKeyId: string;
  secretAccessKey?: string;
  sessionToken?: string;
  environment?: EnvironmentTag;
  readOnly?: boolean;
  tls?: TlsConfig;
  cloudAuth?: CloudAuthConfig;
  connectTimeoutMs?: number;
  ioTimeoutMs?: number;
}

export interface ConnectCouchdbRequest {
  profileId?: string;
  endpointUrl: string;
  defaultDatabase?: string;
  username?: string;
  password?: string;
  bearerToken?: string;
  environment?: EnvironmentTag;
  readOnly?: boolean;
  tls?: TlsConfig;
  connectTimeoutMs?: number;
  ioTimeoutMs?: number;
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
  connectTimeoutMs?: number;
}

export interface ConnectMemcachedRequest {
  profileId?: string;
  host: string;
  port?: number;
  environment?: EnvironmentTag;
  readOnly?: boolean;
  tls?: TlsConfig;
  connectTimeoutMs?: number;
  ioTimeoutMs?: number;
}

export interface ConnectDuckdbRequest {
  profileId?: string;
  filePath?: string;
  endpointUrl?: string;
  authToken?: string;
  environment?: EnvironmentTag;
  readOnly?: boolean;
  tls?: TlsConfig;
  connectTimeoutMs?: number;
}

export interface ConnectSnowflakeRequest {
  profileId?: string;
  account: string;
  warehouse?: string;
  database?: string;
  schema?: string;
  role?: string;
  username?: string;
  password?: string;
  authToken?: string;
  privateKeyPem?: string;
  endpointUrl?: string;
  cloudAuth?: CloudAuthConfig;
  environment?: EnvironmentTag;
  readOnly?: boolean;
  tls?: TlsConfig;
  connectTimeoutMs?: number;
}

export interface ConnectAthenaRequest {
  profileId?: string;
  region: string;
  workgroup?: string;
  catalog?: string;
  database?: string;
  outputLocation?: string;
  awsProfile?: string;
  accessKeyId?: string;
  secretAccessKey?: string;
  sessionToken?: string;
  endpointUrl?: string;
  cloudAuth?: CloudAuthConfig;
  environment?: EnvironmentTag;
  readOnly?: boolean;
  tls?: TlsConfig;
  connectTimeoutMs?: number;
}

export interface ConnectOracleRequest {
  profileId?: string;
  endpointUrl: string;
  schema?: string;
  authMode?: "basic" | "bearer";
  username?: string;
  password?: string;
  bearerToken?: string;
  cloudAuth?: CloudAuthConfig;
  environment?: EnvironmentTag;
  readOnly?: boolean;
  tls?: TlsConfig;
  connectTimeoutMs?: number;
}

export interface ConnectCosmosdbRequest {
  profileId?: string;
  endpointUrl: string;
  database: string;
  authMode?: "master_key" | "entra_id";
  masterKey?: string;
  accessToken?: string;
  azureClientSecret?: string;
  azureSessionTokenId?: string;
  cloudAuth?: CloudAuthConfig;
  environment?: EnvironmentTag;
  readOnly?: boolean;
  tls?: TlsConfig;
  connectTimeoutMs?: number;
}

export interface ConnectFirestoreRequest {
  profileId?: string;
  projectId: string;
  databaseId?: string;
  emulatorUrl?: string;
  authMode?: "gcp_adc" | "service_account" | "bearer";
  accessToken?: string;
  serviceAccountJson?: string;
  cloudAuth?: CloudAuthConfig;
  environment?: EnvironmentTag;
  readOnly?: boolean;
  tls?: TlsConfig;
  connectTimeoutMs?: number;
}

/** Internally tagged request accepted by Rust `test_connection({ req })` across all 26 engines. */
export type TestConnectionRequest = {
  engine: EngineId;
} & Record<string, unknown>;

export interface TestConnectionResponse {
  ok: boolean;
  latencyMs: number;
  serverVersion: string | null;
  engine: EngineId;
  tlsActive: boolean;
  sshActive: boolean;
  message: string;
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
  extra_options_json?: string | null;
  cloud_auth?: CloudAuthConfig | null;
}

export type CredentialKindKey =
  | "database_password"
  | "api_token"
  | "ssh_password"
  | "ssh_private_key"
  | "ssh_passphrase"
  | "cloud_credential"
  | "aws_access_key_id"
  | "aws_secret_access_key"
  | "aws_session_token"
  | "gcp_service_account_json"
  | "azure_client_secret"
  | "azure_refresh_token"
  | "snowflake_private_key_pem"
  | "cosmos_master_key";

export interface SaveProfileRequest {
  profile: ConnectionConfig;
  password?: string;
  secrets?: Partial<Record<CredentialKindKey, string>>;
  clearSecrets?: CredentialKindKey[];
}

export type UpdateChannel = "stable" | "beta";

export interface AppSettings {
  air_gapped: boolean;
  default_page_size: number;
  theme: string;
  locale?: string;
  auto_check_updates?: boolean;
  update_channel?: UpdateChannel | string;
  update_feed_url?: string | null;
  skipped_update_version?: string | null;
}

export interface EffectiveSecurityPolicy {
  airGapped: boolean;
  updaterEnabled: boolean;
  requireSignedVersion: boolean;
  enforceReadOnlyProduction: boolean;
  forbidInvalidTlsCerts?: boolean;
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

export interface ForeignKeyMeta {
  name: string;
  columns: string[];
  referenced_table: string;
  referenced_columns: string[];
}

export interface TableMeta {
  name: string;
  kind: string;
  columns: ColumnMeta[];
  indexes: IndexMeta[];
  foreign_keys?: ForeignKeyMeta[];
  parent_table?: string | null;
}

export interface SchemaNamespace {
  name: string;
  tables: TableMeta[];
}

export interface RelationalSchema {
  namespaces: SchemaNamespace[];
}

export interface TableInfoSummary {
  namespace?: string | null;
  tableName: string;
  tableType?: string | null;
  engineName?: string | null;
  engine?: string | null;
  exactRowCount?: number | null;
  rowCount?: number | null;
  rowCountIsEstimate?: boolean;
  dataSizeBytes?: number | null;
  indexSizeBytes?: number | null;
  totalSizeBytes?: number | null;
  collation?: string | null;
  comment?: string | null;
  parentTable?: string | null;
  ddl?: string | null;
}

export interface StatementAtCursorResponse {
  sql: string;
  startByte: number;
  endByte: number;
  statementIndex: number;
}

export interface BuildDdlSqlRequest {
  action: Record<string, unknown>;
  dialect?: string;
}

export interface DiffTableSchemasRequest {
  sourceTable: TableMeta;
  targetTable: TableMeta;
  dialect?: string;
}

export interface DiffTableSchemasResponse {
  sourceTable: string;
  targetTable: string;
  dialect: string;
  isIdentical: boolean;
  migrationSql: string | string[];
  warnings?: string[];
}

export interface ExportSqlDumpRequest {
  connectionId: string;
  tables?: string[];
  includeData?: boolean;
  fileName: string;
  requestId?: string;
}

export interface ExportSqlDumpResponse {
  path: string;
  tablesExported: number;
  rowsExported: number;
  bytesWritten: number;
}

export interface ExportProfilesJsonResponse {
  json: string;
  count: number;
}

export interface ImportProfilesJsonResponse {
  importedCount: number;
  skippedCount?: number;
  warnings?: string[];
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

export interface StatementResultMeta {
  statementIndex: number;
  sqlPreview: string;
  resultId: string | null;
  columns: ColumnSummary[];
  totalRows: number;
  rowsAffected: number | null;
  elapsedMs: number;
  isResultSet: boolean;
}

export type ParamBindValue =
  | { kind: "null" }
  | { kind: "bool"; value: boolean }
  | { kind: "int"; value: number }
  | { kind: "float"; value: number }
  | { kind: "string"; value: string }
  | { kind: "identifier"; value: string };

export interface QueryParamSpec {
  name: string;
  style: "colon" | "mustache" | string;
  occurrences: number;
}

export interface ExecuteSqlRequest {
  connectionId: string;
  sql: string;
  confirmedDangerous?: boolean;
  requestId?: string;
  params?: Record<string, ParamBindValue>;
}

export interface ExecuteSqlResponse {
  requestId: string;
  result: QueryResultMeta;
  results?: StatementResultMeta[];
}

export interface FormatSqlRequest {
  sql: string;
  dialect?: string;
}

export interface FormatSqlResponse {
  formatted: string;
}

export interface ExplainSqlRequest {
  connectionId: string;
  sql: string;
  analyze?: boolean;
  confirmedDangerous?: boolean;
  requestId?: string;
  params?: Record<string, ParamBindValue>;
}

export interface ExplainWarning {
  severity: "info" | "warning" | "critical" | string;
  code: string;
  message: string;
  nodeId?: string | null;
}

export interface ExplainPlanNode {
  id: string;
  nodeType: string;
  relation?: string | null;
  indexName?: string | null;
  filter?: string | null;
  startupCost?: number | null;
  totalCost?: number | null;
  planRows?: number | null;
  actualRows?: number | null;
  actualTimeMs?: number | null;
  loops?: number | null;
  buffersSharedHit?: number | null;
  buffersSharedRead?: number | null;
  warnings: ExplainWarning[];
  children: ExplainPlanNode[];
  extra?: Record<string, string> | null;
}

export interface ExplainPlanResult {
  engine: EngineId | string;
  dialect?: string | null;
  analyzed: boolean;
  planningTimeMs?: number | null;
  executionTimeMs?: number | null;
  rootNodes: ExplainPlanNode[];
  warnings: ExplainWarning[];
  rawPlan: string;
}

export interface TopValueBucket {
  value: string;
  count: number;
}

export interface ColumnStats {
  columnIndex: number;
  columnName: string;
  dataType: string;
  totalRows: number;
  nonNullCount: number;
  nullCount: number;
  distinctCount: number;
  distinctIsExact: boolean;
  minValue?: string | null;
  maxValue?: string | null;
  numericSum?: number | null;
  numericMean?: number | null;
  numericStddev?: number | null;
  stringMinLen?: number | null;
  stringMaxLen?: number | null;
  stringAvgLen?: number | null;
  trueCount?: number | null;
  falseCount?: number | null;
  topValues: TopValueBucket[];
}

export interface SavedQuery {
  id: string;
  title: string;
  description?: string | null;
  folder?: string | null;
  engine?: EngineId | null;
  profileId?: string | null;
  paradigm: "relational" | "document" | "key_value" | string;
  queryText: string;
  tags: string[];
  paramsSchemaJson?: string | null;
  pinned?: boolean;
  createdAtMs: number;
  updatedAtMs: number;
}

export interface ListSavedQueriesRequest {
  folder?: string | null;
  tag?: string | null;
  profileId?: string | null;
  search?: string | null;
  limit?: number;
}

export interface SaveQuerySnippetInput {
  id?: string;
  title: string;
  description?: string | null;
  folder?: string | null;
  engine?: EngineId | null;
  profileId?: string | null;
  paradigm: "relational" | "document" | "key_value" | string;
  queryText: string;
  tags?: string[];
  paramsSchemaJson?: string | null;
  pinned?: boolean;
}

export interface ImportColumnInfo {
  name: string;
  inferredType: string;
  sampleValues?: (string | null)[];
}

export interface ImportPreview {
  detectedFormat: "csv" | "json" | "ndjson" | string;
  delimiter?: string | null;
  columns: ImportColumnInfo[];
  sampleRows: (string | null)[][];
  estimatedRows: number;
  byteSize?: number;
  warnings?: string[];
}

export interface ImportDataToTableRequest {
  connectionId: string;
  namespace?: string | null;
  table: string;
  content: string;
  format?: "csv" | "tsv" | "json" | "ndjson";
  columnMapping: Record<string, string>;
  batchSize?: number;
  confirmedDangerous?: boolean;
  requestId?: string;
}

export interface ImportDocumentsRequest {
  connectionId: string;
  database: string;
  collection: string;
  content: string;
  format?: "json" | "ndjson" | "csv";
  batchSize?: number;
  confirmedDangerous?: boolean;
  requestId?: string;
}

export interface ImportOutcome {
  rowsImported: number;
  batchesExecuted: number;
  elapsedMs: number;
}

export interface ExportToFileResponse {
  path: string;
  rowsExported: number;
  bytesWritten: number;
}

export interface ServerProcessEntry {
  id: string;
  user?: string | null;
  host?: string | null;
  database?: string | null;
  command?: string | null;
  state?: string | null;
  durationMs?: number | null;
  info?: string | null;
}

export interface ServerMetricItem {
  key: string;
  label: string;
  value: string;
  unit?: string | null;
  category: string;
}

export interface ServerMetricsSnapshot {
  engine: EngineId | string;
  summary: string;
  metrics: ServerMetricItem[];
  collectedAtMs: number;
}

export interface GetTableDdlRequest {
  connectionId: string;
  namespace?: string | null;
  table: string;
}

export interface GetTableDdlResponse {
  ddl: string;
}

export interface SetReadOnlyResponse {
  readOnly: boolean;
}

export interface ExportResultSessionRequest {
  resultId: string;
  format: "csv" | "json" | "ndjson" | "sql";
  tableName?: string;
  dialect?: string;
  csvFormulaGuard?: boolean;
}

export interface ExportResultToFileRequest extends ExportResultSessionRequest {
  fileName: string;
  requestId?: string;
}

export interface ExportNdjsonSessionRequest {
  resultId: string;
  format: "csv" | "json" | "ndjson" | "sql";
  tableName?: string;
  dialect?: string;
  csvFormulaGuard?: boolean;
}

export interface ExportNdjsonToFileRequest extends ExportNdjsonSessionRequest {
  fileName: string;
  requestId?: string;
}

export interface ExportSessionResponse {
  content: string;
  rowsExported: number;
  bytesWritten: number;
}

export interface QueryHistoryEntry {
  id: string;
  profile_id: string;
  engine: EngineId;
  environment: EnvironmentTag;
  redacted_sql: string;
  status: string;
  elapsed_ms: number;
  row_count: number | null;
  executed_at_ms: number;
}

export interface ListQueryHistoryRequest {
  profileId?: string;
  search?: string;
  limit?: number;
}

export interface KnownHostEntry {
  host_port: string;
  key_type: string;
  sha256_fingerprint: string;
  verified_at_ms: number;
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
  confirmedDangerous?: boolean;
  requestId?: string;
}

export interface ExecuteDocumentAggregateRequest {
  connectionId: string;
  database: string;
  collection: string;
  pipelineJson: string;
  maxTimeMs?: number;
  confirmedDangerous?: boolean;
  requestId?: string;
}

export interface DocumentResultMeta {
  sessionId: string;
  totalItems: number;
  elapsedMs: number;
  requestId?: string;
}

export interface InsertDocumentRequest {
  connectionId: string;
  database: string;
  collection: string;
  documentJson: string;
  confirmedDangerous?: boolean;
}

export interface InsertDocumentResponse {
  insertedId: string;
}

export interface ReplaceDocumentRequest {
  connectionId: string;
  database: string;
  collection: string;
  filterJson: string;
  replacementJson: string;
  confirmedDangerous?: boolean;
}

export interface ReplaceDocumentResponse {
  modifiedCount: number;
}

export interface DeleteDocumentRequest {
  connectionId: string;
  database: string;
  collection: string;
  filterJson: string;
  confirmedDangerous?: boolean;
}

export interface DeleteDocumentResponse {
  deletedCount: number;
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
  next_cursor_token?: string | null;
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
  total_count?: number | null;
  truncated?: boolean;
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

export interface SetKvValueRequest {
  connectionId: string;
  key: string;
  valueType: KvValueType;
  valueJson: string;
  ttlSeconds?: number | null;
  confirmedDangerous?: boolean;
}

export interface UpdateKvTtlRequest {
  connectionId: string;
  key: string;
  ttlSeconds: number | null;
  confirmedDangerous?: boolean;
}

export interface UpdateKvTtlResponse {
  applied: boolean;
}

export interface DeleteKvKeysRequest {
  connectionId: string;
  keys: string[];
  confirmedDangerous?: boolean;
}

export interface DeleteKvKeysResponse {
  deletedCount: number;
}

export type UpdateCheckMode = "signed_in_app" | "manifest_notify" | "disabled";

export interface UpdateCheckStatus {
  allowed: boolean;
  updateAvailable: boolean;
  currentVersion: string;
  latestVersion: string | null;
  reason: string;
  airGapped: boolean;
  managedByEnterprisePolicy: boolean;
  requireSignedVersion: boolean;
  mode?: UpdateCheckMode;
  canAutoInstall?: boolean;
  releaseNotes?: string | null;
  publishedAt?: string | null;
  downloadUrl?: string | null;
  releaseNotesUrl?: string | null;
  checksumSha256?: string | null;
  channel?: string;
  feedUrl?: string;
}

export interface UpdateProgressEvent {
  downloadedBytes: number;
  totalBytes: number | null;
  percent: number | null;
  stage: "downloading" | "verifying" | "ready" | string;
}

export interface UpdateInstallResult {
  installed: boolean;
  version: string;
  restartRequired: boolean;
}

export type AiProviderId =
  | "anthropic"
  | "openai"
  | "gemini"
  | "bedrock"
  | "openai_compatible";

export type AiTaskKind =
  | "chat"
  | "generate_query"
  | "fix_error"
  | "explain_query"
  | "optimize_plan"
  | "inspect_schema";

export type AiQuerySafety = "read" | "write" | "ddl" | "destructive" | "unknown";

export interface AiProviderPresetView {
  id: AiProviderId;
  label: string;
  defaultModel: string;
  models: string[];
  requiresAwsCredentials: boolean;
  supportsCustomBaseUrl: boolean;
}

export interface AiProviderCredentialStatus {
  hasApiKey: boolean;
  hasAwsSecretKey: boolean;
  hasAwsSessionToken: boolean;
}

export interface AiConfigView {
  provider: AiProviderId;
  model: string;
  effectiveModel: string;
  baseUrl: string | null;
  awsRegion: string;
  awsAccessKeyId: string | null;
  maxTokens: number;
  includeSchemaContext: boolean;
  hasApiKey: boolean;
  hasAwsSecretKey: boolean;
  hasAwsSessionToken: boolean;
  airGapped: boolean;
  blockedByAirGap: boolean;
  providerPresets: AiProviderPresetView[];
  providerCredentials?: Partial<Record<AiProviderId, AiProviderCredentialStatus>> | undefined;
}

export interface SaveAiConfigRequest {
  provider: AiProviderId;
  model?: string | undefined;
  baseUrl?: string | null | undefined;
  awsRegion?: string | undefined;
  awsAccessKeyId?: string | null | undefined;
  maxTokens?: number | undefined;
  includeSchemaContext?: boolean | undefined;
  apiKey?: string | undefined;
  awsSecretAccessKey?: string | undefined;
  awsSessionToken?: string | undefined;
  clearSecrets?: boolean | undefined;
}

export interface TestAiConnectionRequest {
  provider?: AiProviderId | undefined;
  model?: string | undefined;
  baseUrl?: string | null | undefined;
  awsRegion?: string | undefined;
  awsAccessKeyId?: string | null | undefined;
  apiKey?: string | undefined;
  awsSecretAccessKey?: string | undefined;
  awsSessionToken?: string | undefined;
}

export interface AiConnectionTestResult {
  ok: boolean;
  provider: AiProviderId;
  model: string;
  latencyMs: number;
  detail: string;
}

export interface AiChatMessage {
  role: "user" | "assistant";
  content: string;
}

export interface AiSuggestedQuery {
  language: string;
  query: string;
  safety: AiQuerySafety;
  canAutoRunReadOnly: boolean;
  summary?: string | null | undefined;
}

export interface AiUsage {
  inputTokens?: number | null | undefined;
  outputTokens?: number | null | undefined;
}

export interface AiContextSummary {
  tablesIncluded: number;
  columnsIncluded: number;
  rowsSent: number;
}

export interface AiAssistRequest {
  sessionId?: string | null | undefined;
  taskKind: AiTaskKind;
  prompt: string;
  history: AiChatMessage[];
  currentSql?: string | null | undefined;
  errorMessage?: string | null | undefined;
  explainPlanSummary?: string | null | undefined;
  locale?: string | null | undefined;
  includeSchemaContext?: boolean | undefined;
}

export interface AiAssistResponse {
  reply: string;
  suggestedQueries: AiSuggestedQuery[];
  provider: AiProviderId;
  model: string;
  usage?: AiUsage | null | undefined;
  contextSummary?: AiContextSummary | null | undefined;
}

export interface AiChatEntry {
  id: string;
  role: "user" | "assistant";
  content: string;
  taskKind?: AiTaskKind | undefined;
  suggestedQueries?: AiSuggestedQuery[] | undefined;
  provider?: AiProviderId | undefined;
  model?: string | undefined;
  usage?: AiUsage | null | undefined;
  contextSummary?: AiContextSummary | null | undefined;
  timestampMs: number;
}

export const DEFAULT_AI_PROVIDER_PRESETS: AiProviderPresetView[] = [
  {
    id: "anthropic",
    label: "Anthropic Claude",
    defaultModel: "claude-sonnet-4-20250514",
    models: [
      "claude-sonnet-4-20250514",
      "claude-3-7-sonnet-latest",
      "claude-3-5-haiku-latest",
    ],
    requiresAwsCredentials: false,
    supportsCustomBaseUrl: false,
  },
  {
    id: "openai",
    label: "OpenAI",
    defaultModel: "gpt-4.1-mini",
    models: ["gpt-4.1-mini", "gpt-4.1", "o4-mini"],
    requiresAwsCredentials: false,
    supportsCustomBaseUrl: false,
  },
  {
    id: "gemini",
    label: "Google Gemini",
    defaultModel: "gemini-2.5-flash",
    models: ["gemini-2.5-flash", "gemini-2.5-pro", "gemini-2.0-flash"],
    requiresAwsCredentials: false,
    supportsCustomBaseUrl: false,
  },
  {
    id: "bedrock",
    label: "Amazon Bedrock",
    defaultModel: "us.anthropic.claude-sonnet-4-20250514-v1:0",
    models: [
      "us.anthropic.claude-sonnet-4-20250514-v1:0",
      "anthropic.claude-3-5-sonnet-20241022-v2:0",
      "amazon.nova-pro-v1:0",
      "amazon.nova-lite-v1:0",
    ],
    requiresAwsCredentials: true,
    supportsCustomBaseUrl: false,
  },
  {
    id: "openai_compatible",
    label: "OpenAI-Compatible",
    defaultModel: "llama3.2",
    models: ["llama3.2", "qwen2.5-coder", "deepseek-coder-v2"],
    requiresAwsCredentials: false,
    supportsCustomBaseUrl: true,
  },
];

function isLoopbackBaseUrl(baseUrl: string | null | undefined): boolean {
  if (!baseUrl) return false;
  try {
    const parsed = new URL(baseUrl);
    const host = parsed.hostname.toLowerCase();
    return host === "127.0.0.1" || host === "localhost" || host === "::1" || host === "[::1]";
  } catch {
    return false;
  }
}

export function isAiProviderConfigured(config: AiConfigView | null | undefined): boolean {
  if (!config) return false;
  if (config.provider === "bedrock") {
    return Boolean(config.awsAccessKeyId?.trim() && config.hasAwsSecretKey);
  }
  if (config.provider === "openai_compatible") {
    return Boolean(config.hasApiKey || isLoopbackBaseUrl(config.baseUrl));
  }
  return config.hasApiKey;
}

const previewAiSecretsByProvider = new Map<
  AiProviderId,
  { hasApiKey: boolean; hasAwsSecretKey: boolean; hasAwsSessionToken: boolean }
>();

let previewAiState: {
  provider: AiProviderId;
  model: string;
  baseUrl: string | null;
  awsRegion: string;
  awsAccessKeyId: string | null;
  maxTokens: number;
  includeSchemaContext: boolean;
} = {
  provider: "anthropic",
  model: "",
  baseUrl: null,
  awsRegion: "us-east-1",
  awsAccessKeyId: null,
  maxTokens: 2048,
  includeSchemaContext: true,
};

export function buildPreviewAiConfig(airGapped = false): AiConfigView {
  const preset =
    DEFAULT_AI_PROVIDER_PRESETS.find((p) => p.id === previewAiState.provider) ??
    DEFAULT_AI_PROVIDER_PRESETS[0]!;
  const secretFlags = previewAiSecretsByProvider.get(previewAiState.provider) ?? {
    hasApiKey: false,
    hasAwsSecretKey: false,
    hasAwsSessionToken: false,
  };
  const effectiveModel = previewAiState.model.trim() || preset.defaultModel;
  const loopbackOk =
    previewAiState.provider === "openai_compatible" && isLoopbackBaseUrl(previewAiState.baseUrl);
  const providerCredentials: Partial<Record<AiProviderId, AiProviderCredentialStatus>> = {};
  for (const p of DEFAULT_AI_PROVIDER_PRESETS) {
    const flags = previewAiSecretsByProvider.get(p.id) ?? {
      hasApiKey: false,
      hasAwsSecretKey: false,
      hasAwsSessionToken: false,
    };
    providerCredentials[p.id] = { ...flags };
  }
  return {
    provider: previewAiState.provider,
    model: previewAiState.model,
    effectiveModel,
    baseUrl: previewAiState.baseUrl,
    awsRegion: previewAiState.awsRegion,
    awsAccessKeyId: previewAiState.awsAccessKeyId,
    maxTokens: previewAiState.maxTokens,
    includeSchemaContext: previewAiState.includeSchemaContext,
    hasApiKey: secretFlags.hasApiKey,
    hasAwsSecretKey: secretFlags.hasAwsSecretKey,
    hasAwsSessionToken: secretFlags.hasAwsSessionToken,
    airGapped,
    blockedByAirGap: airGapped && !loopbackOk,
    providerPresets: DEFAULT_AI_PROVIDER_PRESETS,
    providerCredentials,
  };
}

/** True only when executing inside a live Tauri v2 desktop webview (false in browser/jsdom). */
export function isTauriRuntime(): boolean {
  return (
    typeof window !== "undefined" &&
    "__TAURI_INTERNALS__" in (window as unknown as Record<string, unknown>)
  );
}

/** Subscribe to native `cairn://update-progress` events; graceful no-op outside Tauri. */
export async function listenUpdateProgress(
  handler: (event: UpdateProgressEvent) => void,
): Promise<() => void> {
  if (!isTauriRuntime()) {
    return () => undefined;
  }
  try {
    const { listen } = await import("@tauri-apps/api/event");
    return await listen<Record<string, unknown>>("cairn://update-progress", (ev) => {
      const p = ev.payload ?? {};
      const downloadedBytes =
        typeof p["downloadedBytes"] === "number"
          ? p["downloadedBytes"]
          : typeof p["downloaded_bytes"] === "number"
            ? p["downloaded_bytes"]
            : 0;
      const totalBytes =
        typeof p["totalBytes"] === "number"
          ? p["totalBytes"]
          : typeof p["total_bytes"] === "number"
            ? p["total_bytes"]
            : null;
      const percent = typeof p["percent"] === "number" ? p["percent"] : null;
      const stage = typeof p["stage"] === "string" ? p["stage"] : "downloading";
      handler({ downloadedBytes, totalBytes, percent, stage });
    });
  } catch {
    return () => undefined;
  }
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
  /** Optional raw binary bytes keyed by `${rowIdx}:${colIdx}` for lossless Full-Hex inspection. */
  rawBinaryCells?: Record<string, Uint8Array>;
}

let cachedArrowModule: typeof import("./arrowDecoder") | null = null;

/** Lazily loads `apache-arrow` on first Arrow decode to keep cold-start bundle & idle RAM lean. */
export async function decodeArrowIpcBytesLazy(
  bytes: ArrayBuffer | Uint8Array,
): Promise<DecodedArrowPage> {
  if (!cachedArrowModule) {
    cachedArrowModule = await import("./arrowDecoder");
  }
  return cachedArrowModule.decodeArrowIpcBytes(bytes);
}

export interface CairnIpcClient {
  connectSqlite(req: ConnectSqliteRequest): Promise<ConnectResponse>;
  connectDemoSqlite?(req?: ConnectDemoSqliteRequest): Promise<ConnectDemoSqliteResponse>;
  getSqlitePathHints?(): Promise<SqlitePathHints>;
  connectPostgres?(req: ConnectPostgresRequest): Promise<ConnectResponse>;
  connectMysql?(req: ConnectMysqlRequest): Promise<ConnectResponse>;
  connectSpannerSidecar?(req: ConnectSpannerSidecarRequest): Promise<ConnectResponse>;
  connectClickhouse?(req: ConnectClickhouseRequest): Promise<ConnectResponse>;
  connectBigquery?(req: ConnectBigqueryRequest): Promise<ConnectResponse>;
  connectLibsql?(req: ConnectLibsqlRequest): Promise<ConnectResponse>;
  connectCassandra?(req: ConnectCassandraRequest): Promise<ConnectResponse>;
  connectSqlServer?(req: ConnectSqlServerRequest): Promise<ConnectResponse>;
  connectMongodb?(req: ConnectMongodbRequest): Promise<ConnectResponse>;
  connectElasticsearch?(req: ConnectElasticsearchRequest): Promise<ConnectResponse>;
  connectDynamodb?(req: ConnectDynamodbRequest): Promise<ConnectResponse>;
  connectCouchdb?(req: ConnectCouchdbRequest): Promise<ConnectResponse>;
  connectRedis?(req: ConnectRedisRequest): Promise<ConnectResponse>;
  connectMemcached?(req: ConnectMemcachedRequest): Promise<ConnectResponse>;
  connectDuckdb?(req: ConnectDuckdbRequest): Promise<ConnectResponse>;
  connectSnowflake?(req: ConnectSnowflakeRequest): Promise<ConnectResponse>;
  connectAthena?(req: ConnectAthenaRequest): Promise<ConnectResponse>;
  connectOracle?(req: ConnectOracleRequest): Promise<ConnectResponse>;
  connectCosmosdb?(req: ConnectCosmosdbRequest): Promise<ConnectResponse>;
  connectFirestore?(req: ConnectFirestoreRequest): Promise<ConnectResponse>;
  testConnection?(req: TestConnectionRequest): Promise<TestConnectionResponse>;
  disconnectSource(connectionId: string): Promise<void>;
  pingConnection?(connectionId: string): Promise<HealthStatus>;
  setConnectionReadOnly?(connectionId: string, readOnly: boolean): Promise<SetReadOnlyResponse>;
  introspectSqlite(connectionId: string): Promise<RelationalSchema>;
  introspectSchema?(connectionId: string): Promise<RelationalSchema>;
  invalidateSchemaCache?(connectionId: string): Promise<void>;
  getCachedSchema?(profileId: string): Promise<RelationalSchema | null>;
  getTableDdl?(req: GetTableDdlRequest): Promise<GetTableDdlResponse>;
  getTableInfo?(req: GetTableDdlRequest): Promise<TableInfoSummary>;
  getStatementAtCursor?(sql: string, byteOffset: number, dialect?: string): Promise<StatementAtCursorResponse | null>;
  buildDdlSql?(req: BuildDdlSqlRequest): Promise<{ sql: string }>;
  diffTableSchemas?(req: DiffTableSchemasRequest): Promise<DiffTableSchemasResponse>;
  exportSqlDumpToFile?(req: ExportSqlDumpRequest): Promise<ExportSqlDumpResponse>;
  saveProfile?(req: SaveProfileRequest): Promise<void>;
  listProfiles?(): Promise<ConnectionConfig[]>;
  deleteProfile?(profileId: string): Promise<boolean>;
  exportProfilesJson?(): Promise<ExportProfilesJsonResponse>;
  importProfilesJson?(json: string): Promise<ImportProfilesJsonResponse>;
  getAppSettings?(): Promise<AppSettings>;
  updateAppSettings?(settings: AppSettings): Promise<void>;
  getEffectiveSecurityPolicy?(): Promise<EffectiveSecurityPolicy>;
  executeSql(req: ExecuteSqlRequest): Promise<ExecuteSqlResponse>;
  extractSqlParams?(sql: string, dialect?: string): Promise<QueryParamSpec[]>;
  formatSql?(req: FormatSqlRequest): Promise<FormatSqlResponse>;
  explainSql?(req: ExplainSqlRequest): Promise<ExecuteSqlResponse>;
  explainSqlStructured?(req: ExplainSqlRequest): Promise<ExplainPlanResult>;
  computeColumnStats?(resultId: string, columnIndex: number, topK?: number): Promise<ColumnStats>;
  fetchArrowPage(sessionId: string, offset: number, limit: number): Promise<Uint8Array>;
  exportResultSession?(req: ExportResultSessionRequest): Promise<ExportSessionResponse>;
  exportResultToFile?(req: ExportResultToFileRequest): Promise<ExportToFileResponse>;
  cancelQuery(requestId: string): Promise<void>;
  closeResultSession(sessionId: string): Promise<void>;
  listQueryHistory?(req?: ListQueryHistoryRequest): Promise<QueryHistoryEntry[]>;
  clearQueryHistory?(profileId?: string): Promise<void>;
  listSavedQueries?(req?: ListSavedQueriesRequest): Promise<SavedQuery[]>;
  saveQuerySnippet?(snippet: SaveQuerySnippetInput): Promise<SavedQuery>;
  deleteQuerySnippet?(id: string): Promise<boolean>;
  listSavedQueryFolders?(): Promise<string[]>;
  previewImportContent?(content: string, format?: string, sampleRows?: number): Promise<ImportPreview>;
  importDataToTable?(req: ImportDataToTableRequest): Promise<ImportOutcome>;
  importDocuments?(req: ImportDocumentsRequest): Promise<ImportOutcome>;
  listDatabases?(connectionId: string): Promise<string[]>;
  switchDatabase?(connectionId: string, database: string): Promise<{ database: string }>;
  listServerProcesses?(connectionId: string): Promise<ServerProcessEntry[]>;
  killServerProcess?(
    connectionId: string,
    processId: string,
    confirmedDangerous?: boolean,
  ): Promise<{ killed: boolean }>;
  getServerMetrics?(connectionId: string): Promise<ServerMetricsSnapshot>;
  listKnownHosts?(): Promise<KnownHostEntry[]>;
  trustKnownHost?(
    host: string,
    fingerprint: string,
    options?: { port?: number; keyType?: string },
  ): Promise<KnownHostEntry>;
  removeKnownHost?(host: string, port?: number): Promise<boolean>;
  listDocumentDatabases?(connectionId: string): Promise<string[]>;
  listCollections?(connectionId: string, database?: string | null): Promise<CollectionMeta[]>;
  executeDocumentFind?(req: ExecuteDocumentFindRequest): Promise<DocumentResultMeta>;
  executeDocumentAggregate?(req: ExecuteDocumentAggregateRequest): Promise<DocumentResultMeta>;
  insertDocument?(req: InsertDocumentRequest): Promise<InsertDocumentResponse>;
  replaceDocument?(req: ReplaceDocumentRequest): Promise<ReplaceDocumentResponse>;
  deleteDocument?(req: DeleteDocumentRequest): Promise<DeleteDocumentResponse>;
  fetchNdjsonPage?(
    sessionId: string,
    offset: number,
    limit: number,
  ): Promise<Record<string, unknown>[]>;
  exportNdjsonSession?(req: ExportNdjsonSessionRequest): Promise<ExportSessionResponse>;
  exportNdjsonToFile?(req: ExportNdjsonToFileRequest): Promise<ExportToFileResponse>;
  closeNdjsonSession?(sessionId: string): Promise<void>;
  scanKvKeys?(
    connectionId: string,
    cursor: number,
    pattern: string | null,
    count: number,
    delimiter: string | null,
    cursorToken?: string | null,
  ): Promise<KvScanResponse>;
  getKvValue?(connectionId: string, key: string): Promise<KvValueEntry>;
  executeKvCommand?(req: ExecuteKvCommandRequest): Promise<KvCommandOutcome>;
  setKvValue?(req: SetKvValueRequest): Promise<void>;
  updateKvTtl?(req: UpdateKvTtlRequest): Promise<UpdateKvTtlResponse>;
  deleteKvKeys?(req: DeleteKvKeysRequest): Promise<DeleteKvKeysResponse>;
  checkForUpdates?(): Promise<UpdateCheckStatus>;
  installAvailableUpdate?(): Promise<UpdateInstallResult>;
  relaunchApp?(): Promise<void>;
  listenUpdateProgress?(handler: (event: UpdateProgressEvent) => void): Promise<() => void>;
  getAiConfig?(): Promise<AiConfigView>;
  saveAiConfig?(request: SaveAiConfigRequest): Promise<AiConfigView>;
  clearAiCredentials?(provider: AiProviderId): Promise<AiConfigView>;
  testAiConnection?(request?: TestAiConnectionRequest | null): Promise<AiConnectionTestResult>;
  aiAssist?(request: AiAssistRequest): Promise<AiAssistResponse>;
  listAwsProfiles?(): Promise<AwsProfileSummary[]>;
  detectGcpAdc?(): Promise<GcpAdcDetection>;
  startAzureDeviceLogin?(req: StartAzureDeviceLoginRequest): Promise<AzureDeviceLoginChallenge>;
  pollAzureDeviceLogin?(req: PollAzureDeviceLoginRequest): Promise<PollAzureDeviceLoginResponse>;
  discoverCloudResources?(req: DiscoverCloudResourcesRequest): Promise<CloudDiscoveryReport>;
}

export const tauriIpcClient: CairnIpcClient = {
  connectSqlite(req) {
    return invoke<ConnectResponse>("connect_sqlite", { req });
  },
  connectDemoSqlite(req = {}) {
    return invoke<ConnectDemoSqliteResponse>("connect_demo_sqlite", { req });
  },
  getSqlitePathHints() {
    return invoke<SqlitePathHints>("get_sqlite_path_hints");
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
  connectClickhouse(req) {
    return invoke<ConnectResponse>("connect_clickhouse", { req });
  },
  connectBigquery(req) {
    return invoke<ConnectResponse>("connect_bigquery", { req });
  },
  connectLibsql(req) {
    return invoke<ConnectResponse>("connect_libsql", { req });
  },
  connectCassandra(req) {
    return invoke<ConnectResponse>("connect_cassandra", { req });
  },
  connectSqlServer(req) {
    return invoke<ConnectResponse>("connect_sql_server", { req });
  },
  connectMongodb(req) {
    return invoke<ConnectResponse>("connect_mongodb", { req });
  },
  connectElasticsearch(req) {
    return invoke<ConnectResponse>("connect_elasticsearch", { req });
  },
  connectDynamodb(req) {
    return invoke<ConnectResponse>("connect_dynamodb", { req });
  },
  connectCouchdb(req) {
    return invoke<ConnectResponse>("connect_couchdb", { req });
  },
  connectRedis(req) {
    return invoke<ConnectResponse>("connect_redis", { req });
  },
  connectMemcached(req) {
    return invoke<ConnectResponse>("connect_memcached", { req });
  },
  connectDuckdb(req) {
    return invoke<ConnectResponse>("connect_duckdb", { req });
  },
  connectSnowflake(req) {
    return invoke<ConnectResponse>("connect_snowflake", { req });
  },
  connectAthena(req) {
    return invoke<ConnectResponse>("connect_athena", { req });
  },
  connectOracle(req) {
    return invoke<ConnectResponse>("connect_oracle", { req });
  },
  connectCosmosdb(req) {
    return invoke<ConnectResponse>("connect_cosmosdb", { req });
  },
  connectFirestore(req) {
    return invoke<ConnectResponse>("connect_firestore", { req });
  },
  testConnection(req) {
    return invoke<TestConnectionResponse>("test_connection", { req });
  },
  disconnectSource(connectionId) {
    return invoke<void>("disconnect_source", { connectionId });
  },
  pingConnection(connectionId) {
    return invoke<HealthStatus>("ping_connection", { connectionId });
  },
  setConnectionReadOnly(connectionId, readOnly) {
    return invoke<SetReadOnlyResponse>("set_connection_read_only", { connectionId, readOnly });
  },
  introspectSqlite(connectionId) {
    return invoke<RelationalSchema>("introspect_sqlite", { connectionId });
  },
  introspectSchema(connectionId) {
    return invoke<RelationalSchema>("introspect_schema", { connectionId });
  },
  invalidateSchemaCache(connectionId) {
    return invoke<void>("invalidate_schema_cache", { connectionId });
  },
  getCachedSchema(profileId) {
    return invoke<RelationalSchema | null>("get_cached_schema", { profileId });
  },
  getTableDdl(req) {
    return invoke<GetTableDdlResponse>("get_table_ddl", {
      connectionId: req.connectionId,
      namespace: req.namespace ?? null,
      table: req.table,
    });
  },
  getTableInfo(req) {
    return invoke<TableInfoSummary>("get_table_info", {
      connectionId: req.connectionId,
      namespace: req.namespace ?? null,
      table: req.table,
    });
  },
  getStatementAtCursor(sql, byteOffset, dialect) {
    return invoke<StatementAtCursorResponse | null>("get_statement_at_cursor", {
      sql,
      byteOffset,
      ...(dialect !== undefined ? { dialect } : {}),
    });
  },
  buildDdlSql(req) {
    return invoke<{ sql: string }>("build_ddl_sql", {
      action: req.action,
      ...(req.dialect !== undefined ? { dialect: req.dialect } : {}),
    });
  },
  diffTableSchemas(req) {
    return invoke<DiffTableSchemasResponse>("diff_table_schemas", {
      sourceTable: req.sourceTable,
      targetTable: req.targetTable,
      ...(req.dialect !== undefined ? { dialect: req.dialect } : {}),
    });
  },
  exportSqlDumpToFile(req) {
    return invoke<ExportSqlDumpResponse>("export_sql_dump_to_file", {
      connectionId: req.connectionId,
      ...(req.tables !== undefined ? { tables: req.tables } : {}),
      ...(req.includeData !== undefined ? { includeData: req.includeData } : {}),
      fileName: req.fileName,
      ...(req.requestId !== undefined ? { requestId: req.requestId } : {}),
    });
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
  exportProfilesJson() {
    return invoke<ExportProfilesJsonResponse>("export_profiles_json");
  },
  importProfilesJson(json) {
    return invoke<ImportProfilesJsonResponse>("import_profiles_json", { json });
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
  extractSqlParams(sql, dialect) {
    return invoke<QueryParamSpec[]>("extract_sql_params", {
      sql,
      ...(dialect !== undefined ? { dialect } : {}),
    });
  },
  formatSql(req) {
    return invoke<FormatSqlResponse>("format_sql_command", {
      sql: req.sql,
      ...(req.dialect !== undefined ? { dialect: req.dialect } : {}),
    });
  },
  explainSql(req) {
    return invoke<ExecuteSqlResponse>("explain_sql", {
      connectionId: req.connectionId,
      sql: req.sql,
      ...(req.analyze !== undefined ? { analyze: req.analyze } : {}),
      ...(req.confirmedDangerous !== undefined
        ? { confirmedDangerous: req.confirmedDangerous }
        : {}),
      ...(req.requestId !== undefined ? { requestId: req.requestId } : {}),
    });
  },
  explainSqlStructured(req) {
    return invoke<ExplainPlanResult>("explain_sql_structured", {
      connectionId: req.connectionId,
      sql: req.sql,
      ...(req.analyze !== undefined ? { analyze: req.analyze } : {}),
      ...(req.confirmedDangerous !== undefined
        ? { confirmedDangerous: req.confirmedDangerous }
        : {}),
      ...(req.requestId !== undefined ? { requestId: req.requestId } : {}),
      ...(req.params !== undefined ? { params: req.params } : {}),
    });
  },
  computeColumnStats(resultId, columnIndex, topK) {
    return invoke<ColumnStats>("compute_column_stats", {
      resultId,
      columnIndex,
      ...(topK !== undefined ? { topK } : {}),
    });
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
  exportResultSession(req) {
    return invoke<ExportSessionResponse>("export_result_session", {
      resultId: req.resultId,
      format: req.format,
      ...(req.tableName !== undefined ? { tableName: req.tableName } : {}),
      ...(req.dialect !== undefined ? { dialect: req.dialect } : {}),
      ...(req.csvFormulaGuard !== undefined ? { csvFormulaGuard: req.csvFormulaGuard } : {}),
    });
  },
  exportResultToFile(req) {
    return invoke<ExportToFileResponse>("export_result_to_file", {
      resultId: req.resultId,
      format: req.format,
      fileName: req.fileName,
      ...(req.tableName !== undefined ? { tableName: req.tableName } : {}),
      ...(req.dialect !== undefined ? { dialect: req.dialect } : {}),
      ...(req.csvFormulaGuard !== undefined ? { csvFormulaGuard: req.csvFormulaGuard } : {}),
      ...(req.requestId !== undefined ? { requestId: req.requestId } : {}),
    });
  },
  cancelQuery(requestId) {
    return invoke<void>("cancel_query", { requestId });
  },
  closeResultSession(sessionId) {
    return invoke<void>("close_result_session", { sessionId });
  },
  listQueryHistory(req = {}) {
    return invoke<QueryHistoryEntry[]>("list_query_history", {
      profileId: req.profileId ?? null,
      search: req.search ?? null,
      ...(req.limit !== undefined ? { limit: req.limit } : {}),
    });
  },
  clearQueryHistory(profileId) {
    return invoke<void>("clear_query_history", { profileId: profileId ?? null });
  },
  listSavedQueries(req = {}) {
    return invoke<SavedQuery[]>("list_saved_queries", {
      folder: req.folder ?? null,
      tag: req.tag ?? null,
      profileId: req.profileId ?? null,
      search: req.search ?? null,
      ...(req.limit !== undefined ? { limit: req.limit } : {}),
    });
  },
  saveQuerySnippet(snippet) {
    return invoke<SavedQuery>("save_query_snippet", { snippet });
  },
  deleteQuerySnippet(id) {
    return invoke<boolean>("delete_query_snippet", { id });
  },
  listSavedQueryFolders() {
    return invoke<string[]>("list_saved_query_folders");
  },
  previewImportContent(content, format, sampleRows) {
    return invoke<ImportPreview>("preview_import_content", {
      content,
      ...(format !== undefined ? { format } : {}),
      ...(sampleRows !== undefined ? { sampleRows } : {}),
    });
  },
  importDataToTable(req) {
    return invoke<ImportOutcome>("import_data_to_table", {
      connectionId: req.connectionId,
      namespace: req.namespace ?? null,
      table: req.table,
      content: req.content,
      ...(req.format !== undefined ? { format: req.format } : {}),
      columnMapping: req.columnMapping,
      ...(req.batchSize !== undefined ? { batchSize: req.batchSize } : {}),
      ...(req.confirmedDangerous !== undefined
        ? { confirmedDangerous: req.confirmedDangerous }
        : {}),
      ...(req.requestId !== undefined ? { requestId: req.requestId } : {}),
    });
  },
  importDocuments(req) {
    return invoke<ImportOutcome>("import_documents", {
      connectionId: req.connectionId,
      database: req.database,
      collection: req.collection,
      content: req.content,
      ...(req.format !== undefined ? { format: req.format } : {}),
      ...(req.batchSize !== undefined ? { batchSize: req.batchSize } : {}),
      ...(req.confirmedDangerous !== undefined
        ? { confirmedDangerous: req.confirmedDangerous }
        : {}),
      ...(req.requestId !== undefined ? { requestId: req.requestId } : {}),
    });
  },
  listDatabases(connectionId) {
    return invoke<string[]>("list_databases", { connectionId });
  },
  switchDatabase(connectionId, database) {
    return invoke<{ database: string }>("switch_database", { connectionId, database });
  },
  listServerProcesses(connectionId) {
    return invoke<ServerProcessEntry[]>("list_server_processes", { connectionId });
  },
  killServerProcess(connectionId, processId, confirmedDangerous) {
    return invoke<{ killed: boolean }>("kill_server_process", {
      connectionId,
      processId,
      ...(confirmedDangerous !== undefined ? { confirmedDangerous } : {}),
    });
  },
  getServerMetrics(connectionId) {
    return invoke<ServerMetricsSnapshot>("get_server_metrics", { connectionId });
  },
  listKnownHosts() {
    return invoke<KnownHostEntry[]>("list_known_hosts");
  },
  trustKnownHost(host, fingerprint, options) {
    return invoke<KnownHostEntry>("trust_known_host", {
      host,
      fingerprint,
      ...(options?.port !== undefined ? { port: options.port } : {}),
      ...(options?.keyType !== undefined ? { keyType: options.keyType } : {}),
    });
  },
  removeKnownHost(host, port) {
    return invoke<boolean>("remove_known_host", {
      host,
      ...(port !== undefined ? { port } : {}),
    });
  },
  listDocumentDatabases(connectionId) {
    return invoke<string[]>("list_document_databases", { connectionId });
  },
  listCollections(connectionId, database) {
    return invoke<CollectionMeta[]>("list_collections", {
      connectionId,
      ...(database !== undefined ? { database } : {}),
    });
  },
  executeDocumentFind(req) {
    return invoke<DocumentResultMeta>("execute_document_find", { req });
  },
  executeDocumentAggregate(req) {
    return invoke<DocumentResultMeta>("execute_document_aggregate", {
      connectionId: req.connectionId,
      database: req.database,
      collection: req.collection,
      pipelineJson: req.pipelineJson,
      ...(req.maxTimeMs !== undefined ? { maxTimeMs: req.maxTimeMs } : {}),
      ...(req.confirmedDangerous !== undefined
        ? { confirmedDangerous: req.confirmedDangerous }
        : {}),
      ...(req.requestId !== undefined ? { requestId: req.requestId } : {}),
    });
  },
  insertDocument(req) {
    return invoke<InsertDocumentResponse>("insert_document", {
      connectionId: req.connectionId,
      database: req.database,
      collection: req.collection,
      documentJson: req.documentJson,
      ...(req.confirmedDangerous !== undefined
        ? { confirmedDangerous: req.confirmedDangerous }
        : {}),
    });
  },
  replaceDocument(req) {
    return invoke<ReplaceDocumentResponse>("replace_document", {
      connectionId: req.connectionId,
      database: req.database,
      collection: req.collection,
      filterJson: req.filterJson,
      replacementJson: req.replacementJson,
      ...(req.confirmedDangerous !== undefined
        ? { confirmedDangerous: req.confirmedDangerous }
        : {}),
    });
  },
  deleteDocument(req) {
    return invoke<DeleteDocumentResponse>("delete_document", {
      connectionId: req.connectionId,
      database: req.database,
      collection: req.collection,
      filterJson: req.filterJson,
      ...(req.confirmedDangerous !== undefined
        ? { confirmedDangerous: req.confirmedDangerous }
        : {}),
    });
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
  exportNdjsonSession(req) {
    return invoke<ExportSessionResponse>("export_ndjson_session", {
      resultId: req.resultId,
      format: req.format,
      ...(req.tableName !== undefined ? { tableName: req.tableName } : {}),
      ...(req.dialect !== undefined ? { dialect: req.dialect } : {}),
      ...(req.csvFormulaGuard !== undefined ? { csvFormulaGuard: req.csvFormulaGuard } : {}),
    });
  },
  exportNdjsonToFile(req) {
    return invoke<ExportToFileResponse>("export_ndjson_to_file", {
      resultId: req.resultId,
      format: req.format,
      fileName: req.fileName,
      ...(req.tableName !== undefined ? { tableName: req.tableName } : {}),
      ...(req.dialect !== undefined ? { dialect: req.dialect } : {}),
      ...(req.csvFormulaGuard !== undefined ? { csvFormulaGuard: req.csvFormulaGuard } : {}),
      ...(req.requestId !== undefined ? { requestId: req.requestId } : {}),
    });
  },
  closeNdjsonSession(sessionId) {
    return invoke<void>("close_ndjson_session", { sessionId });
  },
  scanKvKeys(
    connectionId,
    cursor = 0,
    pattern = null,
    count = 200,
    delimiter = null,
    cursorToken = null,
  ) {
    return invoke<KvScanResponse>("scan_kv_keys", {
      connectionId,
      cursor,
      pattern,
      count,
      delimiter,
      ...(cursorToken !== null ? { cursorToken } : {}),
    });
  },
  getKvValue(connectionId, key) {
    return invoke<KvValueEntry>("get_kv_value", { connectionId, key });
  },
  executeKvCommand(req) {
    return invoke<KvCommandOutcome>("execute_kv_command", { req });
  },
  setKvValue(req) {
    return invoke<void>("set_kv_value", {
      connectionId: req.connectionId,
      key: req.key,
      valueType: req.valueType,
      valueJson: req.valueJson,
      ttlSeconds: req.ttlSeconds ?? null,
      ...(req.confirmedDangerous !== undefined
        ? { confirmedDangerous: req.confirmedDangerous }
        : {}),
    });
  },
  updateKvTtl(req) {
    return invoke<UpdateKvTtlResponse>("update_kv_ttl", {
      connectionId: req.connectionId,
      key: req.key,
      ttlSeconds: req.ttlSeconds,
      ...(req.confirmedDangerous !== undefined
        ? { confirmedDangerous: req.confirmedDangerous }
        : {}),
    });
  },
  deleteKvKeys(req) {
    return invoke<DeleteKvKeysResponse>("delete_kv_keys", {
      connectionId: req.connectionId,
      keys: req.keys,
      ...(req.confirmedDangerous !== undefined
        ? { confirmedDangerous: req.confirmedDangerous }
        : {}),
    });
  },
  checkForUpdates() {
    return invoke<UpdateCheckStatus>("check_for_updates");
  },
  async installAvailableUpdate() {
    const raw = await invoke<Record<string, unknown>>("install_available_update");
    return {
      installed: Boolean(raw["installed"]),
      version: typeof raw["version"] === "string" ? raw["version"] : "",
      restartRequired: Boolean(raw["restartRequired"] ?? raw["restart_required"] ?? true),
    };
  },
  relaunchApp() {
    return invoke<void>("relaunch_app");
  },
  listenUpdateProgress(handler) {
    return listenUpdateProgress(handler);
  },
  async getAiConfig() {
    if (!isTauriRuntime()) {
      return buildPreviewAiConfig(false);
    }
    return invoke<AiConfigView>("get_ai_config");
  },
  async saveAiConfig(request) {
    if (!isTauriRuntime()) {
      const prev = previewAiSecretsByProvider.get(request.provider) ?? {
        hasApiKey: false,
        hasAwsSecretKey: false,
        hasAwsSessionToken: false,
      };
      previewAiState = {
        provider: request.provider,
        model: request.model?.trim() ?? "",
        baseUrl: request.baseUrl?.trim() ? request.baseUrl.trim() : null,
        awsRegion: request.awsRegion?.trim() || "us-east-1",
        awsAccessKeyId: request.awsAccessKeyId?.trim() ? request.awsAccessKeyId.trim() : null,
        maxTokens: request.maxTokens ?? previewAiState.maxTokens,
        includeSchemaContext:
          request.includeSchemaContext ?? previewAiState.includeSchemaContext,
      };
      if (request.clearSecrets) {
        previewAiSecretsByProvider.set(request.provider, {
          hasApiKey: false,
          hasAwsSecretKey: false,
          hasAwsSessionToken: false,
        });
      } else {
        previewAiSecretsByProvider.set(request.provider, {
          hasApiKey: prev.hasApiKey || Boolean(request.apiKey?.trim()),
          hasAwsSecretKey: prev.hasAwsSecretKey || Boolean(request.awsSecretAccessKey?.trim()),
          hasAwsSessionToken:
            prev.hasAwsSessionToken || Boolean(request.awsSessionToken?.trim()),
        });
      }
      return buildPreviewAiConfig(false);
    }
    return invoke<AiConfigView>("save_ai_config", { request });
  },
  async clearAiCredentials(provider) {
    if (!isTauriRuntime()) {
      previewAiSecretsByProvider.set(provider, {
        hasApiKey: false,
        hasAwsSecretKey: false,
        hasAwsSessionToken: false,
      });
      return buildPreviewAiConfig(false);
    }
    return invoke<AiConfigView>("clear_ai_credentials", { provider });
  },
  async testAiConnection(request) {
    if (!isTauriRuntime()) {
      const cfg = buildPreviewAiConfig(false);
      const provider = request?.provider ?? cfg.provider;
      const preset =
        DEFAULT_AI_PROVIDER_PRESETS.find((p) => p.id === provider) ??
        DEFAULT_AI_PROVIDER_PRESETS[0]!;
      const model = request?.model?.trim() || cfg.effectiveModel || preset.defaultModel;
      return {
        ok: false,
        provider,
        model,
        latencyMs: 1,
        detail:
          "Browser preview mode — run inside the cairn desktop app to test live provider connections via OS Keychain.",
      };
    }
    return invoke<AiConnectionTestResult>("test_ai_connection", { request: request ?? null });
  },
  async aiAssist(request) {
    if (!isTauriRuntime()) {
      const cfg = buildPreviewAiConfig(false);
      return {
        reply:
          "Browser preview mode is active. Launch the cairn desktop app with your BYOK provider credentials to run live AI queries against your schema.",
        suggestedQueries: [],
        provider: cfg.provider,
        model: cfg.effectiveModel,
        usage: null,
        contextSummary: {
          tablesIncluded: 0,
          columnsIncluded: 0,
          rowsSent: 0,
        },
      };
    }
    return invoke<AiAssistResponse>("ai_assist", { request });
  },
  async listAwsProfiles() {
    if (!isTauriRuntime()) {
      return [
        {
          name: "default",
          region: "us-east-1",
          ssoStartUrl: null,
          ssoRegion: null,
          ssoAccountId: null,
          ssoRoleName: null,
          ssoSession: null,
          roleArn: null,
          sourceProfile: null,
          hasStaticCredentials: true,
        },
        {
          name: "analytics-sso",
          region: "ap-northeast-1",
          ssoStartUrl: "https://example.awsapps.com/start",
          ssoRegion: "ap-northeast-1",
          ssoAccountId: "123456789012",
          ssoRoleName: "ReadOnlyAccess",
          ssoSession: "corp",
          roleArn: null,
          sourceProfile: null,
          hasStaticCredentials: false,
        },
      ];
    }
    return invoke<AwsProfileSummary[]>("list_aws_profiles");
  },
  async detectGcpAdc() {
    if (!isTauriRuntime()) {
      return {
        found: false,
        kind: null,
        source: "browser-preview",
        projectId: null,
        clientEmail: null,
      };
    }
    return invoke<GcpAdcDetection>("detect_gcp_adc");
  },
  async startAzureDeviceLogin(req) {
    if (!isTauriRuntime()) {
      return {
        deviceCodeHandle: `preview-flow-${Date.now()}`,
        userCode: "PREVIEW-CODE",
        verificationUri: "https://microsoft.com/devicelogin",
        expiresIn: 900,
        interval: 5,
        message:
          "Browser preview mode — run inside the cairn desktop app to sign in with Microsoft Entra ID.",
      };
    }
    return invoke<AzureDeviceLoginChallenge>("start_azure_device_login", { request: req });
  },
  async pollAzureDeviceLogin(req) {
    if (!isTauriRuntime()) {
      return {
        status: "pending",
        suggestedIntervalSecs: 5,
        expiresIn: null,
        scope: req.scope ?? null,
        savedToKeychain: false,
        sessionTokenId: null,
      };
    }
    return invoke<PollAzureDeviceLoginResponse>("poll_azure_device_login", { request: req });
  },
  async discoverCloudResources(req) {
    if (!isTauriRuntime()) {
      return {
        provider: req.provider,
        resources: [],
        warnings: [
          "Browser preview mode — run inside the cairn desktop app to discover live cloud resources.",
        ],
      };
    }
    return invoke<CloudDiscoveryReport>("discover_cloud_resources", { request: req });
  },
};
