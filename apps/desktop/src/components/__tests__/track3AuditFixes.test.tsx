import { tableFromArrays, tableToIPC } from "apache-arrow";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";

import { App } from "../../App";
import { preloadAllLocales, useI18nStore } from "../../i18n";
import type {
  CairnIpcClient,
  ConnectResponse,
  DecodedArrowColumn,
  DecodedArrowPage,
  QueryResultMeta,
} from "../../ipc/tauriClient";
import { createSessionStore } from "../../store/sessionStore";
import { useStagingStore } from "../../store/stagingStore";
import { useToastStore } from "../../store/toastStore";
import { CommandPalette } from "../palette/CommandPalette";
import { RecordInspectorDrawer } from "../results/RecordInspectorDrawer";
import { ResultChartView } from "../results/ResultChartView";
import { ModalShell } from "../ui/ModalShell";
import { PopoverMenu } from "../ui/PopoverMenu";
import { ToastContainer } from "../ui/ToastContainer";
import { UpdateBanner } from "../UpdateBanner";
import { VirtualResultGrid } from "../VirtualResultGrid";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

function setInputValue(el: HTMLInputElement, value: string): void {
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set;
  setter?.call(el, value);
  el.dispatchEvent(new Event("input", { bubbles: true }));
  el.dispatchEvent(new Event("change", { bubbles: true }));
}

function makeArrowBytes(rows: Array<{ id: number; name: string }>): Uint8Array {
  const tbl = tableFromArrays({
    id: new Int32Array(rows.map((r) => r.id)),
    name: rows.map((r) => r.name),
  });
  return tableToIPC(tbl, "stream");
}

function makeMeta(
  sessionId: string,
  totalRows: number,
  elapsedMs = 5,
  isStreaming = false,
): QueryResultMeta {
  return {
    session_id: sessionId,
    columns: [
      { name: "id", data_type: "Int64", nullable: false },
      { name: "name", data_type: "Utf8", nullable: true },
    ],
    total_rows: totalRows,
    rows_affected: null,
    elapsed_ms: elapsedMs,
    is_result_set: true,
    is_streaming: isStreaming,
  };
}

function makePage(rows: (string | null)[][], cols?: DecodedArrowColumn[]): DecodedArrowPage {
  return {
    columns: cols ?? [
      { name: "id", typeLabel: "Int64" },
      { name: "name", typeLabel: "Utf8" },
    ],
    rows,
    rowCount: rows.length,
  };
}

describe("Track 3 Frontend UI/UX & Race Condition Regressions", () => {
  let container: HTMLDivElement;
  let root: Root;
  let originalClipboard: PropertyDescriptor | undefined;

  beforeAll(async () => {
    await preloadAllLocales();
    await Promise.all([
      import("../SqlEditor"),
      import("../VirtualResultGrid"),
      import("../editor/InlineAiBar"),
      import("../modals/TableDdlModal"),
    ]);
  });

  beforeEach(() => {
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
    originalClipboard = Object.getOwnPropertyDescriptor(navigator, "clipboard");
    useStagingStore.getState().clearAll();
    useStagingStore.getState().setTableName("orders");
    useToastStore.setState({ toasts: [] });
  });

  afterEach(async () => {
    await act(async () => {
      root.unmount();
    });
    container.remove();
    if (originalClipboard) {
      Object.defineProperty(navigator, "clipboard", originalClipboard);
    } else {
      Reflect.deleteProperty(navigator, "clipboard");
    }
    await useI18nStore.getState().setLocale("en");
  });

  it("H3: typing in Grid target table input preserves staged edits and commits on Enter/blur", async () => {
    useStagingStore.getState().setTableName("orders");
    useStagingStore.getState().stageRowInsert({ id: "99", name: "New Order" });
    expect(useStagingStore.getState().pendingCount()).toBe(1);

    await act(async () => {
      root.render(
        <VirtualResultGrid
          meta={makeMeta("sess-h3", 2)}
          pageData={makePage([
            ["1", "Alpha"],
            ["2", "Beta"],
          ])}
          pageOffset={0}
          pageSize={100}
          onPageChange={() => undefined}
        />,
      );
    });

    const input = container.querySelector<HTMLInputElement>(
      'input[aria-label="Grid target table"]',
    )!;
    expect(input.value).toBe("orders");

    // Typing intermediate characters must NOT clear staged edits or mutate stagingStore yet
    await act(async () => {
      setInputValue(input, "public.orders");
    });
    expect(useStagingStore.getState().tableName).toBe("orders");
    expect(useStagingStore.getState().pendingCount()).toBe(1);

    // Committing with Enter renames target table while preserving all staged edits
    await act(async () => {
      input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    });
    expect(useStagingStore.getState().tableName).toBe("public.orders");
    expect(useStagingStore.getState().pendingCount()).toBe(1);
  });

  it("H4 + Medium: streaming updates keep scroll/selection/inspector intact, while new resultId resets filter/sort even with identical columns", async () => {
    const page1 = makePage([
      ["1", "Alpha"],
      ["2", "Beta"],
      ["3", "Gamma"],
    ]);

    await act(async () => {
      root.render(
        <VirtualResultGrid
          meta={makeMeta("sess-stream-1", 100, 10, true)}
          resultId="sess-stream-1"
          pageData={page1}
          pageOffset={0}
          pageSize={100}
          onPageChange={() => undefined}
        />,
      );
    });

    const gridEl = container.querySelector<HTMLDivElement>('[role="grid"]')!;
    gridEl.scrollTop = 120;

    // Select cell (row 0, col 1) and open Record Inspector drawer
    const cell = container.querySelector<HTMLElement>(
      '[role="gridcell"][data-row-idx="0"][data-col-idx="1"]',
    )!;
    await act(async () => {
      cell.click();
    });
    await act(async () => {
      container.querySelector<HTMLButtonElement>('[data-testid="grid-record-inspector-btn"]')!.click();
    });
    expect(container.querySelector('[data-testid="record-inspector-drawer"]')).not.toBeNull();

    // Simulate 250ms streaming poll updating total_rows & elapsed_ms on the SAME resultId
    // Scroll position, cell selection, and Record Inspector drawer MUST stay 100% intact!
    await act(async () => {
      root.render(
        <VirtualResultGrid
          meta={makeMeta("sess-stream-1", 2500, 260, true)}
          resultId="sess-stream-1"
          pageData={page1}
          pageOffset={0}
          pageSize={100}
          onPageChange={() => undefined}
        />,
      );
    });
    expect(gridEl.scrollTop).toBe(120);
    expect(container.querySelector('[data-testid="record-inspector-drawer"]')).not.toBeNull();

    // Apply quick filter + sort on sess-stream-1
    const filterInput = container.querySelector<HTMLInputElement>(
      'input[aria-label="Filter grid rows"]',
    )!;
    await act(async () => {
      setInputValue(filterInput, "Alpha");
    });
    expect(filterInput.value).toBe("Alpha");
    const nameHeaderBtn = Array.from(container.querySelectorAll('[role="columnheader"] button')).find(
      (b) => b.textContent?.includes("name"),
    ) as HTMLButtonElement;
    await act(async () => {
      nameHeaderBtn.click();
    });
    expect(container.textContent).toContain("▲");

    // Another streaming poll on the SAME resultId keeps quickFilter & sort intact
    await act(async () => {
      root.render(
        <VirtualResultGrid
          meta={makeMeta("sess-stream-1", 5000, 510, false)}
          resultId="sess-stream-1"
          pageData={page1}
          pageOffset={0}
          pageSize={100}
          onPageChange={() => undefined}
        />,
      );
    });
    expect(filterInput.value).toBe("Alpha");
    expect(container.textContent).toContain("▲");

    // Now a NEW resultId arrives with IDENTICAL column names/types -> MUST reset filter, sort, selection, scroll!
    await act(async () => {
      root.render(
        <VirtualResultGrid
          meta={makeMeta("sess-stream-2", 2, 4, false)}
          resultId="sess-stream-2"
          pageData={makePage([
            ["10", "Delta"],
            ["20", "Epsilon"],
          ])}
          pageOffset={0}
          pageSize={100}
          onPageChange={() => undefined}
        />,
      );
    });
    expect(gridEl.scrollTop).toBe(0);
    expect(container.querySelector('[data-testid="record-inspector-drawer"]')).toBeNull();
    expect(filterInput.value).toBe("");
    expect(container.textContent).not.toContain("▲");
  });

  it("shows page-local scope count and badge when filtering/sorting paged multi-page results", async () => {
    await act(async () => {
      root.render(
        <VirtualResultGrid
          meta={makeMeta("sess-paged", 1000)}
          pageData={makePage([
            ["1", "Alpha"],
            ["2", "Beta"],
            ["3", "Gamma"],
          ])}
          pageOffset={0}
          pageSize={200}
          onPageChange={() => undefined}
        />,
      );
    });

    expect(container.querySelector('[data-testid="grid-page-local-scope-badge"]')).toBeNull();

    const filterInput = container.querySelector<HTMLInputElement>(
      'input[aria-label="Filter grid rows"]',
    )!;
    await act(async () => {
      setInputValue(filterInput, "Beta");
    });

    const summary = container.querySelector('[data-testid="grid-row-summary"]')?.textContent ?? "";
    expect(summary).toContain("1 of 3 loaded (1,000 total)");
    expect(container.querySelector('[data-testid="grid-page-local-scope-badge"]')?.textContent).toBe(
      "Page only",
    );
  });

  it("UpdateBanner dismisses cleanly during downloading, verifying, and ready states", async () => {
    const onDismiss = vi.fn();
    const status = {
      allowed: true,
      airGapped: false,
      updateAvailable: true,
      currentVersion: "0.1.0",
      latestVersion: "0.2.0",
      canAutoInstall: true,
      reason: "Update available",
      managedByEnterprisePolicy: false,
      requireSignedVersion: true,
    };

    for (const installState of ["downloading", "verifying", "ready"] as const) {
      onDismiss.mockClear();
      await act(async () => {
        root.render(
          <UpdateBanner
            airGapped={false}
            updateStatus={status}
            dismissed={false}
            installState={installState}
            progress={{ downloadedBytes: 50, totalBytes: 100, percent: 50, stage: installState }}
            onInstall={() => undefined}
            onRelaunch={() => undefined}
            onDismiss={onDismiss}
            onSkipVersion={() => undefined}
          />,
        );
      });

      const closeBtn = container.querySelector<HTMLButtonElement>('button[aria-label="Close"]')!;
      expect(closeBtn).not.toBeNull();
      await act(async () => {
        closeBtn.click();
      });
      expect(onDismiss).toHaveBeenCalledTimes(1);

      // Re-rendering with dismissed=true MUST unmount banner even while downloading/verifying/ready!
      await act(async () => {
        root.render(
          <UpdateBanner
            airGapped={false}
            updateStatus={status}
            dismissed={true}
            installState={installState}
            progress={{ downloadedBytes: 50, totalBytes: 100, percent: 50, stage: installState }}
            onInstall={() => undefined}
            onRelaunch={() => undefined}
            onDismiss={onDismiss}
            onSkipVersion={() => undefined}
          />,
        );
      });
      expect(container.querySelector("aside")).toBeNull();
    }
  });

  it("focuses row 0 / col 0 on unselected grid ArrowDown and ArrowRight (never skipping to row 1 / col 1)", async () => {
    await act(async () => {
      root.render(
        <VirtualResultGrid
          meta={makeMeta("sess-nav", 3)}
          pageData={makePage([
            ["1", "Alpha"],
            ["2", "Beta"],
            ["3", "Gamma"],
          ])}
          pageOffset={0}
          pageSize={100}
          onPageChange={() => undefined}
        />,
      );
    });

    const gridEl = container.querySelector<HTMLDivElement>('[role="grid"]')!;
    await act(async () => {
      gridEl.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true }));
    });
    expect(container.querySelector('[aria-label="Cell Inspector"]')?.textContent).toContain("id");
    expect(container.querySelector('[aria-label="Cell Inspector"]')?.textContent).toContain("1");
    expect(
      container
        .querySelector('[role="gridcell"][data-row-idx="0"][data-col-idx="0"]')
        ?.className,
    ).toContain("ring-");

    // Clear selection with Escape, then test ArrowRight -> also lands on row 0 / col 0
    await act(async () => {
      gridEl.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    });
    expect(container.querySelector('[aria-label="Cell Inspector"]')).toBeNull();

    await act(async () => {
      gridEl.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true }));
    });
    expect(
      container
        .querySelector('[role="gridcell"][data-row-idx="0"][data-col-idx="0"]')
        ?.className,
    ).toContain("ring-");
  });

  it("handles clipboard rejection cleanly (error toast, never Copied) and disambiguates duplicate JSON columns", async () => {
    const rejectClipboard = vi.fn().mockRejectedValue(new Error("Clipboard permission denied"));
    Object.defineProperty(navigator, "clipboard", {
      value: { writeText: rejectClipboard },
      configurable: true,
    });

    const dupCols: DecodedArrowColumn[] = [
      { name: "id", typeLabel: "Int64" },
      { name: "id", typeLabel: "Int64" },
      { name: "name", typeLabel: "Utf8" },
    ];

    await act(async () => {
      root.render(
        <VirtualResultGrid
          meta={makeMeta("sess-dup", 1)}
          pageData={makePage([["1", "10", "Alice"]], dupCols)}
          pageOffset={0}
          pageSize={100}
          onPageChange={() => undefined}
        />,
      );
    });

    // Select first cell, click Copy Row -> clipboard rejects -> error toast, NO Copied toast!
    await act(async () => {
      container
        .querySelector<HTMLElement>('[role="gridcell"][data-row-idx="0"][data-col-idx="0"]')!
        .click();
    });
    const copyRowBtn = Array.from(container.querySelectorAll("button")).find(
      (b) => b.textContent?.trim() === "Copy Row",
    )!;
    await act(async () => {
      copyRowBtn.click();
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(useToastStore.getState().toasts.some((t) => t.kind === "error")).toBe(true);
    expect(
      useToastStore.getState().toasts.some((t) => t.message.toLowerCase().includes("copied")),
    ).toBe(false);

    // Now clipboard succeeds -> verify disambiguated JSON keys id & id_2 AND Copied toast!
    useToastStore.setState({ toasts: [] });
    const resolveClipboard = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      value: { writeText: resolveClipboard },
      configurable: true,
    });

    await act(async () => {
      copyRowBtn.click();
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(resolveClipboard).toHaveBeenCalledTimes(1);
    const parsedGridJson = JSON.parse(resolveClipboard.mock.calls[0]![0] as string) as Record<
      string,
      string | null
    >;
    expect(parsedGridJson).toEqual({ id: "1", id_2: "10", name: "Alice" });
    expect(
      useToastStore.getState().toasts.some((t) => t.message.includes("Copied row JSON")),
    ).toBe(true);

    // Also test RecordInspectorDrawer Copy as JSON: rejection + disambiguation on success
    const onCopySpy = vi.fn();
    Object.defineProperty(navigator, "clipboard", {
      value: { writeText: rejectClipboard },
      configurable: true,
    });
    useToastStore.setState({ toasts: [] });
    await act(async () => {
      root.render(
        <RecordInspectorDrawer
          open={true}
          onClose={() => undefined}
          columns={dupCols}
          rowValues={["1", "10", "Alice"]}
          rowIndex={0}
          onCopy={onCopySpy}
        />,
      );
    });
    await act(async () => {
      container.querySelector<HTMLButtonElement>('[data-testid="record-inspector-copy-json"]')!.click();
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(onCopySpy).not.toHaveBeenCalled();
    expect(useToastStore.getState().toasts.some((t) => t.kind === "error")).toBe(true);

    Object.defineProperty(navigator, "clipboard", {
      value: { writeText: resolveClipboard },
      configurable: true,
    });
    await act(async () => {
      container.querySelector<HTMLButtonElement>('[data-testid="record-inspector-copy-json"]')!.click();
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(onCopySpy).toHaveBeenCalledTimes(1);
    expect(JSON.parse(onCopySpy.mock.calls[0]![1] as string)).toEqual({
      id: "1",
      id_2: "10",
      name: "Alice",
    });
  });

  it("switches back to Table view automatically on + Add Row from Chart or Transpose, and Jump to Row selects in-page rows", async () => {
    const onPageChange = vi.fn();
    await act(async () => {
      root.render(
        <VirtualResultGrid
          meta={makeMeta("sess-jump", 10)}
          pageData={makePage([
            ["1", "Alpha"],
            ["2", "Beta"],
          ])}
          pageOffset={0}
          pageSize={2}
          onPageChange={onPageChange}
        />,
      );
    });

    // Jump to Row #2 (already loaded on page 1) -> selects row 2 instead of no-op onPageChange(0)
    const jumpInput = container.querySelector<HTMLInputElement>('input[aria-label="Jump to row"]')!;
    await act(async () => {
      setInputValue(jumpInput, "2");
    });
    await act(async () => {
      jumpInput.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    });
    expect(onPageChange).not.toHaveBeenCalled();
    expect(container.querySelector('[aria-label="Cell Inspector"]')?.textContent).toContain("2");

    // Switch to Chart view -> click + Add Row -> auto-returns to Table view showing +NEW row
    await act(async () => {
      container.querySelector<HTMLButtonElement>('[data-testid="grid-chart-toggle"]')!.click();
    });
    expect(container.querySelector('[data-testid="result-chart-view"]')).not.toBeNull();

    const addRowBtn = Array.from(container.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("+ Add Row"),
    )!;
    await act(async () => {
      addRowBtn.click();
    });
    expect(container.querySelector('[data-testid="result-chart-view"]')).toBeNull();
    expect(container.textContent).toContain("+NEW");

    // Switch to Transpose view -> click + Add Row -> auto-returns to Table view
    await act(async () => {
      container.querySelector<HTMLButtonElement>('[data-testid="grid-transpose-toggle"]')!.click();
    });
    expect(container.querySelector('div[aria-label="Transposed results grid"]')).not.toBeNull();
    await act(async () => {
      addRowBtn.click();
    });
    expect(container.querySelector('div[aria-label="Transposed results grid"]')).toBeNull();
    expect(container.textContent).toContain("+NEW");
  });

  it("prevents cross-tab async execution race, resets Inline AI on tab switch, ignores stale DDL responses, and fixes DML stale snapshot selection", async () => {
    let resolveExtract!: (specs: []) => void;
    let resolveDdlA!: (resp: { ddl: string }) => void;
    let connectCount = 0;
    const executedCalls: Array<{ connectionId: string; sql: string }> = [];

    const ipc: CairnIpcClient = {
      connectSqlite: vi.fn(async () => {
        connectCount += 1;
        return {
          connectionId: connectCount === 1 ? "conn-dev" : "conn-prod",
          engine: "sqlite",
          environment: connectCount === 1 ? "development" : "production",
          readOnly: false,
          health: { ok: true, latency_ms: 1, server_version: "3.45", detail: null },
        } satisfies ConnectResponse;
      }),
      disconnectSource: vi.fn(async () => undefined),
      introspectSqlite: vi.fn(async () => ({
        namespaces: [
          {
            name: "main",
            tables: [
              { name: "table_a", kind: "table", columns: [], indexes: [] },
              { name: "table_b", kind: "table", columns: [], indexes: [] },
              { name: "table_err", kind: "table", columns: [], indexes: [] },
            ],
          },
        ],
      })),
      introspectSchema: vi.fn(async () => ({
        namespaces: [
          {
            name: "main",
            tables: [
              { name: "table_a", kind: "table", columns: [], indexes: [] },
              { name: "table_b", kind: "table", columns: [], indexes: [] },
              { name: "table_err", kind: "table", columns: [], indexes: [] },
            ],
          },
        ],
      })),
      extractSqlParams: vi.fn(
        () =>
          new Promise<[]>((resolve) => {
            resolveExtract = () => resolve([]);
          }),
      ),
      executeSql: vi.fn(async (req) => {
        executedCalls.push({ connectionId: req.connectionId, sql: req.sql });
        if (req.sql.trim().toUpperCase().startsWith("UPDATE")) {
          return {
            requestId: req.requestId ?? "req-dml",
            result: {
              session_id: null,
              columns: [],
              total_rows: 0,
              rows_affected: 3,
              elapsed_ms: 2,
              is_result_set: false,
            },
          };
        }
        return {
          requestId: req.requestId ?? "req-sel",
          result: {
            session_id: "sess-sel-1",
            columns: [
              { name: "id", data_type: "Int32", nullable: false },
              { name: "name", data_type: "Utf8", nullable: false },
            ],
            total_rows: 1,
            rows_affected: null,
            elapsed_ms: 2,
            is_result_set: true,
          },
        };
      }),
      fetchArrowPage: vi.fn(async () => makeArrowBytes([{ id: 1, name: "Alice" }])),
      getTableDdl: vi.fn(async (req) => {
        if (req.table === "table_a") {
          return new Promise<{ ddl: string }>((resolve) => {
            resolveDdlA = resolve;
          });
        }
        if (req.table === "table_err") {
          throw new Error("Permission denied reading DDL");
        }
        return { ddl: "CREATE TABLE table_b (id INT);" };
      }),
      cancelQuery: vi.fn(async () => undefined),
      closeResultSession: vi.fn(async () => undefined),
      listProfiles: vi.fn(async () => []),
      saveProfile: vi.fn(async () => undefined),
    };

    const store = createSessionStore(ipc);
    // Tab 1: Dev
    await store.getState().connect();
    const tabDevId = store.getState().activeTabId;
    store.getState().setSql("SELECT 1 FROM dev_only;");

    // Tab 2: Prod
    const tabProdId = store.getState().addTab("relational", "Prod");
    await store.getState().connect();
    store.getState().setSql("SELECT 2 FROM prod_only;");

    // Switch back to Tab 1 (Dev)
    store.getState().switchTab(tabDevId);

    await act(async () => {
      root.render(<App store={store} />);
      await Promise.resolve();
    });

    // 1. Trigger Run on Tab 1 (Dev), then switch to Tab 2 (Prod) BEFORE extractSqlParams resolves!
    const runBtn = Array.from(container.querySelectorAll<HTMLButtonElement>("button")).find((b) =>
      b.textContent?.trim().startsWith("Run"),
    )!;
    expect(runBtn).toBeDefined();
    await act(async () => {
      runBtn.click();
    });
    await act(async () => {
      store.getState().switchTab(tabProdId);
    });
    // Resolve extractSqlParams now that Prod is active
    await act(async () => {
      resolveExtract([]);
      await Promise.resolve();
      await Promise.resolve();
      await Promise.resolve();
    });
    // Tab 1's SQL MUST execute against conn-dev (NEVER conn-prod!)
    expect(executedCalls).toHaveLength(1);
    expect(executedCalls[0]).toEqual({
      connectionId: "conn-dev",
      sql: "SELECT 1 FROM dev_only;",
    });

    // 2. Inline AI bar opened on Tab 2 MUST close/reset when switching back to Tab 1
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent("keydown", { key: "i", ctrlKey: true, bubbles: true }));
      await Promise.resolve();
    });
    expect(container.querySelector('[data-testid="inline-ai-bar"]')).not.toBeNull();
    await act(async () => {
      store.getState().switchTab(tabDevId);
      await Promise.resolve();
    });
    expect(container.querySelector('[data-testid="inline-ai-bar"]')).toBeNull();

    // 3. DML after SELECT: stale SELECT snapshot must NOT be aria-selected="true", and clicking it opens it!
    await act(async () => {
      await store.getState().executeSqlText("UPDATE dev_only SET x = 1;");
      await Promise.resolve();
    });
    const dmlTab = container.querySelector<HTMLButtonElement>('[data-testid="live-dml-result-tab"]');
    expect(dmlTab?.getAttribute("aria-selected")).toBe("true");
    const snapTabBtn = container.querySelector<HTMLButtonElement>(
      '[data-testid="named-result-tab"] button[role="tab"]',
    )!;
    expect(snapTabBtn.getAttribute("aria-selected")).toBe("false");
    expect(container.textContent).toContain("Statement completed (3 rows affected)");

    // Clicking the old SELECT snapshot opens its rows cleanly!
    await act(async () => {
      snapTabBtn.click();
      await Promise.resolve();
    });
    expect(snapTabBtn.getAttribute("aria-selected")).toBe("true");
    expect(container.textContent).toContain("Alice");

    // 4. DDL modal stale-response race & error display
    const ddlButtons = Array.from(container.querySelectorAll<HTMLButtonElement>("button")).filter(
      (b) => b.textContent?.trim() === "DDL",
    );
    expect(ddlButtons.length).toBeGreaterThanOrEqual(3);
    await act(async () => {
      ddlButtons[0]!.click();
    });
    await act(async () => {
      ddlButtons[1]!.click();
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(container.textContent).toContain("CREATE TABLE table_b (id INT);");
    await act(async () => {
      resolveDdlA({ ddl: "CREATE TABLE table_a (stale INT);" });
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(container.textContent).toContain("CREATE TABLE table_b (id INT);");
    expect(container.textContent).not.toContain("CREATE TABLE table_a (stale INT);");

    // Triggering DDL failure renders error alert cleanly inside TableDdlModal
    await act(async () => {
      ddlButtons[2]!.click();
      await Promise.resolve();
      await Promise.resolve();
    });
    expect(container.querySelector('[role="alert"]')?.textContent).toContain(
      "Permission denied reading DDL",
    );
  });

  it("verifies accessibility (PopoverMenu LIFO Escape, Chart SR summary/keyboard, localized Shell/Palette/Toast)", async () => {
    const onCloseModal = vi.fn();

    // 1. PopoverMenu inside ModalShell: Escape closes ONLY the popover, NOT the modal
    await act(async () => {
      root.render(
        <ModalShell open={true} onClose={onCloseModal} title="Host Modal">
          <PopoverMenu
            ariaLabel="Actions menu"
            trigger={({ toggle }) => (
              <button type="button" data-testid="pop-trigger" onClick={toggle}>
                Open Menu
              </button>
            )}
          >
            {() => (
              <>
                <button type="button" role="menuitem">
                  Item 1
                </button>
                <button type="button" role="menuitem">
                  Item 2
                </button>
              </>
            )}
          </PopoverMenu>
        </ModalShell>,
      );
    });

    await act(async () => {
      container.querySelector<HTMLButtonElement>('[data-testid="pop-trigger"]')!.click();
    });
    expect(container.querySelector('[role="menu"]')).not.toBeNull();

    await act(async () => {
      window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    });
    expect(container.querySelector('[role="menu"]')).toBeNull();
    expect(onCloseModal).not.toHaveBeenCalled();

    // 2. ResultChartView exposes screen-reader summary + keyboard-focusable bars
    await act(async () => {
      root.render(
        <ResultChartView
          columns={["region", "sales"]}
          rows={[
            ["APAC", "120"],
            ["EMEA", "240"],
          ]}
        />,
      );
    });
    expect(container.querySelector('[data-testid="chart-a11y-summary"]')?.textContent).toContain(
      "APAC: 120",
    );
    expect(container.querySelector("svg title")?.textContent).toContain("sales by region");

    const firstBar = container.querySelector<SVGGElement>('svg g[role="button"]')!;
    expect(firstBar.getAttribute("tabindex")).toBe("0");
    await act(async () => {
      firstBar.dispatchEvent(new FocusEvent("focusin", { bubbles: true }));
    });
    expect(container.querySelector('[data-testid="chart-tooltip"]')?.textContent).toContain("APAC");

    // 3. Japanese localization of CommandPalette, ModalShell, and ToastContainer
    await act(async () => {
      await useI18nStore.getState().setLocale("ja");
    });
    useToastStore.getState().pushToast("テスト通知", "info", 5000);
    await act(async () => {
      root.render(
        <>
          <CommandPalette
            open={true}
            onClose={() => undefined}
            commands={[
              { id: "c1", label: "Run", category: "Action", scope: "actions", action: () => {} },
              { id: "c2", label: "users", category: "Table", scope: "tables", action: () => {} },
            ]}
          />
          <ToastContainer />
        </>,
      );
    });
    expect(container.textContent).toContain("Shift+Enter で識別子を挿入");
    expect(container.querySelector('button[aria-label="通知を閉じる"]')).not.toBeNull();
  });
});
