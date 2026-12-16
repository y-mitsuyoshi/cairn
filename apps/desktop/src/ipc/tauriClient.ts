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
  ui_zoom_percent?: number;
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
  tableName: string;
  namespace?: string | null;
  tableType?: string;
  exactRowCount?: number | null;
  dataSizeBytes?: number | null;
  indexSizeBytes?: number | null;
  totalSizeBytes?: number | null;
  engineName?: string | null;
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

export interface ColumnDiffItem {
  columnName: string;
  change: SchemaDiffChangeKind;
  sourceType?: string | null;
  targetType?: string | null;
  sourceNullable?: boolean | null;
  targetNullable?: boolean | null;
  sourceDefault?: string | null;
  targetDefault?: string | null;
  sourcePrimaryKey?: boolean | null;
  targetPrimaryKey?: boolean | null;
}

export interface IndexDiffItem {
  indexName: string;
  change: SchemaDiffChangeKind;
  sourceColumns: string[];
  targetColumns: string[];
  sourceUnique?: boolean | null;
  targetUnique?: boolean | null;
}

export interface ForeignKeyDiffItem {
  constraintName: string;
  change: SchemaDiffChangeKind;
  sourceSummary?: string | null;
  targetSummary?: string | null;
}

export interface DiffTableSchemasResponse {
  sourceTable: string;
  targetTable: string;
  dialect: string;
  isIdentical: boolean;
  columnDiffs?: ColumnDiffItem[];
  indexDiffs?: IndexDiffItem[];
  foreignKeyDiffs?: ForeignKeyDiffItem[];
  migrationSql: string;
  warnings?: string[];
}

export type SchemaDiffObjectKind =
  | "table"
  | "column"
  | "primary_key"
  | "index"
  | "foreign_key";

export type SchemaDiffChangeKind = "added" | "removed" | "modified";

export interface DiffSchemasIpcRequest {
  sourceConnectionId?: string | null | undefined;
  targetConnectionId?: string | null | undefined;
  sourceSnapshot?: RelationalSchema | null | undefined;
  targetSnapshot?: RelationalSchema | null | undefined;
  dialect?: string | null | undefined;
  includeDestructive?: boolean | null | undefined;
}

export interface SchemaDiffSummary {
  tablesAdded: number;
  tablesRemoved: number;
  tablesModified: number;
  columnsAdded: number;
  columnsRemoved: number;
  columnsModified: number;
  indexesChanged: number;
  foreignKeysChanged: number;
  destructiveCount: number;
}

export interface SchemaDiffItem {
  objectKind: SchemaDiffObjectKind;
  change: SchemaDiffChangeKind;
  namespace: string;
  tableName: string;
  objectName?: string | undefined;
  detail: string;
  sourceDefinition?: string | undefined;
  targetDefinition?: string | undefined;
  destructive: boolean;
  migrationSql: string;
}

export interface SchemaDiffReport {
  dialect: string;
  summary: SchemaDiffSummary;
  items: SchemaDiffItem[];
  combinedSql: string;
  warnings: string[];
}

export type DatabaseSearchScope = "all" | "objects" | "data";

export interface DatabaseSearchRequest {
  connectionId: string;
  query: string;
  scope?: DatabaseSearchScope | null | undefined;
  maxTables?: number | null | undefined;
  maxMatchesPerTable?: number | null | undefined;
  maxTotalMatches?: number | null | undefined;
  caseSensitive?: boolean | null | undefined;
  requestId?: string | null | undefined;
}

export interface DatabaseSearchMatch {
  kind: "object" | "data";
  schema: string;
  table: string;
  column?: string | undefined;
  objectType?: string | undefined;
  preview: string;
  rowKeyColumn?: string | undefined;
  rowKeyValue?: string | undefined;
  matchedText: string;
}

export interface DatabaseSearchResponse {
  query: string;
  scope: DatabaseSearchScope;
  matches: DatabaseSearchMatch[];
  tablesScanned: number;
  truncated: boolean;
  elapsedMs: number;
  warnings: string[];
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
  is_streaming?: boolean;
  stream_error?: string | null;
}

export interface ProgressiveSessionStatus {
  sessionId: string;
  totalRows: number;
  isStreaming: boolean;
  elapsedMs: number;
  error: string | null;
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
  isStreaming?: boolean;
  streamError?: string | null;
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

export type DbObjectKind = "view" | "function" | "procedure" | "trigger" | "sequence";

export interface DbObjectSummary {
  kind: DbObjectKind;
  schema: string;
  name: string;
  definition?: string | null | undefined;
  returnType?: string | null | undefined;
  language?: string | null | undefined;
  tableName?: string | null | undefined;
}

export interface ListDbObjectsRequest {
  connectionId: string;
  schema?: string | null | undefined;
}

export interface DbObjectsResponse {
  views: DbObjectSummary[];
  routines: DbObjectSummary[];
  triggers: DbObjectSummary[];
  sequences: DbObjectSummary[];
  warnings: string[];
}

export interface ListActiveSessionsRequest {
  connectionId: string;
}

export interface ActiveDbSession {
  pid: string;
  user?: string | null | undefined;
  database?: string | null | undefined;
  state: string;
  durationMs?: number | null | undefined;
  queryPreview: string;
  isCairnTracked: boolean;
}

export interface ActiveSessionsResponse {
  sessions: ActiveDbSession[];
  warnings: string[];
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
  | "inspect_schema"
  | "inline_edit"
  | "index_advisor"
  | "migration_review";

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
  /** Marks a user turn whose AI request failed so it stays visible for retry but is excluded from provider history. */
  failed?: boolean | undefined;
  errorText?: string | undefined;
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

export interface McpAuditEntry {
  id: string;
  timestampUtc: string;
  method: string;
  toolName?: string | null | undefined;
  profileId?: string | null | undefined;
  status: "ok" | "denied" | "error";
  durationMs: number;
  summary: string;
}

export interface McpStatusResponse {
  running: boolean;
  port: number;
  endpointUrl: string;
  readOnlyEnforced: boolean;
  allowedProfileIds: string[];
  includeProductionProfiles: boolean;
  maxRows: number;
  binaryPath: string;
  tokenMasked: string | null;
  hasToken: boolean;
  auditLog: McpAuditEntry[];
}

export interface McpConfigUpdateRequest {
  port?: number | undefined;
  allowedProfileIds?: string[] | undefined;
  includeProductionProfiles?: boolean | undefined;
  maxRows?: number | undefined;
}

export interface McpStartResponse {
  status: McpStatusResponse;
  bearerToken: string;
}

export interface McpClientConfigs {
  binaryPath: string;
  standardJsonConfig: string;
  cliCommand: string;
  streamableHttpConfig: string;
}

export interface McpIpcClient {
  getMcpStatus(): Promise<McpStatusResponse>;
  startMcpHttpServer(request?: McpConfigUpdateRequest): Promise<McpStartResponse>;
  stopMcpHttpServer(): Promise<McpStatusResponse>;
  regenerateMcpToken(): Promise<McpStartResponse>;
  updateMcpConfig(request: McpConfigUpdateRequest): Promise<McpStatusResponse>;
  getMcpClientConfigs(): Promise<McpClientConfigs>;
}

const DEFAULT_MCP_PORT = 47321;
const DEFAULT_MCP_BINARY_PATH = "cairn";

interface PreviewMcpState {
  running: boolean;
  port: number;
  allowedProfileIds: string[];
  includeProductionProfiles: boolean;
  maxRows: number;
  binaryPath: string;
  bearerToken: string | null;
  auditLog: McpAuditEntry[];
}

let previewMcpState: PreviewMcpState = {
  running: false,
  port: DEFAULT_MCP_PORT,
  allowedProfileIds: [],
  includeProductionProfiles: false,
  maxRows: 100,
  binaryPath: DEFAULT_MCP_BINARY_PATH,
  bearerToken: null,
  auditLog: [],
};

function clampMcpPort(port: number | undefined, fallback: number): number {
  if (typeof port !== "number" || !Number.isFinite(port)) return fallback;
  const rounded = Math.trunc(port);
  if (rounded < 1024 || rounded > 65535) return fallback;
  return rounded;
}

function clampMcpMaxRows(maxRows: number | undefined, fallback: number): number {
  if (typeof maxRows !== "number" || !Number.isFinite(maxRows)) return fallback;
  return Math.max(1, Math.min(500, Math.trunc(maxRows)));
}

function generatePreviewMcpToken(): string {
  const bytes = new Uint8Array(32);
  if (typeof crypto !== "undefined" && typeof crypto.getRandomValues === "function") {
    crypto.getRandomValues(bytes);
  } else {
    for (let i = 0; i < bytes.length; i += 1) {
      bytes[i] = Math.floor(Math.random() * 256);
    }
  }
  return Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
}

function maskMcpToken(token: string | null): string | null {
  if (!token) return null;
  if (token.length <= 8) return "••••••••";
  return `${token.slice(0, 4)}••••••••${token.slice(-4)}`;
}

function buildPreviewMcpStatus(): McpStatusResponse {
  return {
    running: previewMcpState.running,
    port: previewMcpState.port,
    endpointUrl: `http://127.0.0.1:${previewMcpState.port}/mcp`,
    readOnlyEnforced: true,
    allowedProfileIds: [...previewMcpState.allowedProfileIds],
    includeProductionProfiles: previewMcpState.includeProductionProfiles,
    maxRows: previewMcpState.maxRows,
    binaryPath: previewMcpState.binaryPath,
    tokenMasked: maskMcpToken(previewMcpState.bearerToken),
    hasToken: Boolean(previewMcpState.bearerToken),
    auditLog: previewMcpState.auditLog.map((e) => ({ ...e })),
  };
}

function buildPreviewMcpClientConfigs(): McpClientConfigs {
  const endpointUrl = `http://127.0.0.1:${previewMcpState.port}/mcp`;
  const binaryPath = previewMcpState.binaryPath;
  const standardJsonConfig = JSON.stringify(
    {
      mcpServers: {
        cairn: {
          command: binaryPath,
          args: ["--mcp-stdio"],
        },
      },
    },
    null,
    2,
  );
  const cliCommand = `${binaryPath} --mcp-stdio`;
  const streamableHttpConfig = JSON.stringify(
    {
      mcpServers: {
        cairn: {
          url: endpointUrl,
          headers: {
            Authorization: "Bearer <YOUR_CAIRN_MCP_TOKEN>",
          },
        },
      },
    },
    null,
    2,
  );
  return {
    binaryPath,
    standardJsonConfig,
    cliCommand,
    streamableHttpConfig,
  };
}

/** Resets in-memory browser-preview MCP state (used by tests & preview resets). */
export function resetPreviewMcpState(): void {
  previewMcpState = {
    running: false,
    port: DEFAULT_MCP_PORT,
    allowedProfileIds: [],
    includeProductionProfiles: false,
    maxRows: 100,
    binaryPath: DEFAULT_MCP_BINARY_PATH,
    bearerToken: null,
    auditLog: [],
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
  diffSchemasIpc?(request: DiffSchemasIpcRequest): Promise<SchemaDiffReport>;
  searchDatabaseFulltext?(request: DatabaseSearchRequest): Promise<DatabaseSearchResponse>;
  listDbObjectsIpc?(request: ListDbObjectsRequest): Promise<DbObjectsResponse>;
  listActiveSessionsIpc?(request: ListActiveSessionsRequest): Promise<ActiveSessionsResponse>;
  exportSqlDumpToFile?(req: ExportSqlDumpRequest): Promise<ExportSqlDumpResponse>;
  saveProfile?(req: SaveProfileRequest): Promise<void>;
  listProfiles?(): Promise<ConnectionConfig[]>;
  deleteProfile?(profileId: string): Promise<boolean>;
  exportProfilesJson?(): Promise<ExportProfilesJsonResponse>;
  importProfilesJson?(json: string): Promise<ImportProfilesJsonResponse>;
  getAppSettings?(): Promise<AppSettings>;
  updateAppSettings?(settings: AppSettings): Promise<void>;
  setUiZoom?(zoomPercent: number): Promise<number>;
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
  getResultSessionStatus?(sessionId: string): Promise<ProgressiveSessionStatus>;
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
  getMcpStatus?(): Promise<McpStatusResponse>;
  startMcpHttpServer?(request?: McpConfigUpdateRequest): Promise<McpStartResponse>;
  stopMcpHttpServer?(): Promise<McpStatusResponse>;
  regenerateMcpToken?(): Promise<McpStartResponse>;
  updateMcpConfig?(request: McpConfigUpdateRequest): Promise<McpStatusResponse>;
  getMcpClientConfigs?(): Promise<McpClientConfigs>;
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
  setUiZoom(zoomPercent) {
    return invoke<number>("set_ui_zoom", { zoomPercent });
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
      ...(req.params !== undefined ? { params: req.params } : {}),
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
  getResultSessionStatus(sessionId) {
    return invoke<ProgressiveSessionStatus>("get_result_session_status", { sessionId });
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
  async diffSchemasIpc(request) {
    if (!isTauriRuntime()) {
      const src = request.sourceSnapshot ?? { namespaces: [] };
      const tgt = request.targetSnapshot ?? { namespaces: [] };
      return diffSchemasLocal(
        src,
        tgt,
        request.dialect ?? "postgres",
        Boolean(request.includeDestructive),
      );
    }
    return invoke<SchemaDiffReport>("diff_schemas_ipc", { request });
  },
  async searchDatabaseFulltext(request) {
    if (!isTauriRuntime()) {
      return searchSchemaObjectsLocal(null, request.query, {
        scope: request.scope ?? "all",
        caseSensitive: Boolean(request.caseSensitive),
        maxTotalMatches: request.maxTotalMatches ?? 200,
      });
    }
    return invoke<DatabaseSearchResponse>("search_database_fulltext", { request });
  },
  async listDbObjectsIpc(request) {
    if (!isTauriRuntime()) {
      return {
        views: [],
        routines: [],
        triggers: [],
        sequences: [],
        warnings: [],
      };
    }
    return invoke<DbObjectsResponse>("list_db_objects_ipc", { request });
  },
  async listActiveSessionsIpc(request) {
    if (!isTauriRuntime()) {
      return {
        sessions: [],
        warnings: [
          "Browser preview mode — run inside the cairn desktop app to inspect live database sessions.",
        ],
      };
    }
    return invoke<ActiveSessionsResponse>("list_active_sessions_ipc", { request });
  },
  async getMcpStatus() {
    if (!isTauriRuntime()) {
      return buildPreviewMcpStatus();
    }
    return invoke<McpStatusResponse>("get_mcp_status");
  },
  async startMcpHttpServer(request = {}) {
    if (!isTauriRuntime()) {
      previewMcpState.port = clampMcpPort(request.port, previewMcpState.port);
      if (request.allowedProfileIds !== undefined) {
        previewMcpState.allowedProfileIds = [...request.allowedProfileIds];
      }
      if (request.includeProductionProfiles !== undefined) {
        previewMcpState.includeProductionProfiles = request.includeProductionProfiles;
      }
      previewMcpState.maxRows = clampMcpMaxRows(request.maxRows, previewMcpState.maxRows);
      const token = generatePreviewMcpToken();
      previewMcpState.bearerToken = token;
      previewMcpState.running = true;
      if (previewMcpState.auditLog.length === 0) {
        previewMcpState.auditLog.unshift({
          id: `preview-${Date.now()}`,
          timestampUtc: new Date().toISOString(),
          method: "initialize",
          toolName: null,
          profileId: null,
          status: "ok",
          durationMs: 1,
          summary: "Preview Streamable HTTP listener ready on 127.0.0.1 (Read-Only enforced)",
        });
      }
      return {
        status: buildPreviewMcpStatus(),
        bearerToken: token,
      };
    }
    return invoke<McpStartResponse>("start_mcp_http_server", { request });
  },
  async stopMcpHttpServer() {
    if (!isTauriRuntime()) {
      previewMcpState.running = false;
      previewMcpState.bearerToken = null;
      return buildPreviewMcpStatus();
    }
    return invoke<McpStatusResponse>("stop_mcp_http_server");
  },
  async regenerateMcpToken() {
    if (!isTauriRuntime()) {
      const token = generatePreviewMcpToken();
      previewMcpState.bearerToken = token;
      return {
        status: buildPreviewMcpStatus(),
        bearerToken: token,
      };
    }
    return invoke<McpStartResponse>("regenerate_mcp_token");
  },
  async updateMcpConfig(request) {
    if (!isTauriRuntime()) {
      previewMcpState.port = clampMcpPort(request.port, previewMcpState.port);
      if (request.allowedProfileIds !== undefined) {
        previewMcpState.allowedProfileIds = [...request.allowedProfileIds];
      }
      if (request.includeProductionProfiles !== undefined) {
        previewMcpState.includeProductionProfiles = request.includeProductionProfiles;
      }
      previewMcpState.maxRows = clampMcpMaxRows(request.maxRows, previewMcpState.maxRows);
      return buildPreviewMcpStatus();
    }
    return invoke<McpStatusResponse>("update_mcp_config", { request });
  },
  async getMcpClientConfigs() {
    if (!isTauriRuntime()) {
      return buildPreviewMcpClientConfigs();
    }
    return invoke<McpClientConfigs>("get_mcp_client_configs");
  },
};

function quoteDiffIdent(ident: string, dialect: string): string {
  const clean = ident.replace(/\0/g, "");
  const d = dialect.toLowerCase();
  if (d === "mysql" || d === "maria_db" || d === "ti_db" || d === "big_query" || d === "click_house" || d === "google_sql") {
    return `\`${clean.replace(/`/g, "``")}\``;
  }
  if (d === "t_sql" || d === "sql_server" || d === "mssql") {
    return `[${clean.replace(/]/g, "]]")}]`;
  }
  return `"${clean.replace(/"/g, '""')}"`;
}

function quoteDiffTable(namespace: string, tableName: string, dialect: string): string {
  const ns = namespace.trim();
  if (!ns || ns === "main" || ns === "default") {
    return quoteDiffIdent(tableName, dialect);
  }
  return `${quoteDiffIdent(ns, dialect)}.${quoteDiffIdent(tableName, dialect)}`;
}

function formatColDef(col: ColumnMeta, dialect: string): string {
  const parts = [quoteDiffIdent(col.name, dialect), col.data_type || "TEXT"];
  if (!col.nullable) parts.push("NOT NULL");
  if (col.default_expr !== null && col.default_expr !== undefined && col.default_expr !== "") {
    parts.push(`DEFAULT ${col.default_expr}`);
  }
  return parts.join(" ");
}

function formatColSummary(col: ColumnMeta): string {
  const parts = [col.data_type || "TEXT", col.nullable ? "NULL" : "NOT NULL"];
  if (col.default_expr !== null && col.default_expr !== undefined && col.default_expr !== "") {
    parts.push(`DEFAULT ${col.default_expr}`);
  }
  return parts.join(" ");
}

/**
 * Pure-TS full-schema diff fallback matching Rust `cairn_core::diff_schemas`.
 * Compares `source` (desired) against `target` (to migrate).
 * Destructive DDL (`DROP TABLE` / `DROP COLUMN` / `DROP INDEX` / `DROP CONSTRAINT`) is always
 * flagged `destructive: true` and omitted from `combinedSql` unless `includeDestructive` is true.
 */
export function diffSchemasLocal(
  source: RelationalSchema,
  target: RelationalSchema,
  dialect: string | null = "postgres",
  includeDestructive = false,
): SchemaDiffReport {
  const effDialect = (dialect ?? "postgres").trim() || "postgres";
  const isSqlite = effDialect.toLowerCase() === "sqlite";
  const isMysql = ["mysql", "maria_db", "ti_db"].includes(effDialect.toLowerCase());
  const isTsql = ["t_sql", "sql_server", "mssql"].includes(effDialect.toLowerCase());

  const indexTables = (schema: RelationalSchema) => {
    const map = new Map<string, { ns: string; table: TableMeta }>();
    for (const ns of schema.namespaces) {
      for (const tbl of ns.tables) {
        const key = `${ns.name.toLowerCase()}::${tbl.name.toLowerCase()}`;
        map.set(key, { ns: ns.name, table: tbl });
      }
    }
    return map;
  };

  const sourceMap = indexTables(source);
  const targetMap = indexTables(target);

  const summary: SchemaDiffSummary = {
    tablesAdded: 0,
    tablesRemoved: 0,
    tablesModified: 0,
    columnsAdded: 0,
    columnsRemoved: 0,
    columnsModified: 0,
    indexesChanged: 0,
    foreignKeysChanged: 0,
    destructiveCount: 0,
  };
  const items: SchemaDiffItem[] = [];
  const warnings: string[] = [];

  const buckets: string[][] = [[], [], [], [], [], [], []];
  let omittedDestructive = 0;

  const pushItem = (phase: number, item: SchemaDiffItem) => {
    if (item.destructive) {
      summary.destructiveCount += 1;
    }
    if (!item.destructive || includeDestructive) {
      const trimmed = item.migrationSql.trim();
      if (trimmed) {
        buckets[Math.min(phase, 6)]!.push(trimmed);
      }
    } else {
      omittedDestructive += 1;
    }
    items.push(item);
  };

  // 1. Source tables (added or modified)
  for (const [key, { ns: srcNs, table: srcTbl }] of sourceMap.entries()) {
    const tgtEntry = targetMap.get(key);
    const qualified = quoteDiffTable(srcNs, srcTbl.name, effDialect);

    if (!tgtEntry) {
      summary.tablesAdded += 1;
      const colLines = srcTbl.columns.map((c) => `  ${formatColDef(c, effDialect)}`);
      const pkCols = srcTbl.columns.filter((c) => c.is_primary_key).map((c) => quoteDiffIdent(c.name, effDialect));
      if (pkCols.length > 0) {
        colLines.push(`  PRIMARY KEY (${pkCols.join(", ")})`);
      }
      const createSql = `CREATE TABLE ${qualified} (\n${colLines.join(",\n")}\n);`;
      pushItem(2, {
        objectKind: "table",
        change: "added",
        namespace: srcNs,
        tableName: srcTbl.name,
        detail: `Table missing in target (${srcTbl.columns.length} columns)`,
        sourceDefinition: `${srcTbl.columns.length} columns`,
        destructive: false,
        migrationSql: createSql,
      });

      for (const idx of srcTbl.indexes ?? []) {
        summary.indexesChanged += 1;
        const uniq = idx.unique ? "UNIQUE " : "";
        const cols = idx.columns.map((c) => quoteDiffIdent(c, effDialect)).join(", ");
        pushItem(4, {
          objectKind: "index",
          change: "added",
          namespace: srcNs,
          tableName: srcTbl.name,
          objectName: idx.name,
          detail: `Create ${idx.unique ? "unique " : ""}index ${idx.name}`,
          sourceDefinition: `(${idx.columns.join(", ")})`,
          destructive: false,
          migrationSql: `CREATE ${uniq}INDEX ${quoteDiffIdent(idx.name, effDialect)} ON ${qualified} (${cols});`,
        });
      }
      continue;
    }

    const tgtTbl = tgtEntry.table;
    let tableTouched = false;

    const srcCols = new Map(srcTbl.columns.map((c) => [c.name.toLowerCase(), c]));
    const tgtCols = new Map(tgtTbl.columns.map((c) => [c.name.toLowerCase(), c]));

    for (const [colKey, sCol] of srcCols.entries()) {
      const tCol = tgtCols.get(colKey);
      if (!tCol) {
        tableTouched = true;
        summary.columnsAdded += 1;
        const addKw = isTsql ? "ADD" : "ADD COLUMN";
        pushItem(3, {
          objectKind: "column",
          change: "added",
          namespace: srcNs,
          tableName: srcTbl.name,
          objectName: sCol.name,
          detail: `Add column ${sCol.name} (${formatColSummary(sCol)})`,
          sourceDefinition: formatColSummary(sCol),
          destructive: false,
          migrationSql: `ALTER TABLE ${qualified} ${addKw} ${formatColDef(sCol, effDialect)};`,
        });
      } else {
        const sameType = sCol.data_type.trim().toLowerCase() === tCol.data_type.trim().toLowerCase();
        const sameNull = sCol.nullable === tCol.nullable;
        const sameDef = (sCol.default_expr ?? "").trim() === (tCol.default_expr ?? "").trim();
        if (!sameType || !sameNull || !sameDef) {
          tableTouched = true;
          summary.columnsModified += 1;
          let alterSql: string;
          if (isSqlite) {
            alterSql = `-- SQLite requires table rebuild to alter column ${quoteDiffIdent(sCol.name, effDialect)} on ${qualified} to ${formatColSummary(sCol)}`;
          } else if (isMysql) {
            alterSql = `ALTER TABLE ${qualified} MODIFY COLUMN ${formatColDef(sCol, effDialect)};`;
          } else if (isTsql) {
            alterSql = `ALTER TABLE ${qualified} ALTER COLUMN ${formatColDef(sCol, effDialect)};`;
          } else {
            const alters: string[] = [];
            if (!sameType) {
              alters.push(
                `ALTER TABLE ${qualified} ALTER COLUMN ${quoteDiffIdent(sCol.name, effDialect)} TYPE ${sCol.data_type};`,
              );
            }
            if (!sameNull) {
              alters.push(
                `ALTER TABLE ${qualified} ALTER COLUMN ${quoteDiffIdent(sCol.name, effDialect)} ${sCol.nullable ? "DROP NOT NULL" : "SET NOT NULL"};`,
              );
            }
            if (!sameDef) {
              alters.push(
                sCol.default_expr
                  ? `ALTER TABLE ${qualified} ALTER COLUMN ${quoteDiffIdent(sCol.name, effDialect)} SET DEFAULT ${sCol.default_expr};`
                  : `ALTER TABLE ${qualified} ALTER COLUMN ${quoteDiffIdent(sCol.name, effDialect)} DROP DEFAULT;`,
              );
            }
            alterSql = alters.join("\n");
          }
          pushItem(3, {
            objectKind: "column",
            change: "modified",
            namespace: srcNs,
            tableName: srcTbl.name,
            objectName: sCol.name,
            detail: `Alter column ${sCol.name}: ${formatColSummary(tCol)} -> ${formatColSummary(sCol)}`,
            sourceDefinition: formatColSummary(sCol),
            targetDefinition: formatColSummary(tCol),
            destructive: false,
            migrationSql: alterSql,
          });
        }
      }
    }

    for (const [colKey, tCol] of tgtCols.entries()) {
      if (!srcCols.has(colKey)) {
        tableTouched = true;
        summary.columnsRemoved += 1;
        pushItem(3, {
          objectKind: "column",
          change: "removed",
          namespace: srcNs,
          tableName: srcTbl.name,
          objectName: tCol.name,
          detail: `Drop column ${tCol.name} (${formatColSummary(tCol)})`,
          targetDefinition: formatColSummary(tCol),
          destructive: true,
          migrationSql: `ALTER TABLE ${qualified} DROP COLUMN ${quoteDiffIdent(tCol.name, effDialect)};`,
        });
      }
    }

    // Primary key comparison
    const srcPk = srcTbl.columns.filter((c) => c.is_primary_key).map((c) => c.name);
    const tgtPk = tgtTbl.columns.filter((c) => c.is_primary_key).map((c) => c.name);
    if (srcPk.join(",").toLowerCase() !== tgtPk.join(",").toLowerCase()) {
      tableTouched = true;
      pushItem(3, {
        objectKind: "primary_key",
        change: "modified",
        namespace: srcNs,
        tableName: srcTbl.name,
        detail: `Primary key changed: (${tgtPk.join(", ") || "none"}) -> (${srcPk.join(", ") || "none"})`,
        sourceDefinition: srcPk.join(", "),
        targetDefinition: tgtPk.join(", "),
        destructive: tgtPk.length > 0,
        migrationSql: `-- Update PRIMARY KEY on ${qualified} to (${srcPk.map((c) => quoteDiffIdent(c, effDialect)).join(", ")})`,
      });
    }

    // Indexes comparison
    const srcIdx = new Map((srcTbl.indexes ?? []).map((i) => [i.name.toLowerCase(), i]));
    const tgtIdx = new Map((tgtTbl.indexes ?? []).map((i) => [i.name.toLowerCase(), i]));
    for (const [iKey, idx] of srcIdx.entries()) {
      const other = tgtIdx.get(iKey);
      const sig = `${idx.unique ? "U:" : ""}${idx.columns.join(",").toLowerCase()}`;
      const otherSig = other ? `${other.unique ? "U:" : ""}${other.columns.join(",").toLowerCase()}` : null;
      if (!other || sig !== otherSig) {
        tableTouched = true;
        summary.indexesChanged += 1;
        const uniq = idx.unique ? "UNIQUE " : "";
        const cols = idx.columns.map((c) => quoteDiffIdent(c, effDialect)).join(", ");
        pushItem(4, {
          objectKind: "index",
          change: other ? "modified" : "added",
          namespace: srcNs,
          tableName: srcTbl.name,
          objectName: idx.name,
          detail: other ? `Recreate index ${idx.name}` : `Create index ${idx.name}`,
          sourceDefinition: `(${idx.columns.join(", ")})`,
          targetDefinition: other ? `(${other.columns.join(", ")})` : undefined,
          destructive: Boolean(other),
          migrationSql: other
            ? `DROP INDEX ${quoteDiffIdent(idx.name, effDialect)};\nCREATE ${uniq}INDEX ${quoteDiffIdent(idx.name, effDialect)} ON ${qualified} (${cols});`
            : `CREATE ${uniq}INDEX ${quoteDiffIdent(idx.name, effDialect)} ON ${qualified} (${cols});`,
        });
      }
    }
    for (const [iKey, idx] of tgtIdx.entries()) {
      if (!srcIdx.has(iKey)) {
        tableTouched = true;
        summary.indexesChanged += 1;
        pushItem(1, {
          objectKind: "index",
          change: "removed",
          namespace: srcNs,
          tableName: srcTbl.name,
          objectName: idx.name,
          detail: `Drop index ${idx.name}`,
          targetDefinition: `(${idx.columns.join(", ")})`,
          destructive: true,
          migrationSql: isMysql
            ? `DROP INDEX ${quoteDiffIdent(idx.name, effDialect)} ON ${qualified};`
            : `DROP INDEX ${quoteDiffIdent(idx.name, effDialect)};`,
        });
      }
    }

    // Foreign keys comparison
    const fkKey = (fk: ForeignKeyMeta) =>
      `${fk.name || fk.columns.join("_")}`.toLowerCase();
    const srcFks = new Map((srcTbl.foreign_keys ?? []).map((f) => [fkKey(f), f]));
    const tgtFks = new Map((tgtTbl.foreign_keys ?? []).map((f) => [fkKey(f), f]));
    for (const [fKey, fk] of srcFks.entries()) {
      if (!tgtFks.has(fKey)) {
        tableTouched = true;
        summary.foreignKeysChanged += 1;
        const cols = fk.columns.map((c) => quoteDiffIdent(c, effDialect)).join(", ");
        const refCols = fk.referenced_columns.map((c) => quoteDiffIdent(c, effDialect)).join(", ");
        pushItem(5, {
          objectKind: "foreign_key",
          change: "added",
          namespace: srcNs,
          tableName: srcTbl.name,
          objectName: fk.name,
          detail: `Add foreign key ${fk.name} -> ${fk.referenced_table}(${fk.referenced_columns.join(", ")})`,
          sourceDefinition: `(${fk.columns.join(", ")}) -> ${fk.referenced_table}(${fk.referenced_columns.join(", ")})`,
          destructive: false,
          migrationSql: isSqlite
            ? `-- SQLite requires table rebuild to add foreign key ${fk.name} on ${qualified}`
            : `ALTER TABLE ${qualified} ADD CONSTRAINT ${quoteDiffIdent(fk.name, effDialect)} FOREIGN KEY (${cols}) REFERENCES ${quoteDiffIdent(fk.referenced_table, effDialect)} (${refCols});`,
        });
      }
    }
    for (const [fKey, fk] of tgtFks.entries()) {
      if (!srcFks.has(fKey)) {
        tableTouched = true;
        summary.foreignKeysChanged += 1;
        pushItem(0, {
          objectKind: "foreign_key",
          change: "removed",
          namespace: srcNs,
          tableName: srcTbl.name,
          objectName: fk.name,
          detail: `Drop foreign key ${fk.name}`,
          targetDefinition: `(${fk.columns.join(", ")}) -> ${fk.referenced_table}(${fk.referenced_columns.join(", ")})`,
          destructive: true,
          migrationSql: isMysql
            ? `ALTER TABLE ${qualified} DROP FOREIGN KEY ${quoteDiffIdent(fk.name, effDialect)};`
            : `ALTER TABLE ${qualified} DROP CONSTRAINT ${quoteDiffIdent(fk.name, effDialect)};`,
        });
      }
    }

    if (tableTouched) {
      summary.tablesModified += 1;
    }
  }

  // 2. Tables present in target only -> DROP TABLE (destructive)
  for (const [key, { ns: tgtNs, table: tgtTbl }] of targetMap.entries()) {
    if (!sourceMap.has(key)) {
      summary.tablesRemoved += 1;
      const qualified = quoteDiffTable(tgtNs, tgtTbl.name, effDialect);
      pushItem(6, {
        objectKind: "table",
        change: "removed",
        namespace: tgtNs,
        tableName: tgtTbl.name,
        detail: `Drop table ${tgtTbl.name} (absent in source)`,
        targetDefinition: `${tgtTbl.columns.length} columns`,
        destructive: true,
        migrationSql: `DROP TABLE ${qualified};`,
      });
    }
  }

  if (omittedDestructive > 0) {
    warnings.push(
      `${omittedDestructive} destructive DROP statement(s) omitted from migration script. Enable "Include destructive DROP statements" to include them.`,
    );
  }

  const combinedSql = buckets.flat().join("\n\n");

  return {
    dialect: effDialect,
    summary,
    items,
    combinedSql,
    warnings,
  };
}

/**
 * Pure-TS schema object search fallback for browser preview mode.
 * Searches table names, view names, column names, data types, indexes, and foreign keys.
 */
export function searchSchemaObjectsLocal(
  schema: RelationalSchema | null,
  query: string,
  options?: {
    scope?: DatabaseSearchScope;
    caseSensitive?: boolean;
    maxTotalMatches?: number;
  },
): DatabaseSearchResponse {
  const start = typeof performance !== "undefined" ? performance.now() : Date.now();
  const trimmed = query.trim();
  const scope: DatabaseSearchScope = options?.scope ?? "all";
  const caseSensitive = Boolean(options?.caseSensitive);
  const limit = Math.max(1, Math.min(options?.maxTotalMatches ?? 200, 500));

  const matches: DatabaseSearchMatch[] = [];
  const warnings: string[] = [];
  let tablesScanned = 0;
  let truncated = false;

  if (!trimmed) {
    return {
      query: trimmed,
      scope,
      matches: [],
      tablesScanned: 0,
      truncated: false,
      elapsedMs: 0,
      warnings: [],
    };
  }

  if (scope === "data") {
    warnings.push("Full-table row search requires a live desktop database connection.");
  }

  const needle = caseSensitive ? trimmed : trimmed.toLowerCase();
  const hits = (haystack: string): boolean =>
    (caseSensitive ? haystack : haystack.toLowerCase()).includes(needle);

  const pushMatch = (m: DatabaseSearchMatch) => {
    if (matches.length >= limit) {
      truncated = true;
      return;
    }
    matches.push(m);
  };

  if (schema && scope !== "data") {
    for (const ns of schema.namespaces) {
      for (const tbl of ns.tables) {
        tablesScanned += 1;
        const isView = tbl.kind.toLowerCase().includes("view");
        if (hits(tbl.name)) {
          pushMatch({
            kind: "object",
            schema: ns.name,
            table: tbl.name,
            objectType: isView ? "view" : "table",
            preview: `${tbl.kind || "TABLE"} ${ns.name}.${tbl.name} (${tbl.columns.length} cols)`,
            matchedText: tbl.name,
          });
        }
        for (const col of tbl.columns) {
          if (hits(col.name)) {
            pushMatch({
              kind: "object",
              schema: ns.name,
              table: tbl.name,
              column: col.name,
              objectType: "column",
              preview: `${col.name} ${col.data_type}${col.nullable ? "" : " NOT NULL"}`,
              matchedText: col.name,
            });
          } else if (hits(col.data_type)) {
            pushMatch({
              kind: "object",
              schema: ns.name,
              table: tbl.name,
              column: col.name,
              objectType: "column_type",
              preview: `${col.name}: ${col.data_type}`,
              matchedText: col.data_type,
            });
          }
        }
        for (const idx of tbl.indexes ?? []) {
          if (hits(idx.name) || idx.columns.some((c) => hits(c))) {
            pushMatch({
              kind: "object",
              schema: ns.name,
              table: tbl.name,
              objectType: "index",
              preview: `${idx.unique ? "UNIQUE " : ""}INDEX ${idx.name} (${idx.columns.join(", ")})`,
              matchedText: idx.name,
            });
          }
        }
        for (const fk of tbl.foreign_keys ?? []) {
          if (
            hits(fk.name) ||
            hits(fk.referenced_table) ||
            fk.columns.some((c) => hits(c))
          ) {
            pushMatch({
              kind: "object",
              schema: ns.name,
              table: tbl.name,
              objectType: "foreign_key",
              preview: `FK ${fk.name}: (${fk.columns.join(", ")}) -> ${fk.referenced_table}(${fk.referenced_columns.join(", ")})`,
              matchedText: fk.name || fk.referenced_table,
            });
          }
        }
      }
    }
  }

  const end = typeof performance !== "undefined" ? performance.now() : Date.now();
  return {
    query: trimmed,
    scope,
    matches,
    tablesScanned,
    truncated,
    elapsedMs: Math.max(0, Math.round(end - start)),
    warnings,
  };
}

/** Typed wrapper for Rust `diff_schemas_ipc` with local pure-TS fallback in browser preview mode. */
export function diffSchemasIpc(request: DiffSchemasIpcRequest): Promise<SchemaDiffReport> {
  return tauriIpcClient.diffSchemasIpc!(request);
}

/** Typed wrapper for Rust `search_database_fulltext` with local schema-object fallback in browser preview mode. */
export function searchDatabaseFulltext(
  request: DatabaseSearchRequest,
): Promise<DatabaseSearchResponse> {
  return tauriIpcClient.searchDatabaseFulltext!(request);
}

/** Typed wrapper for Rust `list_db_objects_ipc` with clean browser-preview fallback. */
export function listDbObjectsIpc(request: ListDbObjectsRequest): Promise<DbObjectsResponse> {
  return tauriIpcClient.listDbObjectsIpc!(request);
}

/** Typed wrapper for Rust `list_active_sessions_ipc` with clean browser-preview fallback. */
export function listActiveSessionsIpc(
  request: ListActiveSessionsRequest,
): Promise<ActiveSessionsResponse> {
  return tauriIpcClient.listActiveSessionsIpc!(request);
}

/** Typed wrapper for Rust `get_mcp_status` with clean browser-preview fallback. */
export function getMcpStatus(): Promise<McpStatusResponse> {
  return tauriIpcClient.getMcpStatus!();
}

/** Typed wrapper for Rust `start_mcp_http_server` with clean browser-preview fallback. */
export function startMcpHttpServer(
  request: McpConfigUpdateRequest = {},
): Promise<McpStartResponse> {
  return tauriIpcClient.startMcpHttpServer!(request);
}

/** Typed wrapper for Rust `stop_mcp_http_server` with clean browser-preview fallback. */
export function stopMcpHttpServer(): Promise<McpStatusResponse> {
  return tauriIpcClient.stopMcpHttpServer!();
}

/** Typed wrapper for Rust `regenerate_mcp_token` with clean browser-preview fallback. */
export function regenerateMcpToken(): Promise<McpStartResponse> {
  return tauriIpcClient.regenerateMcpToken!();
}

/** Typed wrapper for Rust `update_mcp_config` with clean browser-preview fallback. */
export function updateMcpConfig(request: McpConfigUpdateRequest): Promise<McpStatusResponse> {
  return tauriIpcClient.updateMcpConfig!(request);
}

/** Typed wrapper for Rust `get_mcp_client_configs` with clean browser-preview fallback. */
export function getMcpClientConfigs(): Promise<McpClientConfigs> {
  return tauriIpcClient.getMcpClientConfigs!();
}
