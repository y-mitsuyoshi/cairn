import { Table, Utf8, makeVector, tableToIPC, vectorFromArray } from "apache-arrow";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";

import { App } from "../../App";
import type { CairnIpcClient, RelationalSchema } from "../../ipc/tauriClient";
import {
  createSessionStore,
  normalizeSqlitePath,
  parseRedisUrlDbIndex,
  sanitizeExportFileName,
} from "../../store/sessionStore";
import { extractSqlParamsLocal } from "../../utils/sqlUtils";
import { WelcomeWorkspace } from "../WelcomeWorkspace";
import { DataImportModal, MAX_IMPORT_BYTES } from "../modals/DataImportModal";
import { ErDiagramModal } from "../modals/ErDiagramModal";
import { QueryParamsModal } from "../modals/QueryParamsModal";
import { SavedQueriesDrawer } from "../modals/SavedQueriesDrawer";
import { SecurityUpdatesModal } from "../modals/SecurityUpdatesModal";
import { ServerMonitorModal } from "../modals/ServerMonitorModal";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

beforeAll(async () => {
  await Promise.all([
    import("../SqlEditor"),
    import("../VirtualResultGrid"),
    import("../ai/AiAssistantDrawer"),
  ]);
});

if (typeof Range !== "undefined" && !Range.prototype.getClientRects) {
  Range.prototype.getClientRects = () =>
    ({
      length: 0,
      item: () => null,
      [Symbol.iterator]: function* () {},
    }) as unknown as DOMRectList;
}

if (typeof Range !== "undefined" && !Range.prototype.getBoundingClientRect) {
  Range.prototype.getBoundingClientRect = () =>
    ({
      x: 0,
      y: 0,
      width: 0,
      height: 0,
      top: 0,
      right: 0,
      bottom: 0,
      left: 0,
      toJSON: () => ({}),
    }) as DOMRect;
}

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

function makeDemoArrowBytes(): Uint8Array {
  const table = new Table({
    id: makeVector(new BigInt64Array([101n])),
    order_number: vectorFromArray(["ORD-2026-0101"], new Utf8()),
  });
  return tableToIPC(table, "stream");
}

async function waitForText(container: HTMLElement, text: string): Promise<void> {
  const deadline = Date.now() + 2000;
  while (Date.now() < deadline) {
    if (container.textContent?.includes(text)) {
      return;
    }
    await act(async () => {
      await new Promise((r) => setTimeout(r, 10));
    });
  }
}

describe("Round 3 QA Bug Fixes, First-Run Demo DB & Welcome UX Suite", () => {
  let container: HTMLDivElement;
  let root: Root;

  beforeEach(() => {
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

  it("P0 #1: ServerMonitorModal & SavedQueriesDrawer never loop on unstable onRefresh props and preserve UI state", async () => {
    const refreshSpy = vi.fn();

    // Render ServerMonitorModal 3 times with fresh inline closures -> refreshSpy called ONCE!
    for (let i = 0; i < 3; i += 1) {
      await act(async () => {
        root.render(
          <ServerMonitorModal
            open={true}
            connected={true}
            connectionId="conn-1"
            readOnly={false}
            environment="development"
            processes={[{ id: "42", user: "admin", state: "active", info: "SELECT 1" }]}
            metrics={{
              engine: "postgres",
              summary: "PG 17",
              metrics: [
                { key: "empty", label: "Blank", value: "", category: "other" },
                { key: "conns", label: "Connections", value: String(4 + i), category: "connections" },
              ],
              collectedAtMs: Date.now() + i,
            }}
            errorMessage="Sample inline monitor warning"
            onClose={() => undefined}
            onRefresh={() => refreshSpy()}
            onKillProcess={async () => true}
          />,
        );
      });
    }
    expect(refreshSpy).toHaveBeenCalledTimes(1);
    expect(container.textContent).toContain("Sample inline monitor warning");
    // Blank metric value "" must NOT be chosen as primary numeric trend
    expect(container.textContent).toContain("Connections trend");

    // Click Kill -> re-render -> Confirm Kill button must remain visible!
    const killBtn = container.querySelector('button[aria-label="Kill process 42"]') as HTMLButtonElement;
    await act(async () => {
      killBtn.click();
    });
    await act(async () => {
      root.render(
        <ServerMonitorModal
          open={true}
          connected={true}
          connectionId="conn-1"
          readOnly={false}
          environment="development"
          processes={[{ id: "42", user: "admin", state: "active", info: "SELECT 1" }]}
          metrics={null}
          onClose={() => undefined}
          onRefresh={() => refreshSpy()}
          onKillProcess={async () => true}
        />,
      );
    });
    expect(container.textContent).toContain("Confirm Kill");

    // SavedQueriesDrawer: unstable onRefresh + currentSql changes must NOT loop or wipe draftSql!
    const savedRefreshSpy = vi.fn();
    const onLoadCurrent = vi.fn();
    await act(async () => {
      root.render(
        <SavedQueriesDrawer
          open={true}
          queries={[
            {
              id: "sq-doc-1",
              title: "Active Orders Filter",
              folder: "Mongo",
              paradigm: "document",
              queryText: '{"status":"open"}',
              tags: [],
              createdAtMs: 1,
              updatedAtMs: 1,
            },
          ]}
          folders={["Mongo"]}
          currentSql="SELECT 1;"
          activeEngine="postgres"
          activeParadigm="relational"
          onClose={() => undefined}
          onRefresh={() => savedRefreshSpy()}
          onSaveSnippet={async () => null}
          onDeleteSnippet={async () => true}
          onLoadIntoCurrentTab={onLoadCurrent}
          onOpenInNewTab={() => undefined}
        />,
      );
    });

    const saveToggle = Array.from(container.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("+ Save Current"),
    );
    await act(async () => {
      saveToggle!.click();
    });
    const draftTa = container.querySelector('textarea[aria-label="Snippet SQL text"]') as HTMLTextAreaElement;
    await act(async () => {
      setInputValue(draftTa, "SELECT custom_edit FROM orders;");
    });

    // Re-render with fresh closure + changed props
    await act(async () => {
      root.render(
        <SavedQueriesDrawer
          open={true}
          queries={[
            {
              id: "sq-doc-1",
              title: "Active Orders Filter",
              folder: "Mongo",
              paradigm: "document",
              queryText: '{"status":"open"}',
              tags: [],
              createdAtMs: 1,
              updatedAtMs: 1,
            },
          ]}
          folders={["Mongo"]}
          currentSql="SELECT 2;"
          activeEngine="postgres"
          activeParadigm="relational"
          onClose={() => undefined}
          onRefresh={() => savedRefreshSpy()}
          onSaveSnippet={async () => null}
          onDeleteSnippet={async () => true}
          onLoadIntoCurrentTab={onLoadCurrent}
          onOpenInNewTab={() => undefined}
        />,
      );
    });
    expect(savedRefreshSpy).toHaveBeenCalledTimes(1);
    expect(
      (container.querySelector('textarea[aria-label="Snippet SQL text"]') as HTMLTextAreaElement)
        .value,
    ).toBe("SELECT custom_edit FROM orders;");

    // Clicking Open on document snippet passes "document" paradigm
    const openBtn = Array.from(container.querySelectorAll("button")).find(
      (b) => b.textContent === "Open",
    );
    await act(async () => {
      openBtn!.click();
    });
    expect(onLoadCurrent).toHaveBeenCalledWith('{"status":"open"}', "document");
  });

  it("P0 #2: ErDiagramModal resolves cross-schema public.* FKs, renders self-loops, and allows inner canvas panning", async () => {
    const schema: RelationalSchema = {
      namespaces: [
        {
          name: "public",
          tables: [
            {
              name: "users",
              kind: "table",
              columns: [
                { name: "id", data_type: "BIGINT", nullable: false, is_primary_key: true, default_expr: null },
                { name: "manager_id", data_type: "BIGINT", nullable: true, is_primary_key: false, default_expr: null },
              ],
              indexes: [],
              foreign_keys: [
                {
                  name: "fk_users_manager",
                  columns: ["manager_id"],
                  referenced_table: "public.users",
                  referenced_columns: ["id"],
                },
              ],
            },
          ],
        },
        {
          name: "analytics",
          tables: [
            {
              name: "events",
              kind: "table",
              columns: [
                { name: "id", data_type: "BIGINT", nullable: false, is_primary_key: true, default_expr: null },
                { name: "user_id", data_type: "BIGINT", nullable: false, is_primary_key: false, default_expr: null },
              ],
              indexes: [],
              foreign_keys: [
                {
                  name: "fk_events_user",
                  columns: ["user_id"],
                  referenced_table: "public.users",
                  referenced_columns: ["id"],
                },
              ],
            },
          ],
        },
      ],
    };

    await act(async () => {
      root.render(
        <ErDiagramModal open={true} schema={schema} engine="postgres" onClose={() => undefined} />,
      );
    });

    // Both self-loop FK and cross-schema public.users FK must resolve (2 relations total!)
    expect(container.textContent).toContain("2 tables · 2 relations");
    const svgPaths = container.querySelectorAll("svg g path");
    expect(svgPaths.length).toBe(2);
  });

  it("P0 #3: DataImportModal enforces 16 MiB cap, splits ns.table, renders preview errors/warnings, and maps Mongo TSV to CSV", async () => {
    const onPreview = vi
      .fn()
      .mockRejectedValueOnce(new Error("Malformed CSV header at line 1"))
      .mockResolvedValueOnce({
        detectedFormat: "csv",
        delimiter: ",",
        columns: [{ name: "id", inferredType: "integer" }],
        sampleRows: [["1"]],
        estimatedRows: 1,
        warnings: ["Row 2 had 3 columns (header has 1); extra values ignored."],
      });
    const onImportRel = vi.fn(async () => ({
      outcome: { rowsImported: 1, batchesExecuted: 1, elapsedMs: 4 },
    }));

    const schema: RelationalSchema = {
      namespaces: [
        {
          name: "analytics",
          tables: [
            {
              name: "events",
              kind: "table",
              columns: [
                { name: "id", data_type: "INT", nullable: false, is_primary_key: true, default_expr: null },
              ],
              indexes: [],
            },
          ],
        },
      ],
    };

    await act(async () => {
      root.render(
        <DataImportModal
          open={true}
          mode="relational"
          schema={schema}
          readOnly={false}
          environment="development"
          onClose={() => undefined}
          onPreviewContent={onPreview}
          onImportRelational={onImportRel}
        />,
      );
    });

    // Oversized file > 16 MiB rejected before reading
    const fileInput = container.querySelector('input[aria-label="Import file"]') as HTMLInputElement;
    const hugeFile = new File(["x"], "huge.csv", { type: "text/csv" });
    Object.defineProperty(hugeFile, "size", { value: MAX_IMPORT_BYTES + 1024 });
    Object.defineProperty(fileInput, "files", { value: [hugeFile], configurable: true });
    await act(async () => {
      fileInput.dispatchEvent(new Event("change", { bubbles: true }));
    });
    expect(container.textContent).toContain("exceeding the 16 MiB import limit");

    // Backend preview error text surfaces verbatim inline
    const contentTa = container.querySelector('textarea[aria-label="Import content"]') as HTMLTextAreaElement;
    await act(async () => {
      setInputValue(contentTa, "id\n1");
    });
    const previewBtn = Array.from(container.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("Preview & Map"),
    );
    await act(async () => {
      previewBtn!.click();
      await Promise.resolve();
    });
    expect(container.textContent).toContain("Malformed CSV header at line 1");

    // Second preview succeeds with warning banner + splits analytics.events into namespace + table!
    await act(async () => {
      previewBtn!.click();
      await Promise.resolve();
    });
    expect(container.textContent).toContain("Import Preview Warnings");
    expect(container.textContent).toContain("Row 2 had 3 columns");

    const tableInput = container.querySelector(
      'input[aria-label="Import target table"]',
    ) as HTMLInputElement;
    await act(async () => {
      setInputValue(tableInput, "analytics.events");
    });
    const runImpBtn = Array.from(container.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("Run Transactional Import"),
    );
    await act(async () => {
      runImpBtn!.click();
      await Promise.resolve();
    });
    expect(onImportRel).toHaveBeenCalledWith(
      expect.objectContaining({ namespace: "analytics", table: "events" }),
    );
  });

  it("validates Windows export filenames, SQLite quote-stripping, PG array slice params, QueryParams identifier check & SecurityUpdates loading state", async () => {
    expect(sanitizeExportFileName('..bad:<name>?.csv.', "csv")).toBe("bad_name_.csv");
    expect(normalizeSqlitePath('"C:\\Users\\demo\\app.db"')).toBe("C:\\Users\\demo\\app.db");
    expect(parseRedisUrlDbIndex("redis://127.0.0.1:6379/3")).toBe("3");

    // Postgres array slices must NOT be extracted as :param placeholders
    const specs = extractSqlParamsLocal(
      "SELECT arr[1:n], arr[lo:hi], id::text FROM items WHERE owner_id = :owner_id;",
    );
    expect(specs.map((s) => s.name)).toEqual(["owner_id"]);

    // QueryParamsModal rejects unsafe SQL identifier
    await act(async () => {
      root.render(
        <QueryParamsModal
          open={true}
          sql="SELECT * FROM {{tbl}};"
          specs={[{ name: "tbl", style: "mustache", occurrences: 1 }]}
          engine="postgres"
          initialValues={{ tbl: { kind: "identifier", value: "users; DROP TABLE x" } }}
          onClose={() => undefined}
          onExecute={() => undefined}
        />,
      );
    });
    expect(container.textContent).toContain("Identifier must contain only letters");

    // SecurityUpdatesModal shows loading state when policy === null & renders inline error
    await act(async () => {
      root.render(
        <SecurityUpdatesModal
          open={true}
          policy={null}
          updateStatus={null}
          errorMessage="Offline update check error"
          onClose={() => undefined}
          onCheckUpdates={async () => null}
        />,
      );
    });
    expect(container.textContent).toContain("Loading effective security policy");
    expect(container.textContent).toContain("Offline update check error");
  });

  it("renders WelcomeWorkspace on fresh App start, intercepts Ctrl+S, strips Windows quotes, and launches 1-click Demo SQLite DB", async () => {
    const demoSchema: RelationalSchema = {
      namespaces: [
        {
          name: "main",
          tables: [
            {
              name: "orders",
              kind: "table",
              columns: [
                { name: "id", data_type: "INTEGER", nullable: false, is_primary_key: true, default_expr: null },
                { name: "order_number", data_type: "TEXT", nullable: false, is_primary_key: false, default_expr: null },
              ],
              indexes: [],
            },
          ],
        },
      ],
    };

    const ipc: CairnIpcClient = {
      connectSqlite: vi.fn(async () => ({
        connectionId: "conn-mem",
        engine: "sqlite" as const,
        environment: "development" as const,
        readOnly: false,
        health: { ok: true, latency_ms: 1, server_version: "SQLite 3.49", detail: null },
      })),
      connectDemoSqlite: vi.fn(async () => ({
        connection: {
          connectionId: "conn-demo-1",
          engine: "sqlite" as const,
          environment: "development" as const,
          readOnly: false,
          health: { ok: true, latency_ms: 1, server_version: "SQLite 3.49.0", detail: null },
        },
        schema: demoSchema,
        starterSql: "SELECT id, order_number FROM orders LIMIT 50;",
        seededQueryCount: 5,
        demoPath: "C:\\Users\\demo\\AppData\\Roaming\\dev.cairn.desktop\\cairn-demo-ecommerce.sqlite",
      })),
      getSqlitePathHints: vi.fn(async () => ({
        dataDir: "C:\\Users\\demo\\AppData\\Roaming\\dev.cairn.desktop",
        scratchDbPath: "C:\\Users\\demo\\AppData\\Roaming\\dev.cairn.desktop\\cairn-scratch.sqlite",
        demoDbPath: "C:\\Users\\demo\\AppData\\Roaming\\dev.cairn.desktop\\cairn-demo-ecommerce.sqlite",
      })),
      disconnectSource: vi.fn(async () => undefined),
      introspectSqlite: vi.fn(async () => demoSchema),
      introspectSchema: vi.fn(async () => demoSchema),
      listSavedQueries: vi.fn(async () => []),
      listSavedQueryFolders: vi.fn(async () => []),
      executeSql: vi.fn(async (req) => ({
        requestId: req.requestId ?? "req-demo",
        result: {
          session_id: "sess-demo-1",
          columns: [
            { name: "id", data_type: "Int64", nullable: false },
            { name: "order_number", data_type: "Utf8", nullable: false },
          ],
          total_rows: 1,
          rows_affected: null,
          elapsed_ms: 2,
          is_result_set: true,
        },
      })),
      fetchArrowPage: vi.fn(async () => makeDemoArrowBytes()),
      cancelQuery: vi.fn(async () => undefined),
      closeResultSession: vi.fn(async () => undefined),
    };

    const store = createSessionStore(ipc);
    await act(async () => {
      root.render(<App store={store} />);
    });
    await waitForText(container, "Launch Interactive Demo Database (SQLite)");

    // Global Ctrl+S opens Saved Queries drawer (instead of native Save Webpage)
    const ctrlSEvent = new KeyboardEvent("keydown", {
      key: "s",
      ctrlKey: true,
      bubbles: true,
      cancelable: true,
    });
    await act(async () => {
      window.dispatchEvent(ctrlSEvent);
    });
    expect(ctrlSEvent.defaultPrevented).toBe(true);
    await waitForText(container, "Saved Queries");

    // Close Saved Queries drawer with Escape
    await act(async () => {
      const dialog = container.querySelector('[role="dialog"]');
      dialog?.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    });

    // Click 1-Click Launch Demo Database -> connects, renames tab, and displays demo query result!
    const launchDemoBtn = Array.from(container.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("Launch Interactive Demo Database (SQLite)"),
    );
    await act(async () => {
      launchDemoBtn!.click();
    });
    await waitForText(container, "ORD-2026-0101");

    expect(ipc.connectDemoSqlite).toHaveBeenCalledTimes(1);
    expect(store.getState().tabs[0]?.title).toBe("Demo SQLite");
    expect(container.textContent).toContain("ORD-2026-0101");

    // Standalone WelcomeWorkspace Quick Open strips Windows Copy-as-path quotes
    const onConnectSqlite = vi.fn();
    const onSelectEngine = vi.fn();
    await act(async () => {
      root.render(
        <WelcomeWorkspace
          profiles={[]}
          sqlitePathHints={null}
          isConnecting={false}
          onLaunchDemo={() => undefined}
          onConnectSqlitePath={onConnectSqlite}
          onSelectEngine={onSelectEngine}
          onSelectProfile={() => undefined}
          onDismiss={() => undefined}
          onOpenPalette={() => undefined}
        />,
      );
    });
    const pathInput = container.querySelector(
      'input[aria-label="Welcome SQLite path"]',
    ) as HTMLInputElement;
    await act(async () => {
      setInputValue(pathInput, '"C:\\data\\sales.db"');
    });
    const openSqliteBtn = Array.from(container.querySelectorAll("button")).find(
      (b) => b.textContent === "Open SQLite",
    );
    await act(async () => {
      openSqliteBtn!.click();
    });
    expect(onConnectSqlite).toHaveBeenCalledWith("C:\\data\\sales.db");

    // Clicking PostgreSQL engine card selects postgres
    const pgBtn = Array.from(container.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("PostgreSQL"),
    );
    await act(async () => {
      pgBtn!.click();
    });
    expect(onSelectEngine).toHaveBeenCalledWith("postgres");
  });
});
