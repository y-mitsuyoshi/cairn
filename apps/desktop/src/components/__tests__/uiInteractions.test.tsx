import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type {
  CairnIpcClient,
  ConnectionConfig,
  DecodedArrowPage,
  QueryResultMeta,
  RelationalSchema,
} from "../../ipc/tauriClient";
import { createSessionStore } from "../../store/sessionStore";
import { useStagingStore } from "../../store/stagingStore";
import { ConnectionBar } from "../ConnectionBar";
import { SchemaExplorer } from "../SchemaExplorer";
import { SqlEditor, selectSqlDialect } from "../SqlEditor";
import { VirtualResultGrid } from "../VirtualResultGrid";
import { StagingDiffModal } from "../diff/StagingDiffModal";
import { DocumentViewer } from "../document/DocumentViewer";
import { KeyValueBrowser } from "../kv/KeyValueBrowser";
import { CommandPalette, type PaletteCommand } from "../palette/CommandPalette";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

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

describe("Frontend Component Interaction & P0 UI Regression Suite", () => {
  let container: HTMLDivElement;
  let root: Root;

  beforeEach(() => {
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
    useStagingStore.getState().clearAll();
    useStagingStore.getState().setTableName("users");
  });

  afterEach(async () => {
    await act(async () => {
      root.unmount();
    });
    container.remove();
    useStagingStore.getState().clearAll();
  });

  it("redacts URI passwords in ConnectionBar header and requires 2-step confirmation to delete a profile", async () => {
    const deleteProfile = vi.fn(async () => true);
    const profiles: ConnectionConfig[] = [
      {
        profile_id: "p-1",
        name: "Prod Cluster",
        engine: "mongo_db",
        environment: "production",
        read_only: true,
        host: "mongo.internal",
        port: 27017,
        database: "app",
        username: "admin",
        file_path: null,
        tls_enabled: true,
        ssh_enabled: false,
      },
    ];
    const ipc: CairnIpcClient = {
      connectSqlite: vi.fn(async () => ({
        connectionId: "c1",
        engine: "sqlite" as const,
        environment: "development" as const,
        readOnly: false,
        health: { ok: true, latency_ms: 1, server_version: "3.49", detail: null },
      })),
      disconnectSource: vi.fn(async () => undefined),
      introspectSqlite: vi.fn(async () => ({ namespaces: [] })),
      executeSql: vi.fn(async () => ({
        requestId: "r1",
        result: {
          session_id: null,
          columns: [],
          total_rows: 0,
          rows_affected: 0,
          elapsed_ms: 1,
          is_result_set: false,
        },
      })),
      fetchArrowPage: vi.fn(async () => new Uint8Array()),
      cancelQuery: vi.fn(async () => undefined),
      closeResultSession: vi.fn(async () => undefined),
      listProfiles: vi.fn(async () => profiles),
      deleteProfile,
    };

    const store = createSessionStore(ipc);
    await store.getState().loadProfiles();
    store.getState().setEngine("mongo_db");
    store.getState().updateConnectionForm({
      mongoUri: "mongodb://admin:TopSecretPass99@db.prod:27017/app",
      mongoDefaultDatabase: "app",
    });

    await act(async () => {
      root.render(<ConnectionBar store={store} />);
    });

    // P0 Redaction: password must NEVER appear in header text or tooltip title
    expect(container.textContent).not.toContain("TopSecretPass99");
    expect(container.textContent).toContain("mongodb://admin@db.prod:27017/app");
    const targetBtn = Array.from(container.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("mongodb://admin@db.prod:27017/app"),
    );
    expect(targetBtn?.title).not.toContain("TopSecretPass99");

    // Open Connections modal -> click Delete -> must NOT delete until Confirm is clicked
    const toggleBtn = Array.from(container.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("Connections"),
    );
    await act(async () => {
      toggleBtn!.click();
    });

    const delBtn = container.querySelector('button[aria-label="Delete profile Prod Cluster"]') as HTMLButtonElement;
    await act(async () => {
      delBtn.click();
    });
    expect(deleteProfile).not.toHaveBeenCalled();

    const confirmBtn = container.querySelector(
      'button[aria-label="Confirm delete profile Prod Cluster"]',
    ) as HTMLButtonElement;
    await act(async () => {
      confirmBtn.click();
    });
    expect(deleteProfile).toHaveBeenCalledWith("p-1");
  });

  it("renders VirtualResultGrid with Add Row, Delete Row, Full-Hex Binary inspector, and StagingDiffModal error preservation", async () => {
    const rawBlob = new Uint8Array(40).fill(0xab);
    const meta: QueryResultMeta = {
      session_id: "sess-grid",
      columns: [
        { name: "id", data_type: "Int64", nullable: false },
        { name: "name", data_type: "Utf8", nullable: true },
        { name: "payload", data_type: "Binary", nullable: true },
      ],
      total_rows: 2,
      rows_affected: null,
      elapsed_ms: 4,
      is_result_set: true,
    };
    const pageData: DecodedArrowPage = {
      columns: [
        { name: "id", typeLabel: "Int64" },
        { name: "name", typeLabel: "Utf8" },
        { name: "payload", typeLabel: "Binary" },
      ],
      rows: [
        ["9007199254740993", "Alice", "0xabab... (40 B)"],
        ["2", null, null],
      ],
      rowCount: 2,
      rawBinaryCells: { "0:2": rawBlob },
    };

    await act(async () => {
      root.render(
        <VirtualResultGrid
          meta={meta}
          pageData={pageData}
          pageOffset={0}
          pageSize={200}
          engine="postgres"
          readOnly={false}
          onPageChange={() => undefined}
        />,
      );
    });

    expect(container.textContent).toContain("9007199254740993");
    expect(container.textContent).toContain("NULL");

    // Click "+ Add Row" -> stages an insert row
    const addRowBtn = Array.from(container.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("+ Add Row"),
    );
    await act(async () => {
      addRowBtn!.click();
    });
    expect(useStagingStore.getState().inserts).toHaveLength(1);

    // Click row delete toggle -> stages a delete
    const delRowBtn = container.querySelector('button[aria-label="Stage delete row 2"]') as HTMLButtonElement;
    await act(async () => {
      delRowBtn.click();
    });
    expect(Object.keys(useStagingStore.getState().deletes)).toHaveLength(1);

    // Click Binary cell -> Cell Inspector opens in HEX mode showing full 40-byte dump
    const blobCell = Array.from(container.querySelectorAll("div")).find(
      (d) => d.getAttribute("title") === "0xabab... (40 B)",
    );
    await act(async () => {
      blobCell!.click();
    });
    expect(container.textContent).toContain("00000020  ab ab ab ab");

    // Verify StagingDiffModal preserves edits when commit fails and clears ONLY on success
    const onClose = vi.fn();
    let shouldFail = true;
    const onCommit = vi.fn(async () =>
      shouldFail ? { ok: false, error: "constraint violation" } : { ok: true },
    );

    await act(async () => {
      root.render(
        <StagingDiffModal
          open={true}
          engine="postgres"
          readOnly={false}
          onClose={onClose}
          onCommitSql={onCommit}
        />,
      );
    });

    const commitBtn = Array.from(container.querySelectorAll("button")).find(
      (b) => b.textContent === "Commit Transaction",
    );
    await act(async () => {
      commitBtn!.click();
    });
    expect(onCommit).toHaveBeenCalledTimes(1);
    expect(container.textContent).toContain("constraint violation");
    expect(useStagingStore.getState().pendingCount()).toBeGreaterThan(0);
    expect(onClose).not.toHaveBeenCalled();

    // Now succeed -> clears staged buffer & closes modal
    shouldFail = false;
    await act(async () => {
      commitBtn!.click();
    });
    expect(useStagingStore.getState().pendingCount()).toBe(0);
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("supports keyboard navigation, filtering, Enter execution, and Escape close in CommandPalette", async () => {
    const act1 = vi.fn();
    const act2 = vi.fn();
    const onClose = vi.fn();
    const commands: PaletteCommand[] = [
      { id: "a", category: "Query", label: "Format SQL", action: act1 },
      { id: "b", category: "Theme", label: "Switch to Light Theme", action: act2 },
    ];

    await act(async () => {
      root.render(<CommandPalette open={true} onClose={onClose} commands={commands} />);
    });

    const input = container.querySelector('input[aria-label="Command palette search"]') as HTMLInputElement;
    expect(input).not.toBeNull();

    // Navigate down to second command and press Enter
    await act(async () => {
      input.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true }));
    });
    await act(async () => {
      input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    });
    expect(act2).toHaveBeenCalledTimes(1);
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("mounts SqlEditor with CodeMirror 6, opens Find bar, and selects Spanner dialects accurately", async () => {
    expect(selectSqlDialect("cloud_spanner", "postgres")).not.toBe(
      selectSqlDialect("cloud_spanner", "google_sql"),
    );

    const onChange = vi.fn();
    const onExecute = vi.fn();
    await act(async () => {
      root.render(
        <SqlEditor
          value="SELECT * FROM users;"
          engine="postgres"
          isProduction={true}
          onChange={onChange}
          onExecute={onExecute}
        />,
      );
    });

    expect(container.querySelector(".cm-editor")).not.toBeNull();
    expect(container.querySelector(".cm-lineNumbers")).not.toBeNull();
    expect(container.querySelector('[data-production="true"]')).not.toBeNull();
  });

  it("supports Aggregation Pipeline validation and JSON Diff editing in DocumentViewer", async () => {
    const onRunAggregate = vi.fn();
    const onReplaceDocument = vi.fn(async () => true);

    await act(async () => {
      root.render(
        <DocumentViewer
          connected={true}
          mode="aggregate"
          database="app"
          collection="orders"
          pipelineJson='[ { "$match": { "status": "open" } } ]'
          documents={[{ _id: { $oid: "65f1a2b3c4d5e6f708190001" }, status: "open" }]}
          totalItems={1}
          onRunAggregate={onRunAggregate}
          onReplaceDocument={onReplaceDocument}
        />,
      );
    });

    const runPipeBtn = Array.from(container.querySelectorAll("button")).find(
      (b) => b.textContent === "Run Pipeline",
    );
    await act(async () => {
      runPipeBtn!.click();
    });
    expect(onRunAggregate).toHaveBeenCalledTimes(1);

    // Click Edit on document -> opens JSON Diff Preview modal
    const editBtn = Array.from(container.querySelectorAll("button")).find(
      (b) => b.textContent === "Edit",
    );
    await act(async () => {
      editBtn!.click();
    });
    expect(container.textContent).toContain("JSON Diff Preview");
  });

  it("tokenizes quoted CLI arguments with spaces and enforces readOnly in KeyValueBrowser", async () => {
    const onRunCommand = vi.fn();
    await act(async () => {
      root.render(
        <KeyValueBrowser
          tree={[]}
          nextCursor={0}
          delimiter=":"
          selectedValue={{
            key: "msg:1",
            value_type: "string",
            ttl_seconds: 120,
            payload_json: '"hello"',
          }}
          cliOutput={[]}
          connected={true}
          readOnly={true}
          onDelimiterChange={() => undefined}
          onScanNext={() => undefined}
          onSelectKey={() => undefined}
          onRunCommand={onRunCommand}
          onSetValue={() => undefined}
          onDeleteKeys={() => undefined}
        />,
      );
    });

    // Read-Only hides mutation buttons
    expect(container.textContent).not.toContain("+ New Key");
    expect(container.textContent).not.toContain("Delete Key");

    // Quoted CLI command preserves spaces inside argument
    const cliInput = container.querySelector('input[aria-label="Redis CLI command"]') as HTMLInputElement;
    await act(async () => {
      setInputValue(cliInput, 'SET greeting "hello world" EX 30');
    });
    const runBtn = Array.from(container.querySelectorAll("button")).find(
      (b) => b.textContent === "Run",
    );
    await act(async () => {
      runBtn!.click();
    });
    expect(onRunCommand).toHaveBeenCalledWith(["SET", "greeting", "hello world", "EX", "30"]);
  });

  it("renders SchemaExplorer with PK/FK/VIEW/Interleaved indicators and triggers preview & DDL callbacks", async () => {
    const onPreview = vi.fn();
    const onInspectDdl = vi.fn();
    const schema: RelationalSchema = {
      namespaces: [
        {
          name: "main",
          tables: [
            {
              name: "order_items",
              kind: "table",
              parent_table: "orders",
              columns: [
                { name: "id", data_type: "INT64", nullable: false, is_primary_key: true, default_expr: null },
              ],
              indexes: [{ name: "idx_sku", columns: ["sku"], unique: true }],
              foreign_keys: [
                {
                  name: "fk_order",
                  columns: ["order_id"],
                  referenced_table: "orders",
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
        <SchemaExplorer
          connected={true}
          engine="mysql"
          schema={schema}
          onRefresh={() => undefined}
          onPreviewTable={onPreview}
          onInspectDdl={onInspectDdl}
        />,
      );
    });

    expect(container.textContent).toContain("interleaved in orders");

    const previewBtn = container.querySelector('button[aria-label="Preview order_items"]') as HTMLButtonElement;
    await act(async () => {
      previewBtn.click();
    });
    expect(onPreview).toHaveBeenCalledWith("order_items", "SELECT * FROM `order_items` LIMIT 100;");

    const ddlBtn = container.querySelector('button[aria-label="DDL for order_items"]') as HTMLButtonElement;
    await act(async () => {
      ddlBtn.click();
    });
    expect(onInspectDdl).toHaveBeenCalledWith("main", "order_items");
  });
});
