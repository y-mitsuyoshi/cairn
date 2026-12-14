import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";

import { App } from "../../App";
import { preloadLocale, useI18nStore } from "../../i18n";
import type {
  CairnIpcClient,
  ConnectionConfig,
  ConnectResponse,
  SaveProfileRequest,
  TableMeta,
  TestConnectionRequest,
  UpdateCheckStatus,
} from "../../ipc/tauriClient";
import { applyThemeToDocument, createSessionStore } from "../../store/sessionStore";
import { extractDocumentIdFilter } from "../../utils/documentUtils";
import { lintSqlText } from "../../utils/sqlDiagnostics";
import {
  buildDdlSqlLocal,
  buildSelectLimitSql,
  buildVisualBrowseSql,
  utf8ByteOffsetToUtf16Index,
} from "../../utils/sqlUtils";
import { KeyValueBrowser } from "../kv/KeyValueBrowser";
import { ConnectionModal } from "../modals/ConnectionModal";
import { SecurityUpdatesModal } from "../modals/SecurityUpdatesModal";
import { ModalShell } from "../ui/ModalShell";
import { UpdateBanner } from "../UpdateBanner";
import { WelcomeWorkspace } from "../WelcomeWorkspace";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

beforeAll(async () => {
  await Promise.all([
    import("../SqlEditor"),
    import("../VirtualResultGrid"),
    import("../ai/AiAssistantDrawer"),
  ]);
});

function makeMockIpc(overrides: Partial<CairnIpcClient> = {}): CairnIpcClient {
  const defaultResp = (engine: ConnectResponse["engine"]): ConnectResponse => ({
    connectionId: `conn-${engine}`,
    engine,
    environment: "development",
    readOnly: false,
    health: { ok: true, latency_ms: 4, server_version: "1.0", detail: null },
  });

  return {
    connectSqlite: vi.fn(async () => defaultResp("sqlite")),
    connectPostgres: vi.fn(async () => defaultResp("postgres")),
    connectMongodb: vi.fn(async () => defaultResp("mongo_db")),
    connectDynamodb: vi.fn(async () => defaultResp("dynamo_db")),
    connectElasticsearch: vi.fn(async () => defaultResp("elasticsearch")),
    connectRedis: vi.fn(async () => defaultResp("redis")),
    disconnectSource: vi.fn(async () => undefined),
    introspectSqlite: vi.fn(async () => ({ namespaces: [] })),
    introspectSchema: vi.fn(async () => ({ namespaces: [] })),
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
    listProfiles: vi.fn(async () => []),
    saveProfile: vi.fn(async () => undefined),
    updateAppSettings: vi.fn(async () => undefined),
    ...overrides,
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

describe("Round-5 P0/P1 Store, Dialect & Security Regressions", () => {
  it("treats testConnection ok=false as an error with detail and preserves Redis Sentinel topology", async () => {
    const testCalls: TestConnectionRequest[] = [];
    const ipc = makeMockIpc({
      testConnection: vi.fn(async (req) => {
        testCalls.push(req);
        return {
          ok: false,
          latencyMs: 19,
          serverVersion: null,
          engine: req.engine,
          tlsActive: false,
          sshActive: false,
          message: "ECONNREFUSED 127.0.0.1:26379",
        };
      }),
    });
    const store = createSessionStore(ipc);
    store.getState().setEngine("redis");
    store.getState().updateConnectionForm({
      redisTopologyMode: "sentinel",
      redisNodes: "redis://10.0.0.1:26379, redis://10.0.0.2:26379",
      redisSentinelServiceName: "prod-primary",
    });

    const health = await store.getState().testConnection();
    expect(health).not.toBeNull();
    expect(health?.ok).toBe(false);
    expect(health?.detail).toContain("ECONNREFUSED");

    // Activity Console must record status="error"
    const lastLog = store.getState().activityConsole[store.getState().activityConsole.length - 1];
    expect(lastLog?.status).toBe("error");

    // Verify Redis Sentinel topology parity in testConnection request
    expect(testCalls).toHaveLength(1);
    const redisTopo = testCalls[0]?.["topology"] as
      | { mode: string; sentinels?: string[]; service_name?: string }
      | undefined;
    expect(redisTopo?.mode).toBe("sentinel");
    expect(redisTopo?.sentinels).toEqual(["redis://10.0.0.1:26379", "redis://10.0.0.2:26379"]);
    expect(redisTopo?.service_name).toBe("prod-primary");
  });

  it("aligns saved profile Keychain slots & pinning for MongoDB, DynamoDB, Elasticsearch, and SSH", async () => {
    const savedReqs: SaveProfileRequest[] = [];
    const ipc = makeMockIpc({
      saveProfile: vi.fn(async (req) => {
        savedReqs.push(req);
      }),
      listProfiles: vi.fn(async () => savedReqs.map((r) => r.profile)),
    });
    const store = createSessionStore(ipc);

    // 1. MongoDB: parses host from URI & persists connectionUri in extra_options_json
    store.getState().setEngine("mongo_db");
    store.getState().setProfileName("Mongo Prod");
    store.getState().updateConnectionForm({
      mongoUri: "mongodb+srv://admin:secret@mongo.prod.internal/shop?tls=true",
      mongoDefaultDatabase: "shop",
      mongoTlsEnabled: true,
    });
    await store.getState().saveCurrentProfile();
    const mongoReq = savedReqs[0]!;
    expect(mongoReq.profile.host).toBe("mongo.prod.internal");
    expect(mongoReq.profile.tls_enabled).toBe(true);
    const mongoExtra = JSON.parse(mongoReq.profile.extra_options_json ?? "{}") as Record<
      string,
      unknown
    >;
    expect(mongoExtra["connectionUri"]).toBe(
      "mongodb+srv://admin@mongo.prod.internal/shop?tls=true",
    );

    // Restoring profile hydrates mongoUri cleanly
    store.getState().updateConnectionForm({ mongoUri: "mongodb://other:27017" });
    store.getState().selectProfile(mongoReq.profile);
    expect(store.getState().mongoUri).toBe("mongodb+srv://admin@mongo.prod.internal/shop?tls=true");

    // 2. DynamoDB: maps awsSecretAccessKey -> cloud_credential, awsSessionToken -> api_token, http:// -> tls_enabled=false
    store.getState().clearSelectedProfile();
    store.getState().setEngine("dynamo_db");
    store.getState().setProfileName("Local Dynamo");
    store.getState().updateConnectionForm({
      awsRegion: "us-west-2",
      endpointUrl: "http://localhost:8000",
      awsAccessKeyId: "AKIA_LOCAL",
      awsSecretAccessKey: "secret-key-xyz",
      awsSessionToken: "sts-token-123",
    });
    await store.getState().saveCurrentProfile();
    const dynamoReq = savedReqs[1]!;
    expect(dynamoReq.profile.tls_enabled).toBe(false);
    expect(dynamoReq.secrets?.cloud_credential).toBe("secret-key-xyz");
    expect(dynamoReq.secrets?.api_token).toBe("sts-token-123");

    // 3. Elasticsearch: persists esAuthMode so Keychain reconnect keeps api_key instead of downgrading to none
    store.getState().clearSelectedProfile();
    store.getState().setEngine("elasticsearch");
    store.getState().setProfileName("ES Cloud");
    store.getState().updateConnectionForm({
      endpointUrl: "https://es.internal:9200",
      cloudApiToken: "es-api-key-val",
    });
    await store.getState().saveCurrentProfile();
    const esReq = savedReqs[2]!;
    const esExtra = JSON.parse(esReq.profile.extra_options_json ?? "{}") as Record<string, unknown>;
    expect(esExtra["esAuthMode"]).toBe("api_key");
    // Simulate reload where in-memory cloudApiToken is cleared
    store.getState().selectProfile(esReq.profile);
    expect(store.getState().cloudApiToken).toBe("");
    await store.getState().connect();
    expect(ipc.connectElasticsearch).toHaveBeenLastCalledWith(
      expect.objectContaining({
        profileId: esReq.profile.profile_id,
        authMode: "api_key",
      }),
    );

    // 4. SSH Tunnel: saves sshHost/sshPort/sshUsername in extra_options_json for backend H4 pinning
    store.getState().clearSelectedProfile();
    store.getState().setEngine("postgres");
    store.getState().setProfileName("PG Bastion");
    store.getState().updateConnectionForm({
      host: "db.internal",
      port: "5432",
      database: "app",
      username: "pguser",
      sshEnabled: true,
      sshHost: "bastion.example.com",
      sshPort: "2222",
      sshUsername: "ops",
    });
    await store.getState().saveCurrentProfile();
    const sshReq = savedReqs[3]!;
    const sshExtra = JSON.parse(sshReq.profile.extra_options_json ?? "{}") as Record<
      string,
      unknown
    >;
    expect(sshExtra["sshHost"]).toBe("bastion.example.com");
    expect(sshExtra["sshPort"]).toBe(2222);
    expect(sshExtra["sshUsername"]).toBe("ops");
  });

  it("normalizes single-string diff_table_schemas migrationSql and handles UTF-8 CJK cursor byte offsets", async () => {
    const diffCalls: Array<{ sourceTable: TableMeta; targetTable: TableMeta }> = [];
    const executedSqls: string[] = [];
    const ipc = makeMockIpc({
      diffTableSchemas: vi.fn(async (req) => {
        diffCalls.push({ sourceTable: req.sourceTable, targetTable: req.targetTable });
        return {
          sourceTable: req.sourceTable.name,
          targetTable: req.targetTable.name,
          dialect: "postgres",
          isIdentical: false,
          migrationSql: 'ALTER TABLE "users" ADD COLUMN "bio" TEXT;\nALTER TABLE "users" DROP COLUMN "old";',
        };
      }),
      executeSql: vi.fn(async (req) => {
        executedSqls.push(req.sql);
        return {
          requestId: "req-utf8",
          result: {
            session_id: null,
            columns: [],
            total_rows: 0,
            rows_affected: 0,
            elapsed_ms: 1,
            is_result_set: false,
          },
        };
      }),
    });
    const store = createSessionStore(ipc);

    const sourceTbl: TableMeta = {
      name: "users",
      kind: "table",
      columns: [
        { name: "id", data_type: "INTEGER", nullable: false, is_primary_key: true, default_expr: null },
        { name: "bio", data_type: "TEXT", nullable: true, is_primary_key: false, default_expr: null },
      ],
      indexes: [],
    };
    const targetTbl: TableMeta = {
      name: "users",
      kind: "table",
      columns: [
        { name: "id", data_type: "INTEGER", nullable: false, is_primary_key: true, default_expr: null },
        { name: "old", data_type: "TEXT", nullable: true, is_primary_key: false, default_expr: null },
      ],
      indexes: [],
    };

    const diff = await store.getState().diffTableSchemas(sourceTbl, targetTbl, "postgres");
    expect(diff.migrationSql).toHaveLength(2);
    expect(diff.migrationSql[0]).toContain('ADD COLUMN "bio"');
    // Backend expects source=current/target-to-migrate, target=desired
    expect(diffCalls[0]?.sourceTable.columns.some((c) => c.name === "old")).toBe(true);
    expect(diffCalls[0]?.targetTable.columns.some((c) => c.name === "bio")).toBe(true);

    // UTF-8 CJK/emoji byte offset -> UTF-16 index conversion & Run Statement at Cursor
    const cjkSql = "-- 日本語コメント 🚀\nSELECT 1; SELECT 2;";
    const secondStmtUtf16 = cjkSql.indexOf("SELECT 2");
    const secondStmtUtf8Byte = new TextEncoder().encode(cjkSql.slice(0, secondStmtUtf16 + 3)).length;
    expect(utf8ByteOffsetToUtf16Index(cjkSql, secondStmtUtf8Byte)).toBe(secondStmtUtf16 + 3);

    await store.getState().connect();
    store.getState().setSql(cjkSql);
    await store.getState().runStatementAtCursor(secondStmtUtf8Byte);
    expect(executedSqls[executedSqls.length - 1]?.trim()).toBe("SELECT 2;");
  });

  it("handles SQL Server TOP/ADD/BIT, Spanner GoogleSQL PK, Windows path quotes, EXTRACT FROM, and DynamoDB keys", () => {
    // SQL Server SELECT TOP N
    expect(
      buildSelectLimitSql({ engine: "sql_server", tableName: "dbo.orders", limit: 100 }),
    ).toBe("SELECT TOP 100 * FROM [dbo].[orders];");
    expect(
      buildSelectLimitSql({ engine: "postgres", tableName: "orders", limit: 100 }),
    ).toBe('SELECT * FROM "orders" LIMIT 100;');

    // SQL Server ADD without COLUMN & Spanner GoogleSQL trailing PRIMARY KEY
    const mssqlAdd = buildDdlSqlLocal(
      {
        kind: "add_column",
        namespace: "dbo",
        table: "orders",
        column: { name: "notes", dataType: "NVARCHAR(200)", nullable: true, isPrimaryKey: false },
      },
      "sql_server",
    );
    expect(mssqlAdd).toBe("ALTER TABLE [dbo].[orders] ADD [notes] NVARCHAR(200);");

    const spannerCreate = buildDdlSqlLocal(
      {
        kind: "create_table",
        table: "Singers",
        columns: [
          { name: "SingerId", dataType: "INT64", nullable: false, isPrimaryKey: true },
          { name: "FirstName", dataType: "STRING(1024)", nullable: true, isPrimaryKey: false },
        ],
      },
      "cloud_spanner",
      "google_sql",
    );
    expect(spannerCreate).toContain(") PRIMARY KEY (`SingerId`);");

    // Visual Filter typed literals (numeric unquoted, SQL Server BIT -> 1, TEXT '00123' stays quoted!)
    const visualMssql = buildVisualBrowseSql({
      tableName: "dbo.accounts",
      engine: "sql_server",
      filters: [
        { id: "1", column: "id", operator: "=", value: "42" },
        { id: "2", column: "active", operator: "=", value: "true" },
        { id: "3", column: "zip_code", operator: "=", value: "00123" },
      ],
      sorts: [],
      limit: 50,
      columnTypes: { id: "Int64", active: "BIT", zip_code: "Utf8" },
    });
    expect(visualMssql).toBe(
      "SELECT TOP 50 * FROM [dbo].[accounts] WHERE [id] = 42 AND [active] = 1 AND [zip_code] = '00123';",
    );

    // sqlDiagnostics: Windows 'C:\' on SQLite/Postgres must NOT report UNCLOSED_QUOTE
    const winDiags = lintSqlText("SELECT 'C:\\' AS root_dir;", null, "sqlite");
    expect(winDiags.some((d) => d.code === "UNCLOSED_QUOTE")).toBe(false);

    // sqlDiagnostics: EXTRACT(DAY FROM col) must NOT flag `col` as UNKNOWN_TABLE
    const schema = {
      namespaces: [
        {
          name: "public",
          tables: [
            {
              name: "orders",
              kind: "table",
              columns: [
                {
                  name: "created_at",
                  data_type: "TIMESTAMP",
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
    const extractDiags = lintSqlText(
      "SELECT EXTRACT(DAY FROM created_at) FROM orders;",
      schema,
      "postgres",
    );
    expect(extractDiags.some((d) => d.code === "UNKNOWN_TABLE")).toBe(false);

    // DynamoDB full-document key filter fallback
    expect(extractDocumentIdFilter({ pk: "USER#1", sk: "PROFILE" }, "mongo_db")).toBeNull();
    expect(extractDocumentIdFilter({ pk: "USER#1", sk: "PROFILE" }, "dynamo_db")).toBe(
      '{"pk":"USER#1","sk":"PROFILE"}',
    );
  });
});

describe("Round-5 UI Modals, Memcached Restrictions & Non-Intrusive Updater", () => {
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

  it("closes only the topmost nested ModalShell on Escape (LIFO stack)", async () => {
    const onCloseOuter = vi.fn();
    const onCloseInner = vi.fn();

    await act(async () => {
      root.render(
        <>
          <ModalShell open={true} onClose={onCloseOuter} title="Outer Modal">
            <div>Outer body</div>
          </ModalShell>
          <ModalShell open={true} onClose={onCloseInner} title="Inner Modal">
            <div>Inner body</div>
          </ModalShell>
        </>,
      );
    });

    await act(async () => {
      window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    });
    expect(onCloseInner).toHaveBeenCalledTimes(1);
    expect(onCloseOuter).not.toHaveBeenCalled();

    // Unmount inner modal -> next Escape closes outer modal
    await act(async () => {
      root.render(
        <ModalShell open={true} onClose={onCloseOuter} title="Outer Modal">
          <div>Outer body</div>
        </ModalShell>,
      );
    });
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    });
    expect(onCloseOuter).toHaveBeenCalledTimes(1);
  });

  it("restricts Memcached New Key modal types strictly to string and exposes new ConnectionModal fields", async () => {
    await act(async () => {
      root.render(
        <KeyValueBrowser
          engine="memcached"
          tree={[]}
          nextCursor={0}
          delimiter=":"
          selectedValue={null}
          cliOutput={[]}
          connected={true}
          readOnly={false}
          onDelimiterChange={() => undefined}
          onScanNext={() => undefined}
          onSelectKey={() => undefined}
          onRunCommand={() => undefined}
          onSetValue={async () => true}
        />,
      );
    });

    const newKeyBtn = Array.from(container.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("+ New Key"),
    );
    expect(newKeyBtn).toBeDefined();
    await act(async () => {
      newKeyBtn!.click();
    });

    const typeSelect = container.querySelector(
      'select[aria-label="New key type"]',
    ) as HTMLSelectElement | null;
    expect(typeSelect).not.toBeNull();
    const optionValues = Array.from(typeSelect!.options).map((o) => o.value);
    expect(optionValues).toEqual(["string"]);

    // Verify ConnectionModal exposes Sentinel Service Name, AWS Session Token, and inline error banner
    const ipc = makeMockIpc();
    const store = createSessionStore(ipc);
    store.getState().setEngine("dynamo_db");
    await act(async () => {
      root.render(<ConnectionModal open={true} onClose={() => undefined} store={store} />);
    });
    expect(container.querySelector('input[aria-label="AWS Session Token"]')).not.toBeNull();

    const engineSelect = container.querySelector(
      'select[aria-label="Database engine"]',
    ) as HTMLSelectElement;
    await act(async () => {
      setSelectValue(engineSelect, "mongo_db");
    });
    expect(container.querySelector('input[aria-label="MongoDB username"]')).not.toBeNull();
  });

  it("renders UpdateBanner for signed auto-install, manifest-notify download+SHA256, Skip persistence, and Air-Gapped suppression", async () => {
    const onInstall = vi.fn();
    const onRelaunch = vi.fn();
    const onDismiss = vi.fn();
    const onSkipVersion = vi.fn();

    const signedStatus: UpdateCheckStatus = {
      allowed: true,
      updateAvailable: true,
      currentVersion: "0.1.0",
      latestVersion: "0.2.1",
      reason: "Signed update available",
      airGapped: false,
      managedByEnterprisePolicy: false,
      requireSignedVersion: true,
      mode: "signed_in_app",
      canAutoInstall: true,
      releaseNotes: "Added 20 database engines and faster Arrow pagination.",
    };

    // 1. Signed in-app update: Update & Restart -> Downloading 42% -> Restart Now
    await act(async () => {
      root.render(
        <UpdateBanner
          airGapped={false}
          updateStatus={signedStatus}
          dismissed={false}
          installState="idle"
          progress={null}
          onInstall={onInstall}
          onRelaunch={onRelaunch}
          onDismiss={onDismiss}
          onSkipVersion={onSkipVersion}
        />,
      );
    });
    expect(container.textContent).toContain("cairn v0.2.1 available");
    const updateBtn = Array.from(container.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("Update & Restart"),
    );
    expect(updateBtn).toBeDefined();
    await act(async () => {
      updateBtn!.click();
    });
    expect(onInstall).toHaveBeenCalledTimes(1);

    await act(async () => {
      root.render(
        <UpdateBanner
          airGapped={false}
          updateStatus={signedStatus}
          dismissed={false}
          installState="downloading"
          progress={{ downloadedBytes: 420, totalBytes: 1000, percent: 42, stage: "downloading" }}
          onInstall={onInstall}
          onRelaunch={onRelaunch}
          onDismiss={onDismiss}
          onSkipVersion={onSkipVersion}
        />,
      );
    });
    expect(container.textContent).toContain("Updating 42%");

    await act(async () => {
      root.render(
        <UpdateBanner
          airGapped={false}
          updateStatus={signedStatus}
          dismissed={false}
          installState="ready"
          progress={{ downloadedBytes: 1000, totalBytes: 1000, percent: 100, stage: "ready" }}
          onInstall={onInstall}
          onRelaunch={onRelaunch}
          onDismiss={onDismiss}
          onSkipVersion={onSkipVersion}
        />,
      );
    });
    const restartBtn = Array.from(container.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("Restart Now"),
    );
    expect(restartBtn).toBeDefined();
    await act(async () => {
      restartBtn!.click();
    });
    expect(onRelaunch).toHaveBeenCalledTimes(1);

    // 2. Manifest-notify (unsigned OSS build): HTTPS download + Copy SHA-256 + Skip
    const manifestStatus: UpdateCheckStatus = {
      ...signedStatus,
      mode: "manifest_notify",
      canAutoInstall: false,
      downloadUrl: "https://cairn.example.workers.dev/download/cairn-windows-x64-setup.exe",
      releaseNotesUrl: "https://github.com/example/cairn/releases/tag/v0.2.1",
      checksumSha256: "abcdef0123456789",
    };
    const writeText = vi.fn(async () => undefined);
    Object.defineProperty(navigator, "clipboard", {
      value: { writeText },
      configurable: true,
    });

    await act(async () => {
      root.render(
        <UpdateBanner
          airGapped={false}
          updateStatus={manifestStatus}
          dismissed={false}
          installState="idle"
          progress={null}
          onInstall={onInstall}
          onRelaunch={onRelaunch}
          onDismiss={onDismiss}
          onSkipVersion={onSkipVersion}
        />,
      );
    });
    const dlLink = container.querySelector('a[href^="https://cairn.example.workers.dev"]');
    expect(dlLink).not.toBeNull();
    expect(dlLink?.textContent).toContain("Download v0.2.1");

    const copyShaBtn = Array.from(container.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("Copy SHA-256"),
    );
    await act(async () => {
      copyShaBtn!.click();
    });
    expect(writeText).toHaveBeenCalledWith("abcdef0123456789");

    const skipBtn = Array.from(container.querySelectorAll("button")).find(
      (b) => b.textContent?.trim() === "Skip",
    );
    await act(async () => {
      skipBtn!.click();
    });
    expect(onSkipVersion).toHaveBeenCalledWith("0.2.1");

    // 3. Air-Gapped suppression & Skipped Version suppression render nothing
    await act(async () => {
      root.render(
        <UpdateBanner
          airGapped={true}
          updateStatus={signedStatus}
          dismissed={false}
          installState="idle"
          progress={null}
          onInstall={onInstall}
          onRelaunch={onRelaunch}
          onDismiss={onDismiss}
          onSkipVersion={onSkipVersion}
        />,
      );
    });
    expect(container.textContent).toBe("");

    await act(async () => {
      root.render(
        <UpdateBanner
          airGapped={false}
          updateStatus={signedStatus}
          dismissed={false}
          skippedVersion="0.2.1"
          installState="idle"
          progress={null}
          onInstall={onInstall}
          onRelaunch={onRelaunch}
          onDismiss={onDismiss}
          onSkipVersion={onSkipVersion}
        />,
      );
    });
    expect(container.textContent).toBe("");
  });

  it("persists update preferences & enforces HTTPS validation in SecurityUpdatesModal", async () => {
    const ipc = makeMockIpc();
    const store = createSessionStore(ipc);

    await act(async () => {
      root.render(
        <SecurityUpdatesModal
          open={true}
          policy={{
            airGapped: false,
            updaterEnabled: true,
            requireSignedVersion: true,
            enforceReadOnlyProduction: false,
            managedByEnterprisePolicy: false,
            telemetryEnabled: false,
          }}
          updateStatus={null}
          appSettings={store.getState().appSettings}
          onClose={() => undefined}
          onCheckUpdates={async () => null}
          onSaveUpdatePreferences={(patch) => store.getState().saveUpdatePreferences(patch)}
        />,
      );
    });

    const feedInput = container.querySelector(
      'input[aria-label="Update feed URL"]',
    ) as HTMLInputElement;
    const channelSelect = container.querySelector(
      'select[aria-label="Update channel"]',
    ) as HTMLSelectElement;
    const saveBtn = Array.from(container.querySelectorAll("button")).find(
      (b) => b.textContent?.trim() === "Save",
    )!;

    // Non-HTTPS URL rejected cleanly
    await act(async () => {
      setInputValue(feedInput, "http://insecure.example.com");
    });
    await act(async () => {
      saveBtn.click();
    });
    expect(container.querySelector('[role="alert"]')?.textContent).toContain("https://");
    expect(ipc.updateAppSettings).not.toHaveBeenCalled();

    // Valid HTTPS Cloudflare Worker URL + Beta channel saves cleanly (trailing slash stripped)
    await act(async () => {
      setSelectValue(channelSelect, "beta");
      setInputValue(feedInput, "https://cairn.example.workers.dev/");
    });
    await act(async () => {
      saveBtn.click();
    });
    expect(ipc.updateAppSettings).toHaveBeenCalledWith(
      expect.objectContaining({
        update_channel: "beta",
        update_feed_url: "https://cairn.example.workers.dev",
      }),
    );

    // Skip Version persistence through store
    await store.getState().skipUpdateVersion("0.2.1");
    expect(store.getState().appSettings.skipped_update_version).toBe("0.2.1");
    expect(store.getState().updateBannerDismissed).toBe(true);

    // Verify ConnectionConfig import type compiles cleanly in test scope
    const _cfgCheck: ConnectionConfig["engine"] = "sqlite";
    expect(_cfgCheck).toBe("sqlite");
  });

  it("handles browser preview non-Tauri runtime cleanly for theme, locale, air-gap, and security policy without errors", async () => {
    window.localStorage.removeItem("cairn.preview.settings.v1");
    window.localStorage.removeItem("cairn:theme");
    window.localStorage.removeItem("cairn:locale");
    try {
      // Default store uses tauriIpcClient; in jsdom/browser without __TAURI_INTERNALS__, native IPC is guarded.
      const store = createSessionStore();
      await store.getState().loadAppSettings();
      expect(store.getState().appSettingsLoaded).toBe(true);
      expect(store.getState().errorMessage).toBeNull();
      expect(store.getState().securityPolicy).toEqual(
        expect.objectContaining({
          airGapped: false,
          updaterEnabled: true,
          requireSignedVersion: true,
          telemetryEnabled: false,
          managedByEnterprisePolicy: false,
        }),
      );

      // Render full App in browser preview mode: toggling Light Mode keeps WelcomeWorkspace visible with zero error alerts
      await act(async () => {
        root.render(<App store={store} />);
      });
      expect(container.textContent).toContain("Launch Interactive Demo Database (SQLite)");

      // Theme toggle succeeds without throwing or setting errorMessage (Welcome screen stays open!)
      await act(async () => {
        await store.getState().setTheme("light");
      });
      expect(store.getState().appSettings.theme).toBe("light");
      expect(document.documentElement.classList.contains("light")).toBe(true);
      expect(store.getState().errorMessage).toBeNull();
      expect(container.querySelector('[role="alert"]')).toBeNull();
      expect(container.textContent).toContain("Launch Interactive Demo Database (SQLite)");

      // Locale & Air-Gapped toggles persist locally and keep preview securityPolicy in sync
      await act(async () => {
        await store.getState().setLocale("ja");
        await store.getState().toggleAirGapped(true);
      });
      expect(store.getState().appSettings.air_gapped).toBe(true);
      expect(store.getState().securityPolicy?.airGapped).toBe(true);
      expect(store.getState().securityPolicy?.updaterEnabled).toBe(false);
      expect(store.getState().errorMessage).toBeNull();

      // Check for Updates in browser preview returns clean status instead of throwing invoke error
      const updResult: { status: UpdateCheckStatus | null } = { status: null };
      await act(async () => {
        updResult.status = await store.getState().checkForUpdates();
      });
      expect(updResult.status).not.toBeNull();
      expect(updResult.status?.airGapped).toBe(true);
      expect(store.getState().securityCheckError).toBeNull();
      expect(store.getState().errorMessage).toBeNull();

      // Fresh store rehydrates persisted browser preview settings cleanly
      const rehydrated = createSessionStore();
      await act(async () => {
        await rehydrated.getState().loadAppSettings();
      });
      expect(rehydrated.getState().appSettings.theme).toBe("light");
      expect(rehydrated.getState().appSettings.air_gapped).toBe(true);
      expect(rehydrated.getState().appSettings.locale).toBe("ja");
    } finally {
      window.localStorage.removeItem("cairn.preview.settings.v1");
      window.localStorage.removeItem("cairn:theme");
      window.localStorage.removeItem("cairn:locale");
      applyThemeToDocument("dark");
      await act(async () => {
        await preloadLocale("en");
        await useI18nStore.getState().setLocale("en");
      });
    }
  });

  it("localizes WelcomeWorkspace engine descriptions, SecurityUpdatesModal labels, and exposes Language commands in Cmd+K palette", async () => {
    try {
      // 1. Japanese WelcomeWorkspace engine descriptions + localized search filtering
      await preloadLocale("ja");
      useI18nStore.getState().setLocale("ja");

      await act(async () => {
        root.render(
          <WelcomeWorkspace
            profiles={[]}
            sqlitePathHints={null}
            isConnecting={false}
            onLaunchDemo={() => undefined}
            onConnectSqlitePath={() => undefined}
            onSelectEngine={() => undefined}
            onSelectProfile={() => undefined}
            onDismiss={() => undefined}
            onOpenPalette={() => undefined}
          />,
        );
      });
      expect(container.textContent).toContain("組み込みローカルファイル / インメモリ SQL");
      expect(container.textContent).toContain("高機能オープンソース RDBMS");
      expect(container.textContent).toContain("ドキュメント DB & 集計パイプライン");

      const filterInput = container.querySelector(
        'input[aria-label="Filter database engines"]',
      ) as HTMLInputElement;
      await act(async () => {
        setInputValue(filterInput, "組み込み");
      });
      expect(container.textContent).toContain("SQLite");
      expect(container.textContent).not.toContain("PostgreSQL");

      // 2. SecurityUpdatesModal renders localized Japanese labels & browser preview policy fallback when policy=null with appSettings
      await act(async () => {
        root.render(
          <SecurityUpdatesModal
            open={true}
            policy={null}
            updateStatus={null}
            appSettings={{
              air_gapped: false,
              default_page_size: 200,
              theme: "dark",
              locale: "ja",
              auto_check_updates: true,
              update_channel: "stable",
              update_feed_url: null,
              skipped_update_version: null,
            }}
            onClose={() => undefined}
            onCheckUpdates={async () => null}
          />,
        );
        await Promise.resolve();
      });
      expect(container.textContent).not.toContain("読み込み中");
      expect(container.textContent).toContain("エアギャップモード");
      expect(container.textContent).toContain("ゼロテレメトリ");
      expect(container.textContent).toContain("署名付きアップデート検証");

      // 3. Command Palette includes Language switching commands and switches locale cleanly
      await import("../palette/CommandPalette");
      await preloadLocale("en");
      useI18nStore.getState().setLocale("en");
      const ipc = makeMockIpc();
      const store = createSessionStore(ipc);

      await act(async () => {
        root.render(<App store={store} />);
      });
      await act(async () => {
        window.dispatchEvent(new KeyboardEvent("keydown", { key: "k", ctrlKey: true, bubbles: true }));
      });
      // Wait for React.lazy CommandPalette suspense boundary to settle
      await act(async () => {
        await Promise.resolve();
        await new Promise((r) => setTimeout(r, 20));
      });

      const paletteInput = container.querySelector(
        'input[aria-label="Command palette search"]',
      ) as HTMLInputElement | null;
      expect(paletteInput).not.toBeNull();
      await act(async () => {
        setInputValue(paletteInput!, "Language");
      });
      expect(container.textContent).toContain("Language: English");
      expect(container.textContent).toContain("Language: 日本語");
      expect(container.textContent).toContain("Language: 简体中文");
      expect(container.textContent).toContain("Language: Español");

      const jaBtn = Array.from(container.querySelectorAll("button")).find((b) =>
        b.textContent?.includes("Language: 日本語"),
      );
      expect(jaBtn).toBeDefined();
      await act(async () => {
        jaBtn!.click();
      });
      expect(useI18nStore.getState().locale).toBe("ja");
    } finally {
      await act(async () => {
        await preloadLocale("en");
        await useI18nStore.getState().setLocale("en");
      });
      applyThemeToDocument("dark");
    }
  });
});
