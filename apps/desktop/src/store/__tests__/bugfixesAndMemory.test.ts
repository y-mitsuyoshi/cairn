import { Binary, Table, Utf8, makeVector, tableToIPC, vectorFromArray } from "apache-arrow";
import { describe, expect, it, vi } from "vitest";

import {
  MAX_RAW_BINARY_CELL_BYTES,
  MAX_RAW_BINARY_PAGE_BYTES,
  decodeArrowIpcBytes,
} from "../../ipc/arrowDecoder";
import type {
  AiAssistRequest,
  AiAssistResponse,
  AiChatEntry,
  CairnIpcClient,
  ConnectResponse,
  DecodedArrowPage,
  RelationalSchema,
} from "../../ipc/tauriClient";
import { getBeginTransactionSql, isTransactionalSqlEngine } from "../../utils/engineCatalog";
import { exportArrowPage, formatSqlLiteral } from "../../utils/exportData";
import { buildImportSql, parseImportPayload } from "../../utils/importWizard";
import {
  MAX_ACTIVITY_RAW_SQL_CHARS,
  MAX_CACHED_ARROW_PAGES,
  MAX_QUERY_HISTORY_ENTRIES,
  MAX_TOTAL_CACHED_GRID_ROWS,
  buildAlternatingAiHistory,
  createSessionStore,
} from "../sessionStore";
import { createStagingStore, resolveTableColumnTypes, useStagingStore } from "../stagingStore";

function makeArrowBytes(rowCount: number, prefix = "row"): Uint8Array {
  const ids = new BigInt64Array(rowCount);
  const labels: string[] = [];
  for (let i = 0; i < rowCount; i += 1) {
    ids[i] = BigInt(i + 1);
    labels.push(`${prefix}-${i + 1}`);
  }
  const table = new Table({
    id: makeVector(ids),
    label: vectorFromArray(labels, new Utf8()),
  });
  return tableToIPC(table, "stream");
}

function makeBaseIpc(overrides: Partial<CairnIpcClient> = {}): CairnIpcClient {
  const defaultConn = (engine: ConnectResponse["engine"]): ConnectResponse => ({
    connectionId: `conn-${engine}`,
    engine,
    environment: "development",
    readOnly: false,
    health: { ok: true, latency_ms: 2, server_version: "1.0.0", detail: "ok" },
  });

  return {
    connectSqlite: vi.fn(async () => defaultConn("sqlite")),
    connectPostgres: vi.fn(async () => defaultConn("postgres")),
    connectSqlServer: vi.fn(async () => defaultConn("sql_server")),
    connectOracle: vi.fn(async () => defaultConn("oracle")),
    connectSnowflake: vi.fn(async () => defaultConn("snowflake")),
    disconnectSource: vi.fn(async () => undefined),
    introspectSqlite: vi.fn(async () => ({ namespaces: [] })),
    introspectSchema: vi.fn(async () => ({ namespaces: [] })),
    executeSql: vi.fn(async (req) => ({
      requestId: req.requestId ?? "req-1",
      result: {
        session_id: null,
        columns: [],
        total_rows: 0,
        rows_affected: 1,
        elapsed_ms: 1,
        is_result_set: false,
      },
    })),
    fetchArrowPage: vi.fn(async () => makeArrowBytes(1)),
    cancelQuery: vi.fn(async () => undefined),
    closeResultSession: vi.fn(async () => undefined),
    closeNdjsonSession: vi.fn(async () => undefined),
    ...overrides,
  };
}

describe("Tx: Manual transaction lifecycle", () => {
  it("re-begins a new transaction after COMMIT and after ROLLBACK before the next query executes", async () => {
    const executedSqls: string[] = [];
    const ipc = makeBaseIpc({
      executeSql: vi.fn(async (req) => {
        executedSqls.push(req.sql);
        return {
          requestId: req.requestId ?? "req",
          result: {
            session_id: null,
            columns: [],
            total_rows: 0,
            rows_affected: 1,
            elapsed_ms: 1,
            is_result_set: false,
          },
        };
      }),
    });

    const store = createSessionStore(ipc);
    await store.getState().connect();

    // Enter Tx: Manual -> runs BEGIN;
    await store.getState().setTxMode("manual");
    expect(store.getState().txMode).toBe("manual");
    expect(store.getState().inManualTx).toBe(true);
    expect(executedSqls).toEqual(["BEGIN;"]);

    // Run a write inside tx, then COMMIT
    await store.getState().executeSqlText("UPDATE users SET name = 'A' WHERE id = 1;");
    const committed = await store.getState().commitManualTx();
    expect(committed).toBe(true);
    expect(store.getState().txMode).toBe("manual");
    expect(store.getState().inManualTx).toBe(false);

    // Next query while still in Tx: Manual MUST automatically BEGIN a new transaction first!
    await store.getState().executeSqlText("UPDATE users SET name = 'B' WHERE id = 2;");
    expect(store.getState().inManualTx).toBe(true);
    expect(executedSqls).toEqual([
      "BEGIN;",
      "UPDATE users SET name = 'A' WHERE id = 1;",
      "COMMIT;",
      "BEGIN;",
      "UPDATE users SET name = 'B' WHERE id = 2;",
    ]);

    // ROLLBACK -> then next query MUST also automatically BEGIN a new transaction first!
    const rolledBack = await store.getState().rollbackManualTx();
    expect(rolledBack).toBe(true);
    expect(store.getState().txMode).toBe("manual");
    expect(store.getState().inManualTx).toBe(false);

    await store.getState().executeSqlText("DELETE FROM users WHERE id = 3;");
    expect(store.getState().inManualTx).toBe(true);
    expect(executedSqls).toEqual([
      "BEGIN;",
      "UPDATE users SET name = 'A' WHERE id = 1;",
      "COMMIT;",
      "BEGIN;",
      "UPDATE users SET name = 'B' WHERE id = 2;",
      "ROLLBACK;",
      "BEGIN;",
      "DELETE FROM users WHERE id = 3;",
    ]);
  });

  it("uses BEGIN TRANSACTION; on SQL Server and rolls back open transaction cleanly on Manual -> Auto switch", async () => {
    const executedSqls: string[] = [];
    const ipc = makeBaseIpc({
      executeSql: vi.fn(async (req) => {
        executedSqls.push(req.sql);
        return {
          requestId: req.requestId ?? "req",
          result: {
            session_id: null,
            columns: [],
            total_rows: 0,
            rows_affected: 1,
            elapsed_ms: 1,
            is_result_set: false,
          },
        };
      }),
    });

    const store = createSessionStore(ipc);
    store.getState().setEngine("sql_server");
    store.getState().updateConnectionForm({ host: "localhost", username: "sa", database: "app" });
    await store.getState().connect();

    await store.getState().setTxMode("manual");
    expect(store.getState().txMode).toBe("manual");
    expect(store.getState().inManualTx).toBe(true);
    expect(executedSqls[0]).toBe("BEGIN TRANSACTION;");

    await store.getState().commitManualTx();
    await store.getState().executeSqlText("UPDATE [orders] SET [status] = 'paid' WHERE [id] = 1;");
    expect(executedSqls).toEqual([
      "BEGIN TRANSACTION;",
      "COMMIT;",
      "BEGIN TRANSACTION;",
      "UPDATE [orders] SET [status] = 'paid' WHERE [id] = 1;",
    ]);
    expect(store.getState().inManualTx).toBe(true);

    // Switching Manual -> Auto while inManualTx === true MUST explicitly ROLLBACK; before switching
    await store.getState().setTxMode("auto");
    expect(executedSqls[executedSqls.length - 1]).toBe("ROLLBACK;");
    expect(store.getState().txMode).toBe("auto");
    expect(store.getState().inManualTx).toBe(false);
  });

  it("refuses Tx: Manual on non-transactional stateless HTTP engines (Oracle ORDS, Snowflake REST)", async () => {
    const executedSqls: string[] = [];
    const ipc = makeBaseIpc({
      executeSql: vi.fn(async (req) => {
        executedSqls.push(req.sql);
        return {
          requestId: req.requestId ?? "req",
          result: {
            session_id: null,
            columns: [],
            total_rows: 0,
            rows_affected: 0,
            elapsed_ms: 1,
            is_result_set: false,
          },
        };
      }),
    });

    const store = createSessionStore(ipc);
    store.getState().setEngine("oracle");
    store.getState().updateConnectionForm({ endpointUrl: "https://oracle.example.com/ords/hr" });
    await store.getState().connect();

    await store.getState().setTxMode("manual");
    expect(store.getState().txMode).toBe("auto");
    expect(store.getState().inManualTx).toBe(false);
    expect(executedSqls).toEqual([]);
  });
});

describe("BYOK AI failed turn retry history", () => {
  it("excludes failed and unanswered user turns so retries send strictly alternating roles", async () => {
    const receivedHistories: AiAssistRequest["history"][] = [];
    let attempt = 0;

    const ipc = makeBaseIpc({
      aiAssist: vi.fn(async (req: AiAssistRequest): Promise<AiAssistResponse> => {
        receivedHistories.push(req.history);
        attempt += 1;
        if (attempt === 2) {
          throw new Error("HTTP 429 rate limited");
        }
        return {
          reply: `Reply #${attempt}`,
          suggestedQueries: [],
          provider: "anthropic",
          model: "claude-sonnet-4-20250514",
          usage: { inputTokens: 10, outputTokens: 5 },
        };
      }),
    });

    const store = createSessionStore(ipc);
    const tabId = store.getState().activeTabId;

    // Turn 1 succeeds
    const r1 = await store.getState().sendAiAssist({ taskKind: "chat", prompt: "First question" });
    expect(r1?.reply).toBe("Reply #1");
    expect(receivedHistories[0]).toEqual([]);

    // Turn 2 fails -> error remains visible and failed user entry is marked failed: true
    const r2 = await store.getState().sendAiAssist({ taskKind: "chat", prompt: "Transient error prompt" });
    expect(r2).toBeNull();
    expect(store.getState().aiError).toContain("429");
    const msgsAfterFail = store.getState().aiMessagesByTab[tabId] ?? [];
    expect(msgsAfterFail[msgsAfterFail.length - 1]?.failed).toBe(true);

    // Turn 3 (retry) -> MUST send only [user: First question, assistant: Reply #1] (NO consecutive user role!)
    const r3 = await store.getState().sendAiAssist({ taskKind: "chat", prompt: "Transient error prompt" });
    expect(r3?.reply).toBe("Reply #3");
    expect(receivedHistories[2]).toEqual([
      { role: "user", content: "First question" },
      { role: "assistant", content: "Reply #1" },
    ]);
  });

  it("buildAlternatingAiHistory drops orphan assistant entries and trailing unanswered user entries", () => {
    const raw: AiChatEntry[] = [
      { id: "1", role: "assistant", content: "orphan", timestampMs: 1 },
      { id: "2", role: "user", content: "u1", timestampMs: 2 },
      { id: "3", role: "user", content: "u1-failed", failed: true, timestampMs: 3 },
      { id: "4", role: "assistant", content: "a1", timestampMs: 4 },
      { id: "5", role: "user", content: "unanswered", timestampMs: 5 },
    ];
    expect(buildAlternatingAiHistory(raw)).toEqual([
      { role: "user", content: "u1" },
      { role: "assistant", content: "a1" },
    ]);
  });
});

describe("Staged Diff SQL typing, engine tx syntax, and nested BEGIN prevention", () => {
  it("configures accurate tx syntax for SQL Server, Oracle, Snowflake, and relational engines", () => {
    expect(getBeginTransactionSql("sql_server")).toBe("BEGIN TRANSACTION;");
    expect(getBeginTransactionSql("postgres")).toBe("BEGIN;");
    expect(getBeginTransactionSql("sqlite")).toBe("BEGIN;");
    expect(getBeginTransactionSql("mysql")).toBe("BEGIN;");
    expect(getBeginTransactionSql("maria_db")).toBe("BEGIN;");
    expect(getBeginTransactionSql("ti_db")).toBe("BEGIN;");
    expect(getBeginTransactionSql("cockroach_db")).toBe("BEGIN;");
    expect(isTransactionalSqlEngine("oracle")).toBe(false);
    expect(isTransactionalSqlEngine("snowflake")).toBe(false);
    expect(isTransactionalSqlEngine("duck_db")).toBe(false);
    expect(getBeginTransactionSql("oracle")).toBeNull();
    expect(getBeginTransactionSql("snowflake")).toBeNull();
    expect(getBeginTransactionSql("duck_db")).toBeNull();

    const st = createStagingStore();
    st.getState().setTableName("dbo.orders");
    st.getState().stageRowInsert({ id: "10", total: "99.5", active: "true" });

    const mssql = st.getState().buildTransactionSql("sql_server", undefined, {
      columnTypes: { id: "BIGINT", total: "DECIMAL(10,2)", active: "BIT" },
    });
    expect(mssql.startsWith("BEGIN TRANSACTION;\n")).toBe(true);
    expect(mssql).toContain("VALUES (10, 99.5, 1);");
    expect(mssql.endsWith("\nCOMMIT;")).toBe(true);

    // Oracle, Snowflake, and DuckDB (per-call CLI / HTTP) omit bare BEGIN; / COMMIT;
    st.getState().setTableName("orders");
    st.getState().stageRowInsert({ id: "1", note: "ok" });
    const oracleSql = st.getState().buildTransactionSql("oracle");
    expect(oracleSql).not.toContain("BEGIN");
    expect(oracleSql).not.toContain("COMMIT");
    const snowflakeSql = st.getState().buildTransactionSql("snowflake");
    expect(snowflakeSql).not.toContain("BEGIN");
    expect(snowflakeSql).not.toContain("COMMIT");
    const duckdbSql = st.getState().buildTransactionSql("duck_db");
    expect(duckdbSql).not.toContain("BEGIN");
    expect(duckdbSql).not.toContain("COMMIT");
  });

  it("never emits nested BEGIN/COMMIT when inManualTx is true", () => {
    const st = createStagingStore();
    st.getState().setTableName("users");
    st.getState().stageCellEdit({
      rowKey: "1",
      pkColumn: "id",
      pkValue: "1",
      column: "score",
      originalValue: "10",
      nextValue: "25",
    });

    const nestedSafe = st.getState().buildTransactionSql("postgres", undefined, {
      inManualTx: true,
      columnTypes: { id: "INT8", score: "INTEGER" },
    });
    expect(nestedSafe).not.toContain("BEGIN");
    expect(nestedSafe).not.toContain("COMMIT");
    expect(nestedSafe).toBe(`UPDATE "users" SET "score" = 25 WHERE "id" = 1;`);
  });

  it("formats typed numeric/boolean literals for Cloud Spanner, BigQuery, and ClickHouse while safely escaping strings & injection", () => {
    const schema: RelationalSchema = {
      namespaces: [
        {
          name: "default",
          tables: [
            {
              name: "metrics",
              kind: "table",
              columns: [
                { name: "id", data_type: "INT64", nullable: false, is_primary_key: true, default_expr: null },
                { name: "amount", data_type: "FLOAT64", nullable: false, is_primary_key: false, default_expr: null },
                { name: "active", data_type: "BOOL", nullable: false, is_primary_key: false, default_expr: null },
                { name: "label", data_type: "STRING", nullable: true, is_primary_key: false, default_expr: null },
              ],
              indexes: [],
            },
          ],
        },
      ],
    };

    const columnTypes = resolveTableColumnTypes("metrics", schema, null);
    const st = createStagingStore();
    st.getState().setTableName("metrics");
    st.getState().stageCellEdit({
      rowKey: "9007199254740993",
      pkColumn: "id",
      pkValue: "9007199254740993",
      column: "amount",
      originalValue: "1.5",
      nextValue: "42.75",
    });
    st.getState().stageCellEdit({
      rowKey: "9007199254740993",
      pkColumn: "id",
      pkValue: "9007199254740993",
      column: "active",
      originalValue: "false",
      nextValue: "true",
    });
    st.getState().stageCellEdit({
      rowKey: "9007199254740993",
      pkColumn: "id",
      pkValue: "9007199254740993",
      column: "label",
      originalValue: "old",
      nextValue: null,
    });

    const spannerSql = st.getState().buildTransactionSql("cloud_spanner", "google_sql", {
      columnTypes,
    });
    expect(spannerSql).toBe(
      "UPDATE `metrics` SET `amount` = 42.75, `active` = TRUE, `label` = NULL WHERE `id` = 9007199254740993;",
    );

    const bqSql = st.getState().buildTransactionSql("big_query", undefined, { columnTypes });
    expect(bqSql).toBe(
      "UPDATE `metrics` SET `amount` = 42.75, `active` = TRUE, `label` = NULL WHERE `id` = 9007199254740993;",
    );

    // ClickHouse Nullable(Int64) + SQL injection protection on numeric column
    expect(formatSqlLiteral("123", "click_house", undefined, "Nullable(Int64)")).toBe("123");
    expect(formatSqlLiteral("1 OR 1=1", "click_house", undefined, "Nullable(Int64)")).toBe(
      "'1 OR 1=1'",
    );

    // exportArrowPage automatically emits typed literals for strictly typed engines (Spanner / BigQuery)
    const page: DecodedArrowPage = {
      columns: [
        { name: "id", typeLabel: "Int64" },
        { name: "enabled", typeLabel: "Bool" },
        { name: "note", typeLabel: "Utf8" },
      ],
      rows: [["9007199254740993", "true", "O'Brien"]],
      rowCount: 1,
    };
    const bqInsert = exportArrowPage(page, "sql", { tableName: "metrics", engine: "big_query" });
    expect(bqInsert).toBe(
      "INSERT INTO `metrics` (`id`, `enabled`, `note`) VALUES (9007199254740993, TRUE, 'O''Brien');",
    );
  });
});

describe("Frontend IPC alignment & importWizard dialect fixes", () => {
  it("passes params in explainSql fallback IPC call", async () => {
    const explainSpy = vi.fn(async () => ({
      requestId: "req-exp",
      result: {
        session_id: null,
        columns: [],
        total_rows: 0,
        rows_affected: 0,
        elapsed_ms: 1,
        is_result_set: false,
      },
    }));
    const ipc = makeBaseIpc({
      explainSql: explainSpy,
    });
    const store = createSessionStore(ipc);
    await store.getState().connect();
    store.getState().setSql("SELECT * FROM users WHERE id = :id;");
    await store.getState().explainActiveSql(false, false, {
      id: { kind: "string", value: "42" },
    });

    expect(explainSpy).toHaveBeenCalledWith(
      expect.objectContaining({
        params: { id: { kind: "string", value: "42" } },
      }),
    );
  });

  it("preserves quoted empty string vs unquoted NULL in CSV and uses accurate UPSERT/IGNORE per dialect", () => {
    const parsed = parseImportPayload('id,a,b\n1,"",\n', "csv");
    expect(parsed.rows).toEqual([["1", "", null]]);

    const mappings = [
      { sourceColumn: "id", targetColumn: "id", inferredType: "integer" as const },
      { sourceColumn: "name", targetColumn: "name", inferredType: "text" as const },
    ];
    const baseOpts = {
      targetTable: "items",
      mappings,
      sourceHeaders: ["id", "name"],
      rows: [[1, "Alpha"]],
      conflictColumns: ["id"],
    };

    const mssqlUpsert = buildImportSql({ ...baseOpts, dialect: "t_sql", mode: "upsert" });
    expect(mssqlUpsert).toContain("MERGE INTO [items] AS target");
    expect(mssqlUpsert).not.toContain("ON CONFLICT");

    const oracleUpsert = buildImportSql({ ...baseOpts, dialect: "oracle", mode: "upsert" });
    expect(oracleUpsert).toContain('MERGE INTO "items" target');
    expect(oracleUpsert).toContain("FROM DUAL");
    expect(oracleUpsert).not.toContain("ON CONFLICT");

    const bqUpsert = buildImportSql({ ...baseOpts, dialect: "big_query", mode: "upsert" });
    expect(bqUpsert).toContain("MERGE INTO `items` AS target");
    expect(bqUpsert).not.toContain("ON DUPLICATE KEY UPDATE");

    const chIgnore = buildImportSql({ ...baseOpts, dialect: "click_house", mode: "ignore" });
    expect(chIgnore).not.toContain("INSERT IGNORE");
    expect(chIgnore).toContain("INSERT INTO `items`");
  });
});

describe("Low-Memory Optimizations (LRU, background eviction, closeTab/disconnect cleanup, BLOB cap)", () => {
  it("enforces strict 6-page LRU eviction, MRU hit promotion, background tab eviction, and closeTab full cleanup", async () => {
    expect(MAX_CACHED_ARROW_PAGES).toBe(6);

    const closedSessions: string[] = [];
    const fetchedOffsets: Array<{ sessionId: string; offset: number }> = [];
    let sessionCounter = 0;

    const ipc = makeBaseIpc({
      executeSql: vi.fn(async (req) => {
        sessionCounter += 1;
        return {
          requestId: req.requestId ?? `req-${sessionCounter}`,
          result: {
            session_id: `sess-${sessionCounter}`,
            columns: [
              { name: "id", data_type: "Int64", nullable: false },
              { name: "label", data_type: "Utf8", nullable: false },
            ],
            total_rows: 10_000,
            rows_affected: null,
            elapsed_ms: 2,
            is_result_set: true,
          },
        };
      }),
      fetchArrowPage: vi.fn(async (sessionId, offset) => {
        fetchedOffsets.push({ sessionId, offset });
        // Return large row count on big sessions so cross-tab row budget triggers
        return makeArrowBytes(2_500, `${sessionId}-${offset}`);
      }),
      closeResultSession: vi.fn(async (sid) => {
        closedSessions.push(sid);
      }),
    });

    const store = createSessionStore(ipc);
    const tab1 = store.getState().activeTabId;
    await store.getState().connect();
    await store.getState().executeSqlText("SELECT * FROM big_a;");

    // Populate 8 pages -> LRU must stay capped at MAX_CACHED_ARROW_PAGES (6)
    for (let p = 1; p <= 8; p += 1) {
      await store.getState().fetchPageIntoCache(p);
    }
    expect(Object.keys(store.getState().pageCache).length).toBe(MAX_CACHED_ARROW_PAGES);
    expect(store.getState().pageCacheOrder).toEqual([3, 4, 5, 6, 7, 8]);

    // Cache hit on page 3 promotes it to MRU so page 4 is evicted next (not page 3)
    await store.getState().fetchPageIntoCache(3);
    expect(store.getState().pageCacheOrder[store.getState().pageCacheOrder.length - 1]).toBe(3);
    await store.getState().fetchPageIntoCache(9);
    expect(store.getState().pageCache[3]).toBeDefined();
    expect(store.getState().pageCache[4]).toBeUndefined();

    // Open Tab 2 and load another 2,500-row result -> exceeds MAX_TOTAL_CACHED_GRID_ROWS (4,000)
    expect(MAX_TOTAL_CACHED_GRID_ROWS).toBe(4_000);
    const tab2 = store.getState().addTab("relational", "Tab 2");
    await store.getState().connect();
    await store.getState().executeSqlText("SELECT * FROM big_b;");

    // Background Tab 1's pageCache AND pageData must be evicted!
    const bgTab1 = store.getState().tabs.find((t) => t.id === tab1)!;
    expect(Object.keys(bgTab1.pageCache)).toHaveLength(0);
    expect(bgTab1.pageData).toBeNull();

    // Switching back to Tab 1 transparently re-fetches its current page from the Arrow spill file!
    const fetchCountBeforeSwitch = fetchedOffsets.length;
    store.getState().switchTab(tab1);
    await vi.waitFor(() => {
      expect(fetchedOffsets.length).toBeGreaterThan(fetchCountBeforeSwitch);
      expect(store.getState().pageData).not.toBeNull();
    });

    // Seed AI messages & DB objects cache on Tab 2, then closeTab(tab2) -> full memory purge + IPC close
    store.setState((prev) => ({
      aiMessagesByTab: {
        ...prev.aiMessagesByTab,
        [tab2]: [{ id: "m1", role: "user", content: "hi", timestampMs: 1 }],
      },
      dbObjectsByConnection: {
        ...prev.dbObjectsByConnection,
        "conn-sqlite": { views: [], routines: [], triggers: [], sequences: [], warnings: [] },
      },
    }));

    await store.getState().closeTab(tab2);
    expect(store.getState().aiMessagesByTab[tab2]).toBeUndefined();
    expect(closedSessions).toContain("sess-2");

    // Disconnect Tab 1 -> purges staging, snapshots, AI messages, DB objects, and closes Arrow session
    useStagingStore.getState().stageRowInsert({ id: "1" });
    store.setState((prev) => ({
      aiMessagesByTab: {
        ...prev.aiMessagesByTab,
        [tab1]: [{ id: "m2", role: "user", content: "bye", timestampMs: 2 }],
      },
    }));
    await store.getState().disconnect();
    expect(closedSessions).toContain("sess-1");
    expect(store.getState().pageData).toBeNull();
    expect(store.getState().pageCache).toEqual({});
    expect(store.getState().resultSnapshots).toEqual([]);
    expect(store.getState().aiMessagesByTab[tab1]).toBeUndefined();
    expect(store.getState().dbObjectsByConnection["conn-sqlite"]).toBeUndefined();
    expect(useStagingStore.getState().pendingCount()).toBe(0);
  });

  it("closes leaked Rust Arrow sessions when executeSqlText is interrupted during Arrow decode", async () => {
    const closedSessions: string[] = [];
    let resolveFetch!: (bytes: Uint8Array) => void;
    const ipc = makeBaseIpc({
      executeSql: vi.fn(async (req) => ({
        requestId: req.requestId ?? "req-race",
        result: {
          session_id: "sess-leaked",
          columns: [{ name: "id", data_type: "Int64", nullable: false }],
          total_rows: 10,
          rows_affected: null,
          elapsed_ms: 1,
          is_result_set: true,
        },
      })),
      fetchArrowPage: vi.fn(
        () =>
          new Promise<Uint8Array>((resolve) => {
            resolveFetch = resolve;
          }),
      ),
      closeResultSession: vi.fn(async (sid) => {
        closedSessions.push(sid);
      }),
    });

    const store = createSessionStore(ipc);
    await store.getState().connect();

    const pendingExec = store.getState().executeSqlText("SELECT 1;");
    await vi.waitFor(() => {
      expect(resolveFetch).toBeTypeOf("function");
    });

    // Disconnect while fetchArrowPage is still in-flight
    await store.getState().disconnect();
    resolveFetch(makeArrowBytes(1));
    const res = await pendingExec;
    expect(res.ok).toBe(false);
    expect(closedSessions).toContain("sess-leaked");
  });

  it("caps rawBinaryCells per-cell and per-page bytes in decodeArrowIpcBytes and bounds activity rawSql & queryHistory", async () => {
    // 1. BLOB byte budget cap (prevents multi-GiB JS heap OOM on wide BLOB pages)
    const bigBlob = new Uint8Array(MAX_RAW_BINARY_CELL_BYTES * 2).fill(0xab);
    const blobCount = Math.ceil(MAX_RAW_BINARY_PAGE_BYTES / MAX_RAW_BINARY_CELL_BYTES) + 5;
    const blobs = Array.from({ length: blobCount }, () => bigBlob);
    const table = new Table({
      payload: vectorFromArray(blobs, new Binary()),
    });
    const decoded = decodeArrowIpcBytes(tableToIPC(table, "stream"));
    expect(decoded.rowCount).toBe(blobCount);
    const totalStoredBytes = Object.values(decoded.rawBinaryCells ?? {}).reduce(
      (sum, arr) => sum + arr.byteLength,
      0,
    );
    expect(decoded.rawBinaryCells?.["0:0"]?.byteLength).toBe(MAX_RAW_BINARY_CELL_BYTES);
    expect(totalStoredBytes).toBeLessThanOrEqual(MAX_RAW_BINARY_PAGE_BYTES);
    // Formatted hex summary still reflects full byte length for every row
    expect(decoded.rows[blobCount - 1]?.[0]).toContain(`${bigBlob.byteLength} B`);

    // 2. Activity rawSql truncation + queryHistory ring-buffer cap
    const hugeSql = `SELECT '${"x".repeat(MAX_ACTIVITY_RAW_SQL_CHARS + 5000)}';`;
    const hugeHistory = Array.from({ length: MAX_QUERY_HISTORY_ENTRIES + 50 }, (_, i) => ({
      id: `h-${i}`,
      profile_id: "prof-1",
      engine: "sqlite" as const,
      environment: "development" as const,
      redacted_sql: `SELECT ${i};`,
      executed_at_ms: i,
      elapsed_ms: 1,
      row_count: 1,
      status: "ok" as const,
    }));
    const ipc = makeBaseIpc({
      listQueryHistory: vi.fn(async () => hugeHistory),
    });
    const store = createSessionStore(ipc);
    await store.getState().connect();
    await store.getState().executeSqlText(hugeSql);
    expect((store.getState().activityConsole[0]?.rawSql?.length ?? 0)).toBeLessThanOrEqual(
      MAX_ACTIVITY_RAW_SQL_CHARS,
    );

    await store.getState().loadQueryHistory();
    expect(store.getState().queryHistory).toHaveLength(MAX_QUERY_HISTORY_ENTRIES);
  });

  it("scales UI text zoom safely within 75..175%, calls native setUiZoom, and persists setting", async () => {
    const setUiZoomSpy = vi.fn(async (pct: number) => pct);
    const updateAppSettingsSpy = vi.fn(async () => undefined);
    const ipc = makeBaseIpc({
      setUiZoom: setUiZoomSpy,
      updateAppSettings: updateAppSettingsSpy,
    });
    const store = createSessionStore(ipc);

    expect(store.getState().appSettings.ui_zoom_percent).toBe(100);

    await store.getState().zoomIn();
    expect(store.getState().appSettings.ui_zoom_percent).toBe(110);
    expect(document.documentElement.dataset.uiZoom).toBe("110");

    await store.getState().setUiZoom(500);
    expect(store.getState().appSettings.ui_zoom_percent).toBe(175);

    await store.getState().setUiZoom(10);
    expect(store.getState().appSettings.ui_zoom_percent).toBe(75);

    await store.getState().zoomOut();
    expect(store.getState().appSettings.ui_zoom_percent).toBe(75);

    await store.getState().resetZoom();
    expect(store.getState().appSettings.ui_zoom_percent).toBe(100);
    expect(document.documentElement.dataset.uiZoom).toBe("100");
  });
});
