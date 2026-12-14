import type { CloudProvider, EngineId } from "../ipc/tauriClient";

export type EngineGroupId = "relational" | "analytical" | "document" | "key_value";

export type ParadigmKind = "relational" | "document" | "key_value";

export type ConnectionColorTag =
  | "terracotta"
  | "sage"
  | "ocean"
  | "ochre"
  | "plum"
  | "teal"
  | "crimson"
  | "stone";

export interface ColorTagMeta {
  id: ConnectionColorTag;
  label: string;
  cssVar: string;
}

export const CONNECTION_COLOR_TAGS: readonly ColorTagMeta[] = [
  { id: "terracotta", label: "Terracotta", cssVar: "var(--tag-terracotta)" },
  { id: "sage", label: "Sage", cssVar: "var(--tag-sage)" },
  { id: "ocean", label: "Ocean", cssVar: "var(--tag-ocean)" },
  { id: "ochre", label: "Ochre", cssVar: "var(--tag-ochre)" },
  { id: "plum", label: "Plum", cssVar: "var(--tag-plum)" },
  { id: "teal", label: "Teal", cssVar: "var(--tag-teal)" },
  { id: "crimson", label: "Crimson", cssVar: "var(--tag-crimson)" },
  { id: "stone", label: "Stone", cssVar: "var(--tag-stone)" },
] as const;

export function getColorTagCssVar(tag?: string | null): string {
  const found = CONNECTION_COLOR_TAGS.find((c) => c.id === tag);
  return found ? found.cssVar : "var(--tag-terracotta)";
}

export interface EngineMeta {
  id: EngineId;
  label: string;
  shortLabel: string;
  group: EngineGroupId;
  paradigm: ParadigmKind;
  defaultPort: number | null;
  transactionalSql: boolean;
  /** Engine-specific statement to begin a SQL transaction (`BEGIN;`, `BEGIN TRANSACTION;`, or `null` when unsupported). */
  txBeginSql?: string | null;
  supportsTls: boolean;
  supportsSsh: boolean;
  description: string;
}

export const ENGINE_CATALOG: readonly EngineMeta[] = [
  // Group 1: Relational SQL
  {
    id: "sqlite",
    label: "SQLite",
    shortLabel: "SQLite",
    group: "relational",
    paradigm: "relational",
    defaultPort: null,
    transactionalSql: true,
    supportsTls: false,
    supportsSsh: false,
    description: "Embedded local file or in-memory SQL",
  },
  {
    id: "postgres",
    label: "PostgreSQL",
    shortLabel: "Postgres",
    group: "relational",
    paradigm: "relational",
    defaultPort: 5432,
    transactionalSql: true,
    supportsTls: true,
    supportsSsh: true,
    description: "Advanced open-source relational DB",
  },
  {
    id: "mysql",
    label: "MySQL",
    shortLabel: "MySQL",
    group: "relational",
    paradigm: "relational",
    defaultPort: 3306,
    transactionalSql: true,
    supportsTls: true,
    supportsSsh: true,
    description: "Popular relational SQL database",
  },
  {
    id: "maria_db",
    label: "MariaDB",
    shortLabel: "MariaDB",
    group: "relational",
    paradigm: "relational",
    defaultPort: 3306,
    transactionalSql: true,
    supportsTls: true,
    supportsSsh: true,
    description: "Community MySQL-compatible server",
  },
  {
    id: "ti_db",
    label: "TiDB",
    shortLabel: "TiDB",
    group: "relational",
    paradigm: "relational",
    defaultPort: 4000,
    transactionalSql: true,
    supportsTls: true,
    supportsSsh: true,
    description: "Distributed HTAP MySQL-compatible SQL",
  },
  {
    id: "cockroach_db",
    label: "CockroachDB",
    shortLabel: "Cockroach",
    group: "relational",
    paradigm: "relational",
    defaultPort: 26257,
    transactionalSql: true,
    supportsTls: true,
    supportsSsh: true,
    description: "Distributed PostgreSQL-wire SQL",
  },
  {
    id: "sql_server",
    label: "SQL Server",
    shortLabel: "MSSQL",
    group: "relational",
    paradigm: "relational",
    defaultPort: 1433,
    transactionalSql: true,
    txBeginSql: "BEGIN TRANSACTION;",
    supportsTls: true,
    supportsSsh: true,
    description: "Microsoft SQL Server / Azure SQL",
  },
  {
    id: "oracle",
    label: "Oracle",
    shortLabel: "Oracle",
    group: "relational",
    paradigm: "relational",
    defaultPort: 443,
    transactionalSql: false,
    supportsTls: true,
    supportsSsh: false,
    description: "Oracle Database via ORDS / Autonomous SQL",
  },

  // Group 2: Cloud & Analytical
  {
    id: "duck_db",
    label: "DuckDB",
    shortLabel: "DuckDB",
    group: "analytical",
    paradigm: "relational",
    defaultPort: null,
    transactionalSql: false,
    supportsTls: true,
    supportsSsh: false,
    description: "In-process columnar analytics (.duckdb / HTTP)",
  },
  {
    id: "snowflake",
    label: "Snowflake",
    shortLabel: "Snowflake",
    group: "analytical",
    paradigm: "relational",
    defaultPort: 443,
    transactionalSql: false,
    supportsTls: true,
    supportsSsh: false,
    description: "Cloud SQL data warehouse (REST / Key-Pair)",
  },
  {
    id: "athena",
    label: "Amazon Athena",
    shortLabel: "Athena",
    group: "analytical",
    paradigm: "relational",
    defaultPort: 443,
    transactionalSql: false,
    supportsTls: true,
    supportsSsh: false,
    description: "Serverless AWS S3 SQL analytics (SigV4)",
  },
  {
    id: "cloud_spanner",
    label: "Cloud Spanner",
    shortLabel: "Spanner",
    group: "analytical",
    paradigm: "relational",
    defaultPort: null,
    transactionalSql: false,
    supportsTls: false,
    supportsSsh: false,
    description: "Globally distributed Google Cloud SQL",
  },
  {
    id: "click_house",
    label: "ClickHouse",
    shortLabel: "ClickHouse",
    group: "analytical",
    paradigm: "relational",
    defaultPort: 8123,
    transactionalSql: false,
    supportsTls: true,
    supportsSsh: true,
    description: "Real-time columnar OLAP SQL engine",
  },
  {
    id: "big_query",
    label: "BigQuery",
    shortLabel: "BigQuery",
    group: "analytical",
    paradigm: "relational",
    defaultPort: null,
    transactionalSql: false,
    supportsTls: true,
    supportsSsh: false,
    description: "Serverless Google Cloud analytics warehouse",
  },
  {
    id: "redshift",
    label: "Amazon Redshift",
    shortLabel: "Redshift",
    group: "analytical",
    paradigm: "relational",
    defaultPort: 5439,
    transactionalSql: true,
    supportsTls: true,
    supportsSsh: true,
    description: "AWS cloud data warehouse (PG wire)",
  },
  {
    id: "libsql",
    label: "LibSQL / Turso",
    shortLabel: "LibSQL",
    group: "analytical",
    paradigm: "relational",
    defaultPort: 443,
    transactionalSql: false,
    supportsTls: true,
    supportsSsh: false,
    description: "Edge HTTP SQLite / Turso Hrana API",
  },
  {
    id: "cassandra",
    label: "Cassandra / ScyllaDB",
    shortLabel: "Cassandra",
    group: "analytical",
    paradigm: "relational",
    defaultPort: 9042,
    transactionalSql: false,
    supportsTls: true,
    supportsSsh: true,
    description: "Wide-column distributed CQL store",
  },

  // Group 3: Document & Search
  {
    id: "mongo_db",
    label: "MongoDB",
    shortLabel: "MongoDB",
    group: "document",
    paradigm: "document",
    defaultPort: 27017,
    transactionalSql: false,
    supportsTls: true,
    supportsSsh: false,
    description: "Document database & aggregation pipelines",
  },
  {
    id: "elasticsearch",
    label: "Elasticsearch / OpenSearch",
    shortLabel: "Elastic",
    group: "document",
    paradigm: "document",
    defaultPort: 9200,
    transactionalSql: false,
    supportsTls: true,
    supportsSsh: false,
    description: "Full-text search & JSON index engine",
  },
  {
    id: "dynamo_db",
    label: "Amazon DynamoDB",
    shortLabel: "DynamoDB",
    group: "document",
    paradigm: "document",
    defaultPort: 443,
    transactionalSql: false,
    supportsTls: true,
    supportsSsh: false,
    description: "AWS serverless NoSQL document & table store",
  },
  {
    id: "couch_db",
    label: "Apache CouchDB",
    shortLabel: "CouchDB",
    group: "document",
    paradigm: "document",
    defaultPort: 5984,
    transactionalSql: false,
    supportsTls: true,
    supportsSsh: false,
    description: "HTTP/JSON document DB with Mango queries",
  },
  {
    id: "cosmos_db",
    label: "Azure Cosmos DB",
    shortLabel: "Cosmos DB",
    group: "document",
    paradigm: "document",
    defaultPort: 443,
    transactionalSql: false,
    supportsTls: true,
    supportsSsh: false,
    description: "Globally distributed Azure JSON document store",
  },
  {
    id: "firestore",
    label: "Cloud Firestore",
    shortLabel: "Firestore",
    group: "document",
    paradigm: "document",
    defaultPort: 443,
    transactionalSql: false,
    supportsTls: true,
    supportsSsh: false,
    description: "Serverless Google Cloud document database",
  },

  // Group 4: Key-Value
  {
    id: "redis",
    label: "Redis",
    shortLabel: "Redis",
    group: "key_value",
    paradigm: "key_value",
    defaultPort: 6379,
    transactionalSql: false,
    supportsTls: true,
    supportsSsh: false,
    description: "In-memory data structures, Cluster & Sentinel",
  },
  {
    id: "valkey",
    label: "Valkey",
    shortLabel: "Valkey",
    group: "key_value",
    paradigm: "key_value",
    defaultPort: 6379,
    transactionalSql: false,
    supportsTls: true,
    supportsSsh: false,
    description: "Open-source Linux Foundation KV store",
  },
  {
    id: "memcached",
    label: "Memcached",
    shortLabel: "Memcached",
    group: "key_value",
    paradigm: "key_value",
    defaultPort: 11211,
    transactionalSql: false,
    supportsTls: false,
    supportsSsh: false,
    description: "High-speed distributed memory object cache",
  },
] as const;

const ENGINE_MAP = new Map<EngineId, EngineMeta>(ENGINE_CATALOG.map((e) => [e.id, e]));

export function getEngineMeta(engine: EngineId | string): EngineMeta {
  return (
    ENGINE_MAP.get(engine as EngineId) ?? {
      id: "sqlite",
      label: String(engine),
      shortLabel: String(engine),
      group: "relational",
      paradigm: "relational",
      defaultPort: null,
      transactionalSql: true,
      supportsTls: false,
      supportsSsh: false,
      description: "",
    }
  );
}

export function engineToParadigm(engine: EngineId | string): ParadigmKind {
  return getEngineMeta(engine).paradigm;
}

export function isTransactionalSqlEngine(engine: EngineId | string): boolean {
  return getEngineMeta(engine).transactionalSql;
}

/**
 * Return the dialect-correct transaction begin statement (`BEGIN;`, `BEGIN TRANSACTION;`),
 * or `null` for non-transactional / per-call CLI / stateless HTTP SQL engines (DuckDB,
 * Oracle ORDS, Snowflake REST, ClickHouse, BigQuery, Cloud Spanner, Athena, LibSQL,
 * Cassandra, NoSQL/KV).
 */
export function getBeginTransactionSql(engine: EngineId | string): string | null {
  const meta = getEngineMeta(engine);
  if (!meta.transactionalSql) {
    return null;
  }
  return meta.txBeginSql ?? "BEGIN;";
}

const CLOUD_IAM_SUPPORTED_ENGINES: ReadonlySet<EngineId> = new Set<EngineId>([
  "postgres",
  "mysql",
  "maria_db",
  "sql_server",
  "redshift",
  "big_query",
  "dynamo_db",
  "athena",
  "cosmos_db",
  "firestore",
  "cloud_spanner",
]);

export function supportsCloudIam(engine: EngineId | string): boolean {
  return CLOUD_IAM_SUPPORTED_ENGINES.has(engine as EngineId);
}

export function defaultCloudProviderForEngine(engine: EngineId | string): CloudProvider | null {
  switch (engine) {
    case "redshift":
    case "dynamo_db":
    case "athena":
      return "aws";
    case "big_query":
    case "firestore":
    case "cloud_spanner":
      return "gcp";
    case "cosmos_db":
    case "sql_server":
      return "azure";
    default:
      return null;
  }
}

export interface ProfileExtraMetadata {
  colorTag?: ConnectionColorTag;
  folder?: string;
  favorite?: boolean;
  /** Additional non-secret engine-specific options preserved transparently. */
  [key: string]: unknown;
}

export function parseProfileExtra(raw?: string | null): ProfileExtraMetadata {
  if (!raw || !raw.trim()) {
    return {};
  }
  try {
    const parsed = JSON.parse(raw) as unknown;
    if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
      return parsed as ProfileExtraMetadata;
    }
  } catch {
    // Ignore malformed JSON
  }
  return {};
}

export function mergeProfileExtra(
  existingRaw: string | null | undefined,
  patch: Partial<ProfileExtraMetadata>,
): string {
  const base = parseProfileExtra(existingRaw);
  const next: Record<string, unknown> = { ...base };
  for (const [k, v] of Object.entries(patch)) {
    if (v === undefined || v === "" || v === false) {
      delete next[k];
    } else {
      next[k] = v;
    }
  }
  return JSON.stringify(next);
}
