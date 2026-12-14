import type { MessageKey } from "../i18n";

export interface DatabaseEngineItem {
  readonly id: string;
  readonly name: string;
  readonly detail?: string | undefined;
}

export interface DatabaseGroup {
  readonly id: "relational" | "analytical" | "document" | "keyValue";
  readonly titleKey: MessageKey;
  readonly engines: readonly DatabaseEngineItem[];
}

export const DATABASE_GROUPS: readonly DatabaseGroup[] = [
  {
    id: "relational",
    titleKey: "databases.group.relational",
    engines: [
      { id: "postgresql", name: "PostgreSQL" },
      { id: "cockroachdb", name: "CockroachDB" },
      { id: "redshift", name: "Amazon Redshift" },
      { id: "mysql", name: "MySQL" },
      { id: "mariadb", name: "MariaDB" },
      { id: "tidb", name: "TiDB" },
      { id: "sqlite", name: "SQLite" },
      { id: "libsql", name: "LibSQL / Turso" },
      { id: "sqlserver", name: "SQL Server" },
      { id: "oracle", name: "Oracle", detail: "ORDS" },
    ],
  },
  {
    id: "analytical",
    titleKey: "databases.group.analytical",
    engines: [
      { id: "clickhouse", name: "ClickHouse" },
      { id: "bigquery", name: "BigQuery" },
      { id: "spanner", name: "Cloud Spanner", detail: "Sidecar" },
      { id: "cassandra", name: "Cassandra / ScyllaDB" },
      { id: "duckdb", name: "DuckDB" },
      { id: "snowflake", name: "Snowflake" },
      { id: "athena", name: "Amazon Athena" },
    ],
  },
  {
    id: "document",
    titleKey: "databases.group.document",
    engines: [
      { id: "mongodb", name: "MongoDB" },
      { id: "elasticsearch", name: "Elasticsearch / OpenSearch" },
      { id: "dynamodb", name: "DynamoDB" },
      { id: "couchdb", name: "CouchDB" },
      { id: "cosmosdb", name: "Azure Cosmos DB" },
      { id: "firestore", name: "Cloud Firestore" },
    ],
  },
  {
    id: "keyValue",
    titleKey: "databases.group.keyValue",
    engines: [
      { id: "redis", name: "Redis" },
      { id: "valkey", name: "Valkey" },
      { id: "memcached", name: "Memcached" },
    ],
  },
] as const;

export const TOTAL_SUPPORTED_DATABASES = DATABASE_GROUPS.reduce(
  (sum, group) => sum + group.engines.length,
  0,
);
