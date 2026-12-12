import { Table, Utf8, makeVector, tableToIPC, vectorFromArray } from "apache-arrow";
import { describe, expect, it, vi } from "vitest";

import type {
  AppSettings,
  CairnIpcClient,
  ConnectSqliteRequest,
  ConnectionConfig,
  EffectiveSecurityPolicy,
  IpcError,
  RelationalSchema,
} from "../../ipc/client";
import { createSessionStore } from "../sessionStore";

function makeSampleArrowBytes(startId: bigint, label: string): Uint8Array {
  const table = new Table({
    id: makeVector(new BigInt64Array([startId])),
    name: vectorFromArray([label], new Utf8()),
  });
  return tableToIPC(table, "stream");
}

function makeSampleSchema(namespace = "main", table = "users"): RelationalSchema {
  return {
    namespaces: [
      {
        name: namespace,
        tables: [
          {
            name: table,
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
  };
}

function makeMockIpc(): CairnIpcClient {
  return {
    connectSqlite: vi.fn(async (req: ConnectSqliteRequest) => ({
      connectionId: "conn-1",
      engine: "sqlite" as const,
      environment: req.environment ?? "development",
      readOnly: req.readOnly ?? false,
      health: {
        ok: true,
        latency_ms: 1,
        server_version: "SQLite 3.49.0",
        detail: "read-write",
      },
    })),
    disconnectSource: vi.fn(async () => undefined),
    introspectSqlite: vi.fn(async () => makeSampleSchema()),
    executeSql: vi.fn(async (req) => ({
      requestId: req.requestId ?? "req-1",
      result: {
        session_id: "sess-1",
        columns: [
          { name: "id", data_type: "Int64", nullable: false },
          { name: "name", data_type: "Utf8", nullable: false },
        ],
        total_rows: 250,
        rows_affected: null,
        elapsed_ms: 3,
        is_result_set: true,
      },
    })),
    fetchArrowPage: vi.fn(async (_sessionId, offset) =>
      makeSampleArrowBytes(BigInt(offset + 1), `row-${offset + 1}`),
    ),
    cancelQuery: vi.fn(async () => undefined),
    closeResultSession: vi.fn(async () => undefined),
  };
}

function makeFullMockIpc(): CairnIpcClient {
  let savedProfiles: ConnectionConfig[] = [];
  let appSettings: AppSettings = {
    air_gapped: false,
    default_page_size: 200,
    theme: "dark",
  };
  let enterpriseManaged = false;

  const base = makeMockIpc();
  return {
    ...base,
    connectPostgres: vi.fn(async (req) => ({
      connectionId: "conn-pg",
      engine: "postgres" as const,
      environment: req.environment ?? "development",
      readOnly: req.readOnly ?? false,
      health: {
        ok: true,
        latency_ms: 4,
        server_version: "PostgreSQL 17.2",
        detail: "ok",
      },
    })),
    connectMysql: vi.fn(async (req) => ({
      connectionId: "conn-mysql",
      engine: req.engine ?? ("mysql" as const),
      environment: req.environment ?? "development",
      readOnly: req.readOnly ?? false,
      health: {
        ok: true,
        latency_ms: 3,
        server_version: "8.4.0",
        detail: "ok",
      },
    })),
    connectSpannerSidecar: vi.fn(async (req) => ({
      connectionId: "conn-spanner",
      engine: "cloud_spanner" as const,
      environment: req.environment ?? "development",
      readOnly: req.readOnly ?? false,
      health: {
        ok: true,
        latency_ms: 12,
        server_version: "Cloud Spanner Sidecar",
        detail: "ok",
      },
    })),
    connectMongodb: vi.fn(async (req) => ({
      connectionId: "conn-mongo",
      engine: "mongo_db" as const,
      environment: req.environment ?? "development",
      readOnly: req.readOnly ?? false,
      health: {
        ok: true,
        latency_ms: 5,
        server_version: "MongoDB 8.0",
        detail: "ok",
      },
    })),
    connectRedis: vi.fn(async (req) => ({
      connectionId: "conn-redis",
      engine: req.engine ?? ("redis" as const),
      environment: req.environment ?? "development",
      readOnly: req.readOnly ?? false,
      health: {
        ok: true,
        latency_ms: 1,
        server_version: "Redis 7.4",
        detail: "ok",
      },
    })),
    introspectSchema: vi.fn(async () => makeSampleSchema("public", "orders")),
    saveProfile: vi.fn(async (req) => {
      savedProfiles = [
        ...savedProfiles.filter((p) => p.profile_id !== req.profile.profile_id),
        req.profile,
      ];
    }),
    listProfiles: vi.fn(async () => savedProfiles),
    deleteProfile: vi.fn(async (profileId) => {
      const before = savedProfiles.length;
      savedProfiles = savedProfiles.filter((p) => p.profile_id !== profileId);
      return savedProfiles.length < before;
    }),
    getAppSettings: vi.fn(async () => appSettings),
    updateAppSettings: vi.fn(async (next) => {
      appSettings = next;
    }),
    getEffectiveSecurityPolicy: vi.fn(async (): Promise<EffectiveSecurityPolicy> => ({
      airGapped: appSettings.air_gapped || enterpriseManaged,
      updaterEnabled: !(appSettings.air_gapped || enterpriseManaged),
      requireSignedVersion: true,
      enforceReadOnlyProduction: false,
      managedByEnterprisePolicy: enterpriseManaged,
      telemetryEnabled: false,
    })),
    listCollections: vi.fn(async () => [
      { database: "appdb", name: "events", estimated_document_count: 42 },
      { database: "appdb", name: "users", estimated_document_count: 10 },
    ]),
    executeDocumentFind: vi.fn(async () => ({
      sessionId: "ndjson-1",
      totalItems: 300,
      elapsedMs: 6,
    })),
    fetchNdjsonPage: vi.fn(async (_sessionId, offset, limit) => [
      { _id: { $oid: "65f1a2b3c4d5e6f708190001" }, offset, limit, status: "ok" },
    ]),
    closeNdjsonSession: vi.fn(async () => undefined),
    scanKvKeys: vi.fn(async (_connId, cursor) => ({
      page: {
        next_cursor: cursor === 0 ? 42 : 0,
        keys: [{ key: "session:user:1", value_type: "string" as const, ttl_seconds: 120 }],
      },
      tree: [
        {
          segment: "session",
          full_prefix: "session",
          is_leaf_key: false,
          key_count: 1,
          children: [
            {
              segment: "user:1",
              full_prefix: "session:user:1",
              is_leaf_key: true,
              key_count: 1,
              children: [],
            },
          ],
        },
      ],
    })),
    getKvValue: vi.fn(async (_connId, key) => ({
      key,
      value_type: "string" as const,
      ttl_seconds: 120,
      payload_json: JSON.stringify({ user: "alice", role: "admin" }),
    })),
    executeKvCommand: vi.fn(async (req) => {
      if (req.command[0] === "FLUSHDB" && !req.confirmedDangerous) {
        const err: IpcError = {
          code: "CONFIRMATION_REQUIRED",
          message: "FLUSHDB requires explicit confirmation",
        };
        throw err;
      }
      return {
        reply_text: "PONG",
        elapsed_ms: 1,
      };
    }),
    // Expose helper via non-standard property not needed; tests can override getEffectiveSecurityPolicy directly
  };
}

describe("sessionStore", () => {
  it("connects, introspects schema, executes SQL, fetches Arrow pages, and cleans up on disconnect", async () => {
    const ipc = makeMockIpc();
    const store = createSessionStore(ipc);

    await store.getState().connect();
    expect(store.getState().connection?.connectionId).toBe("conn-1");
    expect(store.getState().schema?.namespaces[0]?.tables[0]?.name).toBe("users");

    store.getState().setSql("SELECT id, name FROM users");
    await store.getState().executeQuery(false);

    expect(store.getState().resultMeta?.session_id).toBe("sess-1");
    expect(store.getState().pageData?.rows).toEqual([["1", "row-1"]]);

    await store.getState().loadPage(200);
    expect(store.getState().pageOffset).toBe(200);
    expect(store.getState().pageData?.rows).toEqual([["201", "row-201"]]);

    await store.getState().disconnect();
    expect(ipc.closeResultSession).toHaveBeenCalledWith("sess-1");
    expect(ipc.disconnectSource).toHaveBeenCalledWith("conn-1");
    expect(store.getState().connection).toBeNull();
  });

  it("handles CONFIRMATION_REQUIRED and retries with confirmedDangerous=true", async () => {
    const ipc = makeMockIpc();
    let callCount = 0;
    ipc.executeSql = vi.fn(async (req) => {
      callCount += 1;
      if (callCount === 1 && !req.confirmedDangerous) {
        const err: IpcError = {
          code: "CONFIRMATION_REQUIRED",
          message: "Destructive DDL requires explicit confirmation",
        };
        throw err;
      }
      return {
        requestId: req.requestId ?? "req-confirm",
        result: {
          session_id: null,
          columns: [],
          total_rows: 0,
          rows_affected: 0,
          elapsed_ms: 2,
          is_result_set: false,
        },
      };
    });

    const store = createSessionStore(ipc);
    await store.getState().connect();
    store.getState().setSql("DROP TABLE legacy");

    await store.getState().executeQuery(false);
    expect(store.getState().pendingConfirmation?.reason).toContain("confirmation");
    expect(store.getState().errorMessage).toBeNull();

    await store.getState().executeQuery(true);
    expect(store.getState().pendingConfirmation).toBeNull();
    expect(store.getState().resultMeta?.is_result_set).toBe(false);
  });

  it("connects PostgreSQL (with TLS + SSH), MySQL, MariaDB, TiDB, and Cloud Spanner Sidecar using introspectSchema", async () => {
    const ipc = makeFullMockIpc();
    const store = createSessionStore(ipc);

    // PostgreSQL with TLS and SSH tunnel
    store.getState().setEngine("postgres");
    store.getState().updateConnectionForm({
      host: "pg.internal",
      database: "analytics",
      username: "analyst",
      password: "secret",
      tlsEnabled: true,
      tlsAcceptInvalidCerts: true,
      sshEnabled: true,
      sshHost: "bastion.internal",
      sshPort: "2222",
      sshUsername: "jump",
      sshPassword: "jump-pass",
      sshTrustOnFirstUse: true,
    });
    await store.getState().connect();
    expect(ipc.connectPostgres).toHaveBeenCalledWith(
      expect.objectContaining({
        host: "pg.internal",
        port: 5432,
        database: "analytics",
        username: "analyst",
        password: "secret",
        tls: expect.objectContaining({ enabled: true, acceptInvalidCerts: true }),
        ssh: expect.objectContaining({
          sshHost: "bastion.internal",
          sshPort: 2222,
          username: "jump",
          password: "jump-pass",
          trustOnFirstUse: true,
        }),
      }),
    );
    expect(ipc.introspectSchema).toHaveBeenCalledWith("conn-pg");
    expect(store.getState().activeParadigm).toBe("relational");
    expect(store.getState().schema?.namespaces[0]?.tables[0]?.name).toBe("orders");

    // TiDB uses default port 4000 and calls connectMysql
    store.getState().setEngine("ti_db");
    expect(store.getState().port).toBe("4000");
    await store.getState().connect();
    expect(ipc.connectMysql).toHaveBeenCalledWith(
      expect.objectContaining({
        engine: "ti_db",
        port: 4000,
      }),
    );

    // MariaDB
    store.getState().setEngine("maria_db");
    expect(store.getState().port).toBe("3306");
    await store.getState().connect();
    expect(ipc.connectMysql).toHaveBeenCalledWith(
      expect.objectContaining({
        engine: "maria_db",
        port: 3306,
      }),
    );

    // Cloud Spanner Sidecar (omits binaryPath when blank so backend uses bundled sidecar)
    store.getState().setEngine("cloud_spanner");
    store.getState().updateConnectionForm({
      spannerProjectId: "gcp-proj",
      spannerInstanceId: "inst-1",
      spannerDatabaseId: "db-1",
      spannerDialect: "postgres",
      spannerStaleReadSecs: "15",
      spannerEmulatorHost: "127.0.0.1:9010",
      spannerBinaryPath: "",
    });
    await store.getState().connect();
    expect(ipc.connectSpannerSidecar).toHaveBeenCalledWith(
      expect.objectContaining({
        projectId: "gcp-proj",
        instanceId: "inst-1",
        databaseId: "db-1",
        dialect: "postgres",
        staleReadSecs: 15,
        emulatorHost: "127.0.0.1:9010",
      }),
    );
    const spannerArg = vi.mocked(ipc.connectSpannerSidecar!).mock.calls[0]?.[0];
    expect(spannerArg?.binaryPath).toBeUndefined();
  });

  it("connects MongoDB, auto-switches to document tab, queries NDJSON pages, and cleans up on disconnect", async () => {
    const ipc = makeFullMockIpc();
    const store = createSessionStore(ipc);

    store.getState().setEngine("mongo_db");
    store.getState().updateConnectionForm({
      mongoUri: "mongodb://127.0.0.1:27017",
      mongoDefaultDatabase: "appdb",
      mongoPreferSecondaryRead: true,
      mongoMaxTimeMs: "3000",
    });

    await store.getState().connect();
    expect(ipc.connectMongodb).toHaveBeenCalledWith(
      expect.objectContaining({
        connectionUri: "mongodb://127.0.0.1:27017",
        defaultDatabase: "appdb",
        preferSecondaryRead: true,
        defaultMaxTimeMs: 3000,
      }),
    );
    expect(store.getState().activeParadigm).toBe("document");
    expect(store.getState().collections).toHaveLength(2);
    expect(store.getState().docDatabase).toBe("appdb");
    expect(store.getState().docCollection).toBe("events");

    store.getState().setDocFilterJson('{"status":"ok"}');
    await store.getState().executeDocumentFind();
    expect(ipc.executeDocumentFind).toHaveBeenCalledWith(
      expect.objectContaining({
        connectionId: "conn-mongo",
        database: "appdb",
        collection: "events",
        filterJson: '{"status":"ok"}',
      }),
    );
    expect(store.getState().docTotalItems).toBe(300);
    expect(store.getState().documents).toHaveLength(1);

    await store.getState().loadDocumentPage(200);
    expect(store.getState().docPageOffset).toBe(200);
    expect(ipc.fetchNdjsonPage).toHaveBeenLastCalledWith("ndjson-1", 200, 100);

    await store.getState().disconnect();
    expect(ipc.closeNdjsonSession).toHaveBeenCalledWith("ndjson-1");
    expect(store.getState().documents).toEqual([]);
  });

  it("connects Redis/Valkey across Standalone/Cluster/Sentinel, scans keys, inspects values, and handles CLI confirmations", async () => {
    const ipc = makeFullMockIpc();
    const store = createSessionStore(ipc);

    store.getState().setEngine("valkey");
    store.getState().updateConnectionForm({
      redisTopologyMode: "sentinel",
      redisNodes: "redis://10.0.0.1:26379, redis://10.0.0.2:26379",
      redisSentinelServiceName: "primary-set",
      redisUsername: "cairn",
      redisPassword: "kv-secret",
    });

    await store.getState().connect();
    expect(ipc.connectRedis).toHaveBeenCalledWith(
      expect.objectContaining({
        engine: "valkey",
        topology: {
          mode: "sentinel",
          sentinels: ["redis://10.0.0.1:26379", "redis://10.0.0.2:26379"],
          service_name: "primary-set",
          username: "cairn",
          password: "kv-secret",
        },
      }),
    );
    expect(store.getState().activeParadigm).toBe("key_value");
    expect(ipc.scanKvKeys).toHaveBeenCalledWith("conn-redis", 0, null, 200, ":");
    expect(store.getState().kvNextCursor).toBe(42);
    expect(store.getState().kvTree[0]?.segment).toBe("session");

    await store.getState().selectKvKey("session:user:1");
    expect(store.getState().kvSelectedValue?.key).toBe("session:user:1");

    await store.getState().runKvCommand(["FLUSHDB"], false);
    expect(store.getState().pendingKvConfirmation?.reason).toContain("confirmation");

    await store.getState().runKvCommand(["FLUSHDB"], true);
    expect(store.getState().pendingKvConfirmation).toBeNull();
    expect(store.getState().kvCliOutput.some((line) => line.includes("PONG"))).toBe(true);
  });

  it("performs Saved Profile CRUD without leaking passwords into ConnectionConfig and respects Air-Gapped enterprise lock", async () => {
    const ipc = makeFullMockIpc();
    const store = createSessionStore(ipc);

    store.getState().setEngine("postgres");
    store.getState().setProfileName("Prod Analytics");
    store.getState().setEnvironment("production");
    store.getState().setReadOnly(true);
    store.getState().updateConnectionForm({
      host: "prod-pg.internal",
      port: "5432",
      database: "prod",
      username: "ro_user",
      password: "super-secret-password",
      tlsEnabled: true,
      sshEnabled: true,
      sshHost: "bastion.prod",
      sshPort: "22",
      sshUsername: "ops",
    });

    await store.getState().saveCurrentProfile();
    expect(ipc.saveProfile).toHaveBeenCalledTimes(1);
    const savedArg = vi.mocked(ipc.saveProfile!).mock.calls[0]?.[0];
    expect(savedArg?.password).toBe("super-secret-password");
    expect(JSON.stringify(savedArg?.profile)).not.toContain("super-secret-password");
    expect(store.getState().profiles).toHaveLength(1);

    // Switch away to sqlite then load profile back
    store.getState().setEngine("sqlite");
    const savedProfile = store.getState().profiles[0]!;
    store.getState().selectProfile(savedProfile);
    expect(store.getState().engine).toBe("postgres");
    expect(store.getState().host).toBe("prod-pg.internal");
    expect(store.getState().sshHost).toBe("bastion.prod");
    expect(store.getState().password).toBe("");

    await store.getState().deleteProfile(savedProfile.profile_id);
    expect(store.getState().profiles).toHaveLength(0);

    // Air-Gapped toggle persistence
    await store.getState().loadAppSettings();
    await store.getState().toggleAirGapped(true);
    expect(ipc.updateAppSettings).toHaveBeenCalledWith(
      expect.objectContaining({ air_gapped: true }),
    );
    expect(store.getState().appSettings.air_gapped).toBe(true);

    // Enterprise policy lock prevents user mutation
    ipc.getEffectiveSecurityPolicy = vi.fn(async () => ({
      airGapped: true,
      updaterEnabled: false,
      requireSignedVersion: true,
      enforceReadOnlyProduction: true,
      managedByEnterprisePolicy: true,
      telemetryEnabled: false,
    }));
    await store.getState().loadAppSettings();
    vi.mocked(ipc.updateAppSettings!).mockClear();
    await store.getState().toggleAirGapped(false);
    expect(ipc.updateAppSettings).not.toHaveBeenCalled();
  });

  it("does not double-encode already percent-encoded userinfo in MongoDB/Redis URIs", async () => {
    const ipc = makeFullMockIpc();
    const store = createSessionStore(ipc);

    store.getState().setEngine("mongo_db");
    store.getState().updateConnectionForm({
      mongoUri: "mongodb://alice%40corp@db.internal:27017/app",
      mongoDefaultDatabase: "app",
      username: "",
      password: "p@ss",
    });

    await store.getState().connect();
    expect(ipc.connectMongodb).toHaveBeenCalledWith(
      expect.objectContaining({
        connectionUri: "mongodb://alice%40corp:p%40ss@db.internal:27017/app",
      }),
    );

    store.getState().setEngine("redis");
    store.getState().updateConnectionForm({
      redisTopologyMode: "standalone",
      redisUrl: "redis://cairn%40corp@127.0.0.1:6379/0",
      redisUsername: "",
      redisPassword: "s3cr@t",
      redisTlsEnabled: false,
    });

    await store.getState().connect();
    expect(ipc.connectRedis).toHaveBeenCalledWith(
      expect.objectContaining({
        topology: {
          mode: "standalone",
          url: "redis://cairn%40corp:s3cr%40t@127.0.0.1:6379/0",
        },
      }),
    );
  });
});
