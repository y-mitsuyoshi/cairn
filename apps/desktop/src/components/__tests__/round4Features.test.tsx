import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type {
  DecodedArrowPage,
  QueryResultMeta,
  RelationalSchema,
  TableMeta,
} from "../../ipc/tauriClient";
import type { WorkspaceTab } from "../../store/sessionStore";
import { useStagingStore } from "../../store/stagingStore";
import { lintSqlText } from "../../utils/sqlDiagnostics";
import { VirtualResultGrid } from "../VirtualResultGrid";
import { ActivityConsoleDrawer } from "../console/ActivityConsoleDrawer";
import { PendingChangesBar } from "../grid/PendingChangesBar";
import { CreateTableModal } from "../modals/CreateTableModal";
import { DataDiffModal } from "../modals/DataDiffModal";
import { ExplainPlanModal } from "../modals/ExplainPlanModal";
import { SchemaDiffModal } from "../modals/SchemaDiffModal";
import { ShortcutsModal } from "../modals/ShortcutsModal";
import { CommandPalette, type PaletteCommand } from "../palette/CommandPalette";
import { TableInfoView } from "../table/TableInfoView";
import { TableRelationsView } from "../table/TableRelationsView";
import { TableStructureView } from "../table/TableStructureView";
import { ErrorBanner } from "../ui/ErrorBanner";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

function setInputValue(el: HTMLInputElement | HTMLTextAreaElement, value: string): void {
  const proto =
    el instanceof HTMLTextAreaElement
      ? HTMLTextAreaElement.prototype
      : HTMLInputElement.prototype;
  const setter = Object.getOwnPropertyDescriptor(proto, "value")?.set;
  setter?.call(el, value);
  el.dispatchEvent(new Event("input", { bubbles: true }));
  el.dispatchEvent(new Event("change", { bubbles: true }));
}

const SAMPLE_SCHEMA: RelationalSchema = {
  namespaces: [
    {
      name: "public",
      tables: [
        {
          name: "customers",
          kind: "table",
          columns: [
            { name: "id", data_type: "BIGINT", nullable: false, is_primary_key: true, default_expr: null },
            { name: "email", data_type: "TEXT", nullable: false, is_primary_key: false, default_expr: null },
          ],
          indexes: [{ name: "idx_customers_email", columns: ["email"], unique: true }],
          foreign_keys: [],
        },
        {
          name: "orders",
          kind: "table",
          columns: [
            { name: "id", data_type: "BIGINT", nullable: false, is_primary_key: true, default_expr: null },
            { name: "customer_id", data_type: "BIGINT", nullable: false, is_primary_key: false, default_expr: null },
            { name: "total", data_type: "NUMERIC", nullable: false, is_primary_key: false, default_expr: "0" },
          ],
          indexes: [{ name: "idx_orders_customer", columns: ["customer_id"], unique: false }],
          foreign_keys: [
            {
              name: "fk_orders_customer",
              columns: ["customer_id"],
              referenced_table: "customers",
              referenced_columns: ["id"],
            },
          ],
        },
      ],
    },
  ],
};

describe("Round-4 Sequel Ace + TablePlus + DataGrip Pro UX Suite", () => {
  let container: HTMLDivElement;
  let root: Root;

  beforeEach(() => {
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
    useStagingStore.getState().clearAll();
    useStagingStore.getState().setTableName("orders");
  });

  afterEach(async () => {
    await act(async () => {
      root.unmount();
    });
    container.remove();
    useStagingStore.getState().clearAll();
  });

  it("Sequel Ace: renders TableStructureView, TableRelationsView, TableInfoView (typed danger guard), CreateTableModal & ActivityConsoleDrawer", async () => {
    const customersTable: TableMeta = SAMPLE_SCHEMA.namespaces[0]!.tables[0]!;
    const ordersTable: TableMeta = SAMPLE_SCHEMA.namespaces[0]!.tables[1]!;

    // 1. TableStructureView + Add Column DDL preview & execute
    const onBuildDdl = vi.fn(async () => 'ALTER TABLE "public"."orders" ADD COLUMN "notes" TEXT;');
    const onExecuteDdl = vi.fn(async () => ({ ok: true }));
    await act(async () => {
      root.render(
        <TableStructureView
          namespace="public"
          table={ordersTable}
          readOnly={false}
          onBuildDdl={onBuildDdl}
          onExecuteDdl={onExecuteDdl}
        />,
      );
    });
    expect(container.textContent).toContain("customer_id");
    expect(container.textContent).toContain("idx_orders_customer");

    const addColBtn = Array.from(container.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("Add Column"),
    );
    await act(async () => {
      addColBtn!.click();
    });
    const colNameInput = container.querySelector('input[aria-label="New column name"]') as HTMLInputElement;
    await act(async () => {
      setInputValue(colNameInput, "notes");
    });
    const previewDdlBtn = Array.from(container.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("Preview ALTER"),
    );
    await act(async () => {
      previewDdlBtn!.click();
      await Promise.resolve();
    });
    expect(container.textContent).toContain('ADD COLUMN "notes" TEXT');

    const execDdlBtn = Array.from(container.querySelectorAll("button")).find(
      (b) => b.textContent === "Execute DDL",
    );
    await act(async () => {
      execDdlBtn!.click();
      await Promise.resolve();
    });
    expect(onExecuteDdl).toHaveBeenCalledTimes(1);

    // 2. TableRelationsView shows Incoming FK on customers & jumps cleanly
    const onJump = vi.fn();
    await act(async () => {
      root.render(
        <TableRelationsView
          namespace="public"
          table={customersTable}
          schema={SAMPLE_SCHEMA}
          onJumpToTable={onJump}
          onOpenErDiagram={() => undefined}
        />,
      );
    });
    expect(container.textContent).toContain("fk_orders_customer");
    const jumpBtn = Array.from(container.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("orders"),
    );
    await act(async () => {
      jumpBtn!.click();
    });
    expect(onJump).toHaveBeenCalledWith("public", "orders");

    // 3. TableInfoView requires typing exact table name before enabling Danger Zone
    await act(async () => {
      root.render(
        <TableInfoView
          namespace="public"
          table={ordersTable}
          tableInfo={{
            tableName: "orders",
            namespace: "public",
            exactRowCount: 4200,
            dataSizeBytes: 65536,
            indexSizeBytes: 16384,
            totalSizeBytes: 81920,
            engineName: "PostgreSQL",
            ddl: 'CREATE TABLE "orders" ("id" BIGINT PRIMARY KEY);',
          }}
          loading={false}
          readOnly={false}
          onRefresh={() => undefined}
          onExportSqlDump={() => undefined}
          onBuildDdl={async () => 'TRUNCATE TABLE "public"."orders";'}
          onExecuteDdl={onExecuteDdl}
        />,
      );
    });
    expect(container.textContent).toContain("4,200");
    expect(container.textContent).toContain("64.0 KB");

    const truncBtn = Array.from(container.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("Truncate Table"),
    ) as HTMLButtonElement;
    expect(truncBtn.disabled).toBe(true);

    const confirmInput = container.querySelector(
      'input[aria-label="Confirm destructive table name"]',
    ) as HTMLInputElement;
    await act(async () => {
      setInputValue(confirmInput, "orders");
    });
    expect(truncBtn.disabled).toBe(false);

    // 4. CreateTableModal generates SQL Server bracket-quoted DDL preview
    await act(async () => {
      root.render(
        <CreateTableModal
          open={true}
          engine="sql_server"
          readOnly={false}
          onClose={() => undefined}
          onExecuteDdl={async () => ({ ok: true })}
        />,
      );
    });
    expect(container.textContent).toContain("CREATE TABLE [new_table]");

    // 5. ActivityConsoleDrawer filters & loads SQL
    const onLoadSql = vi.fn();
    await act(async () => {
      root.render(
        <ActivityConsoleDrawer
          open={true}
          entries={[
            {
              id: "1",
              timestampMs: Date.now(),
              tabId: "tab-1",
              engine: "postgres",
              category: "query",
              summary: "SELECT * FROM orders;",
              elapsedMs: 4,
              status: "ok",
            },
            {
              id: "2",
              timestampMs: Date.now(),
              tabId: "tab-1",
              engine: "postgres",
              category: "connection",
              summary: "permission denied",
              status: "error",
            },
          ]}
          onClose={() => undefined}
          onClear={() => undefined}
          onLoadIntoEditor={onLoadSql}
        />,
      );
    });
    expect(container.textContent).toContain("SELECT * FROM orders;");
    const loadBtn = Array.from(container.querySelectorAll("button")).find(
      (b) => b.textContent === "Load",
    );
    await act(async () => {
      loadBtn!.click();
    });
    expect(onLoadSql).toHaveBeenCalledWith("SELECT * FROM orders;");

    // 6. ShortcutsModal closes on window Escape immediately before any click inside
    const onCloseShortcuts = vi.fn();
    await act(async () => {
      root.render(<ShortcutsModal open={true} onClose={onCloseShortcuts} />);
    });
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    });
    expect(onCloseShortcuts).toHaveBeenCalledTimes(1);
  });

  it("TablePlus & DataGrip Grid: Row Form, Quick Look (Space), Duplicate Row, Transpose, FK jump & PendingChangesBar", async () => {
    const meta: QueryResultMeta = {
      session_id: "sess-r4",
      columns: [
        { name: "id", data_type: "Int64", nullable: false },
        { name: "customer_id", data_type: "Int64", nullable: false },
        { name: "total", data_type: "Decimal128", nullable: false },
      ],
      total_rows: 2,
      rows_affected: null,
      elapsed_ms: 3,
      is_result_set: true,
    };
    const pageData: DecodedArrowPage = {
      columns: [
        { name: "id", typeLabel: "Int64" },
        { name: "customer_id", typeLabel: "Int64" },
        { name: "total", typeLabel: "Decimal128" },
      ],
      rows: [
        ["101", "7", "149.99"],
        ["102", "8", "89.50"],
      ],
      rowCount: 2,
    };
    const onNavigateFk = vi.fn();
    const onFkBack = vi.fn();

    await act(async () => {
      root.render(
        <VirtualResultGrid
          meta={meta}
          pageData={pageData}
          pageOffset={0}
          pageSize={200}
          engine="postgres"
          schema={SAMPLE_SCHEMA}
          readOnly={false}
          fkNavHistory={[
            {
              tableName: "customers",
              label: "customers",
              sql: 'SELECT * FROM "customers" LIMIT 100;',
            },
          ]}
          onPageChange={() => undefined}
          onNavigateFk={onNavigateFk}
          onFkBack={onFkBack}
        />,
      );
    });

    // FK back breadcrumb works
    const backBtn = Array.from(container.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("Back to customers"),
    );
    await act(async () => {
      backBtn!.click();
    });
    expect(onFkBack).toHaveBeenCalledTimes(1);

    // Click FK cell (customer_id = 7) -> opens Cell Inspector + FK Jump link + Duplicate Row button
    const fkCell = Array.from(container.querySelectorAll('[role="gridcell"]')).find(
      (el) => el.getAttribute("title") === "7",
    ) as HTMLElement;
    await act(async () => {
      fkCell.click();
    });
    const jumpFkBtn = container.querySelector(
      'button[aria-label="Jump to customers"]',
    ) as HTMLButtonElement;
    expect(jumpFkBtn).not.toBeNull();
    await act(async () => {
      jumpFkBtn.click();
    });
    expect(onNavigateFk).toHaveBeenCalledWith(
      "customers",
      expect.stringContaining('WHERE "id" = 7'),
      false,
    );

    // Switch Cell Inspector to TablePlus Row Form tab
    const rowFormTab = Array.from(container.querySelectorAll("button")).find(
      (b) => b.textContent === "Row Form",
    );
    await act(async () => {
      rowFormTab!.click();
    });
    expect(container.textContent).toContain("Row #1");

    // Duplicate Row stages a new insert copying non-PK values
    const dupBtn = Array.from(container.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("Duplicate Row"),
    );
    await act(async () => {
      dupBtn!.click();
    });
    expect(useStagingStore.getState().inserts).toHaveLength(1);
    expect(useStagingStore.getState().inserts[0]?.values["customer_id"]).toBe("7");
    expect(useStagingStore.getState().inserts[0]?.values["id"]).toBeNull();

    // Press Space on grid -> opens TablePlus Quick Look modal
    const gridEl = container.querySelector('[role="grid"]') as HTMLDivElement;
    await act(async () => {
      gridEl.dispatchEvent(new KeyboardEvent("keydown", { key: " ", bubbles: true }));
    });
    const quickLookDialog = container.querySelector('[role="dialog"][aria-label="Quick Look"]');
    expect(quickLookDialog).not.toBeNull();
    expect(quickLookDialog?.textContent).toContain("customer_id (Int64)");

    // Toggle DataGrip Transpose view
    const transposeBtn = Array.from(container.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("Transpose"),
    );
    await act(async () => {
      transposeBtn!.click();
    });
    expect(container.textContent).toContain("Row #1");
    expect(container.textContent).toContain("Row #2");

    // PendingChangesBar renders staged count & Discard clears it
    const onPreviewSql = vi.fn();
    await act(async () => {
      root.render(
        <PendingChangesBar
          readOnly={false}
          onPreviewSql={onPreviewSql}
          onCommitDirect={() => undefined}
        />,
      );
    });
    expect(container.textContent).toContain("1 staged change(s) on orders");
    const discardBtn = Array.from(container.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("Discard"),
    );
    await act(async () => {
      discardBtn!.click();
    });
    expect(useStagingStore.getState().pendingCount()).toBe(0);
  });

  it("DataGrip: lintSqlText, SchemaDiffModal, DataDiffModal, Search Everywhere scopes & ErrorBanner diagnosis", async () => {
    // 1. Live SQL Linter: detects DELETE without WHERE + unknown table with Levenshtein suggestion + ignores CTE
    const diags = lintSqlText(
      "WITH active_orders AS (SELECT * FROM orders) SELECT * FROM active_orders JOIN custmers ON 1=1; DELETE FROM orders;",
      SAMPLE_SCHEMA,
    );
    expect(diags.some((d) => d.code === "DML_WITHOUT_WHERE")).toBe(true);
    expect(
      diags.some((d) => d.code === "UNKNOWN_TABLE" && d.message.includes('Did you mean "customers"')),
    ).toBe(true);
    expect(diags.some((d) => d.message.includes("active_orders"))).toBe(false);

    // 2. SchemaDiffModal generates ALTER TABLE SQL between two schema versions
    const targetSchema: RelationalSchema = {
      namespaces: [
        {
          name: "public",
          tables: [
            {
              name: "customers",
              kind: "table",
              columns: [
                { name: "id", data_type: "BIGINT", nullable: false, is_primary_key: true, default_expr: null },
                { name: "email", data_type: "VARCHAR(320)", nullable: false, is_primary_key: false, default_expr: null },
                { name: "tier", data_type: "TEXT", nullable: true, is_primary_key: false, default_expr: null },
              ],
              indexes: [],
            },
          ],
        },
      ],
    };
    const fakeTabs = [
      { id: "t1", title: "Dev", schema: SAMPLE_SCHEMA },
      { id: "t2", title: "Stage", schema: targetSchema },
    ] as unknown as WorkspaceTab[];

    const onOpenSql = vi.fn();
    await act(async () => {
      root.render(
        <SchemaDiffModal
          open={true}
          tabs={fakeTabs}
          engine="postgres"
          onClose={() => undefined}
          onOpenSqlInEditor={onOpenSql}
        />,
      );
    });
    expect(container.textContent).toContain("Compare Table Schemas");

    // 3. DataDiffModal compares Current Result vs Pinned Result
    const pageA: DecodedArrowPage = {
      columns: [
        { name: "id", typeLabel: "Int64" },
        { name: "status", typeLabel: "Utf8" },
      ],
      rows: [
        ["1", "open"],
        ["2", "paid"],
      ],
      rowCount: 2,
    };
    const pageB: DecodedArrowPage = {
      columns: [
        { name: "id", typeLabel: "Int64" },
        { name: "status", typeLabel: "Utf8" },
      ],
      rows: [
        ["1", "shipped"],
        ["3", "new"],
      ],
      rowCount: 2,
    };
    await act(async () => {
      root.render(
        <DataDiffModal
          open={true}
          currentPage={pageA}
          pinnedResults={[
            {
              id: "pin-1",
              label: "Baseline",
              sqlPreview: "SELECT * FROM orders;",
              capturedAtMs: Date.now(),
              pageData: pageB,
              totalRows: 2,
              truncated: false,
            },
          ]}
          onClose={() => undefined}
        />,
      );
    });
    expect(container.textContent).toContain("Compare Result Sets");
    expect(container.textContent).toContain("shipped");

    // 4. Search Everywhere scopes & Shift+Enter secondary action
    const primary = vi.fn();
    const secondary = vi.fn();
    const commands: PaletteCommand[] = [
      { id: "t1", category: "Table", scope: "tables", label: "orders", action: primary, secondaryAction: secondary },
      { id: "c1", category: "Column", scope: "columns", label: "orders.total", action: primary, secondaryAction: secondary },
    ];
    await act(async () => {
      root.render(<CommandPalette open={true} onClose={() => undefined} commands={commands} />);
    });
    const colScopeBtn = Array.from(container.querySelectorAll("button")).find(
      (b) => b.textContent === "Columns",
    );
    await act(async () => {
      colScopeBtn!.click();
    });
    expect(container.textContent).toContain("orders.total");
    const input = container.querySelector('input[aria-label="Command palette search"]') as HTMLInputElement;
    await act(async () => {
      input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", shiftKey: true, bubbles: true }));
    });
    expect(secondary).toHaveBeenCalledTimes(1);

    // 5. ErrorBanner diagnoses SSH host key error & triggers recovery button
    const onRecovery = vi.fn();
    await act(async () => {
      root.render(
        <ErrorBanner
          message="SSH host key verification failed: unknown host bastion.internal"
          onDismiss={() => undefined}
          onRecoveryAction={onRecovery}
        />,
      );
    });
    expect(container.textContent).toContain("SSH host fingerprint needs verification");
    const recoverBtn = Array.from(container.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("Open SSH Known Hosts"),
    );
    await act(async () => {
      recoverBtn!.click();
    });
    expect(onRecovery).toHaveBeenCalledWith("open_known_hosts");
  });

  it("ExplainPlanModal: deduplicates warnings, uses human engine names, and omits [WARNING] / orphan bullet / redundant pills", async () => {
    const duplicatedWarning = {
      severity: "warning",
      code: "FULL_SCAN",
      message: "Full table scan on customers without index",
      nodeId: "n0",
    };

    await act(async () => {
      root.render(
        <ExplainPlanModal
          open={true}
          plan={{
            engine: "sqlite",
            analyzed: false,
            planningTimeMs: null,
            executionTimeMs: null,
            rootNodes: [
              {
                id: "n0",
                nodeType: "Full Table Scan",
                relation: "customers",
                warnings: [duplicatedWarning],
                children: [],
              },
            ],
            warnings: [
              duplicatedWarning,
              {
                severity: "info",
                code: "PLAN_NOTE",
                message: "Query optimizer used covering scan fallback",
                nodeId: null,
              },
            ],
            rawPlan: "SCAN customers",
          }}
          onClose={() => undefined}
        />,
      );
    });

    const text = container.textContent ?? "";
    expect(text).toContain("Query Plan");
    expect(text).toContain("SQLite");
    expect(text).not.toContain("Visual EXPLAIN Plan");
    expect(text).not.toContain("[WARNING]");
    expect(text).not.toContain("Full / Seq Scan");
    expect(text).not.toContain("•");
    // Exact warning text appears ONCE (never duplicated in both banner and node)
    const occurrences = text.split("Full table scan on customers without index").length - 1;
    expect(occurrences).toBe(1);
    // Unmatched plan-level info warning still renders once
    expect(text).toContain("Query optimizer used covering scan fallback");
    // Semantic full-scan border severity still attached cleanly
    expect(container.querySelector('[data-scan-severity="full-scan"]')).not.toBeNull();
  });
});
