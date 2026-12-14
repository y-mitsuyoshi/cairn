import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";

import { App } from "../../App";
import { preloadAllLocales, useI18nStore } from "../../i18n";
import {
  type CairnIpcClient,
  type ConnectionConfig,
  type McpAuditEntry,
  type McpClientConfigs,
  type McpConfigUpdateRequest,
  type McpIpcClient,
  type McpStatusResponse,
  resetPreviewMcpState,
} from "../../ipc/tauriClient";
import { createSessionStore } from "../../store/sessionStore";
import { McpServerModal } from "../modals/McpServerModal";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const SAMPLE_PROFILES: ConnectionConfig[] = [
  {
    profile_id: "prof-dev",
    name: "Local Analytics",
    engine: "postgres",
    environment: "development",
    read_only: false,
    host: "127.0.0.1",
    port: 5432,
    database: "analytics_dev",
    username: "dev",
    file_path: null,
    tls_enabled: false,
    ssh_enabled: false,
  },
  {
    profile_id: "prof-stage",
    name: "Staging Billing",
    engine: "mysql",
    environment: "staging",
    read_only: true,
    host: "10.0.0.12",
    port: 3306,
    database: "billing_stage",
    username: "ro_user",
    file_path: null,
    tls_enabled: true,
    ssh_enabled: false,
  },
  {
    profile_id: "prof-prod",
    name: "Production Orders",
    engine: "postgres",
    environment: "production",
    read_only: true,
    host: "10.0.1.50",
    port: 5432,
    database: "orders_prod",
    username: "ro_prod",
    file_path: null,
    tls_enabled: true,
    ssh_enabled: false,
  },
];

const SAMPLE_AUDIT: McpAuditEntry[] = [
  {
    id: "aud-1",
    timestampUtc: "2026-04-01T09:15:42Z",
    method: "tools/call",
    toolName: "introspect_schema",
    profileId: "prof-dev",
    status: "ok",
    durationMs: 14,
    summary: "Returned 6 tables (schema-only)",
  },
  {
    id: "aud-2",
    timestampUtc: "2026-04-01T09:16:03Z",
    method: "tools/call",
    toolName: "run_read_only_query",
    profileId: "prof-prod",
    status: "denied",
    durationMs: 2,
    summary: "Production profile blocked by policy",
  },
];

function createMockMcpClient(initialAudit: McpAuditEntry[] = SAMPLE_AUDIT) {
  let state: McpStatusResponse = {
    running: false,
    port: 47321,
    endpointUrl: "http://127.0.0.1:47321/mcp",
    readOnlyEnforced: true,
    allowedProfileIds: [],
    includeProductionProfiles: false,
    maxRows: 100,
    binaryPath: "/usr/local/bin/cairn",
    tokenMasked: null,
    hasToken: false,
    auditLog: initialAudit,
  };
  let tokenCounter = 0;

  const client: McpIpcClient & {
    getMcpStatus: ReturnType<typeof vi.fn<() => Promise<McpStatusResponse>>>;
    startMcpHttpServer: ReturnType<
      typeof vi.fn<(request?: McpConfigUpdateRequest) => Promise<{ status: McpStatusResponse; bearerToken: string }>>
    >;
    stopMcpHttpServer: ReturnType<typeof vi.fn<() => Promise<McpStatusResponse>>>;
    regenerateMcpToken: ReturnType<
      typeof vi.fn<() => Promise<{ status: McpStatusResponse; bearerToken: string }>>
    >;
    updateMcpConfig: ReturnType<
      typeof vi.fn<(request: McpConfigUpdateRequest) => Promise<McpStatusResponse>>
    >;
    getMcpClientConfigs: ReturnType<typeof vi.fn<() => Promise<McpClientConfigs>>>;
  } = {
    getMcpStatus: vi.fn(async () => ({ ...state, allowedProfileIds: [...state.allowedProfileIds] })),
    startMcpHttpServer: vi.fn(async (req = {}) => {
      tokenCounter += 1;
      const token = `tok_live_session_${tokenCounter}_abcdef123456`;
      const port = req.port ?? state.port;
      state = {
        ...state,
        running: true,
        port,
        endpointUrl: `http://127.0.0.1:${port}/mcp`,
        allowedProfileIds: req.allowedProfileIds ?? state.allowedProfileIds,
        includeProductionProfiles:
          req.includeProductionProfiles ?? state.includeProductionProfiles,
        maxRows: req.maxRows ?? state.maxRows,
        tokenMasked: `${token.slice(0, 4)}••••••••${token.slice(-4)}`,
        hasToken: true,
      };
      return {
        status: { ...state, allowedProfileIds: [...state.allowedProfileIds] },
        bearerToken: token,
      };
    }),
    stopMcpHttpServer: vi.fn(async () => {
      state = {
        ...state,
        running: false,
        tokenMasked: null,
        hasToken: false,
      };
      return { ...state, allowedProfileIds: [...state.allowedProfileIds] };
    }),
    regenerateMcpToken: vi.fn(async () => {
      tokenCounter += 1;
      const token = `tok_rotated_session_${tokenCounter}_987654fedcba`;
      state = {
        ...state,
        tokenMasked: `${token.slice(0, 4)}••••••••${token.slice(-4)}`,
        hasToken: true,
      };
      return {
        status: { ...state, allowedProfileIds: [...state.allowedProfileIds] },
        bearerToken: token,
      };
    }),
    updateMcpConfig: vi.fn(async (req) => {
      const port = req.port ?? state.port;
      state = {
        ...state,
        port,
        endpointUrl: `http://127.0.0.1:${port}/mcp`,
        allowedProfileIds:
          req.allowedProfileIds !== undefined
            ? [...req.allowedProfileIds]
            : state.allowedProfileIds,
        includeProductionProfiles:
          req.includeProductionProfiles !== undefined
            ? req.includeProductionProfiles
            : state.includeProductionProfiles,
        maxRows: req.maxRows ?? state.maxRows,
      };
      return { ...state, allowedProfileIds: [...state.allowedProfileIds] };
    }),
    getMcpClientConfigs: vi.fn(async () => ({
      binaryPath: state.binaryPath,
      standardJsonConfig: JSON.stringify(
        {
          mcpServers: {
            cairn: {
              command: state.binaryPath,
              args: ["--mcp-stdio"],
            },
          },
        },
        null,
        2,
      ),
      cliCommand: `${state.binaryPath} --mcp-stdio`,
      streamableHttpConfig: JSON.stringify(
        {
          mcpServers: {
            cairn: {
              url: state.endpointUrl,
              headers: {
                Authorization: "Bearer <YOUR_CAIRN_MCP_TOKEN>",
              },
            },
          },
        },
        null,
        2,
      ),
    })),
  };

  return client;
}

function makeMinimalAppIpc(): CairnIpcClient {
  return {
    connectSqlite: vi.fn(async () => ({
      connectionId: "conn-1",
      engine: "sqlite" as const,
      environment: "development" as const,
      readOnly: true,
      health: { ok: true, latency_ms: 1, server_version: "3.46", detail: null },
    })),
    disconnectSource: vi.fn(async () => undefined),
    introspectSqlite: vi.fn(async () => ({ namespaces: [] })),
    executeSql: vi.fn(async () => ({
      requestId: "req-1",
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
    getAppSettings: vi.fn(async () => ({
      air_gapped: false,
      default_page_size: 200,
      theme: "dark",
    })),
    listProfiles: vi.fn(async () => SAMPLE_PROFILES),
  };
}

async function flushMicrotasks(): Promise<void> {
  await act(async () => {
    await Promise.resolve();
    await Promise.resolve();
  });
}

describe("McpServerModal & Built-in MCP Integration", () => {
  let container: HTMLDivElement;
  let root: Root;
  let clipboardWrite: ReturnType<typeof vi.fn>;
  let originalClipboard: PropertyDescriptor | undefined;

  beforeAll(async () => {
    await preloadAllLocales();
    await import("../modals/McpServerModal");
    await import("../palette/CommandPalette");
  });

  beforeEach(async () => {
    resetPreviewMcpState();
    await useI18nStore.getState().setLocale("en");
    clipboardWrite = vi.fn().mockResolvedValue(undefined);
    originalClipboard = Object.getOwnPropertyDescriptor(navigator, "clipboard");
    Object.defineProperty(navigator, "clipboard", {
      value: { writeText: clipboardWrite },
      configurable: true,
    });
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
  });

  afterEach(() => {
    act(() => {
      root.unmount();
    });
    container.remove();
    if (originalClipboard) {
      Object.defineProperty(navigator, "clipboard", originalClipboard);
    } else {
      Reflect.deleteProperty(navigator, "clipboard");
    }
  });

  it("renders security pills, starts/stops Streamable HTTP server, and copies + rotates Bearer tokens", async () => {
    const client = createMockMcpClient();
    const onClose = vi.fn();

    act(() => {
      root.render(
        <McpServerModal
          open
          profiles={SAMPLE_PROFILES}
          onClose={onClose}
          client={client}
        />,
      );
    });
    await flushMicrotasks();

    // Security pills + OFF by default
    expect(container.querySelector('[data-testid="mcp-pill-readonly"]')?.textContent).toContain(
      "Read-Only Enforced",
    );
    expect(container.querySelector('[data-testid="mcp-pill-local-only"]')?.textContent).toContain(
      "127.0.0.1 Local Only",
    );
    expect(
      container.querySelector('[data-testid="mcp-server-status-pill"]')?.textContent,
    ).toContain("Stopped");
    expect(container.querySelector('[data-testid="mcp-endpoint-url"]')?.textContent).toBe(
      "http://127.0.0.1:47321/mcp",
    );

    const copyTokenBtn = container.querySelector<HTMLButtonElement>(
      '[data-testid="mcp-copy-token-btn"]',
    )!;
    const rotateTokenBtn = container.querySelector<HTMLButtonElement>(
      '[data-testid="mcp-rotate-token-btn"]',
    )!;
    expect(copyTokenBtn.disabled).toBe(true);
    expect(rotateTokenBtn.disabled).toBe(true);

    // Start Streamable HTTP server
    const toggleBtn = container.querySelector<HTMLButtonElement>(
      '[data-testid="mcp-toggle-server-btn"]',
    )!;
    await act(async () => {
      toggleBtn.click();
    });
    await flushMicrotasks();

    expect(client.startMcpHttpServer).toHaveBeenCalledTimes(1);
    expect(
      container.querySelector('[data-testid="mcp-server-status-pill"]')?.textContent,
    ).toContain("Running");
    expect(copyTokenBtn.disabled).toBe(false);
    expect(rotateTokenBtn.disabled).toBe(false);

    // Copy initial Bearer token
    await act(async () => {
      copyTokenBtn.click();
    });
    expect(clipboardWrite).toHaveBeenCalledWith("tok_live_session_1_abcdef123456");

    // Rotate Bearer token and verify new token is copied
    await act(async () => {
      rotateTokenBtn.click();
    });
    await flushMicrotasks();
    expect(client.regenerateMcpToken).toHaveBeenCalledTimes(1);

    await act(async () => {
      copyTokenBtn.click();
    });
    expect(clipboardWrite).toHaveBeenLastCalledWith("tok_rotated_session_2_987654fedcba");

    // Stop server -> clears token and returns to Stopped
    await act(async () => {
      toggleBtn.click();
    });
    await flushMicrotasks();
    expect(client.stopMcpHttpServer).toHaveBeenCalledTimes(1);
    expect(
      container.querySelector('[data-testid="mcp-server-status-pill"]')?.textContent,
    ).toContain("Stopped");
    expect(copyTokenBtn.disabled).toBe(true);
  });

  it("excludes Production profiles by default until explicitly opted in, and strips them when opted out", async () => {
    const client = createMockMcpClient();

    act(() => {
      root.render(
        <McpServerModal
          open
          profiles={SAMPLE_PROFILES}
          onClose={() => undefined}
          client={client}
        />,
      );
    });
    await flushMicrotasks();

    const devCheckbox = container.querySelector<HTMLInputElement>(
      '[data-testid="mcp-profile-checkbox-prof-dev"]',
    )!;
    const prodCheckbox = container.querySelector<HTMLInputElement>(
      '[data-testid="mcp-profile-checkbox-prof-prod"]',
    )!;
    const allowProdCheckbox = container.querySelector<HTMLInputElement>(
      '[data-testid="mcp-allow-production-checkbox"]',
    )!;

    // Production excluded & disabled by default; Development allowed
    expect(allowProdCheckbox.checked).toBe(false);
    expect(prodCheckbox.disabled).toBe(true);
    expect(prodCheckbox.checked).toBe(false);
    expect(devCheckbox.disabled).toBe(false);

    // Enable Development profile
    await act(async () => {
      devCheckbox.click();
    });
    await flushMicrotasks();
    expect(client.updateMcpConfig).toHaveBeenLastCalledWith({
      allowedProfileIds: ["prof-dev"],
    });
    expect(devCheckbox.checked).toBe(true);

    // Opt in to Production profiles (Read-Only)
    await act(async () => {
      allowProdCheckbox.click();
    });
    await flushMicrotasks();
    expect(client.updateMcpConfig).toHaveBeenLastCalledWith({
      includeProductionProfiles: true,
      allowedProfileIds: ["prof-dev"],
    });
    expect(prodCheckbox.disabled).toBe(false);

    // Select Production profile
    await act(async () => {
      prodCheckbox.click();
    });
    await flushMicrotasks();
    expect(client.updateMcpConfig).toHaveBeenLastCalledWith({
      allowedProfileIds: ["prof-dev", "prof-prod"],
    });
    expect(prodCheckbox.checked).toBe(true);

    // Uncheck Production opt-in -> strips prod profile from allowlist
    await act(async () => {
      allowProdCheckbox.click();
    });
    await flushMicrotasks();
    expect(client.updateMcpConfig).toHaveBeenLastCalledWith({
      includeProductionProfiles: false,
      allowedProfileIds: ["prof-dev"],
    });
    expect(prodCheckbox.disabled).toBe(true);
    expect(prodCheckbox.checked).toBe(false);
  });

  it("renders and copies all 3 vendor-agnostic config tabs and displays collapsible Audit Log entries", async () => {
    const client = createMockMcpClient();

    act(() => {
      root.render(
        <McpServerModal
          open
          profiles={SAMPLE_PROFILES}
          onClose={() => undefined}
          client={client}
        />,
      );
    });
    await flushMicrotasks();

    const snippetEl = () => container.querySelector('[data-testid="mcp-config-snippet"]')!;
    const copySnippetBtn = () =>
      container.querySelector<HTMLButtonElement>('[data-testid="mcp-copy-snippet-btn"]')!;

    // Tab 1: mcpServers JSON
    expect(snippetEl().textContent).toContain('"mcpServers"');
    expect(snippetEl().textContent).toContain('"--mcp-stdio"');
    await act(async () => {
      copySnippetBtn().click();
    });
    expect(clipboardWrite).toHaveBeenLastCalledWith(expect.stringContaining('"mcpServers"'));

    // Tab 2: CLI (--mcp-stdio)
    const cliTab = container.querySelector<HTMLButtonElement>('[data-testid="mcp-tab-cli"]')!;
    act(() => {
      cliTab.click();
    });
    expect(snippetEl().textContent).toBe("/usr/local/bin/cairn --mcp-stdio");
    await act(async () => {
      copySnippetBtn().click();
    });
    expect(clipboardWrite).toHaveBeenLastCalledWith("/usr/local/bin/cairn --mcp-stdio");

    // Tab 3: Streamable HTTP
    const httpTab = container.querySelector<HTMLButtonElement>(
      '[data-testid="mcp-tab-streamable-http"]',
    )!;
    act(() => {
      httpTab.click();
    });
    expect(snippetEl().textContent).toContain("http://127.0.0.1:47321/mcp");
    expect(snippetEl().textContent).toContain("Authorization");
    await act(async () => {
      copySnippetBtn().click();
    });
    expect(clipboardWrite).toHaveBeenLastCalledWith(
      expect.stringContaining("http://127.0.0.1:47321/mcp"),
    );

    // Collapsible Audit Log: collapsed initially, expands to show all fields
    const auditToggle = container.querySelector<HTMLButtonElement>(
      '[data-testid="mcp-audit-toggle"]',
    )!;
    expect(auditToggle.getAttribute("aria-expanded")).toBe("false");
    expect(auditToggle.textContent).toContain("Audit Log (2)");
    expect(container.textContent).not.toContain("introspect_schema");

    act(() => {
      auditToggle.click();
    });
    expect(auditToggle.getAttribute("aria-expanded")).toBe("true");
    expect(container.textContent).toContain("09:15:42");
    expect(container.textContent).toContain("introspect_schema");
    expect(container.textContent).toContain("prof-dev");
    expect(container.textContent).toContain("14 ms");
    expect(container.textContent).toContain("run_read_only_query");
    expect(container.textContent).toContain("denied");
    expect(container.textContent).toContain("2 ms");
  });

  it("opens lazy McpServerModal from both the Tools dropdown and Cmd/Ctrl+K Command Palette in App", async () => {
    const store = createSessionStore(makeMinimalAppIpc());

    act(() => {
      root.render(<App store={store} />);
    });
    await flushMicrotasks();

    // 1. Open via Tools dropdown
    const toolsBtn = container.querySelector<HTMLButtonElement>('button[aria-label="Tools"]')!;
    expect(toolsBtn).not.toBeNull();
    act(() => {
      toolsBtn.click();
    });

    const mcpToolsItem = container.querySelector<HTMLButtonElement>(
      '[data-testid="tools-mcp-server-btn"]',
    );
    expect(mcpToolsItem).not.toBeNull();
    act(() => {
      mcpToolsItem!.click();
    });
    await flushMicrotasks();

    expect(container.querySelector('[data-testid="mcp-transport-card"]')).not.toBeNull();
    expect(container.textContent).toContain("Read-Only Enforced");
    expect(container.textContent).toContain("127.0.0.1 Local Only");

    // Close modal
    const closeBtn = container.querySelector<HTMLButtonElement>('button[aria-label="Close dialog"]');
    act(() => {
      closeBtn!.click();
    });
    expect(container.querySelector('[data-testid="mcp-transport-card"]')).toBeNull();

    // 2. Open via Cmd/Ctrl + K Command Palette
    act(() => {
      window.dispatchEvent(new KeyboardEvent("keydown", { key: "k", ctrlKey: true, bubbles: true }));
    });
    await flushMicrotasks();

    const paletteInput = container.querySelector<HTMLInputElement>(
      'input[placeholder*="Search"]',
    );
    expect(paletteInput).not.toBeNull();
    const mcpButtonInPalette = Array.from(container.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("MCP Server"),
    );
    expect(mcpButtonInPalette).toBeDefined();
    act(() => {
      mcpButtonInPalette!.click();
    });
    await flushMicrotasks();

    expect(container.querySelector('[data-testid="mcp-transport-card"]')).not.toBeNull();
  });
});
