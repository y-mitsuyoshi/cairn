import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";

import { App } from "../../App";
import { preloadAllLocales, useI18nStore } from "../../i18n";
import type {
  CairnIpcClient,
  DatabaseSearchRequest,
  DatabaseSearchResponse,
  DecodedArrowPage,
  DiffSchemasIpcRequest,
  QueryResultMeta,
  RelationalSchema,
  SchemaDiffReport,
} from "../../ipc/tauriClient";
import { diffSchemasLocal } from "../../ipc/tauriClient";
import { createSessionStore, type WorkspaceTab } from "../../store/sessionStore";
import { useStagingStore } from "../../store/stagingStore";
import { useToastStore } from "../../store/toastStore";
import { VirtualResultGrid } from "../VirtualResultGrid";
import { DatabaseSearchModal } from "../modals/DatabaseSearchModal";
import { SchemaDiffModal } from "../modals/SchemaDiffModal";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const DEV_SCHEMA: RelationalSchema = {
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
            { name: "total_cents", data_type: "INTEGER", nullable: false, is_primary_key: false, default_expr: null },
          ],
          indexes: [],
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

const STAGE_SCHEMA: RelationalSchema = {
  namespaces: [
    {
      name: "public",
      tables: [
        {
          name: "customers",
          kind: "table",
          columns: [
            { name: "id", data_type: "BIGINT", nullable: false, is_primary_key: true, default_expr: null },
            { name: "legacy_flag", data_type: "BOOLEAN", nullable: true, is_primary_key: false, default_expr: null },
          ],
          indexes: [],
          foreign_keys: [],
        },
      ],
    },
  ],
};

async function flushUi(rounds = 3): Promise<void> {
  for (let i = 0; i < rounds; i++) {
    await act(async () => {
      await new Promise((r) => setTimeout(r, 10));
    });
  }
}

describe("Wave-2 Power Features Integration", () => {
  let container: HTMLDivElement;
  let root: Root;

  // Preload lazy chunks before running tests so Vitest teardown never races pending dynamic imports.
  beforeAll(async () => {
    await Promise.all([
      preloadAllLocales(),
      import("../SqlEditor"),
      import("../VirtualResultGrid"),
      import("../modals/SchemaDiffModal"),
      import("../modals/DatabaseSearchModal"),
      import("../modals/SqlParamsModal"),
      import("../palette/CommandPalette"),
      import("../../utils/exportData"),
      import("../../utils/exportFormats"),
    ]);
  });

  beforeEach(async () => {
    await useI18nStore.getState().setLocale("en");
    useStagingStore.getState().clearAll();
    useToastStore.setState({ toasts: [] });
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
  });

  afterEach(async () => {
    await act(async () => {
      root.unmount();
    });
    container.remove();
    vi.restoreAllMocks();
  });

  it("SchemaDiffModal diffs two tabs via IPC hook, gates destructive DROP behind toggle, and opens DDL in new SQL tab", async () => {
    const diffCalls: DiffSchemasIpcRequest[] = [];
    const onDiffSchemas = vi.fn(async (req: DiffSchemasIpcRequest): Promise<SchemaDiffReport> => {
      diffCalls.push(req);
      return diffSchemasLocal(
        req.sourceSnapshot ?? DEV_SCHEMA,
        req.targetSnapshot ?? STAGE_SCHEMA,
        req.dialect ?? "postgres",
        Boolean(req.includeDestructive),
      );
    });
    const onOpenSqlInNewTab = vi.fn();
    const fakeTabs = [
      { id: "t-dev", title: "Dev", schema: DEV_SCHEMA, connection: { connectionId: "c-dev", engine: "postgres" } },
      { id: "t-stage", title: "Stage", schema: STAGE_SCHEMA, connection: { connectionId: "c-stage", engine: "postgres" } },
    ] as unknown as WorkspaceTab[];

    await act(async () => {
      root.render(
        <SchemaDiffModal
          open={true}
          tabs={fakeTabs}
          engine="postgres"
          onClose={() => undefined}
          onOpenSqlInEditor={() => undefined}
          onOpenSqlInNewTab={onOpenSqlInNewTab}
          onDiffSchemas={onDiffSchemas}
        />,
      );
    });
    await flushUi();

    // Summary pills & safe default (no DROP statements)
    const summaryEl = container.querySelector('[data-testid="schema-diff-summary"]');
    expect(summaryEl?.textContent).toContain("+Tables 1");
    expect(summaryEl?.textContent).toContain("Destructive 1");
    expect(container.querySelector('[data-testid="schema-diff-destructive-warning"]')).toBeNull();
    const ddlPreview = container.querySelector('[data-testid="schema-diff-ddl-preview"]');
    expect(ddlPreview?.textContent).toContain('CREATE TABLE "public"."orders"');
    expect(ddlPreview?.textContent).not.toContain("DROP COLUMN");

    // Toggle destructive ON -> warning badge appears and DROP COLUMN is included
    const destructiveToggle = container.querySelector<HTMLInputElement>(
      '[data-testid="schema-diff-destructive-toggle"]',
    )!;
    await act(async () => {
      destructiveToggle.click();
    });
    await flushUi();

    expect(container.querySelector('[data-testid="schema-diff-destructive-warning"]')).not.toBeNull();
    expect(ddlPreview?.textContent).toContain('DROP COLUMN "legacy_flag"');
    expect(diffCalls.some((c) => c.includeDestructive === true)).toBe(true);

    // Click Open in New SQL Tab
    const openBtn = container.querySelector<HTMLButtonElement>(
      '[data-testid="schema-diff-open-tab-btn"]',
    )!;
    await act(async () => {
      openBtn.click();
    });
    expect(onOpenSqlInNewTab).toHaveBeenCalledTimes(1);
    expect(onOpenSqlInNewTab.mock.calls[0]?.[0]).toContain('CREATE TABLE "public"."orders"');
  });

  it("DatabaseSearchModal runs search, groups object & data matches, and supports 1-click object/data jump", async () => {
    const searchMock = vi.fn(
      async (req: DatabaseSearchRequest): Promise<DatabaseSearchResponse> => ({
        query: req.query,
        scope: req.scope ?? "all",
        matches: [
          {
            kind: "object",
            schema: "public",
            table: "customers",
            column: "email",
            objectType: "column",
            preview: "email TEXT NOT NULL",
            matchedText: "email",
          },
          {
            kind: "data",
            schema: "public",
            table: "customers",
            column: "email",
            preview: "alice@example.com",
            rowKeyColumn: "id",
            rowKeyValue: "101",
            matchedText: "alice@example.com",
          },
        ],
        tablesScanned: 2,
        truncated: false,
        elapsedMs: 12,
        warnings: [],
      }),
    );

    const onJumpToObject = vi.fn();
    const onJumpToData = vi.fn();

    await act(async () => {
      root.render(
        <DatabaseSearchModal
          open={true}
          connectionId="conn-1"
          engine="postgres"
          schema={DEV_SCHEMA}
          onClose={() => undefined}
          onJumpToObject={onJumpToObject}
          onJumpToData={onJumpToData}
          onSearchDatabase={searchMock}
        />,
      );
    });

    const input = container.querySelector<HTMLInputElement>(
      '[data-testid="database-search-input"]',
    )!;
    const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set;
    await act(async () => {
      setter?.call(input, "alice");
      input.dispatchEvent(new Event("input", { bubbles: true }));
    });

    const submitBtn = container.querySelector<HTMLButtonElement>(
      '[data-testid="database-search-submit"]',
    )!;
    await act(async () => {
      submitBtn.click();
    });
    await flushUi();

    expect(searchMock).toHaveBeenCalledWith(
      expect.objectContaining({ connectionId: "conn-1", query: "alice", scope: "all" }),
    );

    const objBtn = container.querySelector<HTMLButtonElement>(
      '[data-testid="database-search-object-match"]',
    )!;
    expect(objBtn).not.toBeNull();
    await act(async () => {
      objBtn.click();
    });
    expect(onJumpToObject).toHaveBeenCalledWith(
      expect.objectContaining({ schema: "public", table: "customers", column: "email" }),
    );

    const dataBtn = container.querySelector<HTMLButtonElement>(
      '[data-testid="database-search-data-match"]',
    )!;
    expect(dataBtn).not.toBeNull();
    await act(async () => {
      dataBtn.click();
    });
    expect(onJumpToData).toHaveBeenCalledTimes(1);
    const jumpArg = onJumpToData.mock.calls[0]?.[0] as { sql: string; table: string };
    expect(jumpArg.table).toBe("customers");
    expect(jumpArg.sql).toContain('FROM "public"."customers"');
    expect(jumpArg.sql).toContain(`"id" = '101'`);
  });

  it("App intercepts :user_id SQL via SqlParamsModal and executes bound SQL after user confirms", async () => {
    const executedSqls: string[] = [];
    const mockIpc: CairnIpcClient = {
      connectSqlite: vi.fn(async () => ({
        connectionId: "conn-sql-1",
        engine: "postgres" as const,
        environment: "development" as const,
        readOnly: false,
        health: { ok: true, latency_ms: 2, server_version: "16.2", detail: null },
      })),
      disconnectSource: vi.fn(async () => undefined),
      introspectSqlite: vi.fn(async () => DEV_SCHEMA),
      executeSql: vi.fn(async (req) => {
        executedSqls.push(req.sql);
        return {
          status: "completed" as const,
          requestId: "req-1",
          result: {
            session_id: null,
            columns: [{ name: "id", data_type: "BIGINT", nullable: false }],
            total_rows: 0,
            rows_affected: 0,
            elapsed_ms: 3,
            is_result_set: true,
          },
          resultSets: [],
        };
      }),
      fetchArrowPage: vi.fn(async () => new Uint8Array()),
      cancelQuery: vi.fn(async () => undefined),
      closeResultSession: vi.fn(async () => undefined),
      getAppSettings: vi.fn(async () => ({
        air_gapped: false,
        default_page_size: 200,
        theme: "dark",
        locale: "en",
      })),
      listProfiles: vi.fn(async () => []),
      getSqlitePathHints: vi.fn(async () => ({
        dataDir: "/tmp",
        scratchDbPath: "/tmp/scratch.db",
        demoDbPath: "/tmp/demo.db",
      })),
    };

    const store = createSessionStore(mockIpc);
    store.setState({
      activeParadigm: "relational",
      workspaceMode: "query",
      connection: {
        connectionId: "conn-sql-1",
        engine: "postgres",
        environment: "development",
        readOnly: false,
        health: { ok: true, latency_ms: 2, server_version: "16.2", detail: null },
      },
      schema: DEV_SCHEMA,
      sql: "SELECT * FROM orders WHERE customer_id = :user_id;",
    });

    await act(async () => {
      root.render(<App store={store} />);
    });
    await flushUi();

    // Click primary Run button in SQL editor toolbar
    const runBtn = Array.from(container.querySelectorAll("button")).find(
      (b) => !b.disabled && b.textContent?.trim().startsWith("Run"),
    )!;
    expect(runBtn).toBeDefined();
    await act(async () => {
      runBtn.click();
    });
    await flushUi();

    // SqlParamsModal opened BEFORE executing raw SQL
    expect(executedSqls).toHaveLength(0);
    const paramRow = container.querySelector('[data-testid="sql-param-row-user_id"]');
    expect(paramRow).not.toBeNull();

    // Switch type to Number and enter 42
    const numberBtn = Array.from(paramRow!.querySelectorAll("button")).find(
      (b) => b.textContent?.trim() === "Number",
    )!;
    await act(async () => {
      numberBtn.click();
    });
    const valueInput = paramRow!.querySelector<HTMLInputElement>("input")!;
    const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set;
    await act(async () => {
      setter?.call(valueInput, "42");
      valueInput.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await flushUi(1);

    const execBtn = container.querySelector<HTMLButtonElement>(
      '[data-testid="sql-params-execute-btn"]',
    )!;
    await act(async () => {
      execBtn.click();
    });
    await flushUi();

    expect(executedSqls).toHaveLength(1);
    expect(executedSqls[0]).toBe("SELECT * FROM orders WHERE customer_id = 42;");

    // Verify Tools menu exposes Schema Diff, Search Database, Excel (.xlsx), Markdown (.md)
    const toolsBtn = container.querySelector<HTMLButtonElement>('button[aria-label="Tools"]')!;
    await act(async () => {
      toolsBtn.click();
    });
    expect(container.querySelector('[data-testid="tools-schema-diff-btn"]')).not.toBeNull();
    expect(container.querySelector('[data-testid="tools-database-search-btn"]')).not.toBeNull();
    expect(container.querySelector('[data-testid="tools-export-xlsx-btn"]')).not.toBeNull();
    expect(container.querySelector('[data-testid="tools-export-md-btn"]')).not.toBeNull();
  });

  it("VirtualResultGrid exposes .xlsx and .md export controls and wires FK jump callback cleanly", async () => {
    const page: DecodedArrowPage = {
      columns: [
        { name: "id", typeLabel: "Int64" },
        { name: "customer_id", typeLabel: "Int64" },
      ],
      rows: [["10", "99"]],
      rowCount: 1,
    };
    const meta: QueryResultMeta = {
      session_id: "sess-1",
      columns: [
        { name: "id", data_type: "BIGINT", nullable: false },
        { name: "customer_id", data_type: "BIGINT", nullable: false },
      ],
      total_rows: 1,
      rows_affected: null,
      elapsed_ms: 4,
      is_result_set: true,
    };
    const onExportRequest = vi.fn();
    const onFkJump = vi.fn();

    await act(async () => {
      root.render(
        <VirtualResultGrid
          meta={meta}
          pageData={page}
          pageOffset={0}
          pageSize={200}
          engine="postgres"
          dialect="postgres"
          schema={DEV_SCHEMA}
          foreignKeys={[
            {
              columnName: "customer_id",
              referencedTable: "customers",
              referencedColumn: "id",
            },
          ]}
          onPageChange={() => undefined}
          onFkJump={onFkJump}
          onExportRequest={onExportRequest}
        />,
      );
    });

    // Click FK jump button on customer_id cell
    const fkBtn = container.querySelector<HTMLButtonElement>('[data-testid="fk-jump-btn"]');
    expect(fkBtn).not.toBeNull();
    await act(async () => {
      fkBtn!.click();
    });
    expect(onFkJump).toHaveBeenCalledTimes(1);
    expect(onFkJump.mock.calls[0]?.[0]).toEqual(
      expect.objectContaining({
        targetTable: "customers",
        targetColumn: "id",
        value: "99",
      }),
    );

    // Open Export popover and trigger .xlsx and .md exports
    const exportTrigger = Array.from(container.querySelectorAll("button")).find(
      (b) => b.textContent?.trim() === "Export",
    )!;
    await act(async () => {
      exportTrigger.click();
    });
    const xlsxBtn = container.querySelector<HTMLButtonElement>('[data-testid="grid-export-xlsx-btn"]')!;
    expect(xlsxBtn).not.toBeNull();
    await act(async () => {
      xlsxBtn.click();
    });
    expect(onExportRequest).toHaveBeenCalledWith("xlsx", "page", true);

    await act(async () => {
      exportTrigger.click();
    });
    const mdBtn = container.querySelector<HTMLButtonElement>('[data-testid="grid-export-md-btn"]')!;
    expect(mdBtn).not.toBeNull();
    await act(async () => {
      mdBtn.click();
    });
    expect(onExportRequest).toHaveBeenCalledWith("md", "page", true);
  });
});
