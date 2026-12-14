import { Table, Utf8, tableToIPC, vectorFromArray } from "apache-arrow";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";

import { App } from "../../App";
import {
  type AiAssistResponse,
  type AiConfigView,
  type CairnIpcClient,
  type ConnectResponse,
  DEFAULT_AI_PROVIDER_PRESETS,
  type DecodedArrowPage,
  type ExplainPlanResult,
} from "../../ipc/tauriClient";
import { createSessionStore } from "../../store/sessionStore";
import { recordLocalHistorySnapshot } from "../../utils/localHistory";
import { AiAssistantDrawer } from "../ai/AiAssistantDrawer";
import { LocalHistoryModal } from "../editor/LocalHistoryModal";
import { NotebookConsoleView } from "../editor/NotebookConsoleView";
import { ExplainPlanModal } from "../modals/ExplainPlanModal";
import { ResultCompareModal } from "../results/ResultCompareModal";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

beforeAll(async () => {
  await Promise.all([
    import("../SqlEditor"),
    import("../VirtualResultGrid"),
    import("../ai/AiAssistantDrawer"),
    import("../editor/NotebookConsoleView"),
    import("../editor/LocalHistoryModal"),
    import("../results/ResultCompareModal"),
  ]);
});

function setInputValue(el: HTMLInputElement | HTMLTextAreaElement, value: string): void {
  const proto =
    el instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
  const setter = Object.getOwnPropertyDescriptor(proto, "value")?.set;
  setter?.call(el, value);
  el.dispatchEvent(new Event("input", { bubbles: true }));
  el.dispatchEvent(new Event("change", { bubbles: true }));
}

function makeAiConfig(overrides: Partial<AiConfigView> = {}): AiConfigView {
  return {
    provider: "anthropic",
    model: "claude-sonnet-4-20250514",
    effectiveModel: "claude-sonnet-4-20250514",
    baseUrl: null,
    awsRegion: "us-east-1",
    awsAccessKeyId: null,
    maxTokens: 2048,
    includeSchemaContext: true,
    hasApiKey: true,
    hasAwsSecretKey: false,
    hasAwsSessionToken: false,
    airGapped: false,
    blockedByAirGap: false,
    providerPresets: DEFAULT_AI_PROVIDER_PRESETS,
    providerCredentials: {
      anthropic: { hasApiKey: true, hasAwsSecretKey: false, hasAwsSessionToken: false },
      openai: { hasApiKey: false, hasAwsSecretKey: false, hasAwsSessionToken: false },
      gemini: { hasApiKey: false, hasAwsSecretKey: false, hasAwsSessionToken: false },
      bedrock: { hasApiKey: false, hasAwsSecretKey: false, hasAwsSessionToken: false },
      openai_compatible: { hasApiKey: false, hasAwsSecretKey: false, hasAwsSessionToken: false },
    },
    ...overrides,
  };
}

function makeMockIpc(overrides: Partial<CairnIpcClient> = {}): CairnIpcClient {
  const resp: ConnectResponse = {
    connectionId: "conn-pg",
    engine: "postgres",
    environment: "development",
    readOnly: false,
    health: { ok: true, latency_ms: 4, server_version: "16.4", detail: null },
  };

  return {
    connectSqlite: vi.fn(async (): Promise<ConnectResponse> => ({
      ...resp,
      connectionId: "conn-sqlite",
      engine: "sqlite",
    })),
    connectPostgres: vi.fn(async () => resp),
    disconnectSource: vi.fn(async () => undefined),
    introspectSqlite: vi.fn(async () => ({
      namespaces: [
        { name: "public", tables: [] },
        { name: "analytics", tables: [] },
      ],
    })),
    introspectSchema: vi.fn(async () => ({
      namespaces: [
        { name: "public", tables: [] },
        { name: "analytics", tables: [] },
      ],
    })),
    executeSql: vi.fn(async () => ({
      requestId: "req-1",
      result: {
        session_id: null,
        columns: [],
        total_rows: 0,
        rows_affected: 0,
        elapsed_ms: 3,
        is_result_set: false,
      },
    })),
    fetchArrowPage: vi.fn(async () => new Uint8Array()),
    cancelQuery: vi.fn(async () => undefined),
    closeResultSession: vi.fn(async () => undefined),
    listProfiles: vi.fn(async () => []),
    getAppSettings: vi.fn(async () => ({
      air_gapped: false,
      default_page_size: 200,
      theme: "dark",
    })),
    getEffectiveSecurityPolicy: vi.fn(async () => ({
      airGapped: false,
      updaterEnabled: true,
      requireSignedVersion: true,
      enforceReadOnlyProduction: false,
      managedByEnterprisePolicy: false,
      telemetryEnabled: false,
    })),
    getAiConfig: vi.fn(async () => makeAiConfig()),
    ...overrides,
  };
}

function makePage(columns: string[], rows: (string | null)[][]): DecodedArrowPage {
  return {
    columns: columns.map((name) => ({ name, typeLabel: "Utf8" })),
    rows,
    rowCount: rows.length,
  };
}

describe("Query Workflow UX Components & Workspace Integration", () => {
  let container: HTMLDivElement;
  let root: Root;

  beforeEach(() => {
    window.localStorage.clear();
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
  });

  afterEach(async () => {
    await act(async () => {
      root.unmount();
    });
    container.remove();
  });

  it("supports Smart Run modes, In-Place Schema Switcher, Manual Tx (BEGIN/COMMIT/ROLLBACK), and Named Result Tabs", async () => {
    const executedSqls: string[] = [];
    let sessionSeq = 0;

    const ipc = makeMockIpc({
      executeSql: vi.fn(async (req) => {
        executedSqls.push(req.sql);
        const isSelect = /^\s*(?:--[^\n]*\n\s*)*SELECT\b/i.test(req.sql);
        sessionSeq += 1;
        return {
          requestId: `req-${sessionSeq}`,
          result: {
            session_id: isSelect ? `sess-${sessionSeq}` : null,
            columns: isSelect ? [{ name: "id", data_type: "INTEGER", nullable: false }] : [],
            total_rows: isSelect ? 1 : 0,
            rows_affected: isSelect ? null : 0,
            elapsed_ms: 2,
            is_result_set: isSelect,
          },
        };
      }),
      fetchArrowPage: vi.fn(async () =>
        tableToIPC(
          new Table({ id: vectorFromArray(["42"], new Utf8()) }),
          "stream",
        ),
      ),
    });

    const store = createSessionStore(ipc);
    store.getState().setEngine("postgres");
    await store.getState().connect();
    store.getState().setSql("-- @name Active Orders\nSELECT 42 AS id;");

    await act(async () => {
      root.render(<App store={store} />);
    });

    // 1. In-Place Schema Switcher appears when >1 namespace exists and switches schema
    const schemaSelect = container.querySelector<HTMLSelectElement>(
      '[data-testid="in-place-schema-switcher"]',
    );
    expect(schemaSelect).not.toBeNull();
    await act(async () => {
      schemaSelect!.value = "analytics";
      schemaSelect!.dispatchEvent(new Event("change", { bubbles: true }));
    });
    expect(store.getState().activeSchema).toBe("analytics");
    expect(executedSqls.some((s) => s.includes('SET search_path TO "analytics"'))).toBe(true);

    // 2. Smart Run Split-Button opens scope menu & runs selected mode
    const dropdownBtn = container.querySelector<HTMLButtonElement>(
      '[data-testid="smart-run-dropdown"]',
    )!;
    await act(async () => {
      dropdownBtn.click();
    });
    const menu = container.querySelector('[data-testid="smart-run-menu"]');
    expect(menu).not.toBeNull();
    const cursorStmtBtn = Array.from(menu!.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("Cursor statement"),
    )!;
    await act(async () => {
      cursorStmtBtn.click();
    });
    expect(store.getState().sqlExecutionMode).toBe("cursor_statement");
    await vi.waitFor(() => {
      expect(store.getState().resultSnapshots).toHaveLength(1);
    });
    expect(store.getState().resultSnapshots[0]?.label).toBe("Active Orders");

    // Run a second named query -> 2 named result tabs + Compare button visible
    await act(async () => {
      await store.getState().executeSqlText("-- name: Backup Orders\nSELECT 42 AS id;");
    });
    expect(store.getState().resultSnapshots).toHaveLength(2);
    expect(store.getState().resultSnapshots[1]?.label).toBe("Backup Orders");
    expect(container.querySelectorAll('[data-testid="named-result-tab"]')).toHaveLength(2);
    expect(container.querySelector('[data-testid="compare-results-btn"]')).not.toBeNull();

    // 3. Transaction Control: switch Auto -> Manual sends BEGIN, reveals Commit & Rollback
    const txToggle = container.querySelector<HTMLButtonElement>('[data-testid="tx-mode-toggle"]')!;
    expect(txToggle.textContent).toContain("Tx: Auto");
    await act(async () => {
      txToggle.click();
    });
    expect(store.getState().txMode).toBe("manual");
    expect(store.getState().inManualTx).toBe(true);
    expect(executedSqls).toContain("BEGIN;");

    const commitBtn = Array.from(container.querySelectorAll("button")).find(
      (b) => b.textContent?.trim() === "Commit",
    )!;
    expect(commitBtn).toBeDefined();
    await act(async () => {
      commitBtn.click();
    });
    expect(executedSqls).toContain("COMMIT;");
    expect(store.getState().inManualTx).toBe(false);

    // Re-enter manual tx and test Rollback
    await act(async () => {
      await store.getState().setTxMode("manual");
    });
    const rollbackBtn = Array.from(container.querySelectorAll("button")).find(
      (b) => b.textContent?.trim() === "Rollback",
    )!;
    await act(async () => {
      rollbackBtn.click();
    });
    expect(executedSqls).toContain("ROLLBACK;");
    expect(store.getState().inManualTx).toBe(false);
  });

  it("renders ResultCompareModal with numeric tolerance, maxDiffColumnsPerRow, and excluded column chips", async () => {
    const snapA = {
      id: "snap-a",
      label: "Before",
      sqlPreview: "SELECT * FROM metrics",
      capturedAtMs: 1000,
      pageData: makePage(
        ["id", "score", "updated_at"],
        [
          ["1", "10.00", "2026-01-01"],
          ["2", "20.00", "2026-01-01"],
        ],
      ),
      totalRows: 2,
      elapsedMs: 5,
      truncated: false,
    };
    const snapB = {
      id: "snap-b",
      label: "After",
      sqlPreview: "SELECT * FROM metrics",
      capturedAtMs: 2000,
      pageData: makePage(
        ["id", "score", "updated_at"],
        [
          ["1", "10.005", "2026-02-01"],
          ["2", "25.00", "2026-02-01"],
        ],
      ),
      totalRows: 2,
      elapsedMs: 4,
      truncated: false,
    };

    await act(async () => {
      root.render(
        <ResultCompareModal
          open={true}
          currentPage={snapB.pageData}
          resultSnapshots={[snapA, snapB]}
          pinnedResults={[]}
          onClose={() => undefined}
        />,
      );
    });

    const summary = () => container.querySelector('[data-testid="result-compare-summary"]')?.textContent ?? "";
    expect(summary()).toContain("Changed: 2");

    // Exclude updated_at + set numeric tolerance to 0.01 -> row 1 becomes Matched!
    const updatedChip = Array.from(container.querySelectorAll("button")).find(
      (b) => b.textContent?.trim() === "updated_at",
    )!;
    const tolPreset = Array.from(container.querySelectorAll("button")).find(
      (b) => b.textContent?.trim() === "0.01",
    )!;
    await act(async () => {
      updatedChip.click();
      tolPreset.click();
    });
    expect(summary()).toContain("Matched: 1");
    expect(summary()).toContain("Changed: 1");

    // Set maxDiffColumnsPerRow = 1 -> row 2 becomes Near!
    const maxDiffInput = container.querySelector<HTMLInputElement>("#compare-max-diff-cols")!;
    await act(async () => {
      setInputValue(maxDiffInput, "1");
    });
    expect(summary()).toContain("Near: 1");
    expect(summary()).toContain("Changed: 0");
  });

  it("executes SQL cells inline in NotebookConsoleView and syncs edits back to SQL text", async () => {
    let latestSql = "-- @name Users\nSELECT id, name FROM users;\n\nSELECT count(*) FROM orders;";
    const ranSqls: string[] = [];

    await act(async () => {
      root.render(
        <NotebookConsoleView
          sql={latestSql}
          connected={true}
          isExecuting={false}
          onChangeSql={(next) => {
            latestSql = next;
          }}
          onExecuteCell={async (cellSql) => {
            ranSqls.push(cellSql);
            return {
              ok: true,
              pageData: makePage(["id", "name"], [["1", "Ada"]]),
              resultMeta: {
                session_id: null,
                columns: [
                  { name: "id", data_type: "INTEGER", nullable: false },
                  { name: "name", data_type: "TEXT", nullable: false },
                ],
                total_rows: 1,
                rows_affected: null,
                elapsed_ms: 4,
                is_result_set: true,
              },
            };
          }}
        />,
      );
    });

    expect(container.querySelectorAll('[data-testid="notebook-cell"]')).toHaveLength(2);

    // Run cell 1 inline -> renders result table directly below cell 1
    const runCell1 = container.querySelector<HTMLButtonElement>('button[aria-label="Run cell 1"]')!;
    await act(async () => {
      runCell1.click();
    });
    expect(ranSqls).toHaveLength(1);
    expect(ranSqls[0]).toContain("-- @name Users");
    const output = container.querySelector('[data-testid="notebook-cell-output"]');
    expect(output?.textContent).toContain("Ada");

    // Add a 3rd cell -> syncs back to SQL script
    const addCellBtn = Array.from(container.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("+ Add cell"),
    )!;
    await act(async () => {
      addCellBtn.click();
    });
    expect(container.querySelectorAll('[data-testid="notebook-cell"]')).toHaveLength(3);
    expect(latestSql).toContain("-- @name Users");
  });

  it("renders ExplainPlanModal 3-tab view (Diagram | Table | Raw) with sortable structured Table view", async () => {
    const plan: ExplainPlanResult = {
      engine: "postgres",
      analyzed: true,
      planningTimeMs: 0.5,
      executionTimeMs: 12.3,
      rootNodes: [
        {
          id: "n1",
          nodeType: "Hash Join",
          relation: null,
          totalCost: 120.5,
          planRows: 50,
          actualRows: 48,
          actualTimeMs: 12.1,
          warnings: [],
          children: [
            {
              id: "n2",
              nodeType: "Seq Scan",
              relation: "orders",
              totalCost: 90.0,
              planRows: 500,
              actualRows: 500,
              warnings: [{ severity: "warning", code: "SEQ", message: "Full scan on orders" }],
              children: [],
            },
          ],
        },
      ],
      warnings: [{ severity: "warning", code: "SEQ", message: "Full scan on orders" }],
      rawPlan: "Hash Join -> Seq Scan on orders",
    };

    await act(async () => {
      root.render(<ExplainPlanModal open={true} plan={plan} onClose={() => undefined} />);
    });

    // Diagram is active by default
    const tabs = Array.from(container.querySelectorAll('[role="tab"]'));
    expect(tabs.map((t) => t.textContent?.trim())).toEqual(["Diagram", "Table", "Raw"]);

    // Switch to Table tab
    await act(async () => {
      (tabs[1] as HTMLButtonElement).click();
    });
    const tableView = container.querySelector('[data-testid="explain-table-view"]');
    expect(tableView).not.toBeNull();
    expect(tableView?.textContent).toContain("Hash Join");
    expect(tableView?.textContent).toContain("Seq Scan");
    expect(tableView?.textContent).toContain("Full scan on orders");

    // Switch to Raw tab
    await act(async () => {
      (tabs[2] as HTMLButtonElement).click();
    });
    expect(container.textContent).toContain("Hash Join -> Seq Scan on orders");
  });

  it("enforces AI Security Layer: schema approval gate, Always allow safe read-only, and hard approval for WRITE/DROP", async () => {
    const assistCalls: number[] = [];
    const executedSqls: string[] = [];

    const aiResponse: AiAssistResponse = {
      reply: "Suggested read and destructive statements.",
      suggestedQueries: [
        {
          language: "sql",
          query: "SELECT * FROM orders LIMIT 5;",
          safety: "read",
          canAutoRunReadOnly: true,
        },
        {
          language: "sql",
          query: "DELETE FROM orders WHERE id = 1;",
          safety: "destructive",
          canAutoRunReadOnly: false,
        },
      ],
      provider: "anthropic",
      model: "claude-sonnet-4-20250514",
      contextSummary: { tablesIncluded: 2, columnsIncluded: 4, rowsSent: 0 },
    };

    const ipc = makeMockIpc({
      aiAssist: vi.fn(async () => {
        assistCalls.push(1);
        return aiResponse;
      }),
      executeSql: vi.fn(async (req) => {
        executedSqls.push(req.sql);
        return {
          requestId: "r-1",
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
    await store.getState().connect();
    store.getState().openAiDrawer("assistant");

    await act(async () => {
      root.render(
        <AiAssistantDrawer
          open={true}
          store={store}
          onClose={() => store.getState().closeAiDrawer()}
        />,
      );
    });

    // 1. Sending prompt triggers schema approval card first
    const composer = container.querySelector("textarea")!;
    await act(async () => {
      setInputValue(composer, "Show recent orders");
    });
    const sendBtn = Array.from(container.querySelectorAll("button")).find(
      (b) => b.textContent?.trim() === "Send",
    )!;
    await act(async () => {
      sendBtn.click();
    });
    let permCard = container.querySelector('[data-testid="ai-permission-card"]');
    expect(permCard?.getAttribute("data-permission-kind")).toBe("schema");
    expect(assistCalls).toHaveLength(0);

    // Click "Always allow schema read"
    const alwaysSchemaBtn = Array.from(permCard!.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("Always allow schema read"),
    )!;
    await act(async () => {
      alwaysSchemaBtn.click();
    });
    expect(store.getState().aiRequireSchemaApproval).toBe(false);
    expect(assistCalls).toHaveLength(1);

    // 2. Clicking Run on READ card triggers execution approval card with "Always allow safe read-only"
    const queryCards = Array.from(container.querySelectorAll('[data-testid="ai-suggested-query"]'));
    const readRunBtn = Array.from(queryCards[0]!.querySelectorAll("button")).find(
      (b) => b.textContent?.trim() === "Run",
    )!;
    await act(async () => {
      readRunBtn.click();
    });
    permCard = container.querySelector('[data-testid="ai-permission-card"]');
    expect(permCard?.getAttribute("data-permission-kind")).toBe("exec");
    const alwaysReadBtn = Array.from(permCard!.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("Always allow safe read-only"),
    )!;
    expect(alwaysReadBtn).toBeDefined();
    await act(async () => {
      alwaysReadBtn.click();
    });
    expect(store.getState().aiAlwaysAllowReadOnlyExec).toBe(true);
    expect(executedSqls).toEqual(["SELECT * FROM orders LIMIT 5;"]);

    // Subsequent READ click runs immediately without another prompt
    await act(async () => {
      readRunBtn.click();
    });
    expect(executedSqls).toHaveLength(2);

    // 3. Clicking Run on DESTRUCTIVE query STILL requires explicit approval & NEVER offers Always allow!
    const writeRunBtn = Array.from(queryCards[1]!.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("Run"),
    )!;
    await act(async () => {
      writeRunBtn.click();
    });
    permCard = container.querySelector('[data-testid="ai-permission-card"]');
    expect(permCard).not.toBeNull();
    expect(executedSqls).toHaveLength(2);
    expect(permCard?.textContent).not.toContain("Always allow safe read-only");
    expect(permCard?.textContent).toContain("always require explicit approval");

    // Deny leaves query unexecuted
    const denyBtn = Array.from(permCard!.querySelectorAll("button")).find(
      (b) => b.textContent?.trim() === "Deny",
    )!;
    await act(async () => {
      denyBtn.click();
    });
    expect(executedSqls).toHaveLength(2);
    expect(container.querySelector('[data-testid="ai-permission-card"]')).toBeNull();
  });

  it("renders LocalHistoryModal timeline, diff view, and restores SQL cleanly", async () => {
    const tabId = "tab-restore-test";
    recordLocalHistorySnapshot(tabId, "SELECT id FROM legacy_table;", "execute", {
      tabTitle: "Query 1",
      timestampMs: 1000,
    });
    recordLocalHistorySnapshot(tabId, "SELECT id, name FROM new_table;", "edit", {
      tabTitle: "Query 1",
      timestampMs: 2000,
    });

    let restoredSql = "";
    await act(async () => {
      root.render(
        <LocalHistoryModal
          open={true}
          tabId={tabId}
          tabTitle="Query 1"
          currentSql="SELECT id, name, email FROM new_table;"
          onClose={() => undefined}
          onRestore={(sql) => {
            restoredSql = sql;
          }}
          onRestoreNewTab={() => undefined}
        />,
      );
    });

    const items = container.querySelectorAll('[data-testid="local-history-item"]');
    expect(items).toHaveLength(2);
    expect(container.querySelector('[data-testid="local-history-diff"]')).not.toBeNull();

    // Select older snapshot and restore
    const secondBtn = items[1]!.querySelector("button")!;
    await act(async () => {
      secondBtn.click();
    });
    const restoreBtn = Array.from(container.querySelectorAll("button")).find(
      (b) => b.textContent?.trim() === "Restore",
    )!;
    await act(async () => {
      restoreBtn.click();
    });
    expect(restoredSql).toBe("SELECT id FROM legacy_table;");
  });
});
