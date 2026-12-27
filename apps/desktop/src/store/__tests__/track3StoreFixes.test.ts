import { tableFromArrays, tableToIPC } from "apache-arrow";
import { beforeEach, describe, expect, it, vi } from "vitest";

import type { CairnIpcClient, ConnectResponse } from "../../ipc/tauriClient";
import { createSessionStore } from "../sessionStore";
import { useStagingStore } from "../stagingStore";

function makeArrowBytes(values: string[]): Uint8Array {
  const tbl = tableFromArrays({ label: values });
  return tableToIPC(tbl, "stream");
}

function makeBaseIpc(overrides: Partial<CairnIpcClient> = {}): CairnIpcClient {
  const defaultResp = (engine: ConnectResponse["engine"]): ConnectResponse => ({
    connectionId: `conn-${engine}`,
    engine,
    environment: "development",
    readOnly: false,
    health: { ok: true, latency_ms: 2, server_version: "1.0", detail: null },
  });

  return {
    connectSqlite: vi.fn(async () => defaultResp("sqlite")),
    connectMongodb: vi.fn(async () => defaultResp("mongo_db")),
    disconnectSource: vi.fn(async () => undefined),
    introspectSqlite: vi.fn(async () => ({ namespaces: [] })),
    introspectSchema: vi.fn(async () => ({ namespaces: [] })),
    executeSql: vi.fn(async () => ({
      requestId: "req-1",
      result: {
        session_id: null,
        columns: [],
        total_rows: 0,
        rows_affected: 0,
        elapsed_ms: 1,
        is_result_set: false,
      },
    })),
    fetchArrowPage: vi.fn(async () => makeArrowBytes(["row-a"])),
    cancelQuery: vi.fn(async () => undefined),
    closeResultSession: vi.fn(async () => undefined),
    closeNdjsonSession: vi.fn(async () => undefined),
    listProfiles: vi.fn(async () => []),
    saveProfile: vi.fn(async () => undefined),
    ...overrides,
  };
}

describe("Track 3 Store Regression Tests (H2, selectResultSet, Document Session Leak, Workspace Guard)", () => {
  beforeEach(() => {
    window.localStorage.clear();
    useStagingStore.getState().clearAll();
    useStagingStore.getState().setTableName("untitled_table");
  });

  it("H2: executing SELECT 'FROM customers' AS note does NOT clear staged edits on current table", async () => {
    const ipc = makeBaseIpc({
      executeSql: vi.fn(async () => ({
        requestId: "req-h2",
        result: {
          session_id: "sess-h2",
          columns: [{ name: "note", data_type: "Utf8", nullable: false }],
          total_rows: 1,
          rows_affected: null,
          elapsed_ms: 2,
          is_result_set: true,
        },
      })),
      fetchArrowPage: vi.fn(async () => makeArrowBytes(["FROM customers"])),
    });

    const store = createSessionStore(ipc);
    await store.getState().connect();

    useStagingStore.getState().setTableName("orders");
    useStagingStore.getState().stageRowInsert({ id: "42", total: "100" });
    expect(useStagingStore.getState().pendingCount()).toBe(1);

    await store.getState().executeSqlText("SELECT 'FROM customers' AS note;");
    expect(useStagingStore.getState().tableName).toBe("orders");
    expect(useStagingStore.getState().pendingCount()).toBe(1);
  });

  it("selectResultSet clears stale pageData when Arrow page fetch fails", async () => {
    let failSecond = false;
    const ipc = makeBaseIpc({
      executeSql: vi.fn(async () => ({
        requestId: "req-multi",
        result: {
          session_id: "sess-1",
          columns: [{ name: "label", data_type: "Utf8", nullable: false }],
          total_rows: 1,
          rows_affected: null,
          elapsed_ms: 1,
          is_result_set: true,
        },
        results: [
          {
            statementIndex: 0,
            sqlPreview: "SELECT 'first'",
            resultId: "sess-1",
            columns: [{ name: "label", data_type: "Utf8", nullable: false }],
            totalRows: 1,
            rowsAffected: null,
            elapsedMs: 1,
            isResultSet: true,
          },
          {
            statementIndex: 1,
            sqlPreview: "SELECT 'second'",
            resultId: "sess-2",
            columns: [{ name: "label", data_type: "Utf8", nullable: false }],
            totalRows: 1,
            rowsAffected: null,
            elapsedMs: 1,
            isResultSet: true,
          },
        ],
      })),
      fetchArrowPage: vi.fn(async (sessionId) => {
        if (sessionId === "sess-2" && failSecond) {
          throw new Error("Arrow spill session expired");
        }
        return makeArrowBytes([sessionId === "sess-1" ? "first-row" : "second-row"]);
      }),
    });

    const store = createSessionStore(ipc);
    await store.getState().connect();
    await store.getState().executeSqlText("SELECT 'first'; SELECT 'second';");
    // Primary result is index 1 (sess-2); switch to index 0 (sess-1) first
    await store.getState().selectResultSet(0);
    expect(store.getState().pageData?.rows[0]?.[0]).toBe("first-row");

    // Now make sess-2 Arrow fetch fail and switch to index 1
    failSecond = true;
    await store.getState().selectResultSet(1);
    expect(store.getState().pageData).toBeNull();
    expect(store.getState().errorMessage).toContain("Arrow spill session expired");
  });

  it("closes superseded and failed NDJSON sessions in executeDocumentFind and executeDocumentAggregate", async () => {
    let resolveFirstFindPage!: (docs: Record<string, unknown>[]) => void;
    let findCall = 0;
    const closeNdjsonSession = vi.fn(async () => undefined);

    const ipc = makeBaseIpc({
      closeNdjsonSession,
      executeDocumentFind: vi.fn(async () => {
        findCall += 1;
        return {
          sessionId: `ndjson-find-${findCall}`,
          totalItems: 1,
          elapsedMs: 3,
        };
      }),
      executeDocumentAggregate: vi.fn(async () => ({
        sessionId: "ndjson-agg-fail",
        totalItems: 1,
        elapsedMs: 4,
      })),
      fetchNdjsonPage: vi.fn(async (sid) => {
        if (sid === "ndjson-find-1") {
          return new Promise<Record<string, unknown>[]>((resolve) => {
            resolveFirstFindPage = resolve;
          });
        }
        if (sid === "ndjson-find-3" || sid === "ndjson-agg-fail") {
          throw new Error("corrupt ndjson page");
        }
        return [{ _id: "ok-2" }];
      }),
    });

    const store = createSessionStore(ipc);
    store.getState().setEngine("mongo_db");
    await store.getState().connect();
    store.getState().setDocDatabase("shop");
    store.getState().setDocCollection("orders");

    // 1. Concurrent superseding find during fetchNdjsonPage -> ndjson-find-1 MUST be closed!
    const p1 = store.getState().executeDocumentFind();
    await Promise.resolve();
    await Promise.resolve();
    const p2 = store.getState().executeDocumentFind();
    await p2;
    resolveFirstFindPage([{ _id: "stale-1" }]);
    await p1;

    expect(closeNdjsonSession).toHaveBeenCalledWith("ndjson-find-1");
    expect(store.getState().docSessionId).toBe("ndjson-find-2");

    // 2. fetchNdjsonPage rejection in find -> ndjson-find-3 MUST be closed!
    await store.getState().executeDocumentFind();
    expect(closeNdjsonSession).toHaveBeenCalledWith("ndjson-find-3");
    expect(store.getState().errorMessage).toContain("corrupt ndjson page");

    // 3. fetchNdjsonPage rejection in aggregate -> ndjson-agg-fail MUST be closed!
    await store.getState().executeDocumentAggregate();
    expect(closeNdjsonSession).toHaveBeenCalledWith("ndjson-agg-fail");
  });

  it("guards restoreSavedWorkspace when there are unsaved SQL changes or pending staging edits", () => {
    const ipc = makeBaseIpc();
    const store = createSessionStore(ipc);

    store.getState().renameTab(store.getState().activeTabId, "Saved Tab");
    store.getState().setSql("SELECT 1;");
    const snap = store.getState().saveCurrentWorkspace("Baseline");
    expect(snap).not.toBeNull();
    expect(store.getState().hasUnsavedWorkspaceChanges()).toBe(false);

    // 1. Unsaved SQL modification blocks unconfirmed restore
    store.getState().setSql("SELECT * FROM important_unsaved_work;");
    expect(store.getState().hasUnsavedWorkspaceChanges()).toBe(true);
    expect(store.getState().restoreSavedWorkspace(snap!.id)).toBe(false);
    expect(store.getState().sql).toBe("SELECT * FROM important_unsaved_work;");

    // Explicit confirmed restore succeeds
    expect(store.getState().restoreSavedWorkspace(snap!.id, { confirmed: true })).toBe(true);
    expect(store.getState().sql).toBe("SELECT 1;");
    expect(store.getState().hasUnsavedWorkspaceChanges()).toBe(false);

    // 2. Pending staging edits also block unconfirmed restore
    useStagingStore.getState().setTableName("orders");
    useStagingStore.getState().stageRowInsert({ id: "7", status: "draft" });
    expect(store.getState().hasUnsavedWorkspaceChanges()).toBe(true);
    expect(store.getState().restoreSavedWorkspace(snap!.id)).toBe(false);
    expect(useStagingStore.getState().pendingCount()).toBe(1);

    // Confirmed restore clears/replaces staging with restored tab's clean staging
    expect(store.getState().restoreSavedWorkspace(snap!.id, { confirmed: true })).toBe(true);
    expect(useStagingStore.getState().pendingCount()).toBe(0);
  });
});
