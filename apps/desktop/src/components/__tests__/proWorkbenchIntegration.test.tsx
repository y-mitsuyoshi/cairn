import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";

import { App } from "../../App";
import { preloadAllLocales, useI18nStore } from "../../i18n";
import type {
  ActiveSessionsResponse,
  AiAssistRequest,
  AiAssistResponse,
  AiConfigView,
  CairnIpcClient,
  DbObjectsResponse,
  RelationalSchema,
} from "../../ipc/tauriClient";
import { DEFAULT_AI_PROVIDER_PRESETS } from "../../ipc/tauriClient";
import { createSessionStore } from "../../store/sessionStore";
import { useStagingStore } from "../../store/stagingStore";
import { useToastStore } from "../../store/toastStore";
import { SAVED_WORKSPACES_STORAGE_KEY } from "../../utils/liveTemplates";
import { ExplainPlanModal } from "../modals/ExplainPlanModal";
import { SchemaDiffModal } from "../modals/SchemaDiffModal";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const SAMPLE_SCHEMA: RelationalSchema = {
  namespaces: [
    {
      name: "public",
      tables: [
        {
          name: "users",
          kind: "table",
          columns: [
            { name: "id", data_type: "BIGINT", nullable: false, is_primary_key: true, default_expr: null },
            { name: "email", data_type: "TEXT", nullable: false, is_primary_key: false, default_expr: null },
            { name: "status", data_type: "TEXT", nullable: true, is_primary_key: false, default_expr: null },
          ],
          indexes: [{ name: "idx_users_email", columns: ["email"], unique: true }],
          foreign_keys: [],
        },
        {
          name: "orders",
          kind: "table",
          columns: [
            { name: "id", data_type: "BIGINT", nullable: false, is_primary_key: true, default_expr: null },
            { name: "user_id", data_type: "BIGINT", nullable: false, is_primary_key: false, default_expr: null },
            { name: "amount_cents", data_type: "INTEGER", nullable: false, is_primary_key: false, default_expr: null },
          ],
          indexes: [],
          foreign_keys: [
            {
              name: "fk_orders_user",
              columns: ["user_id"],
              referenced_table: "users",
              referenced_columns: ["id"],
            },
          ],
        },
      ],
    },
  ],
};

const SAMPLE_DB_OBJECTS: DbObjectsResponse = {
  views: [
    {
      kind: "view",
      schema: "public",
      name: "active_users_v",
      definition: "CREATE VIEW public.active_users_v AS SELECT id, email FROM users WHERE status = 'active';",
    },
  ],
  routines: [
    {
      kind: "function",
      schema: "public",
      name: "calc_order_total",
      language: "plpgsql",
      returnType: "INTEGER",
      definition: "CREATE FUNCTION public.calc_order_total(uid BIGINT) RETURNS INTEGER AS $$ SELECT SUM(amount_cents) FROM orders WHERE user_id = uid; $$ LANGUAGE sql;",
    },
  ],
  triggers: [
    {
      kind: "trigger",
      schema: "public",
      name: "trg_orders_audit",
      tableName: "orders",
      definition: "CREATE TRIGGER trg_orders_audit AFTER INSERT ON orders FOR EACH ROW EXECUTE FUNCTION audit_orders();",
    },
  ],
  sequences: [
    {
      kind: "sequence",
      schema: "public",
      name: "orders_id_seq",
      definition: "CREATE SEQUENCE public.orders_id_seq START WITH 1 INCREMENT BY 1;",
    },
  ],
  warnings: [],
};

const SAMPLE_ACTIVE_SESSIONS: ActiveSessionsResponse = {
  sessions: [
    {
      pid: "4201",
      user: "analyst",
      database: "app_db",
      state: "active",
      durationMs: 1420,
      queryPreview: "SELECT * FROM orders WHERE amount_cents > 1000",
      isCairnTracked: true,
    },
  ],
  warnings: [],
};

function makeConfiguredAiConfig(airGapped = false): AiConfigView {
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
    airGapped,
    blockedByAirGap: airGapped,
    providerPresets: DEFAULT_AI_PROVIDER_PRESETS,
  };
}

function makeMockIpc(overrides: Partial<CairnIpcClient> = {}): CairnIpcClient {
  return {
    connectSqlite: vi.fn(async () => ({
      connectionId: "conn-pro-1",
      engine: "postgres" as const,
      environment: "development" as const,
      readOnly: false,
      health: { ok: true, latency_ms: 4, server_version: "16.2", detail: null },
    })),
    disconnectSource: vi.fn(async () => undefined),
    introspectSqlite: vi.fn(async () => SAMPLE_SCHEMA),
    introspectSchema: vi.fn(async () => SAMPLE_SCHEMA),
    executeSql: vi.fn(async () => ({
      requestId: "req-1",
      result: {
        session_id: null,
        columns: [],
        total_rows: 0,
        rows_affected: 0,
        elapsed_ms: 2,
        is_result_set: false,
      },
    })),
    fetchArrowPage: vi.fn(async () => new Uint8Array()),
    cancelQuery: vi.fn(async () => undefined),
    closeResultSession: vi.fn(async () => undefined),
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
    listProfiles: vi.fn(async () => []),
    getAiConfig: vi.fn(async () => makeConfiguredAiConfig(false)),
    listDbObjectsIpc: vi.fn(async () => SAMPLE_DB_OBJECTS),
    listActiveSessionsIpc: vi.fn(async () => SAMPLE_ACTIVE_SESSIONS),
    aiAssist: vi.fn(async (req: AiAssistRequest): Promise<AiAssistResponse> => ({
      reply: "Proposed update",
      suggestedQueries: [
        {
          language: "sql",
          query:
            req.taskKind === "inline_edit"
              ? "SELECT id, email FROM users WHERE status = 'active' LIMIT 50;"
              : "CREATE INDEX CONCURRENTLY idx_orders_user_id ON orders (user_id);",
          safety: req.taskKind === "inline_edit" ? "read" : "ddl",
          canAutoRunReadOnly: req.taskKind === "inline_edit",
          summary: "Optimized query",
        },
      ],
      provider: "anthropic",
      model: "claude-sonnet-4-20250514",
      usage: { inputTokens: 120, outputTokens: 45 },
      contextSummary: { tablesIncluded: 2, columnsIncluded: 6, rowsSent: 0 },
    })),
    ...overrides,
  };
}

async function flushUi(rounds = 4): Promise<void> {
  for (let i = 0; i < rounds; i++) {
    await act(async () => {
      await new Promise((r) => setTimeout(r, 10));
    });
  }
}

function setInputValue(el: HTMLInputElement, value: string): void {
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set;
  setter?.call(el, value);
  el.dispatchEvent(new Event("input", { bubbles: true }));
  el.dispatchEvent(new Event("change", { bubbles: true }));
}

describe("Wave-2 Pro Workbench Integration", () => {
  let container: HTMLDivElement;
  let root: Root;

  // Preload all lazy chunks in beforeAll so Vitest teardown never hits EnvironmentTeardownError.
  beforeAll(async () => {
    await Promise.all([
      preloadAllLocales(),
      import("../SqlEditor"),
      import("../VirtualResultGrid"),
      import("../editor/InlineAiBar"),
      import("../ai/AiAdvisorPanel"),
      import("../modals/VisualQueryBuilderModal"),
      import("../modals/ImportWizardModal"),
      import("../modals/MockDataModal"),
      import("../modals/ActivityMonitorModal"),
      import("../modals/SchemaDiffModal"),
      import("../modals/ExplainPlanModal"),
      import("../palette/CommandPalette"),
      import("../cloud/CloudExplorerModal"),
    ]);
  });

  beforeEach(async () => {
    await useI18nStore.getState().setLocale("en");
    useStagingStore.getState().clearAll();
    useToastStore.setState({ toasts: [] });
    window.localStorage.removeItem(SAVED_WORKSPACES_STORAGE_KEY);
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
  });

  afterEach(async () => {
    await act(async () => {
      root.unmount();
    });
    container.remove();
    window.localStorage.removeItem(SAVED_WORKSPACES_STORAGE_KEY);
    vi.restoreAllMocks();
  });

  it("opens VisualQueryBuilderModal, ImportWizardModal, MockDataModal, ActivityMonitorModal, and AiAdvisorPanel via Tools menu & Cmd+K", async () => {
    const ipc = makeMockIpc();
    const store = createSessionStore(ipc);
    store.setState({
      connection: {
        connectionId: "conn-pro-1",
        engine: "postgres",
        environment: "development",
        readOnly: false,
        health: { ok: true, latency_ms: 4, server_version: "16.2", detail: null },
      },
      schema: SAMPLE_SCHEMA,
      workspaceMode: "query",
      sql: "SELECT * FROM users;",
      aiConfig: makeConfiguredAiConfig(false),
    });

    await act(async () => {
      root.render(<App store={store} />);
    });
    await flushUi();

    const openToolsMenu = async () => {
      const btn = container.querySelector<HTMLButtonElement>('button[aria-label="Tools"]');
      expect(btn).not.toBeNull();
      await act(async () => {
        btn!.click();
      });
      await flushUi(2);
    };

    const closeTopModal = async () => {
      await act(async () => {
        window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
      });
      await flushUi(2);
    };

    // 1. Visual Query Builder via Tools menu
    await openToolsMenu();
    const qbBtn = container.querySelector<HTMLButtonElement>('[data-testid="tools-query-builder-btn"]');
    expect(qbBtn).not.toBeNull();
    await act(async () => {
      qbBtn!.click();
    });
    await flushUi();
    expect(container.textContent).toContain("Visual Query Builder");
    await closeTopModal();

    // 2. Import Wizard via Tools menu
    await openToolsMenu();
    const importBtn = container.querySelector<HTMLButtonElement>('[data-testid="tools-import-wizard-btn"]');
    expect(importBtn).not.toBeNull();
    await act(async () => {
      importBtn!.click();
    });
    await flushUi();
    expect(container.textContent).toContain("Import Wizard");
    await closeTopModal();

    // 3. Mock Data Generator via Tools menu
    await openToolsMenu();
    const mockBtn = container.querySelector<HTMLButtonElement>('[data-testid="tools-mock-data-btn"]');
    expect(mockBtn).not.toBeNull();
    await act(async () => {
      mockBtn!.click();
    });
    await flushUi();
    expect(container.textContent).toContain("Mock Data Generator");
    await closeTopModal();

    // 4. Activity Monitor via Tools menu (triggers list_active_sessions_ipc)
    await openToolsMenu();
    const actBtn = container.querySelector<HTMLButtonElement>('[data-testid="tools-activity-monitor-btn"]');
    expect(actBtn).not.toBeNull();
    await act(async () => {
      actBtn!.click();
    });
    await flushUi();
    expect(ipc.listActiveSessionsIpc).toHaveBeenCalledWith({ connectionId: "conn-pro-1" });
    expect(container.textContent).toContain("4201");
    await closeTopModal();

    // 5. AI Index Advisor via Cmd+K Command Palette
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent("keydown", { key: "k", ctrlKey: true, bubbles: true }));
    });
    await flushUi();
    const paletteInput = container.querySelector<HTMLInputElement>('input[aria-label="Command palette search"]');
    expect(paletteInput).not.toBeNull();
    await act(async () => {
      setInputValue(paletteInput!, "AI Index Advisor");
    });
    await flushUi(2);
    await act(async () => {
      paletteInput!.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    });
    await flushUi();
    expect(container.querySelector('[data-testid="ai-advisor-panel"]')).not.toBeNull();
    await closeTopModal();
  });

  it("InlineAiBar opens on Cmd/Ctrl+I, enforces Air-Gap & schema approval, shows Before/After diff, and updates SQL on Accept", async () => {
    const aiSpy = vi.fn(async (_req: AiAssistRequest): Promise<AiAssistResponse> => ({
      reply: "Filtered active users",
      suggestedQueries: [
        {
          language: "sql",
          query: "SELECT id, email FROM users WHERE status = 'active' LIMIT 50;",
          safety: "read",
          canAutoRunReadOnly: true,
        },
      ],
      provider: "anthropic",
      model: "claude-sonnet-4-20250514",
      contextSummary: { tablesIncluded: 2, columnsIncluded: 6, rowsSent: 0 },
    }));
    const ipc = makeMockIpc({ aiAssist: aiSpy });
    const store = createSessionStore(ipc);
    store.setState({
      connection: {
        connectionId: "conn-pro-1",
        engine: "postgres",
        environment: "development",
        readOnly: false,
        health: { ok: true, latency_ms: 4, server_version: "16.2", detail: null },
      },
      schema: SAMPLE_SCHEMA,
      workspaceMode: "query",
      sql: "SELECT * FROM users;",
      aiConfig: makeConfiguredAiConfig(false),
      aiRequireSchemaApproval: true,
      aiSchemaApprovedForSession: false,
    });

    await act(async () => {
      root.render(<App store={store} />);
    });
    await flushUi();

    // Open Inline AI via Ctrl+I
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent("keydown", { key: "i", ctrlKey: true, bubbles: true }));
    });
    await flushUi();

    expect(container.querySelector('[data-testid="inline-ai-bar"]')).not.toBeNull();
    expect(container.querySelector('[data-testid="inline-ai-privacy-badge"]')?.textContent).toContain("0 rows");

    // 1. Air-Gap enforcement check
    await act(async () => {
      store.setState({
        appSettings: { ...store.getState().appSettings, air_gapped: true },
        aiConfig: makeConfiguredAiConfig(true),
      });
    });
    await flushUi(2);
    expect(container.querySelector('[data-testid="inline-ai-airgap-notice"]')).not.toBeNull();
    expect(container.querySelector<HTMLInputElement>('[data-testid="inline-ai-input"]')?.disabled).toBe(true);

    // Disable Air-Gap to test Schema Approval + Before/After Diff + Accept
    await act(async () => {
      store.setState({
        appSettings: { ...store.getState().appSettings, air_gapped: false },
        aiConfig: makeConfiguredAiConfig(false),
      });
    });
    await flushUi(2);

    const input = container.querySelector<HTMLInputElement>('[data-testid="inline-ai-input"]')!;
    await act(async () => {
      setInputValue(input, "filter active users only");
    });
    const genBtn = container.querySelector<HTMLButtonElement>('[data-testid="inline-ai-generate-btn"]')!;
    await act(async () => {
      genBtn.click();
    });
    await flushUi(2);

    // Schema approval gate blocks before calling aiAssist
    expect(aiSpy).not.toHaveBeenCalled();
    const allowOnceBtn = container.querySelector<HTMLButtonElement>('[data-testid="inline-ai-allow-once"]');
    expect(allowOnceBtn).not.toBeNull();

    // Approve schema once -> executes inline_edit & shows diff
    await act(async () => {
      allowOnceBtn!.click();
    });
    await flushUi();

    expect(aiSpy).toHaveBeenCalledTimes(1);
    expect(aiSpy.mock.calls[0]?.[0]?.taskKind).toBe("inline_edit");
    expect(container.querySelector('[data-testid="inline-ai-diff"]')).not.toBeNull();

    // Accept updates SQL in editor store
    const acceptBtn = container.querySelector<HTMLButtonElement>('[data-testid="inline-ai-accept-btn"]')!;
    await act(async () => {
      acceptBtn.click();
    });
    await flushUi();

    expect(store.getState().sql).toBe(
      "SELECT id, email FROM users WHERE status = 'active' LIMIT 50;",
    );
  });

  it("Schema Explorer renders Views, Routines, Triggers, Sequences and opens DDL in a new SQL tab", async () => {
    const ipc = makeMockIpc();
    const store = createSessionStore(ipc);
    store.setState({
      connection: {
        connectionId: "conn-pro-1",
        engine: "postgres",
        environment: "development",
        readOnly: false,
        health: { ok: true, latency_ms: 4, server_version: "16.2", detail: null },
      },
      schema: SAMPLE_SCHEMA,
      workspaceMode: "query",
      sql: "SELECT 1;",
    });

    await act(async () => {
      root.render(<App store={store} />);
    });
    await flushUi();

    // All 4 object group headers exist
    expect(container.querySelector('[data-testid="schema-objects-views"]')).not.toBeNull();
    expect(container.querySelector('[data-testid="schema-objects-routines"]')).not.toBeNull();
    expect(container.querySelector('[data-testid="schema-objects-triggers"]')).not.toBeNull();
    expect(container.querySelector('[data-testid="schema-objects-sequences"]')).not.toBeNull();

    // Lazy-loaded on first expand
    expect(ipc.listDbObjectsIpc).not.toHaveBeenCalled();
    const viewsToggle = container.querySelector<HTMLButtonElement>(
      '[data-testid="schema-objects-toggle-views"]',
    )!;
    await act(async () => {
      viewsToggle.click();
    });
    await flushUi();

    expect(ipc.listDbObjectsIpc).toHaveBeenCalledTimes(1);
    expect(container.querySelector('[data-testid="schema-object-item-views-active_users_v"]')).not.toBeNull();

    // Expand Routines, Triggers, Sequences too
    for (const group of ["routines", "triggers", "sequences"] as const) {
      const btn = container.querySelector<HTMLButtonElement>(
        `[data-testid="schema-objects-toggle-${group}"]`,
      )!;
      await act(async () => {
        btn.click();
      });
    }
    await flushUi(2);
    expect(container.querySelector('[data-testid="schema-object-item-routines-calc_order_total"]')).not.toBeNull();
    expect(container.querySelector('[data-testid="schema-object-item-triggers-trg_orders_audit"]')).not.toBeNull();
    expect(container.querySelector('[data-testid="schema-object-item-sequences-orders_id_seq"]')).not.toBeNull();

    // Clicking an object opens its DDL cleanly in a new SQL tab
    const initialTabCount = store.getState().tabs.length;
    const triggerBtn = container.querySelector<HTMLButtonElement>(
      '[data-testid="schema-object-item-triggers-trg_orders_audit"]',
    )!;
    await act(async () => {
      triggerBtn.click();
    });
    await flushUi(2);

    expect(store.getState().tabs.length).toBe(initialTabCount + 1);
    expect(store.getState().sql).toContain("CREATE TRIGGER trg_orders_audit");
  });

  it("saves and restores Workspace snapshots with zero secrets persisted", () => {
    const ipc = makeMockIpc();
    const store = createSessionStore(ipc);

    // Put sensitive credentials in form state & SQL
    store.setState({
      password: "super-secret-db-password",
      cloudApiToken: "tok_secret_999",
    });
    store.getState().renameTab(store.getState().activeTabId, "Analytics");
    store.getState().setSql("SELECT * FROM users; -- password='secret_inline_pw'");
    const tab2Id = store.getState().addTab("relational", "Orders");
    store.getState().setSql("SELECT id, amount_cents FROM orders LIMIT 25;");

    const snap = store.getState().saveCurrentWorkspace("Sprint Review");
    expect(snap).not.toBeNull();
    expect(snap?.tabs.length).toBe(2);

    // Verify raw localStorage payload has ZERO secrets
    const persistedRaw = window.localStorage.getItem(SAVED_WORKSPACES_STORAGE_KEY) ?? "";
    expect(persistedRaw).not.toContain("super-secret-db-password");
    expect(persistedRaw).not.toContain("tok_secret_999");
    expect(persistedRaw).not.toContain("secret_inline_pw");

    // Mutate current tabs, then restore snapshot
    store.getState().setSql("SELECT 999;");
    void store.getState().closeTab(tab2Id);
    expect(store.getState().tabs.length).toBe(1);

    const restored = store.getState().restoreSavedWorkspace(snap!.id);
    expect(restored).toBe(true);
    expect(store.getState().tabs.map((t) => t.title)).toEqual(["Analytics", "Orders"]);
    expect(store.getState().sql).toBe("SELECT id, amount_cents FROM orders LIMIT 25;");
  });

  it("SchemaDiffModal Review with AI and ExplainPlanModal AI Index Advisor trigger advisor callbacks", async () => {
    const onReviewWithAi = vi.fn();
    const onOpenIndexAdvisor = vi.fn();

    await act(async () => {
      root.render(
        <SchemaDiffModal
          open={true}
          tabs={[
            {
              id: "t1",
              title: "Dev",
              schema: SAMPLE_SCHEMA,
              connection: { connectionId: "c1", engine: "postgres" },
            },
            {
              id: "t2",
              title: "Prod",
              schema: { namespaces: [{ name: "public", tables: [] }] },
              connection: { connectionId: "c2", engine: "postgres" },
            },
          ] as unknown as Parameters<typeof SchemaDiffModal>[0]["tabs"]}
          engine="postgres"
          onClose={() => undefined}
          onOpenSqlInEditor={() => undefined}
          onReviewWithAi={onReviewWithAi}
        />,
      );
    });
    await flushUi();

    const reviewBtn = container.querySelector<HTMLButtonElement>(
      '[data-testid="schema-diff-review-ai-btn"]',
    );
    expect(reviewBtn).not.toBeNull();
    await act(async () => {
      reviewBtn!.click();
    });
    expect(onReviewWithAi).toHaveBeenCalledTimes(1);
    expect(onReviewWithAi.mock.calls[0]?.[0]).toContain("CREATE TABLE");

    // Verify ExplainPlanModal AI Index Advisor button
    await act(async () => {
      root.render(
        <ExplainPlanModal
          open={true}
          plan={{
            engine: "postgres",
            analyzed: true,
            planningTimeMs: 0.4,
            executionTimeMs: 18.2,
            rootNodes: [
              {
                id: "n1",
                nodeType: "Seq Scan",
                relation: "orders",
                totalCost: 240.5,
                planRows: 5000,
                actualRows: 4800,
                warnings: [],
                children: [],
              },
            ],
            warnings: [],
            rawPlan: "Seq Scan on orders (cost=0.00..240.50 rows=5000)",
          }}
          onClose={() => undefined}
          onOpenIndexAdvisor={onOpenIndexAdvisor}
        />,
      );
    });
    await flushUi();

    const indexAdvisorBtn = container.querySelector<HTMLButtonElement>(
      '[data-testid="explain-index-advisor-btn"]',
    );
    expect(indexAdvisorBtn).not.toBeNull();
    await act(async () => {
      indexAdvisorBtn!.click();
    });
    expect(onOpenIndexAdvisor).toHaveBeenCalledTimes(1);
    expect(onOpenIndexAdvisor.mock.calls[0]?.[0]).toContain("Seq Scan on orders");
  });

  it("opens CloudExplorerModal when clicking WelcomeWorkspace inline Cloud button", async () => {
    const ipc = makeMockIpc();
    const store = createSessionStore(ipc);

    await act(async () => {
      root.render(<App store={store} />);
    });
    await flushUi();

    const welcomeCloudBtn = container.querySelector<HTMLButtonElement>(
      '[data-testid="welcome-cloud-btn"]',
    );
    expect(welcomeCloudBtn).not.toBeNull();

    await act(async () => {
      welcomeCloudBtn!.click();
    });
    await flushUi();

    const dialog = container.querySelector<HTMLElement>(
      '[role="dialog"][aria-label="Cloud Explorer"]',
    );
    expect(dialog).not.toBeNull();
    expect(dialog!.textContent).toContain("AWS");
    expect(dialog!.textContent).toContain("GCP");
    expect(dialog!.textContent).toContain("Azure");
  });

  it("renders localized Japanese empty result prompt and modal labels for VisualQueryBuilder, ImportWizard, MockData, and ActivityMonitor", async () => {
    await useI18nStore.getState().setLocale("ja");
    const ipc = makeMockIpc();
    const store = createSessionStore(ipc);
    store.setState({
      connection: {
        connectionId: "conn-pro-ja",
        engine: "postgres",
        environment: "development",
        readOnly: false,
        health: { ok: true, latency_ms: 4, server_version: "16.2", detail: null },
      },
      schema: SAMPLE_SCHEMA,
      workspaceMode: "query",
      sql: "SELECT * FROM users;",
    });

    await act(async () => {
      root.render(<App store={store} />);
    });
    await flushUi();

    expect(container.textContent).toContain("SQL クエリを実行すると、ここに結果が表示されます。");
    expect(container.textContent).not.toContain("Apache Arrow Binary IPC");

    const openToolsMenu = async () => {
      const btn = container.querySelector<HTMLButtonElement>('button[aria-label="ツール"]');
      expect(btn).not.toBeNull();
      await act(async () => {
        btn!.click();
      });
      await flushUi(2);
    };
    const closeTopModal = async () => {
      await act(async () => {
        window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
      });
      await flushUi(2);
    };

    // Visual Query Builder localized labels
    await openToolsMenu();
    await act(async () => {
      container.querySelector<HTMLButtonElement>('[data-testid="tools-query-builder-btn"]')!.click();
    });
    await flushUi();
    expect(container.textContent).toContain("基準テーブル");
    expect(container.textContent).toContain("SQL プレビュー");
    await closeTopModal();

    // Import Wizard localized labels
    await openToolsMenu();
    await act(async () => {
      container.querySelector<HTMLButtonElement>('[data-testid="tools-import-wizard-btn"]')!.click();
    });
    await flushUi();
    expect(container.textContent).toContain("1. ソース選択");
    expect(container.textContent).toContain("ファイルを選択");
    await closeTopModal();

    // Mock Data localized labels
    await openToolsMenu();
    await act(async () => {
      container.querySelector<HTMLButtonElement>('[data-testid="tools-mock-data-btn"]')!.click();
    });
    await flushUi();
    expect(container.textContent).toContain("カラム生成ルール");
    expect(container.textContent).toContain("トランザクションで実行");
    await closeTopModal();

    // Activity Monitor localized labels
    await openToolsMenu();
    await act(async () => {
      container.querySelector<HTMLButtonElement>('[data-testid="tools-activity-monitor-btn"]')!.click();
    });
    await flushUi();
    expect(container.textContent).toContain("件のアクティブセッション");
    expect(container.textContent).toContain("cairn 追跡のみ");
    await closeTopModal();
  });
});
