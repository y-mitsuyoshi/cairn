import { CompletionContext } from "@codemirror/autocomplete";
import { EditorState } from "@codemirror/state";
import { EditorView } from "@codemirror/view";
import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type {
  AiAssistResponse,
  DecodedArrowColumn,
  DecodedArrowPage,
  QueryResultMeta,
  RelationalSchema,
} from "../../ipc/tauriClient";
import { useStagingStore } from "../../store/stagingStore";
import {
  AiAdvisorPanel,
  type AiAdvisorRequest,
} from "../ai/AiAdvisorPanel";
import { InlineAiBar, type InlineAiGenerateResult } from "../editor/InlineAiBar";
import { RecordInspectorDrawer } from "../results/RecordInspectorDrawer";
import {
  SqlEditor,
  type SqlInlineAiSelection,
  type SqlLiveTemplate,
  createLiveTemplateCompletionSource,
  resolveLiveTemplateExpansion,
} from "../SqlEditor";
import { VirtualResultGrid } from "../VirtualResultGrid";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

function setInputValue(el: HTMLInputElement | HTMLTextAreaElement, value: string): void {
  const proto =
    el instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
  const setter = Object.getOwnPropertyDescriptor(proto, "value")?.set;
  setter?.call(el, value);
  el.dispatchEvent(new Event("input", { bubbles: true }));
  el.dispatchEvent(new Event("change", { bubbles: true }));
}

function makeMeta(
  columns: { name: string; data_type: string }[],
  totalRows: number,
): QueryResultMeta {
  return {
    session_id: "sess-pro-inspector",
    columns: columns.map((c) => ({ ...c, nullable: true })),
    total_rows: totalRows,
    rows_affected: null,
    elapsed_ms: 5,
    is_result_set: true,
  };
}

function makePage(
  columns: DecodedArrowColumn[],
  rows: (string | null)[][],
  rawBinaryCells?: Record<string, Uint8Array>,
): DecodedArrowPage {
  return {
    columns,
    rows,
    rowCount: rows.length,
    ...(rawBinaryCells ? { rawBinaryCells } : {}),
  };
}

const SAMPLE_SCHEMA: RelationalSchema = {
  namespaces: [
    {
      name: "public",
      tables: [
        {
          name: "orders",
          kind: "table",
          columns: [
            {
              name: "id",
              data_type: "BIGINT",
              nullable: false,
              is_primary_key: true,
              default_expr: null,
            },
            {
              name: "customer_id",
              data_type: "BIGINT",
              nullable: false,
              is_primary_key: false,
              default_expr: null,
            },
            {
              name: "created_at",
              data_type: "TIMESTAMPTZ",
              nullable: false,
              is_primary_key: false,
              default_expr: null,
            },
          ],
          indexes: [],
        },
      ],
    },
  ],
};

describe("Pro AI & Record Inspector Components", () => {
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

  // ---------------------------------------------------------------------------
  // 1. InlineAiBar
  // ---------------------------------------------------------------------------
  describe("InlineAiBar", () => {
    it("enforces Air-Gap lock and disables generation", async () => {
      const onGenerate = vi.fn(async () => null);
      const onAccept = vi.fn();

      await act(async () => {
        root.render(
          <InlineAiBar
            open={true}
            currentSql="SELECT * FROM orders;"
            aiConfigured={true}
            airGapped={true}
            onGenerate={onGenerate}
            onAccept={onAccept}
            onClose={() => undefined}
          />,
        );
      });

      expect(container.querySelector('[data-testid="inline-ai-airgap-notice"]')?.textContent).toContain(
        "Air-Gapped offline mode",
      );
      const input = container.querySelector<HTMLInputElement>('[data-testid="inline-ai-input"]')!;
      const genBtn = container.querySelector<HTMLButtonElement>(
        '[data-testid="inline-ai-generate-btn"]',
      )!;
      expect(input.disabled).toBe(true);
      expect(genBtn.disabled).toBe(true);
      expect(onGenerate).not.toHaveBeenCalled();
    });

    it("gates schema sending with inline 1-click approval strip before calling onGenerate", async () => {
      const onApproveSchema = vi.fn();
      const onGenerate = vi.fn(async (): Promise<InlineAiGenerateResult> => ({
        proposedSql: "SELECT id, total_cents FROM orders WHERE total_cents > 100;",
        summary: "Added total_cents filter",
        rowsSent: 0,
      }));
      const onAccept = vi.fn();

      await act(async () => {
        root.render(
          <InlineAiBar
            open={true}
            currentSql="SELECT * FROM orders;"
            aiConfigured={true}
            airGapped={false}
            requireSchemaApproval={true}
            schemaApproved={false}
            tableCount={4}
            onApproveSchema={onApproveSchema}
            onGenerate={onGenerate}
            onAccept={onAccept}
            onClose={() => undefined}
          />,
        );
      });

      expect(container.querySelector('[data-testid="inline-ai-privacy-badge"]')?.textContent).toContain(
        "0 rows",
      );
      expect(container.querySelector('[data-testid="inline-ai-schema-approval"]')).not.toBeNull();

      // Typing prompt & clicking Generate while unapproved must NOT call onGenerate
      const input = container.querySelector<HTMLInputElement>('[data-testid="inline-ai-input"]')!;
      await act(async () => {
        setInputValue(input, "Filter orders over 100 cents");
      });
      await act(async () => {
        container.querySelector<HTMLButtonElement>('[data-testid="inline-ai-generate-btn"]')!.click();
      });
      expect(onGenerate).not.toHaveBeenCalled();

      // Clicking "Allow once" approves & immediately sends the prompt
      await act(async () => {
        container.querySelector<HTMLButtonElement>('[data-testid="inline-ai-allow-once"]')!.click();
      });
      expect(onApproveSchema).toHaveBeenCalledWith(false);
      expect(onGenerate).toHaveBeenCalledTimes(1);
      // NEVER silently mutates SQL!
      expect(onAccept).not.toHaveBeenCalled();
      expect(container.querySelector('[data-testid="inline-ai-diff"]')).not.toBeNull();
    });

    it("renders Before vs After line diff, supports Discard without mutating, and Accept applies cleanly", async () => {
      const onGenerate = vi.fn(async (): Promise<InlineAiGenerateResult> => ({
        proposedSql: "SELECT id, status\nFROM orders\nWHERE status = 'paid'\nLIMIT 50;",
        summary: "Filter paid orders",
      }));
      const onAccept = vi.fn();
      const onClose = vi.fn();

      await act(async () => {
        root.render(
          <InlineAiBar
            open={true}
            currentSql={"SELECT *\nFROM orders;"}
            aiConfigured={true}
            airGapped={false}
            requireSchemaApproval={false}
            schemaApproved={true}
            onGenerate={onGenerate}
            onAccept={onAccept}
            onClose={onClose}
          />,
        );
      });

      const input = container.querySelector<HTMLInputElement>('[data-testid="inline-ai-input"]')!;
      await act(async () => {
        setInputValue(input, "Only paid orders limit 50");
      });
      await act(async () => {
        container.querySelector<HTMLButtonElement>('[data-testid="inline-ai-generate-btn"]')!.click();
      });

      const diffEl = container.querySelector('[data-testid="inline-ai-diff"]');
      expect(diffEl).not.toBeNull();
      expect(diffEl!.querySelectorAll('[data-diff-kind="removed"]').length).toBeGreaterThan(0);
      expect(diffEl!.querySelectorAll('[data-diff-kind="added"]').length).toBeGreaterThan(0);
      expect(onAccept).not.toHaveBeenCalled();

      // Discard clears diff and NEVER calls onAccept
      await act(async () => {
        container.querySelector<HTMLButtonElement>('[data-testid="inline-ai-discard-btn"]')!.click();
      });
      expect(container.querySelector('[data-testid="inline-ai-diff"]')).toBeNull();
      expect(onAccept).not.toHaveBeenCalled();

      // Generate again and click Accept
      await act(async () => {
        container.querySelector<HTMLButtonElement>('[data-testid="inline-ai-generate-btn"]')!.click();
      });
      await act(async () => {
        container.querySelector<HTMLButtonElement>('[data-testid="inline-ai-accept-btn"]')!.click();
      });
      expect(onAccept).toHaveBeenCalledTimes(1);
      expect(onAccept).toHaveBeenCalledWith(
        "SELECT id, status\nFROM orders\nWHERE status = 'paid'\nLIMIT 50;",
        { from: 0, to: "SELECT *\nFROM orders;".length, isSelection: false },
      );
      expect(onClose).toHaveBeenCalledTimes(1);
    });
  });

  // ---------------------------------------------------------------------------
  // 2. AiAdvisorPanel
  // ---------------------------------------------------------------------------
  describe("AiAdvisorPanel", () => {
    it("runs index_advisor mode, renders DDL badge & Open in Editor, and NEVER auto-executes DDL", async () => {
      const analyzeCalls: AiAdvisorRequest[] = [];
      const openedInEditor: Array<{ sql: string; title?: string | undefined }> = [];

      const onAnalyze = vi.fn(async (req: AiAdvisorRequest): Promise<AiAssistResponse> => {
        analyzeCalls.push(req);
        return {
          reply: "Add a composite index on (customer_id, created_at) to eliminate the Seq Scan.",
          suggestedQueries: [
            {
              language: "sql",
              query: "CREATE INDEX CONCURRENTLY idx_orders_customer_created ON orders (customer_id, created_at DESC);",
              safety: "ddl",
              canAutoRunReadOnly: false,
              summary: "Composite lookup index",
            },
          ],
          provider: "anthropic",
          model: "claude-sonnet-4-20250514",
          contextSummary: { tablesIncluded: 1, columnsIncluded: 3, rowsSent: 0 },
        };
      });

      await act(async () => {
        root.render(
          <AiAdvisorPanel
            open={true}
            mode="index_advisor"
            onClose={() => undefined}
            aiConfigured={true}
            airGapped={false}
            engine="postgres"
            schema={SAMPLE_SCHEMA}
            tableName="orders"
            initialExplainPlan="Seq Scan on orders (cost=0.00..4210.00 rows=98000)"
            onAnalyze={onAnalyze}
            onOpenInEditor={(sql, title) => openedInEditor.push({ sql, title })}
          />,
        );
      });

      expect(container.querySelector('[data-testid="ai-advisor-privacy-badge"]')?.textContent).toContain(
        "0 rows sent",
      );

      await act(async () => {
        container.querySelector<HTMLButtonElement>('[data-testid="ai-advisor-run-btn"]')!.click();
      });

      expect(analyzeCalls).toHaveLength(1);
      expect(analyzeCalls[0]?.mode).toBe("index_advisor");
      expect(analyzeCalls[0]?.taskKind).toBe("optimize_plan");
      expect(analyzeCalls[0]?.explainPlanSummary).toContain("Seq Scan on orders");

      const sqlCard = container.querySelector('[data-testid="ai-advisor-sql-card"]');
      expect(sqlCard).not.toBeNull();
      expect(sqlCard!.getAttribute("data-safety")).toBe("ddl");
      expect(sqlCard!.textContent).toContain("DDL");
      expect(sqlCard!.textContent).toContain("CREATE INDEX CONCURRENTLY");
      // Strictly verify NO "Run" / "Execute" button exists on advisor DDL cards
      const cardButtons = Array.from(sqlCard!.querySelectorAll("button")).map((b) =>
        b.textContent?.trim(),
      );
      expect(cardButtons).not.toContain("Run");
      expect(cardButtons).not.toContain("Execute");

      await act(async () => {
        sqlCard!
          .querySelector<HTMLButtonElement>('[data-testid="ai-advisor-open-editor-btn"]')!
          .click();
      });
      expect(openedInEditor).toHaveLength(1);
      expect(openedInEditor[0]?.sql).toContain("CREATE INDEX CONCURRENTLY idx_orders_customer_created");
    });

    it("runs migration_review mode, highlights locking/data-loss/zero-downtime risks & rollback SQL", async () => {
      const openedInEditor: string[] = [];
      const onAnalyze = vi.fn(async (): Promise<AiAssistResponse> => ({
        reply: [
          "### Locking Hazards:",
          "- ALTER COLUMN TYPE acquires ACCESS EXCLUSIVE lock on orders.",
          "### Data-Loss Risks:",
          "- Dropping legacy_note permanently discards historical text.",
          "### Zero-Downtime Suggestions:",
          "- Add new column, dual-write, backfill, then swap.",
          "### Rollback SQL:",
          "```sql",
          "-- rollback",
          "ALTER TABLE orders ADD COLUMN legacy_note TEXT;",
          "```",
        ].join("\n"),
        suggestedQueries: [],
        provider: "openai",
        model: "gpt-4.1-mini",
        contextSummary: { tablesIncluded: 1, columnsIncluded: 3, rowsSent: 0 },
      }));

      await act(async () => {
        root.render(
          <AiAdvisorPanel
            open={true}
            mode="migration_review"
            onClose={() => undefined}
            aiConfigured={true}
            airGapped={false}
            engine="postgres"
            schema={SAMPLE_SCHEMA}
            initialMigrationDdl="ALTER TABLE orders DROP COLUMN legacy_note; CREATE INDEX idx_a ON orders(customer_id);"
            onAnalyze={onAnalyze}
            onOpenInEditor={(sql) => openedInEditor.push(sql)}
          />,
        );
      });

      await act(async () => {
        container.querySelector<HTMLButtonElement>('[data-testid="ai-advisor-run-btn"]')!.click();
      });

      const highlights = container.querySelector('[data-testid="ai-advisor-migration-highlights"]');
      expect(highlights).not.toBeNull();
      expect(highlights!.textContent).toContain("Locking Hazards");
      expect(highlights!.textContent).toContain("Data-Loss Risks");
      expect(highlights!.textContent).toContain("Zero-Downtime Suggestions");

      const sqlCards = container.querySelectorAll('[data-testid="ai-advisor-sql-card"]');
      expect(sqlCards.length).toBeGreaterThanOrEqual(1);
      expect(sqlCards[0]?.textContent).toContain("Rollback");
      expect(sqlCards[0]?.textContent).toContain("ALTER TABLE orders ADD COLUMN legacy_note TEXT;");

      await act(async () => {
        sqlCards[0]!
          .querySelector<HTMLButtonElement>('[data-testid="ai-advisor-open-editor-btn"]')!
          .click();
      });
      expect(openedInEditor[0]).toContain("ALTER TABLE orders ADD COLUMN legacy_note TEXT;");
    });

    it("enforces Air-Gap lock and shows BYOK setup link when unconfigured", async () => {
      const onAnalyze = vi.fn(async () => null);
      const onOpenAiSettings = vi.fn();

      // Air-Gapped
      await act(async () => {
        root.render(
          <AiAdvisorPanel
            open={true}
            mode="index_advisor"
            onClose={() => undefined}
            aiConfigured={true}
            airGapped={true}
            onAnalyze={onAnalyze}
            onOpenInEditor={() => undefined}
          />,
        );
      });

      expect(container.querySelector('[data-testid="ai-advisor-airgap-notice"]')).not.toBeNull();
      expect(
        container.querySelector<HTMLButtonElement>('[data-testid="ai-advisor-run-btn"]')!.disabled,
      ).toBe(true);
      expect(onAnalyze).not.toHaveBeenCalled();

      // Unconfigured BYOK (not air-gapped)
      await act(async () => {
        root.render(
          <AiAdvisorPanel
            open={true}
            mode="index_advisor"
            onClose={() => undefined}
            aiConfigured={false}
            airGapped={false}
            onOpenAiSettings={onOpenAiSettings}
            onAnalyze={onAnalyze}
            onOpenInEditor={() => undefined}
          />,
        );
      });

      const setupBtn = container.querySelector<HTMLButtonElement>(
        '[data-testid="ai-advisor-setup-btn"]',
      );
      expect(setupBtn).not.toBeNull();
      await act(async () => {
        setupBtn!.click();
      });
      expect(onOpenAiSettings).toHaveBeenCalledTimes(1);
    });
  });

  // ---------------------------------------------------------------------------
  // 3. RecordInspectorDrawer
  // ---------------------------------------------------------------------------
  describe("RecordInspectorDrawer", () => {
    it("renders vertical columns, filters columns, pretty-prints JSON, previews HEX, toggles UTC/Local, navigates rows, and copies JSON & escaped INSERT SQL", async () => {
      const copied: Array<{ kind: string; text: string }> = [];
      const onPrevRow = vi.fn();
      const onNextRow = vi.fn();

      const columns: DecodedArrowColumn[] = [
        { name: "id", typeLabel: "Int64" },
        { name: "customer_name", typeLabel: "Utf8" },
        { name: "payload", typeLabel: "JSONB" },
        { name: "raw_hash", typeLabel: "BYTEA" },
        { name: "created_at", typeLabel: "TIMESTAMPTZ" },
        { name: "notes", typeLabel: "Utf8" },
      ];
      const rowValues: (string | null)[] = [
        "101",
        "O'Reilly Books",
        '{"tier":"pro","items":[1,2]}',
        null,
        "2026-03-15T14:30:00Z",
        null,
      ];
      const rawBinaryByCol = { 3: new Uint8Array([0xde, 0xad, 0xbe, 0xef]) };

      await act(async () => {
        root.render(
          <RecordInspectorDrawer
            open={true}
            onClose={() => undefined}
            columns={columns}
            rowValues={rowValues}
            rawBinaryByCol={rawBinaryByCol}
            rowIndex={1}
            totalRows={5}
            tableName="public.orders"
            engine="postgres"
            canPrev={true}
            canNext={true}
            onPrevRow={onPrevRow}
            onNextRow={onNextRow}
            onCopy={(kind, text) => copied.push({ kind, text })}
          />,
        );
      });

      // Vertical column rows rendered
      expect(container.querySelector('[data-testid="record-col-row-id"]')).not.toBeNull();
      expect(container.querySelector('[data-testid="record-col-row-payload"]')).not.toBeNull();

      // JSON pretty-printed and collapsible
      const jsonPre = container.querySelector('[data-testid="record-json-pretty-payload"]');
      expect(jsonPre?.textContent).toContain('"tier": "pro"');
      await act(async () => {
        container.querySelector<HTMLButtonElement>('[data-testid="record-json-toggle-payload"]')!.click();
      });
      expect(container.querySelector('[data-testid="record-json-pretty-payload"]')).toBeNull();

      // HEX preview for binary column
      const hexPre = container.querySelector('[data-testid="record-hex-raw_hash"]');
      expect(hexPre?.textContent?.toLowerCase()).toContain("de ad be ef");

      // Timestamp UTC -> Local toggle
      const tsEl = container.querySelector('[data-testid="record-ts-created_at"]');
      expect(tsEl?.textContent).toContain("2026-03-15 14:30:00 UTC");
      await act(async () => {
        container.querySelector<HTMLButtonElement>('[data-testid="record-inspector-tz-local"]')!.click();
      });
      expect(container.querySelector('[data-testid="record-ts-created_at"]')?.textContent).not.toContain(
        "UTC",
      );

      // Filter columns by name
      const filterInput = container.querySelector<HTMLInputElement>(
        '[data-testid="record-inspector-filter"]',
      )!;
      await act(async () => {
        setInputValue(filterInput, "payload");
      });
      expect(container.querySelector('[data-testid="record-col-row-payload"]')).not.toBeNull();
      expect(container.querySelector('[data-testid="record-col-row-id"]')).toBeNull();

      // Prev / Next row navigation arrows
      await act(async () => {
        container.querySelector<HTMLButtonElement>('[data-testid="record-inspector-prev-row"]')!.click();
        container.querySelector<HTMLButtonElement>('[data-testid="record-inspector-next-row"]')!.click();
      });
      expect(onPrevRow).toHaveBeenCalledTimes(1);
      expect(onNextRow).toHaveBeenCalledTimes(1);

      // Copy as JSON & Copy as INSERT SQL (properly escaped single quote & NULL!)
      await act(async () => {
        container.querySelector<HTMLButtonElement>('[data-testid="record-inspector-copy-json"]')!.click();
        container
          .querySelector<HTMLButtonElement>('[data-testid="record-inspector-copy-insert"]')!
          .click();
      });
      expect(copied).toHaveLength(2);
      expect(JSON.parse(copied[0]!.text)).toMatchObject({
        id: "101",
        customer_name: "O'Reilly Books",
        notes: null,
      });
      expect(copied[1]!.text).toContain('INSERT INTO "public"."orders"');
      expect(copied[1]!.text).toContain("'O''Reilly Books'");
      expect(copied[1]!.text).toContain("NULL");
    });
  });

  // ---------------------------------------------------------------------------
  // 4. VirtualResultGrid: Inspect Row + AI Filter Toggle
  // ---------------------------------------------------------------------------
  describe("VirtualResultGrid enhancements", () => {
    const columns: DecodedArrowColumn[] = [
      { name: "id", typeLabel: "Int64" },
      { name: "customer", typeLabel: "Utf8" },
      { name: "meta_json", typeLabel: "JSON" },
    ];
    const meta = makeMeta(
      [
        { name: "id", data_type: "Int64" },
        { name: "customer", data_type: "Utf8" },
        { name: "meta_json", data_type: "JSON" },
      ],
      2,
    );
    const pageData = makePage(columns, [
      ["1", "Alice", '{"plan":"starter"}'],
      ["2", "Bob", '{"plan":"team"}'],
    ]);

    it("opens RecordInspectorDrawer from Inspect Row button with Prev/Next navigation and hides AI Filter when aiEnabled=false", async () => {
      await act(async () => {
        root.render(
          <VirtualResultGrid
            meta={meta}
            pageData={pageData}
            pageOffset={0}
            pageSize={100}
            aiEnabled={false}
            onAiFilterPrompt={() => undefined}
            onPageChange={() => undefined}
          />,
        );
      });

      // AI Filter pill MUST be hidden when aiEnabled=false
      expect(container.querySelector('[data-testid="grid-ai-filter-toggle"]')).toBeNull();

      // Click Inspect Row button -> opens RecordInspectorDrawer for Row #1
      const inspectBtn = container.querySelector<HTMLButtonElement>(
        '[data-testid="grid-record-inspector-btn"]',
      )!;
      expect(inspectBtn).not.toBeNull();
      await act(async () => {
        inspectBtn.click();
      });

      const drawer = container.querySelector('[data-testid="record-inspector-drawer"]');
      expect(drawer).not.toBeNull();
      expect(drawer!.textContent).toContain("Alice");

      // Navigate to Row #2 via Next Row arrow inside RecordInspectorDrawer
      await act(async () => {
        container.querySelector<HTMLButtonElement>('[data-testid="record-inspector-next-row"]')!.click();
      });
      expect(container.querySelector('[data-testid="record-inspector-drawer"]')?.textContent).toContain(
        "Bob",
      );
    });

    it("shows AI Filter toggle only when aiEnabled=true and submits prompt to onAiFilterPrompt", async () => {
      const onAiFilterPrompt = vi.fn();

      await act(async () => {
        root.render(
          <VirtualResultGrid
            meta={meta}
            pageData={pageData}
            pageOffset={0}
            pageSize={100}
            aiEnabled={true}
            onAiFilterPrompt={onAiFilterPrompt}
            onPageChange={() => undefined}
          />,
        );
      });

      const toggleBtn = container.querySelector<HTMLButtonElement>(
        '[data-testid="grid-ai-filter-toggle"]',
      )!;
      expect(toggleBtn).not.toBeNull();

      await act(async () => {
        toggleBtn.click();
      });

      const filterInput = container.querySelector<HTMLInputElement>(
        '[data-testid="grid-ai-filter-input"]',
      )!;
      expect(filterInput).not.toBeNull();

      await act(async () => {
        setInputValue(filterInput, "customers on team plan ordered by id desc");
      });
      await act(async () => {
        container.querySelector<HTMLButtonElement>('[data-testid="grid-ai-filter-submit"]')!.click();
      });

      expect(onAiFilterPrompt).toHaveBeenCalledTimes(1);
      expect(onAiFilterPrompt).toHaveBeenCalledWith("customers on team plan ordered by id desc");
    });
  });

  // ---------------------------------------------------------------------------
  // 5. SqlEditor: Live Templates ($0 cursor) & Mod-i Inline AI Binding
  // ---------------------------------------------------------------------------
  describe("SqlEditor Pro enhancements", () => {
    it("expands live templates with $0 cursor positioning and registers snippet autocomplete", () => {
      const expanded = resolveLiveTemplateExpansion("SELECT $0 FROM orders WHERE id = 1;");
      expect(expanded).toEqual({
        text: "SELECT  FROM orders WHERE id = 1;",
        cursorOffset: 7,
      });

      const templates: SqlLiveTemplate[] = [
        {
          trigger: "selw",
          label: "SELECT ... WHERE",
          body: "SELECT *\nFROM $0\nWHERE 1 = 1;",
          description: "Quick SELECT template",
        },
      ];
      const source = createLiveTemplateCompletionSource(() => templates);
      const state = EditorState.create({ doc: "selw" });
      const ctx = new CompletionContext(state, 4, true);
      const result = source(ctx);
      expect(result).not.toBeNull();
      expect(result!.from).toBe(0);
      expect(result!.options).toHaveLength(1);
      expect(result!.options[0]?.type).toBe("snippet");
      expect(result!.options[0]?.label).toBe("selw");

      // Verify apply inserts body without $0 and places cursor cleanly at $0 offset
      const host = document.createElement("div");
      document.body.appendChild(host);
      const view = new EditorView({ state, parent: host });
      const applyFn = result!.options[0]?.apply;
      expect(typeof applyFn).toBe("function");
      if (typeof applyFn === "function") {
        applyFn(view, result!.options[0]!, 0, 4);
      }
      expect(view.state.doc.toString()).toBe("SELECT *\nFROM \nWHERE 1 = 1;");
      expect(view.state.selection.main.head).toBe("SELECT *\nFROM ".length);
      view.destroy();
      host.remove();
    });

    it("invokes onOpenInlineAi on Ctrl+I / Cmd+I (Mod-i) with current SQL and selection offsets", async () => {
      const inlineCalls: SqlInlineAiSelection[] = [];

      await act(async () => {
        root.render(
          <SqlEditor
            value="SELECT * FROM orders;"
            onChange={() => undefined}
            onExecute={() => undefined}
            onOpenInlineAi={(info) => inlineCalls.push(info)}
            liveTemplates={[
              { trigger: "ctes", label: "CTE Skeleton", body: "WITH cte AS (\n  $0\n)\nSELECT * FROM cte;" },
            ]}
          />,
        );
      });

      const cmContent = container.querySelector<HTMLElement>(".cm-content")!;
      expect(cmContent).not.toBeNull();
      await act(async () => {
        cmContent.dispatchEvent(
          new KeyboardEvent("keydown", {
            key: "i",
            ctrlKey: true,
            bubbles: true,
            cancelable: true,
          }),
        );
      });

      // On macOS jsdom Mod-i maps to Meta, on Linux/Windows jsdom Mod-i maps to Ctrl.
      if (inlineCalls.length === 0) {
        await act(async () => {
          cmContent.dispatchEvent(
            new KeyboardEvent("keydown", {
              key: "i",
              metaKey: true,
              bubbles: true,
              cancelable: true,
            }),
          );
        });
      }

      expect(inlineCalls).toHaveLength(1);
      expect(inlineCalls[0]).toMatchObject({
        sql: "SELECT * FROM orders;",
        selectedText: "",
        from: 0,
        to: 0,
      });
    });
  });
});
