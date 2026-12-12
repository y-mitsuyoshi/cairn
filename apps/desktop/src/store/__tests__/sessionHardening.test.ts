import { Table, Utf8, makeVector, tableToIPC, vectorFromArray } from "apache-arrow";
import { describe, expect, it, vi } from "vitest";

import type {
  CairnIpcClient,
  ConnectionConfig,
  ExecuteSqlResponse,
  IpcError,
  RelationalSchema,
} from "../../ipc/tauriClient";
import { createSessionStore } from "../sessionStore";
import { useStagingStore } from "../stagingStore";

function makeArrowBytes(val: string): Uint8Array {
  const table = new Table({
    id: makeVector(new BigInt64Array([1n])),
    val: vectorFromArray([val], new Utf8()),
  });
  return tableToIPC(table, "stream");
}

function makeBaseIpc(): CairnIpcClient {
  return {
    connectSqlite: vi.fn(async (req) => ({
      connectionId: "conn-1",
      profileId: req.profileId ?? "prof-1",
      engine: "sqlite" as const,
      environment: req.environment ?? "development",
      readOnly: req.readOnly ?? false,
      health: { ok: true, latency_ms: 2, server_version: "SQLite 3.49.0", detail: null },
    })),
    disconnectSource: vi.fn(async () => undefined),
    introspectSqlite: vi.fn(async () => ({ namespaces: [] })),
    introspectSchema: vi.fn(async () => ({ namespaces: [] })),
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

describe("sessionStore P0 Hardening & Multi-Tab Isolation", () => {
  it("executes pendingConfirmation.sql verbatim and clears pendingConfirmation on editor mutation", async () => {
    const ipc = makeBaseIpc();
    ipc.executeSql = vi.fn(async (req) => {
      if (!req.confirmedDangerous) {
        const err: IpcError = {
          code: "CONFIRMATION_REQUIRED",
          message: "Dangerous DROP requires confirmation",
        };
        throw err;
      }
      return {
        requestId: req.requestId ?? "req-2",
        result: {
          session_id: null,
          columns: [],
          total_rows: 0,
          rows_affected: 0,
          elapsed_ms: 1,
          is_result_set: false,
        },
      };
    });

    const store = createSessionStore(ipc);
    await store.getState().connect();

    // 1) Trigger CONFIRMATION_REQUIRED via out-of-editor executeSqlText while editor holds different SQL
    store.getState().setSql("SELECT 1;");
    const res = await store.getState().executeSqlText("DROP TABLE audited_target;");
    expect(res.needsConfirmation).toBe(true);
    expect(store.getState().pendingConfirmation?.sql).toBe("DROP TABLE audited_target;");

    // Confirming must execute pendingConfirmation.sql, NOT live editor "SELECT 1;"
    await store.getState().executeQuery(true);
    expect(ipc.executeSql).toHaveBeenLastCalledWith(
      expect.objectContaining({
        sql: "DROP TABLE audited_target;",
        confirmedDangerous: true,
      }),
    );

    // 2) Editing SQL via setSql immediately invalidates any open confirmation banner
    store.getState().setSql("DELETE FROM users;");
    await store.getState().executeQuery(false);
    expect(store.getState().pendingConfirmation).not.toBeNull();

    store.getState().setSql("DROP DATABASE prod;");
    expect(store.getState().pendingConfirmation).toBeNull();
  });

  it("drops stale out-of-order executeSql responses and closes leaked sessions", async () => {
    const ipc = makeBaseIpc();
    let resolveSlow!: (val: ExecuteSqlResponse) => void;
    let call = 0;

    ipc.executeSql = vi.fn(async (req): Promise<ExecuteSqlResponse> => {
      call += 1;
      if (call === 1) {
        return new Promise<ExecuteSqlResponse>((resolve) => {
          resolveSlow = resolve;
        });
      }
      return {
        requestId: req.requestId ?? "fast",
        result: {
          session_id: "sess-fast",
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
      makeArrowBytes(sid === "sess-fast" ? "FAST_WIN" : "SLOW_STALE"),
    );

    const store = createSessionStore(ipc);
    await store.getState().connect();

    store.getState().setSql("SELECT 'slow';");
    const slowPromise = store.getState().executeQuery(false);

    store.getState().setSql("SELECT 'fast';");
    await store.getState().executeQuery(false);
    expect(store.getState().pageData?.rows[0]?.[1]).toBe("FAST_WIN");

    // Now resolve the stale first query -> must NOT overwrite FAST_WIN and must close sess-slow!
    resolveSlow({
      requestId: "slow",
      result: {
        session_id: "sess-slow",
        columns: [
          { name: "id", data_type: "Int64", nullable: false },
          { name: "val", data_type: "Utf8", nullable: false },
        ],
        total_rows: 1,
        rows_affected: null,
        elapsed_ms: 999,
        is_result_set: true,
      },
    });
    await slowPromise;

    expect(store.getState().pageData?.rows[0]?.[1]).toBe("FAST_WIN");
    expect(ipc.closeResultSession).toHaveBeenCalledWith("sess-slow");
  });

  it("resets all TLS PEM/flag fields on selectProfile and hydrates cached schema", async () => {
    const ipc = makeBaseIpc();
    const cachedSchema: RelationalSchema = {
      namespaces: [
        {
          name: "public",
          tables: [
            {
              name: "cached_orders",
              kind: "table",
              columns: [
                { name: "id", data_type: "BIGINT", nullable: false, is_primary_key: true, default_expr: null },
              ],
              indexes: [],
            },
          ],
        },
      ],
    };
    ipc.getCachedSchema = vi.fn(async () => cachedSchema);

    const store = createSessionStore(ipc);
    store.getState().updateConnectionForm({
      tlsEnabled: true,
      tlsAcceptInvalidCerts: true,
      tlsCaCertPem: "-----BEGIN CERTIFICATE-----\nLEAKED_CA\n-----END CERTIFICATE-----",
      tlsClientCertPem: "LEAKED_CLIENT_CERT",
      tlsClientKeyPem: "LEAKED_CLIENT_KEY",
    });

    const profB: ConnectionConfig = {
      profile_id: "prof-b",
      name: "Plain Postgres",
      engine: "postgres",
      environment: "development",
      read_only: false,
      host: "db-b.internal",
      port: 5432,
      database: "dev",
      username: "dev",
      file_path: null,
      tls_enabled: false,
      ssh_enabled: false,
    };

    store.getState().selectProfile(profB);
    expect(store.getState().tlsEnabled).toBe(false);
    expect(store.getState().tlsAcceptInvalidCerts).toBe(false);
    expect(store.getState().tlsCaCertPem).toBe("");
    expect(store.getState().tlsClientCertPem).toBe("");
    expect(store.getState().tlsClientKeyPem).toBe("");

    await Promise.resolve();
    await Promise.resolve();
    expect(ipc.getCachedSchema).toHaveBeenCalledWith("prof-b");
    expect(store.getState().schema?.namespaces[0]?.tables[0]?.name).toBe("cached_orders");
  });

  it("enforces enterprise enforceReadOnlyProduction and syncs connected readOnly via IPC", async () => {
    const ipc = makeBaseIpc();
    ipc.getEffectiveSecurityPolicy = vi.fn(async () => ({
      airGapped: false,
      updaterEnabled: true,
      requireSignedVersion: true,
      enforceReadOnlyProduction: true,
      managedByEnterprisePolicy: true,
      telemetryEnabled: false,
    }));
    ipc.setConnectionReadOnly = vi.fn(async (_cid, ro) => ({ readOnly: ro }));

    const store = createSessionStore(ipc);
    await store.getState().loadAppSettings();

    // Switching to production forces readOnly=true and blocks unchecking it
    store.getState().setEnvironment("production");
    expect(store.getState().readOnly).toBe(true);
    store.getState().setReadOnly(false);
    expect(store.getState().readOnly).toBe(true);

    // On development, toggling connected Read-Only syncs both form and connection.readOnly
    store.getState().setEnvironment("development");
    store.getState().setReadOnly(false);
    await store.getState().connect();
    expect(store.getState().connection?.readOnly).toBe(false);

    await store.getState().toggleConnectedReadOnly(true);
    expect(ipc.setConnectionReadOnly).toHaveBeenCalledWith("conn-1", true);
    expect(store.getState().connection?.readOnly).toBe(true);
    expect(store.getState().readOnly).toBe(true);
  });

  it("resets KV SCAN cursor on pattern/delimiter change and merges batches in append mode", async () => {
    const ipc = makeBaseIpc();
    ipc.connectRedis = vi.fn(async () => ({
      connectionId: "conn-kv",
      engine: "redis" as const,
      environment: "development" as const,
      readOnly: false,
      health: { ok: true, latency_ms: 1, server_version: "Redis 7.4", detail: null },
    }));
    ipc.scanKvKeys = vi.fn(async (_cid, cursor) =>
      cursor === 0
        ? {
            page: {
              next_cursor: 12,
              keys: [{ key: "app:a", value_type: "string" as const, ttl_seconds: 30 }],
            },
            tree: [
              {
                segment: "app",
                full_prefix: "app",
                is_leaf_key: false,
                key_count: 1,
                children: [
                  { segment: "a", full_prefix: "app:a", is_leaf_key: true, key_count: 1, children: [] },
                ],
              },
            ],
          }
        : {
            page: {
              next_cursor: 0,
              keys: [{ key: "app:b", value_type: "hash" as const, ttl_seconds: null }],
            },
            tree: [],
          },
    );

    const store = createSessionStore(ipc);
    store.getState().setEngine("redis");
    await store.getState().connect();

    expect(store.getState().kvNextCursor).toBe(12);
    expect(store.getState().kvScanComplete).toBe(false);

    // Enable append mode and scan next batch -> both app:a and app:b exist in merged tree
    store.getState().setKvScanAppend(true);
    await store.getState().scanKvKeys(12);
    expect(store.getState().kvScanComplete).toBe(true);
    expect(Object.keys(store.getState().kvKeyMetadata).sort()).toEqual(["app:a", "app:b"]);
    expect(store.getState().kvTree[0]?.key_count).toBe(2);

    // Changing pattern resets cursor back to 0 and clears scanComplete
    store.getState().setKvPattern("session:*");
    expect(store.getState().kvNextCursor).toBe(0);
    expect(store.getState().kvScanComplete).toBe(false);
  });

  it("isolates SQL, staging buffer, and result sessions across multiple workspace tabs", async () => {
    const ipc = makeBaseIpc();
    useStagingStore.getState().clearAll();

    const store = createSessionStore(ipc);
    const tab1Id = store.getState().activeTabId;
    store.getState().setSql("SELECT * FROM users;");
    useStagingStore.getState().setTableName("users");
    useStagingStore.getState().stageCellEdit({
      rowKey: "1",
      pkColumn: "id",
      pkValue: "1",
      column: "name",
      originalValue: "Alice",
      nextValue: "Alicia",
    });

    const tab2Id = store.getState().addTab("relational", "Orders");
    expect(store.getState().tabs).toHaveLength(2);
    expect(store.getState().sql).toBe("");
    expect(useStagingStore.getState().pendingCount()).toBe(0);

    store.getState().setSql("SELECT * FROM orders;");

    // Switching back to tab 1 restores both SQL and staged cell edit
    store.getState().switchTab(tab1Id);
    expect(store.getState().sql).toBe("SELECT * FROM users;");
    expect(useStagingStore.getState().pendingCount()).toBe(1);
    expect(useStagingStore.getState().tableName).toBe("users");

    await store.getState().closeTab(tab2Id);
    expect(store.getState().tabs).toHaveLength(1);
    useStagingStore.getState().clearAll();
  });

  it("persists Dark/Light theme and updates document root classList", async () => {
    const ipc = makeBaseIpc();
    ipc.updateAppSettings = vi.fn(async () => undefined);
    const store = createSessionStore(ipc);

    await store.getState().setTheme("light");
    expect(store.getState().appSettings.theme).toBe("light");
    expect(document.documentElement.classList.contains("light")).toBe(true);
    expect(document.documentElement.classList.contains("dark")).toBe(false);
    expect(ipc.updateAppSettings).toHaveBeenCalledWith(expect.objectContaining({ theme: "light" }));

    await store.getState().setTheme("dark");
    expect(document.documentElement.classList.contains("dark")).toBe(true);
  });

  it("switches across multi-statement results[] and invokes streaming export with resultId", async () => {
    const ipc = makeBaseIpc();
    ipc.executeSql = vi.fn(async (req) => ({
      requestId: req.requestId ?? "req-multi",
      result: {
        session_id: "sess-stmt-2",
        columns: [
          { name: "id", data_type: "Int64", nullable: false },
          { name: "val", data_type: "Utf8", nullable: false },
        ],
        total_rows: 1,
        rows_affected: null,
        elapsed_ms: 3,
        is_result_set: true,
      },
      results: [
        {
          statementIndex: 0,
          sqlPreview: "SELECT 1, 'first'",
          resultId: "sess-stmt-1",
          columns: [
            { name: "id", data_type: "Int64", nullable: false },
            { name: "val", data_type: "Utf8", nullable: false },
          ],
          totalRows: 1,
          rowsAffected: null,
          elapsedMs: 1,
          isResultSet: true,
        },
        {
          statementIndex: 1,
          sqlPreview: "SELECT 1, 'second'",
          resultId: "sess-stmt-2",
          columns: [
            { name: "id", data_type: "Int64", nullable: false },
            { name: "val", data_type: "Utf8", nullable: false },
          ],
          totalRows: 1,
          rowsAffected: null,
          elapsedMs: 2,
          isResultSet: true,
        },
      ],
    }));
    ipc.fetchArrowPage = vi.fn(async (sid) =>
      makeArrowBytes(sid === "sess-stmt-1" ? "FIRST_STMT" : "SECOND_STMT"),
    );
    ipc.exportResultSession = vi.fn(async () => ({
      content: "id,val\n1,FIRST_STMT",
      rowsExported: 1,
      bytesWritten: 19,
    }));

    const store = createSessionStore(ipc);
    await store.getState().connect();
    store.getState().setSql("SELECT 1, 'first'; SELECT 1, 'second';");
    await store.getState().executeQuery(false);

    expect(store.getState().resultSets).toHaveLength(2);
    expect(store.getState().pageData?.rows[0]?.[1]).toBe("SECOND_STMT");

    await store.getState().selectResultSet(0);
    expect(store.getState().activeResultIndex).toBe(0);
    expect(store.getState().pageData?.rows[0]?.[1]).toBe("FIRST_STMT");

    await store.getState().exportCurrentResult("csv", "all", { csvFormulaGuard: true });
    expect(ipc.exportResultSession).toHaveBeenCalledWith(
      expect.objectContaining({
        resultId: "sess-stmt-1",
        format: "csv",
        csvFormulaGuard: true,
      }),
    );

    await store.getState().disconnect();
    expect(ipc.closeResultSession).toHaveBeenCalledWith("sess-stmt-1");
    expect(ipc.closeResultSession).toHaveBeenCalledWith("sess-stmt-2");
  });
});
