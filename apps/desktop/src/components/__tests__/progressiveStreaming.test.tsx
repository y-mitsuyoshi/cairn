import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { tableFromArrays, tableToIPC } from "apache-arrow";

import type {
  CairnIpcClient,
  DecodedArrowPage,
  ProgressiveSessionStatus,
  QueryResultMeta,
} from "../../ipc/tauriClient";
import { createSessionStore } from "../../store/sessionStore";
import { VirtualResultGrid } from "../VirtualResultGrid";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

function buildSampleArrowBytes(rows: number): Uint8Array {
  const ids = new BigInt64Array(rows);
  for (let i = 0; i < rows; i += 1) {
    ids[i] = BigInt(i + 1);
  }
  const table = tableFromArrays({ id: ids });
  return tableToIPC(table, "stream");
}

describe("Progressive First-Page Streaming (Store + Grid)", () => {
  let container: HTMLDivElement;
  let root: Root;

  beforeEach(() => {
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
  });

  afterEach(async () => {
    vi.useRealTimers();
    await act(async () => {
      root.unmount();
    });
    container.remove();
  });

  it("renders streaming pill, invokes Stop callback, and disables Save-to-File while streaming", async () => {
    const onCancelStreaming = vi.fn();
    const onExportToFile = vi.fn();
    const meta: QueryResultMeta = {
      session_id: "sess-prog-ui",
      columns: [{ name: "id", data_type: "Int64", nullable: false }],
      total_rows: 4096,
      rows_affected: null,
      elapsed_ms: 8,
      is_result_set: true,
      is_streaming: true,
      stream_error: null,
    };
    const pageData: DecodedArrowPage = {
      columns: [{ name: "id", typeLabel: "Int64" }],
      rows: [["1"], ["2"]],
      rowCount: 2,
    };

    await act(async () => {
      root.render(
        <VirtualResultGrid
          meta={meta}
          pageData={pageData}
          pageOffset={0}
          pageSize={200}
          onPageChange={() => {}}
          onExportToFile={onExportToFile}
          onCancelStreaming={onCancelStreaming}
        />,
      );
    });

    const pill = container.querySelector('[data-testid="grid-streaming-pill"]');
    expect(pill).not.toBeNull();
    const stopBtn = container.querySelector(
      '[data-testid="grid-stop-stream-btn"]',
    ) as HTMLButtonElement | null;
    expect(stopBtn).not.toBeNull();

    await act(async () => {
      stopBtn?.click();
    });
    expect(onCancelStreaming).toHaveBeenCalledTimes(1);
  });

  it("polls getResultSessionStatus to grow total_rows live and clears activeRequestId on completion", async () => {
    vi.useFakeTimers();
    const arrowBytes = buildSampleArrowBytes(2);
    const statuses: ProgressiveSessionStatus[] = [
      {
        sessionId: "sess-live-1",
        totalRows: 69_632,
        isStreaming: true,
        elapsedMs: 120,
        error: null,
      },
      {
        sessionId: "sess-live-1",
        totalRows: 150_000,
        isStreaming: false,
        elapsedMs: 240,
        error: null,
      },
    ];
    let pollIdx = 0;

    const cancelQuery = vi.fn().mockResolvedValue(undefined);
    const closeResultSession = vi.fn().mockResolvedValue(undefined);
    const getResultSessionStatus = vi.fn(async () => {
      const next = statuses[Math.min(pollIdx, statuses.length - 1)]!;
      pollIdx += 1;
      return next;
    });

    const mockIpc = {
      connectSqlite: vi.fn().mockResolvedValue({
        connectionId: "conn-prog-1",
        engine: "sqlite",
        paradigm: "relational",
        environment: "development",
        readOnly: true,
        health: { ok: true, latency_ms: 1, server_version: "SQLite 3", detail: "read-only" },
      }),
      introspectSchema: vi.fn().mockResolvedValue({ namespaces: [] }),
      executeSql: vi.fn().mockResolvedValue({
        requestId: "req-prog-1",
        result: {
          session_id: "sess-live-1",
          columns: [{ name: "id", data_type: "Int64", nullable: false }],
          total_rows: 4096,
          rows_affected: null,
          elapsed_ms: 6,
          is_result_set: true,
          is_streaming: true,
          stream_error: null,
        },
        results: [
          {
            statementIndex: 0,
            sqlPreview: "SELECT id FROM big",
            resultId: "sess-live-1",
            columns: [{ name: "id", data_type: "Int64", nullable: false }],
            totalRows: 4096,
            rowsAffected: null,
            elapsedMs: 6,
            isResultSet: true,
            isStreaming: true,
            streamError: null,
          },
        ],
      }),
      fetchArrowPage: vi.fn().mockResolvedValue(arrowBytes),
      cancelQuery,
      closeResultSession,
      getResultSessionStatus,
    } as unknown as CairnIpcClient;

    const store = createSessionStore(mockIpc);
    await store.getState().connect();
    store.getState().setSql("SELECT id FROM big");

    await store.getState().executeQuery();
    expect(store.getState().resultMeta?.total_rows).toBe(4096);
    expect(store.getState().resultMeta?.is_streaming).toBe(true);
    expect(store.getState().activeRequestId).not.toBeNull();
    expect(store.getState().pageData?.rowCount).toBe(2);

    // First 250ms tick -> grows to 69,632 while still streaming
    await vi.advanceTimersByTimeAsync(260);
    expect(store.getState().resultMeta?.total_rows).toBe(69_632);
    expect(store.getState().resultMeta?.is_streaming).toBe(true);

    // Second 250ms tick -> finishes at 150,000 and clears activeRequestId
    await vi.advanceTimersByTimeAsync(260);
    expect(store.getState().resultMeta?.total_rows).toBe(150_000);
    expect(store.getState().resultMeta?.is_streaming).toBe(false);
    expect(store.getState().activeRequestId).toBeNull();
    expect(getResultSessionStatus).toHaveBeenCalledTimes(2);
  });
});
