import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type {
  CairnIpcClient,
  ConnectionConfig,
  DecodedArrowPage,
  ExplainPlanResult,
  QueryResultMeta,
  RelationalSchema,
} from "../../ipc/tauriClient";
import { createSessionStore } from "../../store/sessionStore";
import { useStagingStore } from "../../store/stagingStore";
import { ConnectionBar } from "../ConnectionBar";
import { SqlEditor } from "../SqlEditor";
import { VirtualResultGrid } from "../VirtualResultGrid";
import { DocumentViewer } from "../document/DocumentViewer";
import { KeyValueBrowser } from "../kv/KeyValueBrowser";
import { DataImportModal } from "../modals/DataImportModal";
import { ErDiagramModal } from "../modals/ErDiagramModal";
import { ExplainPlanModal } from "../modals/ExplainPlanModal";
import { KnownHostsModal } from "../modals/KnownHostsModal";
import { QueryParamsModal } from "../modals/QueryParamsModal";
import { SavedQueriesDrawer } from "../modals/SavedQueriesDrawer";
import { SecurityUpdatesModal } from "../modals/SecurityUpdatesModal";
import { ServerMonitorModal } from "../modals/ServerMonitorModal";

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

describe("Round 2 Pro UI/UX Components & P0 Regression Suite", () => {
  let container: HTMLDivElement;
  let root: Root;

  beforeEach(() => {
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
    useStagingStore.getState().clearAll();
    useStagingStore.getState().setTableName("audit_logs");
  });

  afterEach(async () => {
    await act(async () => {
      root.unmount();
    });
    container.remove();
    useStagingStore.getState().clearAll();
  });

  it("mounts SqlEditor cleanly in Light and Dark mode with per-tab EditorState isolation", async () => {
    const onChange = vi.fn();
    const onExecute = vi.fn();

    await act(async () => {
      root.render(
        <SqlEditor
          tabId="tab-a"
          value="SELECT id, name FROM users WHERE active = TRUE;"
          engine="postgres"
          theme="light"
          onChange={onChange}
          onExecute={onExecute}
        />,
      );
    });
    expect(container.querySelector(".cm-editor")).not.toBeNull();

    // Switch to dark mode and a second tabId -> mounts smoothly with distinct state
    await act(async () => {
      root.render(
        <SqlEditor
          tabId="tab-b"
          value="SELECT 1;"
          engine="sqlite"
          theme="dark"
          onChange={onChange}
          onExecute={onExecute}
        />,
      );
    });
    expect(container.querySelector(".cm-editor")).not.toBeNull();
  });

  it("derives ConnectionBar TLS/SSH badges from connectedMeta and disables profile click while connected", async () => {
    const profiles: ConnectionConfig[] = [
      {
        profile_id: "p1",
        name: "Dev PG",
        engine: "postgres",
        environment: "development",
        read_only: false,
        host: "db.local",
        port: 5432,
        database: "dev",
        username: "dev",
        file_path: null,
        tls_enabled: false,
        ssh_enabled: false,
      },
    ];
    const ipc: CairnIpcClient = {
      connectSqlite: vi.fn(async () => ({
        connectionId: "conn-1",
        engine: "sqlite" as const,
        environment: "development" as const,
        readOnly: false,
        health: { ok: true, latency_ms: 1, server_version: "SQLite 3.49", detail: null },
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
    };

    const store = createSessionStore(ipc);
    await store.getState().loadProfiles();
    await store.getState().connect();

    // Flipping unsaved form tlsEnabled while connected to SQLite must NOT show TLS badge!
    store.getState().updateConnectionForm({ tlsEnabled: true, sshEnabled: true });

    await act(async () => {
      root.render(<ConnectionBar store={store} />);
    });

    const headerBadges = Array.from(container.querySelectorAll("header span")).map((s) =>
      s.textContent?.trim(),
    );
    expect(headerBadges).not.toContain("TLS");
    expect(headerBadges).not.toContain("SSH");

    // Open Connections modal -> profile button must be disabled while connected
    const cfgBtn = Array.from(container.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("Connections"),
    );
    await act(async () => {
      cfgBtn!.click();
    });
    const profBtn = Array.from(container.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("Dev PG"),
    ) as HTMLButtonElement;
    expect(profBtn.disabled).toBe(true);
  });

  it("supports BigInt sort, PK-less warning, empty-string +NEW insert, Column Stats popover, keyboard nav & Visual Filter in VirtualResultGrid", async () => {
    const schema: RelationalSchema = {
      namespaces: [
        {
          name: "main",
          tables: [
            {
              name: "audit_logs",
              kind: "table",
              columns: [
                { name: "seq_id", data_type: "BIGINT", nullable: false, is_primary_key: false, default_expr: null },
                { name: "msg", data_type: "TEXT", nullable: true, is_primary_key: false, default_expr: null },
              ],
              indexes: [],
            },
          ],
        },
      ],
    };
    const meta: QueryResultMeta = {
      session_id: "sess-v2",
      columns: [
        { name: "seq_id", data_type: "Int64", nullable: false },
        { name: "msg", data_type: "Utf8", nullable: true },
      ],
      total_rows: 2,
      rows_affected: null,
      elapsed_ms: 2,
      is_result_set: true,
    };
    const pageData: DecodedArrowPage = {
      columns: [
        { name: "seq_id", typeLabel: "Int64" },
        { name: "msg", typeLabel: "Utf8" },
      ],
      rows: [
        ["9007199254740993", "second"],
        ["9007199254740992", "first"],
      ],
      rowCount: 2,
    };
    const onRunVisualSql = vi.fn();

    await act(async () => {
      root.render(
        <VirtualResultGrid
          meta={meta}
          pageData={pageData}
          pageOffset={0}
          pageSize={200}
          engine="postgres"
          schema={schema}
          readOnly={false}
          onPageChange={() => undefined}
          onRunVisualSql={onRunVisualSql}
        />,
      );
    });

    // PK-less warning banner renders
    expect(container.textContent).toContain("No primary key detected");

    // Click seq_id header to sort ascending -> 9007199254740992 must come BEFORE 9007199254740993
    const seqHeaderBtn = Array.from(container.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("seq_id"),
    );
    await act(async () => {
      seqHeaderBtn!.click();
    });
    const gridCells = Array.from(container.querySelectorAll('[role="gridcell"]')).map((el) =>
      el.getAttribute("title"),
    );
    expect(gridCells[0]).toBe("9007199254740992");
    expect(gridCells[2]).toBe("9007199254740993");

    // Open Column Statistics Σ popover
    const statsBtn = container.querySelector(
      'button[aria-label="Column stats for seq_id"]',
    ) as HTMLButtonElement;
    await act(async () => {
      statsBtn.click();
    });
    expect(container.textContent).toContain("Column Statistics: seq_id");
    expect(container.textContent).toContain("Top Value Distribution");

    // Add Row + toggle NULL off to insert empty string "" cleanly
    const addRowBtn = Array.from(container.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("+ Add Row"),
    );
    await act(async () => {
      addRowBtn!.click();
    });
    const toggleNullBtn = container.querySelector(
      'button[aria-label="Toggle NULL for new row 1 msg"]',
    ) as HTMLButtonElement;
    await act(async () => {
      toggleNullBtn.click();
    });
    expect(useStagingStore.getState().inserts[0]?.values["msg"]).toBe("");

    // Visual Filter bar -> Run Visual Query
    const visualBtn = Array.from(container.querySelectorAll("button")).find(
      (b) => b.textContent === "Visual Filter",
    );
    await act(async () => {
      visualBtn!.click();
    });
    const runVisualBtn = Array.from(container.querySelectorAll("button")).find(
      (b) => b.textContent === "Run Visual Query",
    );
    await act(async () => {
      runVisualBtn!.click();
    });
    expect(onRunVisualSql).toHaveBeenCalledWith(
      expect.stringContaining('SELECT * FROM "audit_logs"'),
    );

    // Keyboard navigation on role="grid"
    const gridEl = container.querySelector('[role="grid"]') as HTMLDivElement;
    await act(async () => {
      gridEl.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true }));
    });
    expect(container.querySelector('aside[aria-label="Cell Inspector"]')).not.toBeNull();
  });

  it("enforces Policy Confirmation in DocumentViewer and validates ZSet scores & Truncated warning in KeyValueBrowser", async () => {
    const onInsertDoc = vi.fn(async () => false);
    const onConfirmDoc = vi.fn();

    await act(async () => {
      root.render(
        <DocumentViewer
          connected={true}
          environment="production"
          database="prod"
          collection="orders"
          documents={[]}
          totalItems={0}
          pendingConfirmation={{
            kind: "insert",
            documentJson: "{}",
            reason: "Production insert requires approval",
          }}
          onInsertDocument={onInsertDoc}
          onConfirmPendingAction={onConfirmDoc}
        />,
      );
    });

    expect(container.textContent).toContain("Production insert requires approval");
    const confirmDocBtn = Array.from(container.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("Confirm & Execute"),
    );
    await act(async () => {
      confirmDocBtn!.click();
    });
    expect(onConfirmDoc).toHaveBeenCalledTimes(1);

    // Open Insert Doc modal -> must pass confirmedDangerous = false even on production!
    const insertBtn = Array.from(container.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("+ Insert Doc"),
    );
    await act(async () => {
      insertBtn!.click();
    });
    const submitInsertBtn = Array.from(container.querySelectorAll("button")).find(
      (b) => b.textContent === "Insert Document",
    );
    await act(async () => {
      submitInsertBtn!.click();
    });
    expect(onInsertDoc).toHaveBeenCalledWith(expect.any(String), false);

    // KeyValueBrowser: invalid ZSet score rejected + Truncated badge + Cluster cursor token
    const onSetValue = vi.fn(async () => true);
    await act(async () => {
      root.render(
        <KeyValueBrowser
          tree={[]}
          nextCursor={0}
          nextCursorToken="node1:42"
          delimiter=":"
          connected={true}
          environment="production"
          selectedValue={{
            key: "leaderboard:global",
            value_type: "z_set",
            ttl_seconds: 300,
            payload_json: JSON.stringify([{ member: "alice", score: 100 }]),
            total_count: 5000,
            truncated: true,
          }}
          cliOutput={[]}
          onDelimiterChange={() => undefined}
          onScanNext={() => undefined}
          onSelectKey={() => undefined}
          onRunCommand={() => undefined}
          onSetValue={onSetValue}
        />,
      );
    });

    expect(container.textContent).toContain("SCAN cursor=node1:42");
    expect(container.textContent).toContain("Truncated");

    const editValBtn = Array.from(container.querySelectorAll("button")).find(
      (b) => b.textContent === "Edit Value",
    );
    await act(async () => {
      editValBtn!.click();
    });

    // Acknowledge truncated overwrite, enter invalid NaN score, try saving -> rejected inline!
    const ackBox = container.querySelector('input[type="checkbox"]') as HTMLInputElement;
    await act(async () => {
      ackBox.click();
    });
    const scoreInput = container.querySelector(
      'input[aria-label="ZSet score 1"]',
    ) as HTMLInputElement;
    await act(async () => {
      setInputValue(scoreInput, "not-a-number");
    });
    const saveValBtn = Array.from(container.querySelectorAll("button")).find(
      (b) => b.textContent === "Save Value",
    );
    await act(async () => {
      saveValBtn!.click();
    });
    expect(onSetValue).not.toHaveBeenCalled();
    expect(container.textContent).toContain("Invalid ZSet score");
  });

  it("renders all 7 new Pro modals/drawers and KnownHosts Trust Host flow cleanly", async () => {
    const schema: RelationalSchema = {
      namespaces: [
        {
          name: "main",
          tables: [
            {
              name: "orders",
              kind: "table",
              columns: [{ name: "id", data_type: "INT64", nullable: false, is_primary_key: true, default_expr: null }],
              indexes: [],
            },
            {
              name: "order_items",
              kind: "table",
              parent_table: "orders",
              columns: [
                { name: "id", data_type: "INT64", nullable: false, is_primary_key: true, default_expr: null },
                { name: "order_id", data_type: "INT64", nullable: false, is_primary_key: false, default_expr: null },
              ],
              indexes: [],
              foreign_keys: [
                { name: "fk_o", columns: ["order_id"], referenced_table: "orders", referenced_columns: ["id"] },
              ],
            },
          ],
        },
      ],
    };

    // 1. ER Diagram Modal
    await act(async () => {
      root.render(
        <ErDiagramModal open={true} schema={schema} engine="cloud_spanner" onClose={() => undefined} />,
      );
    });
    expect(container.textContent).toContain("ER Schema Diagram");
    expect(container.textContent).toContain("2 tables");
    expect(container.textContent).toContain("INTLV");

    // 2. Explain Plan Modal
    const plan: ExplainPlanResult = {
      engine: "postgres",
      analyzed: true,
      planningTimeMs: 0.8,
      executionTimeMs: 14.2,
      rootNodes: [
        {
          id: "r0",
          nodeType: "Seq Scan",
          relation: "orders",
          totalCost: 250.5,
          planRows: 100,
          actualRows: 5000,
          actualTimeMs: 14.1,
          warnings: [],
          children: [],
        },
      ],
      warnings: [],
      rawPlan: "Seq Scan on orders",
    };
    await act(async () => {
      root.render(<ExplainPlanModal open={true} plan={plan} onClose={() => undefined} />);
    });
    expect(container.textContent).toContain("PostgreSQL");
    expect(container.textContent).toContain("Seq Scan");
    expect(container.querySelector('[data-scan-severity="full-scan"]')).not.toBeNull();
    expect(container.textContent).toContain("Row Estimate Drift");

    // 3. Saved Queries Drawer
    const onSaveSnippet = vi.fn(async () => null);
    await act(async () => {
      root.render(
        <SavedQueriesDrawer
          open={true}
          queries={[]}
          folders={[]}
          currentSql="SELECT 1;"
          activeEngine="postgres"
          activeParadigm="relational"
          onClose={() => undefined}
          onRefresh={() => undefined}
          onSaveSnippet={onSaveSnippet}
          onDeleteSnippet={async () => true}
          onLoadIntoCurrentTab={() => undefined}
          onOpenInNewTab={() => undefined}
        />,
      );
    });
    expect(container.textContent).toContain("PostgreSQL Active Queries");

    // 4. Query Params Modal
    const onExecParams = vi.fn();
    await act(async () => {
      root.render(
        <QueryParamsModal
          open={true}
          sql="SELECT * FROM users WHERE id = :uid;"
          specs={[{ name: "uid", style: "colon", occurrences: 1 }]}
          engine="postgres"
          onClose={() => undefined}
          onExecute={onExecParams}
        />,
      );
    });
    const paramInput = container.querySelector('input[aria-label="Value for uid"]') as HTMLInputElement;
    await act(async () => {
      setInputValue(paramInput, "alice");
    });
    const execParamBtn = Array.from(container.querySelectorAll("button")).find(
      (b) => b.textContent === "Execute with Parameters",
    );
    await act(async () => {
      execParamBtn!.click();
    });
    expect(onExecParams).toHaveBeenCalledWith({ uid: { kind: "string", value: "alice" } });

    // 5. Data Import Modal
    const onPreview = vi.fn(async () => ({
      detectedFormat: "csv",
      delimiter: ",",
      columns: [{ name: "id", inferredType: "integer" }],
      sampleRows: [["1"]],
      estimatedRows: 1,
    }));
    const onImportRel = vi.fn(async (req) =>
      req.confirmedDangerous
        ? { outcome: { rowsImported: 1, batchesExecuted: 1, elapsedMs: 5 } }
        : { needsConfirmation: true, error: "Production import requires confirmation" },
    );
    await act(async () => {
      root.render(
        <DataImportModal
          open={true}
          mode="relational"
          initialTable="users"
          readOnly={false}
          environment="production"
          onClose={() => undefined}
          onPreviewContent={onPreview}
          onImportRelational={onImportRel}
        />,
      );
    });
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
    const runImpBtn = Array.from(container.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("Run Transactional Import"),
    );
    await act(async () => {
      runImpBtn!.click();
      await Promise.resolve();
    });
    expect(container.textContent).toContain("Confirm & Import");

    // 6. Server Monitor Modal
    const onKill = vi.fn(async () => true);
    await act(async () => {
      root.render(
        <ServerMonitorModal
          open={true}
          connected={true}
          readOnly={false}
          environment="development"
          processes={[{ id: "901", user: "admin", state: "active", info: "SELECT pg_sleep(10)" }]}
          metrics={{
            engine: "postgres",
            summary: "PostgreSQL 17",
            metrics: [{ key: "conns", label: "Active Connections", value: "4", category: "connections" }],
            collectedAtMs: Date.now(),
          }}
          onClose={() => undefined}
          onRefresh={() => undefined}
          onKillProcess={onKill}
        />,
      );
    });
    const killBtn = container.querySelector('button[aria-label="Kill process 901"]') as HTMLButtonElement;
    await act(async () => {
      killBtn.click();
    });
    const confirmKillBtn = Array.from(container.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("Confirm Kill"),
    );
    await act(async () => {
      confirmKillBtn!.click();
    });
    expect(onKill).toHaveBeenCalledWith("901", true);

    // 7. Security & Updates Modal
    const onCheckUpdates = vi.fn(async () => ({
      allowed: false,
      updateAvailable: false,
      currentVersion: "0.1.0",
      latestVersion: null,
      reason: "Blocked by Air-Gapped policy",
      airGapped: true,
      managedByEnterprisePolicy: true,
      requireSignedVersion: true,
    }));
    await act(async () => {
      root.render(
        <SecurityUpdatesModal
          open={true}
          policy={{
            airGapped: true,
            updaterEnabled: false,
            requireSignedVersion: true,
            enforceReadOnlyProduction: true,
            managedByEnterprisePolicy: true,
            telemetryEnabled: false,
          }}
          updateStatus={null}
          onClose={() => undefined}
          onCheckUpdates={onCheckUpdates}
        />,
      );
    });
    expect(container.textContent).toContain("Zero Telemetry");
    const checkUpdBtn = Array.from(container.querySelectorAll("button")).find(
      (b) => b.textContent === "Check for Updates",
    );
    await act(async () => {
      checkUpdBtn!.click();
    });
    expect(onCheckUpdates).toHaveBeenCalledTimes(1);

    // 8. KnownHostsModal + Trust Host
    const onTrustHost = vi.fn(async () => true);
    await act(async () => {
      root.render(
        <KnownHostsModal
          open={true}
          hosts={[]}
          onClose={() => undefined}
          onRefresh={() => undefined}
          onTrustHost={onTrustHost}
          onRemoveHost={() => undefined}
        />,
      );
    });
    await act(async () => {
      setInputValue(
        container.querySelector('input[aria-label="Trust SSH host"]') as HTMLInputElement,
        "bastion.internal",
      );
      setInputValue(
        container.querySelector(
          'input[aria-label="Trust SSH SHA-256 fingerprint"]',
        ) as HTMLInputElement,
        "SHA256:abcdef123456",
      );
    });
    const trustBtn = Array.from(container.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("+ Trust Host"),
    );
    await act(async () => {
      trustBtn!.click();
      await Promise.resolve();
    });
    expect(onTrustHost).toHaveBeenCalledWith("bastion.internal", "SHA256:abcdef123456", {
      port: 22,
      keyType: "ssh-ed25519",
    });
  });
});
