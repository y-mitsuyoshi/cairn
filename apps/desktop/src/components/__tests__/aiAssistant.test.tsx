import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";

import { App } from "../../App";
import {
  type AiAssistRequest,
  type AiAssistResponse,
  type AiConfigView,
  type AiProviderId,
  type CairnIpcClient,
  type ConnectResponse,
  DEFAULT_AI_PROVIDER_PRESETS,
  type ExplainPlanResult,
  type SaveAiConfigRequest,
  type TestAiConnectionRequest,
} from "../../ipc/tauriClient";
import { createSessionStore, MAX_AI_MESSAGES_PER_TAB } from "../../store/sessionStore";
import { AiAssistantDrawer } from "../ai/AiAssistantDrawer";
import { ExplainPlanModal } from "../modals/ExplainPlanModal";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

// Preload lazy workspace modules before mounting <App /> so Vitest never tears down jsdom
// while dynamic imports (e.g. CodeMirror inside SqlEditor) are still resolving.
beforeAll(async () => {
  await Promise.all([
    import("../SqlEditor"),
    import("../VirtualResultGrid"),
    import("../ai/AiAssistantDrawer"),
  ]);
});

function makeAiConfig(overrides: Partial<AiConfigView> = {}): AiConfigView {
  const provider: AiProviderId = overrides.provider ?? "anthropic";
  const preset =
    DEFAULT_AI_PROVIDER_PRESETS.find((p) => p.id === provider) ?? DEFAULT_AI_PROVIDER_PRESETS[0]!;
  const hasApiKey = overrides.hasApiKey ?? false;
  const hasAwsSecretKey = overrides.hasAwsSecretKey ?? false;
  const hasAwsSessionToken = overrides.hasAwsSessionToken ?? false;
  return {
    provider,
    model: overrides.model ?? preset.defaultModel,
    effectiveModel: overrides.effectiveModel ?? overrides.model ?? preset.defaultModel,
    baseUrl: overrides.baseUrl ?? null,
    awsRegion: overrides.awsRegion ?? "us-east-1",
    awsAccessKeyId: overrides.awsAccessKeyId ?? null,
    maxTokens: overrides.maxTokens ?? 2048,
    includeSchemaContext: overrides.includeSchemaContext ?? true,
    hasApiKey,
    hasAwsSecretKey,
    hasAwsSessionToken,
    airGapped: overrides.airGapped ?? false,
    blockedByAirGap: overrides.blockedByAirGap ?? false,
    providerPresets: DEFAULT_AI_PROVIDER_PRESETS,
    providerCredentials: overrides.providerCredentials ?? {
      anthropic: { hasApiKey: provider === "anthropic" && hasApiKey, hasAwsSecretKey: false, hasAwsSessionToken: false },
      openai: { hasApiKey: provider === "openai" && hasApiKey, hasAwsSecretKey: false, hasAwsSessionToken: false },
      gemini: { hasApiKey: provider === "gemini" && hasApiKey, hasAwsSecretKey: false, hasAwsSessionToken: false },
      bedrock: {
        hasApiKey: false,
        hasAwsSecretKey: provider === "bedrock" && hasAwsSecretKey,
        hasAwsSessionToken: provider === "bedrock" && hasAwsSessionToken,
      },
      openai_compatible: {
        hasApiKey: provider === "openai_compatible" && hasApiKey,
        hasAwsSecretKey: false,
        hasAwsSessionToken: false,
      },
    },
  };
}

function makeMockIpc(overrides: Partial<CairnIpcClient> = {}): CairnIpcClient {
  const defaultResp = (engine: ConnectResponse["engine"]): ConnectResponse => ({
    connectionId: `conn-${engine}`,
    engine,
    environment: "development",
    readOnly: false,
    health: { ok: true, latency_ms: 3, server_version: "3.46.0", detail: null },
  });

  return {
    connectSqlite: vi.fn(async () => defaultResp("sqlite")),
    disconnectSource: vi.fn(async () => undefined),
    introspectSqlite: vi.fn(async () => ({
      namespaces: [
        {
          name: "main",
          tables: [
            {
              name: "orders",
              kind: "table",
              columns: [
                {
                  name: "id",
                  data_type: "INTEGER",
                  nullable: false,
                  is_primary_key: true,
                  default_expr: null,
                },
                {
                  name: "total_cents",
                  data_type: "INTEGER",
                  nullable: false,
                  is_primary_key: false,
                  default_expr: null,
                },
              ],
              indexes: [],
            },
            {
              name: "customers",
              kind: "table",
              columns: [
                {
                  name: "id",
                  data_type: "INTEGER",
                  nullable: false,
                  is_primary_key: true,
                  default_expr: null,
                },
              ],
              indexes: [],
            },
          ],
        },
      ],
    })),
    introspectSchema: vi.fn(async () => ({
      namespaces: [
        {
          name: "main",
          tables: [
            {
              name: "orders",
              kind: "table",
              columns: [
                {
                  name: "id",
                  data_type: "INTEGER",
                  nullable: false,
                  is_primary_key: true,
                  default_expr: null,
                },
              ],
              indexes: [],
            },
            {
              name: "customers",
              kind: "table",
              columns: [
                {
                  name: "id",
                  data_type: "INTEGER",
                  nullable: false,
                  is_primary_key: true,
                  default_expr: null,
                },
              ],
              indexes: [],
            },
          ],
        },
      ],
    })),
    executeSql: vi.fn(async () => ({
      requestId: "req-1",
      result: {
        session_id: null,
        columns: [],
        total_rows: 0,
        rows_affected: 0,
        elapsed_ms: 2,
        is_result_set: true,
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
    saveAiConfig: vi.fn(async (req: SaveAiConfigRequest) =>
      makeAiConfig({
        provider: req.provider,
        model: req.model ?? "",
        baseUrl: req.baseUrl ?? null,
        awsRegion: req.awsRegion ?? "us-east-1",
        awsAccessKeyId: req.awsAccessKeyId ?? null,
        hasApiKey: req.provider !== "bedrock" && Boolean(req.apiKey),
        hasAwsSecretKey: req.provider === "bedrock" && Boolean(req.awsSecretAccessKey),
        hasAwsSessionToken: req.provider === "bedrock" && Boolean(req.awsSessionToken),
      }),
    ),
    clearAiCredentials: vi.fn(async (provider: AiProviderId) =>
      makeAiConfig({
        provider,
        hasApiKey: false,
        hasAwsSecretKey: false,
        hasAwsSessionToken: false,
      }),
    ),
    testAiConnection: vi.fn(async (req?: TestAiConnectionRequest | null) => ({
      ok: true,
      provider: req?.provider ?? "anthropic",
      model: req?.model ?? "claude-sonnet-4-20250514",
      latencyMs: 118,
      detail: "Connected successfully (OK)",
    })),
    aiAssist: vi.fn(async (req: AiAssistRequest): Promise<AiAssistResponse> => ({
      reply: `Handled ${req.taskKind}`,
      suggestedQueries: [
        {
          language: "sql",
          query: "SELECT * FROM orders ORDER BY id DESC LIMIT 10;",
          safety: "read",
          canAutoRunReadOnly: true,
          summary: "Recent orders",
        },
      ],
      provider: "anthropic",
      model: "claude-sonnet-4-20250514",
      usage: { inputTokens: 120, outputTokens: 42 },
      contextSummary: { tablesIncluded: 2, columnsIncluded: 3, rowsSent: 0 },
    })),
    ...overrides,
  };
}

function setInputValue(el: HTMLInputElement | HTMLTextAreaElement, value: string): void {
  const proto =
    el instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
  const setter = Object.getOwnPropertyDescriptor(proto, "value")?.set;
  setter?.call(el, value);
  el.dispatchEvent(new Event("input", { bubbles: true }));
  el.dispatchEvent(new Event("change", { bubbles: true }));
}

describe("Round-6 BYOK AI Assistant UI & Store", () => {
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

  it("supports switching across all 5 BYOK providers, saving to OS Keychain, testing connection, and removing keys", async () => {
    const savedCalls: SaveAiConfigRequest[] = [];
    const clearedProviders: AiProviderId[] = [];
    const testCalls: Array<TestAiConnectionRequest | null | undefined> = [];

    let currentConfig = makeAiConfig({ provider: "anthropic", hasApiKey: false });
    const ipc = makeMockIpc({
      getAiConfig: vi.fn(async () => currentConfig),
      saveAiConfig: vi.fn(async (req) => {
        savedCalls.push(req);
        currentConfig = makeAiConfig({
          provider: req.provider,
          ...(req.model ? { model: req.model } : {}),
          baseUrl: req.baseUrl ?? null,
          awsRegion: req.awsRegion ?? "us-east-1",
          awsAccessKeyId: req.awsAccessKeyId ?? null,
          hasApiKey: req.provider !== "bedrock" && Boolean(req.apiKey),
          hasAwsSecretKey: req.provider === "bedrock" && Boolean(req.awsSecretAccessKey),
          hasAwsSessionToken: req.provider === "bedrock" && Boolean(req.awsSessionToken),
        });
        return currentConfig;
      }),
      clearAiCredentials: vi.fn(async (provider) => {
        clearedProviders.push(provider);
        currentConfig = makeAiConfig({
          provider,
          hasApiKey: false,
          hasAwsSecretKey: false,
          hasAwsSessionToken: false,
        });
        return currentConfig;
      }),
      testAiConnection: vi.fn(async (req) => {
        testCalls.push(req);
        return {
          ok: true,
          provider: req?.provider ?? "bedrock",
          model: req?.model ?? "us.anthropic.claude-sonnet-4-20250514-v1:0",
          latencyMs: 95,
          detail: "Bedrock Converse OK",
        };
      }),
    });

    const store = createSessionStore(ipc);
    store.getState().openAiDrawer("settings");

    await act(async () => {
      root.render(
        <AiAssistantDrawer
          open={true}
          store={store}
          onClose={() => store.getState().closeAiDrawer()}
        />,
      );
    });

    // Initially Anthropic with no key saved
    expect(container.querySelector('[data-testid="ai-keychain-status"]')?.textContent).toContain(
      "No key saved",
    );

    // Switch Anthropic -> Bedrock -> Gemini -> OpenAI -> OpenAI-Compatible -> Bedrock
    const clickProvider = async (id: AiProviderId) => {
      const btn = container.querySelector<HTMLButtonElement>(`button[data-provider="${id}"]`);
      expect(btn).not.toBeNull();
      await act(async () => {
        btn!.click();
      });
    };

    await clickProvider("bedrock");
    expect(container.querySelector("#ai-aws-region")).not.toBeNull();
    expect(container.querySelector("#ai-aws-access-key")).not.toBeNull();
    expect(container.querySelector("#ai-aws-secret-key")).not.toBeNull();
    expect(container.querySelector("#ai-aws-session-token")).not.toBeNull();

    await clickProvider("gemini");
    expect(container.querySelector("#ai-api-key")).not.toBeNull();
    expect(container.querySelector("#ai-base-url")).toBeNull();

    await clickProvider("openai");
    expect(container.querySelector("#ai-api-key")).not.toBeNull();

    await clickProvider("openai_compatible");
    expect(container.querySelector("#ai-base-url")).not.toBeNull();

    // Switch back to Bedrock and save credentials with a custom typed model ID (no <select> dropdown)
    await clickProvider("bedrock");
    expect(container.querySelector("select#ai-model-select")).toBeNull();
    const modelInput = container.querySelector<HTMLInputElement>("#ai-model-input");
    expect(modelInput).not.toBeNull();
    await act(async () => {
      setInputValue(modelInput!, "us.anthropic.claude-custom-v2:0");
      setInputValue(container.querySelector<HTMLInputElement>("#ai-aws-region")!, "ap-northeast-1");
      setInputValue(
        container.querySelector<HTMLInputElement>("#ai-aws-access-key")!,
        "AKIAIOSFODNN7EXAMPLE",
      );
      setInputValue(
        container.querySelector<HTMLInputElement>("#ai-aws-secret-key")!,
        "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
      );
    });

    const saveBtn = Array.from(container.querySelectorAll("button")).find(
      (b) => b.textContent?.trim() === "Save",
    );
    expect(saveBtn).toBeDefined();
    await act(async () => {
      saveBtn!.click();
    });

    expect(savedCalls).toHaveLength(1);
    expect(savedCalls[0]?.provider).toBe("bedrock");
    expect(savedCalls[0]?.model).toBe("us.anthropic.claude-custom-v2:0");
    expect(savedCalls[0]?.awsRegion).toBe("ap-northeast-1");
    expect(savedCalls[0]?.awsAccessKeyId).toBe("AKIAIOSFODNN7EXAMPLE");
    expect(savedCalls[0]?.awsSecretAccessKey).toBe("wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY");

    // Keychain badge updates and secret input is cleared (never displayed back!)
    expect(container.querySelector('[data-testid="ai-keychain-status"]')?.textContent).toContain(
      "Saved in OS Keychain",
    );
    expect(container.querySelector<HTMLInputElement>("#ai-aws-secret-key")?.value).toBe("");
    expect(container.textContent).not.toContain("wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY");

    // Click Test Connection
    const testBtn = Array.from(container.querySelectorAll("button")).find(
      (b) => b.textContent?.trim() === "Test Connection",
    );
    await act(async () => {
      testBtn!.click();
    });
    expect(testCalls).toHaveLength(1);
    expect(container.querySelector('[data-testid="ai-test-result"]')?.textContent).toContain(
      "95 ms",
    );
    expect(container.querySelector('[data-testid="ai-test-result"]')?.textContent).toContain(
      "Bedrock Converse OK",
    );

    // Click Remove Keys
    const removeBtn = Array.from(container.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("Remove Keys"),
    );
    await act(async () => {
      removeBtn!.click();
    });
    expect(clearedProviders).toEqual(["bedrock"]);
    expect(container.querySelector('[data-testid="ai-keychain-status"]')?.textContent).toContain(
      "No key saved",
    );
  });

  it("sends schema-only context (0 rows), renders safety badges, handles Insert/Run, and auto-runs ONLY safe READ queries", async () => {
    const assistCalls: AiAssistRequest[] = [];
    const executedSqls: Array<{ sql: string; confirmedDangerous?: boolean | undefined }> = [];

    let nextResponse: AiAssistResponse = {
      reply: "Here are read, write, and destructive examples.",
      suggestedQueries: [
        {
          language: "sql",
          query: "SELECT id, total_cents FROM orders LIMIT 5;",
          safety: "read",
          canAutoRunReadOnly: true,
          summary: "Safe read",
        },
        {
          language: "sql",
          query: "UPDATE orders SET total_cents = 0 WHERE id = 1;",
          safety: "write",
          canAutoRunReadOnly: false,
          summary: "Write query",
        },
        {
          language: "sql",
          query: "DROP TABLE orders;",
          safety: "destructive",
          canAutoRunReadOnly: false,
          summary: "Destructive DDL",
        },
      ],
      provider: "anthropic",
      model: "claude-sonnet-4-20250514",
      contextSummary: { tablesIncluded: 2, columnsIncluded: 3, rowsSent: 0 },
    };

    const ipc = makeMockIpc({
      getAiConfig: vi.fn(async () => makeAiConfig({ provider: "anthropic", hasApiKey: true })),
      aiAssist: vi.fn(async (req) => {
        assistCalls.push(req);
        return nextResponse;
      }),
      executeSql: vi.fn(async (req) => {
        executedSqls.push({ sql: req.sql, confirmedDangerous: req.confirmedDangerous });
        return {
          requestId: "req-exec",
          result: {
            session_id: null,
            columns: [],
            total_rows: 1,
            rows_affected: null,
            elapsed_ms: 4,
            is_result_set: true,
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

    // Privacy bar shows exact schema-only scope with 0 rows sent
    expect(container.querySelector('[data-testid="ai-privacy-bar"]')?.textContent).toContain(
      "Schema only · 2 tables · 0 rows sent",
    );

    // Send a prompt via composer
    const composer = container.querySelector("textarea")!;
    await act(async () => {
      setInputValue(composer, "Show top orders");
    });
    const sendBtn = Array.from(container.querySelectorAll("button")).find(
      (b) => b.textContent?.trim() === "Send",
    )!;
    await act(async () => {
      sendBtn.click();
    });

    // AI Security Layer: first schema read requires explicit inline approval
    const schemaPermCard = container.querySelector('[data-testid="ai-permission-card"]');
    expect(schemaPermCard).not.toBeNull();
    expect(assistCalls).toHaveLength(0);
    const allowSchemaBtn = Array.from(schemaPermCard!.querySelectorAll("button")).find(
      (b) => b.textContent?.trim() === "Allow once",
    )!;
    await act(async () => {
      allowSchemaBtn.click();
    });

    expect(assistCalls).toHaveLength(1);
    expect(assistCalls[0]?.includeSchemaContext).toBe(true);
    expect(assistCalls[0]?.sessionId).toBe("conn-sqlite");

    // Verify READ / WRITE / DESTRUCTIVE badges rendered
    const cards = Array.from(container.querySelectorAll('[data-testid="ai-suggested-query"]'));
    expect(cards).toHaveLength(3);
    expect(cards[0]?.getAttribute("data-safety")).toBe("read");
    expect(cards[0]?.textContent).toContain("READ");
    expect(cards[1]?.getAttribute("data-safety")).toBe("write");
    expect(cards[1]?.textContent).toContain("WRITE");
    expect(cards[2]?.getAttribute("data-safety")).toBe("destructive");
    expect(cards[2]?.textContent).toContain("DESTRUCTIVE");

    // Click Insert on first card -> updates editor SQL without executing
    const insertBtn = Array.from(cards[0]!.querySelectorAll("button")).find(
      (b) => b.textContent?.trim() === "Insert",
    )!;
    await act(async () => {
      insertBtn.click();
    });
    expect(store.getState().sql).toBe("SELECT id, total_cents FROM orders LIMIT 5;");
    expect(executedSqls).toHaveLength(0);

    // Click Run on first card -> requires explicit inline approval, then executes via real policy-gated executor (confirmedDangerous: false)
    const runBtn = Array.from(cards[0]!.querySelectorAll("button")).find(
      (b) => b.textContent?.trim() === "Run",
    )!;
    await act(async () => {
      runBtn.click();
    });
    const execPermCard = container.querySelector('[data-testid="ai-permission-card"]');
    expect(execPermCard).not.toBeNull();
    expect(executedSqls).toHaveLength(0);
    const allowExecBtn = Array.from(execPermCard!.querySelectorAll("button")).find(
      (b) => b.textContent?.trim() === "Allow once",
    )!;
    await act(async () => {
      allowExecBtn.click();
    });
    expect(executedSqls).toHaveLength(1);
    expect(executedSqls[0]).toEqual({
      sql: "SELECT id, total_cents FROM orders LIMIT 5;",
      confirmedDangerous: false,
    });

    // Now test aiAutoRunReadOnly: enable it and send a single READ generate_query -> MUST auto-run
    act(() => {
      store.getState().setAiAutoRunReadOnly(true);
    });
    nextResponse = {
      reply: "Top 10 recent orders:",
      suggestedQueries: [
        {
          language: "sql",
          query: "SELECT * FROM orders ORDER BY id DESC LIMIT 10;",
          safety: "read",
          canAutoRunReadOnly: true,
        },
      ],
      provider: "anthropic",
      model: "claude-sonnet-4-20250514",
      contextSummary: { tablesIncluded: 2, columnsIncluded: 3, rowsSent: 0 },
    };
    await act(async () => {
      await store.getState().sendAiAssist({
        taskKind: "generate_query",
        prompt: "Select top 10 orders",
      });
    });
    expect(executedSqls).toHaveLength(2);
    expect(executedSqls[1]?.sql).toBe("SELECT * FROM orders ORDER BY id DESC LIMIT 10;");
    expect(executedSqls[1]?.confirmedDangerous).toBe(false);

    // Send a single WRITE query with aiAutoRunReadOnly=true -> MUST NEVER auto-run!
    nextResponse = {
      reply: "Update query:",
      suggestedQueries: [
        {
          language: "sql",
          query: "UPDATE orders SET total_cents = 100;",
          safety: "write",
          canAutoRunReadOnly: false,
        },
      ],
      provider: "anthropic",
      model: "claude-sonnet-4-20250514",
      contextSummary: { tablesIncluded: 2, columnsIncluded: 3, rowsSent: 0 },
    };
    await act(async () => {
      await store.getState().sendAiAssist({
        taskKind: "generate_query",
        prompt: "Update order totals",
      });
    });
    expect(executedSqls).toHaveLength(2);

    // Send a single DESTRUCTIVE query (even if canAutoRunReadOnly were tampered true) -> MUST NEVER auto-run!
    nextResponse = {
      reply: "Drop table:",
      suggestedQueries: [
        {
          language: "sql",
          query: "DROP TABLE orders;",
          safety: "destructive",
          canAutoRunReadOnly: true,
        },
      ],
      provider: "anthropic",
      model: "claude-sonnet-4-20250514",
      contextSummary: { tablesIncluded: 2, columnsIncluded: 3, rowsSent: 0 },
    };
    await act(async () => {
      await store.getState().sendAiAssist({
        taskKind: "generate_query",
        prompt: "Drop orders table",
      });
    });
    expect(executedSqls).toHaveLength(2);
  });

  it("displays Air-Gapped offline notice, disables Send button, and blocks external AI calls", async () => {
    const aiAssistSpy = vi.fn();
    const ipc = makeMockIpc({
      getAiConfig: vi.fn(async () =>
        makeAiConfig({
          provider: "anthropic",
          hasApiKey: true,
          airGapped: true,
          blockedByAirGap: true,
        }),
      ),
      aiAssist: aiAssistSpy,
    });
    const store = createSessionStore(ipc);
    store.setState({
      appSettings: { ...store.getState().appSettings, air_gapped: true },
    });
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

    expect(container.querySelector('[data-testid="ai-airgap-notice"]')?.textContent).toContain(
      "Air-Gapped mode blocks external AI providers",
    );
    const sendBtn = Array.from(container.querySelectorAll("button")).find(
      (b) => b.textContent?.trim() === "Send",
    ) as HTMLButtonElement | undefined;
    expect(sendBtn?.disabled).toBe(true);

    let res: AiAssistResponse | null = null;
    await act(async () => {
      res = await store.getState().sendAiAssist({
        taskKind: "chat",
        prompt: "Hello",
      });
    });
    expect(res).toBeNull();
    expect(aiAssistSpy).not.toHaveBeenCalled();
  });

  it("wires contextual Fix with AI, Explain AI, Analyze with AI, and per-tab history pruning", async () => {
    const assistCalls: AiAssistRequest[] = [];
    const ipc = makeMockIpc({
      getAiConfig: vi.fn(async () => makeAiConfig({ provider: "openai", hasApiKey: true })),
      aiAssist: vi.fn(async (req): Promise<AiAssistResponse> => {
        assistCalls.push(req);
        return {
          reply: `Analyzed ${req.taskKind}`,
          suggestedQueries: [],
          provider: "openai",
          model: "gpt-4.1-mini",
          contextSummary: { tablesIncluded: 2, columnsIncluded: 3, rowsSent: 0 },
        };
      }),
    });

    const store = createSessionStore(ipc);
    await store.getState().connect();
    store.getState().setSql("SELECT * FROM missing_tbl;");
    store.setState({ errorMessage: "no such table: missing_tbl" });

    await act(async () => {
      root.render(<App store={store} />);
    });

    // Top bar AI button shows configured green dot
    expect(container.querySelector('[data-testid="ai-configured-dot"]')).not.toBeNull();

    // 1. Contextual "Fix with AI" from ErrorBanner
    const fixBtn = Array.from(container.querySelectorAll("button")).find(
      (b) => b.textContent?.trim() === "Fix with AI",
    );
    expect(fixBtn).toBeDefined();
    await act(async () => {
      fixBtn!.click();
    });
    expect(store.getState().aiDrawerOpen).toBe(true);
    expect(assistCalls[0]?.taskKind).toBe("fix_error");
    expect(assistCalls[0]?.errorMessage).toContain("no such table: missing_tbl");
    expect(assistCalls[0]?.currentSql).toBe("SELECT * FROM missing_tbl;");

    // 2. Contextual "Explain AI" from SQL Editor toolbar
    await act(async () => {
      store.getState().closeAiDrawer();
    });
    const explainAiBtn = Array.from(container.querySelectorAll("button")).find(
      (b) => b.textContent?.trim() === "Explain AI",
    );
    expect(explainAiBtn).toBeDefined();
    await act(async () => {
      explainAiBtn!.click();
    });
    expect(store.getState().aiDrawerOpen).toBe(true);
    expect(assistCalls[1]?.taskKind).toBe("explain_query");
    expect(assistCalls[1]?.currentSql).toBe("SELECT * FROM missing_tbl;");

    // 3. Contextual "Analyze with AI" in ExplainPlanModal
    const samplePlan: ExplainPlanResult = {
      engine: "postgres",
      analyzed: true,
      planningTimeMs: 0.4,
      executionTimeMs: 18.2,
      rootNodes: [
        {
          id: "n1",
          nodeType: "Seq Scan",
          relation: "orders",
          totalCost: 1450.5,
          warnings: [{ severity: "warning", code: "SEQ_SCAN", message: "Full table scan on orders" }],
          children: [],
        },
      ],
      warnings: [{ severity: "warning", code: "SEQ_SCAN", message: "Full table scan on orders" }],
      rawPlan: "Seq Scan on orders (cost=0.00..1450.50)",
    };

    let analyzedSummary = "";
    await act(async () => {
      root.render(
        <ExplainPlanModal
          open={true}
          plan={samplePlan}
          onClose={() => undefined}
          onAnalyzeWithAi={(summary) => {
            analyzedSummary = summary;
            store.getState().openAiDrawer("assistant");
            void store.getState().sendAiAssist({
              taskKind: "optimize_plan",
              prompt: "Analyze plan",
              explainPlanSummary: summary,
            });
          }}
        />,
      );
    });

    const analyzeBtn = Array.from(container.querySelectorAll("button")).find(
      (b) => b.textContent?.trim() === "Analyze with AI",
    );
    expect(analyzeBtn).toBeDefined();
    await act(async () => {
      analyzeBtn!.click();
    });
    expect(analyzedSummary).toContain("Seq Scan on orders");
    expect(assistCalls[2]?.taskKind).toBe("optimize_plan");
    expect(assistCalls[2]?.explainPlanSummary).toContain("Seq Scan on orders");

    // 4. Per-tab AI message history is bounded to 24 and pruned on closeTab
    const tab2Id = store.getState().addTab("relational", "Tab 2");
    for (let i = 0; i < 15; i += 1) {
      await store.getState().sendAiAssist({ taskKind: "chat", prompt: `Prompt ${i}` });
    }
    expect((store.getState().aiMessagesByTab[tab2Id] ?? []).length).toBe(MAX_AI_MESSAGES_PER_TAB);
    await store.getState().closeTab(tab2Id);
    expect(store.getState().aiMessagesByTab[tab2Id]).toBeUndefined();
  });
});
