import { Table, Utf8, makeVector, tableToIPC, vectorFromArray } from "apache-arrow";
import { describe, expect, it, vi } from "vitest";

import type { CairnIpcClient, ConnectSqliteRequest, IpcError } from "../../ipc/client";
import { createSessionStore } from "../sessionStore";

function makeSampleArrowBytes(startId: bigint, label: string): Uint8Array {
  const table = new Table({
    id: makeVector(new BigInt64Array([startId])),
    name: vectorFromArray([label], new Utf8()),
  });
  return tableToIPC(table, "stream");
}

function makeMockIpc(): CairnIpcClient {
  return {
    connectSqlite: vi.fn(async (req: ConnectSqliteRequest) => ({
      connectionId: "conn-1",
      engine: "sqlite" as const,
      environment: req.environment ?? "development",
      readOnly: req.readOnly ?? false,
      health: {
        ok: true,
        latency_ms: 1,
        server_version: "SQLite 3.49.0",
        detail: "read-write",
      },
    })),
    disconnectSource: vi.fn(async () => undefined),
    introspectSqlite: vi.fn(async () => ({
      namespaces: [
        {
          name: "main",
          tables: [
            {
              name: "users",
              kind: "table",
              columns: [
                {
                  name: "id",
                  data_type: "INTEGER",
                  nullable: false,
                  is_primary_key: true,
                  default_expr: null,
                },
              ],
              indexes: [],
            },
          ],
        },
      ],
    })),
    executeSql: vi.fn(async (req) => ({
      requestId: req.requestId ?? "req-1",
      result: {
        session_id: "sess-1",
        columns: [
          { name: "id", data_type: "Int64", nullable: false },
          { name: "name", data_type: "Utf8", nullable: false },
        ],
        total_rows: 250,
        rows_affected: null,
        elapsed_ms: 3,
        is_result_set: true,
      },
    })),
    fetchArrowPage: vi.fn(async (_sessionId, offset) =>
      makeSampleArrowBytes(BigInt(offset + 1), `row-${offset + 1}`),
    ),
    cancelQuery: vi.fn(async () => undefined),
    closeResultSession: vi.fn(async () => undefined),
  };
}

describe("sessionStore", () => {
  it("connects, introspects schema, executes SQL, fetches Arrow pages, and cleans up on disconnect", async () => {
    const ipc = makeMockIpc();
    const store = createSessionStore(ipc);

    await store.getState().connect();
    expect(store.getState().connection?.connectionId).toBe("conn-1");
    expect(store.getState().schema?.namespaces[0]?.tables[0]?.name).toBe("users");

    store.getState().setSql("SELECT id, name FROM users");
    await store.getState().executeQuery(false);

    expect(store.getState().resultMeta?.session_id).toBe("sess-1");
    expect(store.getState().pageData?.rows).toEqual([["1", "row-1"]]);

    await store.getState().loadPage(200);
    expect(store.getState().pageOffset).toBe(200);
    expect(store.getState().pageData?.rows).toEqual([["201", "row-201"]]);

    await store.getState().disconnect();
    expect(ipc.closeResultSession).toHaveBeenCalledWith("sess-1");
    expect(ipc.disconnectSource).toHaveBeenCalledWith("conn-1");
    expect(store.getState().connection).toBeNull();
  });

  it("handles CONFIRMATION_REQUIRED and retries with confirmedDangerous=true", async () => {
    const ipc = makeMockIpc();
    let callCount = 0;
    ipc.executeSql = vi.fn(async (req) => {
      callCount += 1;
      if (callCount === 1 && !req.confirmedDangerous) {
        const err: IpcError = {
          code: "CONFIRMATION_REQUIRED",
          message: "Destructive DDL requires explicit confirmation",
        };
        throw err;
      }
      return {
        requestId: req.requestId ?? "req-confirm",
        result: {
          session_id: null,
          columns: [],
          total_rows: 0,
          rows_affected: 0,
          elapsed_ms: 2,
          is_result_set: false,
        },
      };
    });

    const store = createSessionStore(ipc);
    await store.getState().connect();
    store.getState().setSql("DROP TABLE legacy");

    await store.getState().executeQuery(false);
    expect(store.getState().pendingConfirmation?.reason).toContain("confirmation");
    expect(store.getState().errorMessage).toBeNull();

    await store.getState().executeQuery(true);
    expect(store.getState().pendingConfirmation).toBeNull();
    expect(store.getState().resultMeta?.is_result_set).toBe(false);
  });
});
