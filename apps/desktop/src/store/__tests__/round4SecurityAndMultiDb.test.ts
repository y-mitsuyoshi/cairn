import { Table, Utf8, makeVector, tableToIPC, vectorFromArray } from "apache-arrow";
import { beforeEach, describe, expect, it, vi } from "vitest";

import type { CairnIpcClient, ConnectResponse, ConnectionConfig, IpcError } from "../../ipc/tauriClient";
import {
  ENGINE_CATALOG,
  engineToParadigm,
  isTransactionalSqlEngine,
} from "../../utils/engineCatalog";
import {
  exportArrowPage,
  formatAsMarkdownTable,
  formatAsSqlInClause,
  formatAsTsv,
  quoteQualifiedTableName,
} from "../../utils/exportData";
import {
  buildVisualBrowseSql,
  engineToSqlDialect,
  extractStatementAtOffset,
  redactKvCommandForDisplay,
  redactSqlForClientStorage,
} from "../../utils/sqlUtils";
import { sanitizeUriPassword } from "../../utils/uriUtils";
import { createSessionStore } from "../sessionStore";
import { createStagingStore, useStagingStore } from "../stagingStore";

function makeArrowBytes(val: string): Uint8Array {
  const table = new Table({
    id: makeVector(new BigInt64Array([1n])),
    val: vectorFromArray([val], new Utf8()),
  });
  return tableToIPC(table, "stream");
}

function makeRound4MockIpc(): CairnIpcClient {
  let seq = 0;
  const makeResp = (engine: ConnectionConfig["engine"], env: "development" | "staging" | "production" = "development") => {
    seq += 1;
    return {
      connectionId: `conn-${engine}-${seq}`,
      engine,
      environment: env,
      readOnly: false,
      health: { ok: true, latency_ms: 2, server_version: `${engine} 1.0`, detail: null },
    };
  };

  return {
    connectSqlite: vi.fn(async (req) => makeResp("sqlite", req.environment ?? "development")),
    connectPostgres: vi.fn(async (req) =>
      makeResp(req.engine ?? "postgres", req.environment ?? "development"),
    ),
    connectMysql: vi.fn(async (req) =>
      makeResp(req.engine ?? "mysql", req.environment ?? "development"),
    ),
    connectClickhouse: vi.fn(async (req) => makeResp("click_house", req.environment ?? "development")),
    connectBigquery: vi.fn(async (req) => makeResp("big_query", req.environment ?? "development")),
    connectLibsql: vi.fn(async (req) => makeResp("libsql", req.environment ?? "development")),
    connectCassandra: vi.fn(async (req) => makeResp("cassandra", req.environment ?? "development")),
    connectSqlServer: vi.fn(async (req) => makeResp("sql_server", req.environment ?? "development")),
    connectSpannerSidecar: vi.fn(async (req) =>
      makeResp("cloud_spanner", req.environment ?? "development"),
    ),
    connectMongodb: vi.fn(async (req) => makeResp("mongo_db", req.environment ?? "development")),
    connectElasticsearch: vi.fn(async (req) =>
      makeResp("elasticsearch", req.environment ?? "development"),
    ),
    connectDynamodb: vi.fn(async (req) => makeResp("dynamo_db", req.environment ?? "development")),
    connectCouchdb: vi.fn(async (req) => makeResp("couch_db", req.environment ?? "development")),
    connectRedis: vi.fn(async (req) =>
      makeResp(req.engine ?? "redis", req.environment ?? "development"),
    ),
    connectMemcached: vi.fn(async (req) => makeResp("memcached", req.environment ?? "development")),
    disconnectSource: vi.fn(async () => undefined),
    introspectSqlite: vi.fn(async () => ({ namespaces: [] })),
    introspectSchema: vi.fn(async () => ({ namespaces: [] })),
    listDatabases: vi.fn(async () => ["main"]),
    listCollections: vi.fn(async () => []),
    scanKvKeys: vi.fn(async () => ({
      page: { next_cursor: 0, keys: [] },
      tree: [],
    })),
    executeSql: vi.fn(async (req) => ({
      requestId: req.requestId ?? "req-1",
      result: {
        session_id: "sess-1",
        columns: [
          { name: "id", data_type: "Int64", nullable: false },
          { name: "val", data_type: "Utf8", nullable: false },
        ],
        total_rows: 1,
        rows_affected: null,
        elapsed_ms: 2,
        is_result_set: true,
      },
    })),
    fetchArrowPage: vi.fn(async () => makeArrowBytes("ok")),
    cancelQuery: vi.fn(async () => undefined),
    closeResultSession: vi.fn(async () => undefined),
  };
}

describe("Round-4 Security Fixes (H3 / H5 / M4 / M7), P0 Regressions & 20-Engine Routing", () => {
  beforeEach(() => {
    useStagingStore.getState().clearAll();
    useStagingStore.getState().setTableName("users");
  });

  it("H5: strips URI passwords containing '/', '?', '#', and '@' without leaking credentials", () => {
    expect(
      sanitizeUriPassword("postgres://alice:p@ss/w?o#rd@db.prod.internal:5432/app?sslmode=require"),
    ).toBe("postgres://alice@db.prod.internal:5432/app?sslmode=require");
    expect(
      sanitizeUriPassword("mongodb+srv://ops:sec/ret?x=1#frag@cluster0.example.net/orders"),
    ).toBe("mongodb+srv://ops@cluster0.example.net/orders");
    expect(sanitizeUriPassword("redis://:s/e?c#r@127.0.0.1:6379/0")).toBe(
      "redis://127.0.0.1:6379/0",
    );
  });

  it("H3: redacts SQL literals/secrets for storage, redacts KV AUTH/CONFIG SET, and clears transient secrets", async () => {
    const redactedSql = redactSqlForClientStorage(
      "ALTER USER admin IDENTIFIED BY 'SuperSecret123'; SELECT * FROM api_keys WHERE token = 'tok_live_999';",
    );
    expect(redactedSql).not.toContain("SuperSecret123");
    expect(redactedSql).not.toContain("tok_live_999");

    expect(redactKvCommandForDisplay(["AUTH", "default", "MyRedisPass!"])).toBe(
      "AUTH default [REDACTED]",
    );
    expect(redactKvCommandForDisplay(["CONFIG", "SET", "requirepass", "TopSecret!"])).toBe(
      "CONFIG SET requirepass [REDACTED]",
    );
    expect(redactKvCommandForDisplay(["ACL", "SETUSER", "alice", ">Pass1234", "+get"])).toBe(
      "ACL SETUSER alice >[REDACTED] +get",
    );

    const ipc = makeRound4MockIpc();
    const store = createSessionStore(ipc);
    store.getState().updateConnectionForm({
      password: "DbPassword!",
      sshPassword: "SshPassword!",
      sshPassphrase: "KeyPassphrase!",
      tlsClientKeyPem: "-----BEGIN PRIVATE KEY-----\nSECRET\n-----END PRIVATE KEY-----",
      cloudApiToken: "BearerSecretToken",
      awsSecretAccessKey: "AwsSecret123",
      awsSessionToken: "AwsSession456",
    });

    // Switching engines wipes every transient secret field immediately
    store.getState().setEngine("postgres");
    expect(store.getState().password).toBe("");
    expect(store.getState().sshPassword).toBe("");
    expect(store.getState().sshPassphrase).toBe("");
    expect(store.getState().tlsClientKeyPem).toBe("");
    expect(store.getState().cloudApiToken).toBe("");
    expect(store.getState().awsSecretAccessKey).toBe("");
    expect(store.getState().awsSessionToken).toBe("");

    // Connecting also clears transient secrets from memory after IPC dispatch
    store.getState().updateConnectionForm({ password: "OneTimeConnectPassword" });
    await store.getState().connect();
    expect(store.getState().password).toBe("");
  });

  it("M4: snapshots pendingDocConfirmation payload so edits before Confirm cannot bypass review", async () => {
    const ipc = makeRound4MockIpc();
    ipc.executeDocumentAggregate = vi.fn(async (req) => {
      if (!req.confirmedDangerous) {
        const err: IpcError = {
          code: "CONFIRMATION_REQUIRED",
          message: "Pipeline contains $out stage",
        };
        throw err;
      }
      return { sessionId: "nd-agg-1", totalItems: 1, elapsedMs: 3 };
    });
    ipc.fetchNdjsonPage = vi.fn(async () => [{ ok: true }]);

    const store = createSessionStore(ipc);
    store.getState().setEngine("mongo_db");
    await store.getState().connect();
    store.getState().setDocDatabase("prod");
    store.getState().setDocCollection("orders");
    store.getState().setDocPipelineJson('[{"$out": "archive_orders"}]');

    await store.getState().executeDocumentAggregate(false);
    expect(store.getState().pendingDocConfirmation?.kind).toBe("aggregate");

    // Mutate form state BEFORE clicking Confirm -> Confirm MUST still replay exact reviewed snapshot!
    store.getState().setDocCollection("audit_logs");
    store.getState().setDocPipelineJson('[{"$out": "wiped_audit_logs"}]');

    await store.getState().confirmPendingDocAction();
    expect(ipc.executeDocumentAggregate).toHaveBeenLastCalledWith(
      expect.objectContaining({
        database: "prod",
        collection: "orders",
        pipelineJson: '[{"$out": "archive_orders"}]',
        confirmedDangerous: true,
      }),
    );
  });

  it("M7: defaults CSV formula guard to ON (neutralizing leading whitespace/newline) and formats DataGrip Copy As formats", () => {
    const page = {
      columns: [
        { name: "id", typeLabel: "Int64" },
        { name: "formula", typeLabel: "Utf8" },
      ],
      rows: [
        ["1", "=CMD|' /C calc'!A0"],
        ["2", "  +SUM(A1:A2)"],
        ["3", "\n@evil()"],
      ],
      rowCount: 3,
    };

    // Default csvFormulaGuard is true!
    const csv = exportArrowPage(page, "csv");
    expect(csv).toContain("'=CMD");
    expect(csv).toContain("'  +SUM(A1:A2)");
    expect(csv).toContain("'\n@evil()");

    // TSV also protects formulas by default
    const colNames = page.columns.map((c) => c.name);
    const tsv = formatAsTsv(colNames, page.rows);
    expect(tsv).toContain("'=CMD");

    // Markdown table & SQL IN clause
    const md = formatAsMarkdownTable(colNames, page.rows);
    expect(md).toContain("| id | formula |");
    expect(md).toContain("| --- | --- |");

    const inClause = formatAsSqlInClause(["1", "2", "1", null], "postgres");
    expect(inClause).toEqual({ sql: "IN (1, 2)", valueCount: 2, skippedNulls: 1 });
  });

  it("P0 #1 & P0 #2: stagingStore.setTableName clears edits while renameTargetTable preserves them; Prod staging confirm clears staging", async () => {
    const localStaging = createStagingStore();
    localStaging.getState().setTableName("orders");
    localStaging.getState().stageRowInsert({ id: "1", total: "42" });
    expect(localStaging.getState().pendingCount()).toBe(1);

    // Renaming target table inside StagingDiffModal preserves edits
    localStaging.getState().renameTargetTable("public.orders");
    expect(localStaging.getState().tableName).toBe("public.orders");
    expect(localStaging.getState().pendingCount()).toBe(1);

    // Switching to another table clears stale edits
    localStaging.getState().setTableName("customers");
    expect(localStaging.getState().pendingCount()).toBe(0);

    // P0 #2: Production staging commit hitting CONFIRMATION_REQUIRED clears global staging on confirmed success
    const ipc = makeRound4MockIpc();
    ipc.executeSql = vi.fn(async (req) => {
      if (!req.confirmedDangerous) {
        const err: IpcError = {
          code: "CONFIRMATION_REQUIRED",
          message: "Production write requires confirmation",
        };
        throw err;
      }
      return {
        requestId: req.requestId ?? "req-commit",
        result: {
          session_id: null,
          columns: [],
          total_rows: 0,
          rows_affected: 1,
          elapsed_ms: 2,
          is_result_set: false,
        },
      };
    });

    const store = createSessionStore(ipc);
    store.getState().setEnvironment("production");
    await store.getState().connect();

    useStagingStore.getState().setTableName("users");
    useStagingStore.getState().stageRowInsert({ id: "99", name: "Grace" });
    const txSql = useStagingStore.getState().buildTransactionSql("sqlite");

    const firstRes = await store.getState().executeSqlText(txSql, { fromStaging: true });
    expect(firstRes.needsConfirmation).toBe(true);
    expect(store.getState().pendingConfirmation?.fromStaging).toBe(true);
    // Staging must STILL be preserved until confirmed
    expect(useStagingStore.getState().pendingCount()).toBe(1);

    await store.getState().executeQuery(true);
    expect(useStagingStore.getState().pendingCount()).toBe(0);
  });

  it("P0 #3: connect() routes post-connect schema introspection strictly to originTabId even after switching tabs", async () => {
    const ipc = makeRound4MockIpc();
    let resolveConnect!: (v: ConnectResponse) => void;
    ipc.connectSqlite = vi.fn(
      () =>
        new Promise<ConnectResponse>((resolve) => {
          resolveConnect = resolve;
        }),
    );
    ipc.introspectSchema = vi.fn(async () => ({
      namespaces: [
        {
          name: "main",
          tables: [{ name: "tab1_only", kind: "table", columns: [], indexes: [] }],
        },
      ],
    }));

    const store = createSessionStore(ipc);
    const tab1Id = store.getState().activeTabId;
    const connectPromise = store.getState().connect();

    // Switch to a brand new Tab 2 BEFORE Tab 1 finishes connecting
    const tab2Id = store.getState().addTab("relational", "Tab 2");
    expect(store.getState().activeTabId).toBe(tab2Id);

    resolveConnect({
      connectionId: "conn-tab1",
      engine: "sqlite",
      environment: "development",
      readOnly: false,
      health: { ok: true, latency_ms: 1, server_version: "SQLite 3.49", detail: null },
    });
    await connectPromise;

    // Tab 2 must remain clean & disconnected
    expect(store.getState().activeTabId).toBe(tab2Id);
    expect(store.getState().connection).toBeNull();
    expect(store.getState().schema).toBeNull();

    // Tab 1 received both its connection and its schema!
    store.getState().switchTab(tab1Id);
    expect(store.getState().connection?.connectionId).toBe("conn-tab1");
    expect(store.getState().schema?.namespaces[0]?.tables[0]?.name).toBe("tab1_only");
  });

  it("supports all 26 engines across 4 groups, dialect quoting, non-transactional staging, connectInNewTab, and pinned result bounds", async () => {
    expect(ENGINE_CATALOG).toHaveLength(26);
    expect(engineToParadigm("click_house")).toBe("relational");
    expect(engineToParadigm("elasticsearch")).toBe("document");
    expect(engineToParadigm("dynamo_db")).toBe("document");
    expect(engineToParadigm("couch_db")).toBe("document");
    expect(engineToParadigm("memcached")).toBe("key_value");

    expect(engineToSqlDialect("sql_server")).toBe("t_sql");
    expect(engineToSqlDialect("cassandra")).toBe("cql");
    expect(engineToSqlDialect("click_house")).toBe("click_house");
    expect(engineToSqlDialect("big_query")).toBe("big_query");
    expect(quoteQualifiedTableName("dbo.Orders", "sql_server")).toBe("[dbo].[Orders]");

    // Non-transactional engines omit BEGIN;/COMMIT;
    expect(isTransactionalSqlEngine("click_house")).toBe(false);
    expect(isTransactionalSqlEngine("cassandra")).toBe(false);
    const st = createStagingStore();
    st.getState().setTableName("events");
    st.getState().stageRowInsert({ id: "1" });
    const chSql = st.getState().buildTransactionSql("click_house");
    expect(chSql).not.toContain("BEGIN;");
    expect(chSql).not.toContain("COMMIT;");
    expect(chSql).toContain("INSERT INTO `events`");

    // Verify routing of all new engine connect calls
    const ipc = makeRound4MockIpc();
    const store = createSessionStore(ipc);

    const newEngines: Array<[ConnectionConfig["engine"], keyof CairnIpcClient]> = [
      ["cockroach_db", "connectPostgres"],
      ["redshift", "connectPostgres"],
      ["click_house", "connectClickhouse"],
      ["big_query", "connectBigquery"],
      ["libsql", "connectLibsql"],
      ["cassandra", "connectCassandra"],
      ["sql_server", "connectSqlServer"],
      ["elasticsearch", "connectElasticsearch"],
      ["dynamo_db", "connectDynamodb"],
      ["couch_db", "connectCouchdb"],
      ["memcached", "connectMemcached"],
    ];

    for (const [eng, ipcMethod] of newEngines) {
      store.getState().addTab(engineToParadigm(eng), eng);
      store.getState().setEngine(eng);
      await store.getState().connect();
      expect(ipc[ipcMethod]).toHaveBeenCalled();
    }

    // Pinned results cap at 5 per tab and evict on disconnect
    store.getState().addTab("relational", "Pin Test");
    store.getState().setEngine("sqlite");
    await store.getState().connect();
    store.getState().setSql("SELECT id, val FROM items;");
    await store.getState().executeQuery(false);
    for (let i = 1; i <= 7; i += 1) {
      store.getState().pinCurrentResult(`Snap ${i}`);
    }
    expect(store.getState().pinnedResults).toHaveLength(5);
    expect(store.getState().pinnedResults[0]?.label).toBe("Snap 3");
    await store.getState().disconnect();
    expect(store.getState().pinnedResults).toHaveLength(0);

    // Visual filter OR combinator + NOT LIKE + empty IN skip + non-PG ILIKE lowering
    const visSql = buildVisualBrowseSql({
      tableName: "orders",
      engine: "sqlite",
      combinator: "OR",
      filters: [
        { id: "1", column: "status", operator: "NOT LIKE", value: "cancel%" },
        { id: "2", column: "email", operator: "ILIKE", value: "%@cairn.dev" },
        { id: "3", column: "tag", operator: "IN", value: "   " },
      ],
      sorts: [{ id: "s1", column: "id", direction: "DESC" }],
      limit: 100,
    });
    expect(visSql).toContain('("status" NOT LIKE \'cancel%\' OR LOWER("email") LIKE LOWER(\'%@cairn.dev\'))');
    expect(visSql).not.toContain("IN ()");

    // Statement-at-cursor extraction
    const script = "SELECT 'a;b' AS x;\nSELECT * FROM orders;\nDELETE FROM tmp;";
    const secondStmtIdx = script.indexOf("FROM orders");
    expect(extractStatementAtOffset(script, secondStmtIdx)?.sql).toBe("SELECT * FROM orders;");
  });
});
