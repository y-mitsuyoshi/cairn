import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { App } from "../../App";
import type { CairnIpcClient, ConnectionConfig, IpcError } from "../../ipc/client";
import { createSessionStore } from "../../store/sessionStore";
import { ConnectionBar } from "../ConnectionBar";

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

function makeWiringMockIpc(): CairnIpcClient {
  let profiles: ConnectionConfig[] = [
    {
      profile_id: "prof-1",
      name: "Staging Postgres",
      engine: "postgres",
      environment: "staging",
      read_only: true,
      host: "pg-staging.internal",
      port: 5432,
      database: "cairn_stage",
      username: "stage_ro",
      file_path: null,
      tls_enabled: true,
      ssh_enabled: false,
    },
  ];
  let airGapped = false;

  return {
    connectSqlite: vi.fn(async (req) => ({
      connectionId: "conn-sqlite",
      engine: "sqlite" as const,
      environment: req.environment ?? "development",
      readOnly: req.readOnly ?? false,
      health: { ok: true, latency_ms: 1, server_version: "SQLite 3.49.0", detail: null },
    })),
    connectPostgres: vi.fn(async (req) => ({
      connectionId: "conn-pg",
      engine: "postgres" as const,
      environment: req.environment ?? "development",
      readOnly: req.readOnly ?? false,
      health: { ok: true, latency_ms: 3, server_version: "PostgreSQL 17", detail: null },
    })),
    connectMysql: vi.fn(async (req) => ({
      connectionId: "conn-mysql",
      engine: req.engine ?? ("mysql" as const),
      environment: req.environment ?? "development",
      readOnly: req.readOnly ?? false,
      health: { ok: true, latency_ms: 3, server_version: "TiDB 8.1", detail: null },
    })),
    connectSpannerSidecar: vi.fn(async (req) => ({
      connectionId: "conn-spanner",
      engine: "cloud_spanner" as const,
      environment: req.environment ?? "development",
      readOnly: req.readOnly ?? false,
      health: { ok: true, latency_ms: 8, server_version: "Spanner Sidecar", detail: null },
    })),
    connectMongodb: vi.fn(async (req) => ({
      connectionId: "conn-mongo",
      engine: "mongo_db" as const,
      environment: req.environment ?? "development",
      readOnly: req.readOnly ?? false,
      health: { ok: true, latency_ms: 4, server_version: "MongoDB 8.0", detail: null },
    })),
    connectRedis: vi.fn(async (req) => ({
      connectionId: "conn-redis",
      engine: req.engine ?? ("redis" as const),
      environment: req.environment ?? "development",
      readOnly: req.readOnly ?? false,
      health: { ok: true, latency_ms: 1, server_version: "Redis 7.4", detail: null },
    })),
    disconnectSource: vi.fn(async () => undefined),
    introspectSqlite: vi.fn(async () => ({ namespaces: [] })),
    introspectSchema: vi.fn(async () => ({ namespaces: [] })),
    saveProfile: vi.fn(async (req) => {
      profiles = [
        ...profiles.filter((p) => p.profile_id !== req.profile.profile_id),
        req.profile,
      ];
    }),
    listProfiles: vi.fn(async () => profiles),
    deleteProfile: vi.fn(async (id) => {
      profiles = profiles.filter((p) => p.profile_id !== id);
      return true;
    }),
    getAppSettings: vi.fn(async () => ({
      air_gapped: airGapped,
      default_page_size: 200,
      theme: "dark",
    })),
    updateAppSettings: vi.fn(async (s) => {
      airGapped = s.air_gapped;
    }),
    getEffectiveSecurityPolicy: vi.fn(async () => ({
      airGapped,
      updaterEnabled: !airGapped,
      requireSignedVersion: true,
      enforceReadOnlyProduction: false,
      managedByEnterprisePolicy: false,
      telemetryEnabled: false,
    })),
    executeSql: vi.fn(async (req) => ({
      requestId: req.requestId ?? "req-1",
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
    listCollections: vi.fn(async () => [
      { database: "shop", name: "orders", estimated_document_count: 250 },
    ]),
    executeDocumentFind: vi.fn(async () => ({
      sessionId: "ndjson-ui-1",
      totalItems: 250,
      elapsedMs: 5,
    })),
    fetchNdjsonPage: vi.fn(async (_sid, offset) => [
      {
        _id: { $oid: "65f1a2b3c4d5e6f708190001" },
        orderCode: `ORD-${offset + 1}`,
        total: { $numberDecimal: "99.50" },
      },
    ]),
    closeNdjsonSession: vi.fn(async () => undefined),
    scanKvKeys: vi.fn(async (_cid, cursor) => ({
      page: {
        next_cursor: cursor === 0 ? 17 : 0,
        keys: [{ key: "cache:item:42", value_type: "string" as const, ttl_seconds: 60 }],
      },
      tree: [
        {
          segment: "cache",
          full_prefix: "cache",
          is_leaf_key: false,
          key_count: 1,
          children: [
            {
              segment: "item:42",
              full_prefix: "cache:item:42",
              is_leaf_key: true,
              key_count: 1,
              children: [],
            },
          ],
        },
      ],
    })),
    getKvValue: vi.fn(async (_cid, key) => ({
      key,
      value_type: "string" as const,
      ttl_seconds: 60,
      payload_json: JSON.stringify({ sku: "CAIRN-42" }),
    })),
    executeKvCommand: vi.fn(async (req) => {
      if (req.command[0] === "FLUSHALL" && !req.confirmedDangerous) {
        const err: IpcError = {
          code: "CONFIRMATION_REQUIRED",
          message: "Dangerous Redis command requires confirmation",
        };
        throw err;
      }
      return { reply_text: "OK", elapsed_ms: 2 };
    }),
  };
}

function setInputValue(el: HTMLInputElement, value: string): void {
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set;
  setter?.call(el, value);
  el.dispatchEvent(new Event("input", { bubbles: true }));
  el.dispatchEvent(new Event("change", { bubbles: true }));
}

function setSelectValue(el: HTMLSelectElement, value: string): void {
  const setter = Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value")?.set;
  setter?.call(el, value);
  el.dispatchEvent(new Event("change", { bubbles: true }));
}

async function flushMicrotasks(): Promise<void> {
  await act(async () => {
    await Promise.resolve();
    await Promise.resolve();
    await new Promise((resolve) => setTimeout(resolve, 0));
  });
}

async function waitForSuspenseReady(container: HTMLElement, expectedText: string): Promise<void> {
  const deadline = Date.now() + 2000;
  while (Date.now() < deadline) {
    if (container.textContent?.includes(expectedText)) {
      return;
    }
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 10));
    });
  }
}

describe("M2 GUI Connection & Paradigm Wiring", () => {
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

  it("renders ConnectionBar with all 20 DB engines, saved profiles, production header, and enterprise Air-Gapped lock", async () => {
    const ipc = makeWiringMockIpc();
    ipc.getEffectiveSecurityPolicy = vi.fn(async () => ({
      airGapped: true,
      updaterEnabled: false,
      requireSignedVersion: true,
      enforceReadOnlyProduction: true,
      managedByEnterprisePolicy: true,
      telemetryEnabled: false,
    }));

    const store = createSessionStore(ipc);
    await store.getState().loadAppSettings();
    await store.getState().loadProfiles();

    await act(async () => {
      root.render(<ConnectionBar store={store} />);
    });

    expect(container.textContent).toContain("cairn");

    // Open Tools popover -> Air-Gapped checkbox is disabled when enterprise-managed
    const toolsBtn = container.querySelector('button[aria-label="Tools"]') as HTMLButtonElement;
    expect(toolsBtn).not.toBeNull();
    await act(async () => {
      toolsBtn.click();
    });
    const airGapCheckbox = container.querySelector(
      'input[aria-label="Air-Gapped"]',
    ) as HTMLInputElement;
    expect(airGapCheckbox.disabled).toBe(true);
    expect(airGapCheckbox.checked).toBe(true);

    // Open Connections modal -> verify all 20 engines across 4 groups
    const connTriggerBtn = Array.from(container.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("Connections"),
    );
    await act(async () => {
      connTriggerBtn!.click();
    });

    const engineSelect = container.querySelector(
      'select[aria-label="Database engine"]',
    ) as HTMLSelectElement;
    expect(engineSelect).not.toBeNull();
    const engineValues = Array.from(engineSelect.options).map((o) => o.value);
    expect(engineValues).toHaveLength(26);
    for (const expectedEngine of [
      "sqlite",
      "postgres",
      "mysql",
      "maria_db",
      "ti_db",
      "oracle",
      "cloud_spanner",
      "duck_db",
      "snowflake",
      "athena",
      "mongo_db",
      "redis",
      "valkey",
      "cockroach_db",
      "redshift",
      "click_house",
      "big_query",
      "libsql",
      "cassandra",
      "sql_server",
      "elasticsearch",
      "dynamo_db",
      "couch_db",
      "cosmos_db",
      "firestore",
      "memcached",
    ]) {
      expect(engineValues).toContain(expectedEngine);
    }

    // Switch engine to Cloud Spanner -> Spanner fields appear inside Connections modal
    await act(async () => {
      setSelectValue(engineSelect, "cloud_spanner");
    });
    expect(
      container.querySelector('input[aria-label="Spanner Project ID"]'),
    ).not.toBeNull();
    expect(container.querySelector('select[aria-label="Spanner Dialect"]')).not.toBeNull();
    expect(container.querySelector('input[aria-label="Emulator Host"]')).not.toBeNull();

    // Load saved Staging Postgres profile from Connections modal
    const loadBtn = Array.from(container.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("Staging Postgres"),
    );
    expect(loadBtn).toBeDefined();
    await act(async () => {
      loadBtn!.click();
    });
    expect(store.getState().engine).toBe("postgres");
    expect(store.getState().host).toBe("pg-staging.internal");

    // Switch environment to production -> production header attribute activates
    const envSelect = container.querySelector(
      'select[aria-label="Environment tag"]',
    ) as HTMLSelectElement;
    await act(async () => {
      setSelectValue(envSelect, "production");
    });
    const header = container.querySelector("header");
    expect(header?.getAttribute("data-env")).toBe("production");
  });

  it("wires App Document tab to MongoDB IPC (listCollections, executeDocumentFind, fetchNdjsonPage, Tree/Table switch)", async () => {
    const ipc = makeWiringMockIpc();
    const store = createSessionStore(ipc);

    await act(async () => {
      root.render(<App store={store} />);
    });
    await flushMicrotasks();

    // Open Connections modal, switch engine to MongoDB, and connect
    const connTriggerBtn = Array.from(container.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("Connections"),
    );
    await act(async () => {
      connTriggerBtn!.click();
    });
    const engineSelect = container.querySelector(
      'select[aria-label="Database engine"]',
    ) as HTMLSelectElement;
    await act(async () => {
      setSelectValue(engineSelect, "mongo_db");
    });
    const connectBtn = Array.from(container.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("Connect MongoDB"),
    );
    await act(async () => {
      connectBtn!.click();
    });
    await flushMicrotasks();
    await waitForSuspenseReady(container, "shop.orders");

    // Auto-switched to Document tab and loaded collections
    expect(container.textContent).toContain("shop.orders");

    // Run Find
    const runFindBtn = Array.from(container.querySelectorAll("button")).find(
      (b) => b.textContent === "Run Find",
    );
    await act(async () => {
      runFindBtn!.click();
    });
    await flushMicrotasks();

    expect(ipc.executeDocumentFind).toHaveBeenCalledTimes(1);
    expect(ipc.fetchNdjsonPage).toHaveBeenCalledWith("ndjson-ui-1", 0, 200);
    expect(container.textContent).toContain("ORD-1");

    // Switch to Flatten Table view
    const flattenBtn = Array.from(container.querySelectorAll("button")).find(
      (b) => b.textContent === "Flatten Table",
    );
    await act(async () => {
      flattenBtn!.click();
    });
    expect(container.textContent).toContain("orderCode");
    expect(container.textContent).toContain("99.50");

    // Paginate Next
    const nextBtn = Array.from(container.querySelectorAll("button")).find(
      (b) => b.textContent === "Next",
    );
    await act(async () => {
      nextBtn!.click();
    });
    await flushMicrotasks();
    expect(ipc.fetchNdjsonPage).toHaveBeenLastCalledWith("ndjson-ui-1", 200, 50);
    expect(container.textContent).toContain("ORD-201");
  });

  it("wires App Key-Value tab to Redis/Valkey IPC (SCAN cursor, prefix tree, value inspector, CLI + CONFIRMATION_REQUIRED)", async () => {
    const ipc = makeWiringMockIpc();
    const store = createSessionStore(ipc);

    await act(async () => {
      root.render(<App store={store} />);
    });
    await flushMicrotasks();

    const connTriggerBtn = Array.from(container.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("Connections"),
    );
    await act(async () => {
      connTriggerBtn!.click();
    });
    const engineSelect = container.querySelector(
      'select[aria-label="Database engine"]',
    ) as HTMLSelectElement;
    await act(async () => {
      setSelectValue(engineSelect, "redis");
    });

    const connectBtn = Array.from(container.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("Connect Redis"),
    );
    await act(async () => {
      connectBtn!.click();
    });
    await flushMicrotasks();
    await waitForSuspenseReady(container, "SCAN cursor=17");

    // Auto-switched to KV tab and ran SCAN cursor=0 -> nextCursor became 17
    expect(ipc.scanKvKeys).toHaveBeenCalledWith("conn-redis", 0, null, 200, ":");
    expect(container.textContent).toContain("SCAN cursor=17");
    expect(container.textContent).toContain("cache");
    expect(container.textContent).toContain("item:42");

    // Click leaf key in prefix tree -> invokes getKvValue and displays payload + TTL
    const leafBtn = Array.from(container.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("item:42"),
    );
    await act(async () => {
      leafBtn!.click();
    });
    await flushMicrotasks();
    expect(ipc.getKvValue).toHaveBeenCalledWith("conn-redis", "cache:item:42");
    expect(container.textContent).toContain("TTL: 60s");
    expect(container.textContent).toContain("CAIRN-42");

    // Execute dangerous CLI command -> CONFIRMATION_REQUIRED -> Confirm & Execute
    const cliInput = container.querySelector(
      'input[aria-label="Redis CLI command"]',
    ) as HTMLInputElement;
    await act(async () => {
      setInputValue(cliInput, "FLUSHALL");
    });
    const runBtn = Array.from(container.querySelectorAll("button")).find(
      (b) => b.textContent === "Run",
    );
    await act(async () => {
      runBtn!.click();
    });
    await flushMicrotasks();

    expect(container.textContent).toContain("Dangerous Redis command requires confirmation");

    const confirmBtn = Array.from(container.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("Confirm & Execute"),
    );
    await act(async () => {
      confirmBtn!.click();
    });
    await flushMicrotasks();

    expect(ipc.executeKvCommand).toHaveBeenLastCalledWith({
      connectionId: "conn-redis",
      command: ["FLUSHALL"],
      confirmedDangerous: true,
    });
    expect(container.textContent).toContain("OK (2 ms)");
  });
});
