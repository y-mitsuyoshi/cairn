import { Table, Utf8, makeVector, tableToIPC, vectorFromArray } from "apache-arrow";
import { describe, expect, it, vi } from "vitest";

import type {
  CairnIpcClient,
  ExecuteSqlResponse,
  ExplainPlanResult,
  HealthStatus,
  IpcError,
} from "../../ipc/tauriClient";
import {
  buildVisualBrowseSql,
  compareGridCellValues,
  extractSqlParamsLocal,
  previewBindSqlParams,
} from "../../utils/sqlUtils";
import { MAX_CACHED_ARROW_PAGES, createSessionStore } from "../sessionStore";

function makeArrowBytes(val: string): Uint8Array {
  const table = new Table({
    id: makeVector(new BigInt64Array([1n])),
    val: vectorFromArray([val], new Utf8()),
  });
  return tableToIPC(table, "stream");
}

function makeRound2Ipc(): CairnIpcClient {
  let connCounter = 0;
  return {
    connectSqlite: vi.fn(async (req) => {
      connCounter += 1;
      return {
        connectionId: `conn-sql-${connCounter}`,
        profileId: req.profileId ?? `prof-${connCounter}`,
        engine: "sqlite" as const,
        environment: req.environment ?? "development",
        readOnly: req.readOnly ?? false,
        health: { ok: true, latency_ms: 2, server_version: "SQLite 3.49.0", detail: null },
      };
    }),
    connectMongodb: vi.fn(async (req) => ({
      connectionId: "conn-mongo-r2",
      engine: "mongo_db" as const,
      environment: req.environment ?? "production",
      readOnly: req.readOnly ?? false,
      health: { ok: true, latency_ms: 5, server_version: "MongoDB 8.0", detail: null },
    })),
    connectRedis: vi.fn(async (req) => ({
      connectionId: "conn-redis-r2",
      engine: "redis" as const,
      environment: req.environment ?? "production",
      readOnly: req.readOnly ?? false,
      health: { ok: true, latency_ms: 1, server_version: "Redis 7.4", detail: null },
    })),
    disconnectSource: vi.fn(async () => undefined),
    introspectSqlite: vi.fn(async () => ({ namespaces: [] })),
    introspectSchema: vi.fn(async () => ({ namespaces: [] })),
    executeSql: vi.fn(async (req) => ({
      requestId: req.requestId ?? "req-1",
      result: {
        session_id: `sess-${req.connectionId}`,
        columns: [
          { name: "id", data_type: "Int64", nullable: false },
          { name: "val", data_type: "Utf8", nullable: false },
        ],
        total_rows: 1000,
        rows_affected: null,
        elapsed_ms: 2,
        is_result_set: true,
      },
    })),
    fetchArrowPage: vi.fn(async (_sid, offset) => makeArrowBytes(`row-${offset}`)),
    cancelQuery: vi.fn(async () => undefined),
    closeResultSession: vi.fn(async () => undefined),
    listCollections: vi.fn(async () => [
      { database: "prod", name: "orders", estimated_document_count: 10 },
    ]),
    scanKvKeys: vi.fn(async () => ({
      page: { next_cursor: 0, next_cursor_token: "node0:0", keys: [] },
      tree: [],
    })),
  };
}

describe("Round 2 Store Isolation, Guardrails, Caching & SQL Utilities", () => {
  it("supports independent per-tab connections and prevents cross-tab async contamination", async () => {
    const ipc = makeRound2Ipc();
    let resolveTab1Sql!: (val: ExecuteSqlResponse) => void;
    let calls = 0;

    ipc.executeSql = vi.fn(async (req): Promise<ExecuteSqlResponse> => {
      calls += 1;
      if (calls === 1) {
        return new Promise<ExecuteSqlResponse>((resolve) => {
          resolveTab1Sql = resolve;
        });
      }
      return {
        requestId: req.requestId ?? "req-tab2",
        result: {
          session_id: "sess-tab2",
          columns: [
            { name: "id", data_type: "Int64", nullable: false },
            { name: "val", data_type: "Utf8", nullable: false },
          ],
          total_rows: 1,
          rows_affected: null,
          elapsed_ms: 1,
          is_result_set: true,
        },
      };
    });
    ipc.fetchArrowPage = vi.fn(async (sid) =>
      makeArrowBytes(sid === "sess-tab1" ? "TAB_1_DATA" : "TAB_2_DATA"),
    );

    const store = createSessionStore(ipc);
    const tab1Id = store.getState().activeTabId;
    await store.getState().connect();
    expect(store.getState().connection?.connectionId).toBe("conn-sql-1");

    // Start slow SQL query on Tab 1
    store.getState().setSql("SELECT 'tab1';");
    const slowTab1Promise = store.getState().executeQuery(false);

    // Open Tab 2 and connect to a separate SQLite source
    const tab2Id = store.getState().addTab("relational", "Tab 2");
    expect(store.getState().connection).toBeNull();
    await store.getState().connect();
    expect(store.getState().connection?.connectionId).toBe("conn-sql-2");

    store.getState().setSql("SELECT 'tab2';");
    await store.getState().executeQuery(false);
    expect(store.getState().pageData?.rows[0]?.[1]).toBe("TAB_2_DATA");

    // Resolve slow Tab 1 query while Tab 2 is active -> Tab 2 must NOT be overwritten!
    resolveTab1Sql({
      requestId: "req-tab1",
      result: {
        session_id: "sess-tab1",
        columns: [
          { name: "id", data_type: "Int64", nullable: false },
          { name: "val", data_type: "Utf8", nullable: false },
        ],
        total_rows: 1,
        rows_affected: null,
        elapsed_ms: 50,
        is_result_set: true,
      },
    });
    await slowTab1Promise;

    expect(store.getState().activeTabId).toBe(tab2Id);
    expect(store.getState().pageData?.rows[0]?.[1]).toBe("TAB_2_DATA");

    // Switch back to Tab 1 -> its result arrived cleanly in Tab 1!
    store.getState().switchTab(tab1Id);
    expect(store.getState().connection?.connectionId).toBe("conn-sql-1");
    expect(store.getState().pageData?.rows[0]?.[1]).toBe("TAB_1_DATA");

    // Closing Tab 2 disconnects ONLY conn-sql-2, leaving Tab 1 connected
    await store.getState().closeTab(tab2Id);
    expect(ipc.disconnectSource).toHaveBeenCalledWith("conn-sql-2");
    expect(ipc.disconnectSource).not.toHaveBeenCalledWith("conn-sql-1");
    expect(store.getState().connection?.connectionId).toBe("conn-sql-1");
  });

  it("prevents post-disconnect connection resurrection from in-flight ping or readOnly toggle", async () => {
    const ipc = makeRound2Ipc();
    let resolvePing!: (val: HealthStatus) => void;
    ipc.pingConnection = vi.fn(
      () =>
        new Promise<HealthStatus>((resolve) => {
          resolvePing = resolve;
        }),
    );

    const store = createSessionStore(ipc);
    await store.getState().connect();
    expect(store.getState().connection).not.toBeNull();

    const pingPromise = store.getState().pingActiveConnection();
    await store.getState().disconnect();
    expect(store.getState().connection).toBeNull();

    resolvePing({ ok: true, latency_ms: 9, server_version: "SQLite", detail: null });
    const pingRes = await pingPromise;
    expect(pingRes).toBeNull();
    expect(store.getState().connection).toBeNull();
  });

  it("never bypasses CONFIRMATION_REQUIRED on Document and KV mutations, and replays on explicit confirm", async () => {
    const ipc = makeRound2Ipc();
    ipc.insertDocument = vi.fn(async (req) => {
      if (!req.confirmedDangerous) {
        const err: IpcError = {
          code: "CONFIRMATION_REQUIRED",
          message: "Production MongoDB insert requires confirmation",
        };
        throw err;
      }
      return { insertedId: "doc-new-1" };
    });
    ipc.deleteKvKeys = vi.fn(async (req) => {
      if (!req.confirmedDangerous) {
        const err: IpcError = {
          code: "CONFIRMATION_REQUIRED",
          message: "Production Redis DEL requires confirmation",
        };
        throw err;
      }
      return { deletedCount: req.keys.length };
    });

    const store = createSessionStore(ipc);
    store.getState().setEngine("mongo_db");
    store.getState().setEnvironment("production");
    await store.getState().connect();
    store.getState().setDocDatabase("prod");
    store.getState().setDocCollection("orders");

    const okInsert = await store.getState().insertDocument('{"sku":"A1"}');
    expect(okInsert).toBe(false);
    expect(ipc.insertDocument).toHaveBeenCalledWith(
      expect.objectContaining({ confirmedDangerous: false }),
    );
    expect(store.getState().pendingDocConfirmation?.kind).toBe("insert");

    await store.getState().confirmPendingDocAction();
    expect(ipc.insertDocument).toHaveBeenLastCalledWith(
      expect.objectContaining({ confirmedDangerous: true }),
    );
    expect(store.getState().pendingDocConfirmation).toBeNull();

    // Now test Redis DEL confirmation on a second tab
    store.getState().addTab("key_value", "Redis Prod");
    store.getState().setEngine("redis");
    store.getState().setEnvironment("production");
    await store.getState().connect();

    const okDel = await store.getState().deleteKvKeys(["session:1"]);
    expect(okDel).toBe(false);
    expect(ipc.deleteKvKeys).toHaveBeenCalledWith(
      expect.objectContaining({ confirmedDangerous: false }),
    );
    expect(store.getState().pendingKvConfirmation?.kind).toBe("delete");

    await store.getState().confirmPendingKvAction();
    expect(ipc.deleteKvKeys).toHaveBeenLastCalledWith(
      expect.objectContaining({ confirmedDangerous: true }),
    );
    expect(store.getState().pendingKvConfirmation).toBeNull();
  });

  it("populates structured explainPlan via explainSqlStructured and bounds Arrow LRU pageCache", async () => {
    const ipc = makeRound2Ipc();
    const mockPlan: ExplainPlanResult = {
      engine: "sqlite",
      analyzed: false,
      rootNodes: [
        {
          id: "n0",
          nodeType: "SCAN TABLE",
          relation: "orders",
          totalCost: 42.5,
          warnings: [{ severity: "warning", code: "SEQ_SCAN", message: "Full table scan" }],
          children: [],
        },
      ],
      warnings: [{ severity: "warning", code: "SEQ_SCAN", message: "Full table scan" }],
      rawPlan: "SCAN TABLE orders",
    };
    ipc.explainSqlStructured = vi.fn(async () => mockPlan);

    const store = createSessionStore(ipc);
    await store.getState().connect();
    await store.getState().executeQuery(false);

    // Fetch MAX_CACHED_ARROW_PAGES + 3 pages -> cache must stay bounded
    for (let i = 1; i <= MAX_CACHED_ARROW_PAGES + 3; i += 1) {
      await store.getState().fetchPageIntoCache(i);
    }
    expect(Object.keys(store.getState().pageCache).length).toBeLessThanOrEqual(
      MAX_CACHED_ARROW_PAGES,
    );

    await store.getState().explainActiveSql(false);
    expect(store.getState().explainPlan?.rootNodes[0]?.nodeType).toBe("SCAN TABLE");
    store.getState().clearExplainPlan();
    expect(store.getState().explainPlan).toBeNull();
  });

  it("compares 64-bit BigInts losslessly, extracts SQL params safely, and builds visual filter SQL", () => {
    // BigInt precision beyond 2^53 - 1
    expect(compareGridCellValues("9007199254740992", "9007199254740993")).toBe(-1);
    expect(compareGridCellValues("9007199254740993", "9007199254740992")).toBe(1);
    expect(compareGridCellValues("-9007199254740993", "-9007199254740992")).toBe(-1);
    expect(compareGridCellValues(null, "1")).toBe(1);
    expect(compareGridCellValues("1", null)).toBe(-1);

    // Local SQL parameter extraction ignores ::casts, string literals, and comments
    const sql =
      "SELECT id::text, ':ignored' -- :commented\nFROM {{tbl}} WHERE user_id = :uid AND status = :status;";
    const specs = extractSqlParamsLocal(sql);
    expect(specs.map((s) => `${s.style}:${s.name}`)).toEqual([
      "mustache:tbl",
      "colon:uid",
      "colon:status",
    ]);

    const bound = previewBindSqlParams(
      sql,
      {
        tbl: { kind: "identifier", value: "orders" },
        uid: { kind: "int", value: 42 },
        status: { kind: "string", value: "O'Brien" },
      },
      "postgres",
    );
    expect(bound).toContain('FROM "orders"');
    expect(bound).toContain("user_id = 42");
    expect(bound).toContain("status = 'O''Brien'");
    expect(bound).toContain("':ignored'");

    // Visual filter SQL builder
    const visualSql = buildVisualBrowseSql({
      tableName: "app.users",
      engine: "mysql",
      filters: [
        { id: "1", column: "email", operator: "LIKE", value: "%@cairn\\dev" },
        { id: "2", column: "deleted_at", operator: "IS NULL", value: "" },
      ],
      sorts: [{ id: "s1", column: "created_at", direction: "DESC" }],
      limit: 100,
    });
    expect(visualSql).toBe(
      "SELECT * FROM `app`.`users` WHERE `email` LIKE '%@cairn\\\\dev' AND `deleted_at` IS NULL ORDER BY `created_at` DESC LIMIT 100;",
    );
  });
});
