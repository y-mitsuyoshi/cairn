import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, describe, expect, it, vi } from "vitest";

import type {
  AwsProfileSummary,
  CairnIpcClient,
  CloudDiscoveredResource,
  CloudDiscoveryReport,
  ConnectResponse,
  GcpAdcDetection,
  SaveProfileRequest,
} from "../../ipc/tauriClient";
import { buildCloudAuthConfig, createSessionStore } from "../../store/sessionStore";
import { ENGINE_CATALOG, engineToParadigm } from "../../utils/engineCatalog";
import { WelcomeWorkspace } from "../WelcomeWorkspace";
import { CloudExplorerModal } from "../cloud/CloudExplorerModal";
import { ConnectionModal } from "../modals/ConnectionModal";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let activeRoot: Root | null = null;
let activeContainer: HTMLDivElement | null = null;

function mount(node: React.ReactNode): HTMLDivElement {
  const container = document.createElement("div");
  document.body.appendChild(container);
  const root = createRoot(container);
  activeContainer = container;
  activeRoot = root;
  act(() => {
    root.render(node);
  });
  return container;
}

afterEach(() => {
  if (activeRoot) {
    act(() => {
      activeRoot?.unmount();
    });
    activeRoot = null;
  }
  if (activeContainer) {
    activeContainer.remove();
    activeContainer = null;
  }
});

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

function setSelectValue(el: HTMLSelectElement, value: string): void {
  const setter = Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value")?.set;
  setter?.call(el, value);
  el.dispatchEvent(new Event("change", { bubbles: true }));
}

function makeMockIpc(overrides: Partial<CairnIpcClient> = {}): CairnIpcClient {
  const okConn = (engine: ConnectResponse["engine"]): ConnectResponse => ({
    connectionId: `conn-${engine}`,
    engine,
    environment: "development",
    readOnly: false,
    health: { ok: true, latency_ms: 4, server_version: "1.0", detail: null },
  });

  const awsProfiles: AwsProfileSummary[] = [
    {
      name: "prod-readonly",
      region: "ap-northeast-1",
      ssoStartUrl: "https://corp.awsapps.com/start",
      ssoRegion: "ap-northeast-1",
      ssoAccountId: "111122223333",
      ssoRoleName: "DBReadOnly",
      ssoSession: "corp",
      roleArn: null,
      sourceProfile: null,
      hasStaticCredentials: false,
    },
    {
      name: "dev-static",
      region: "us-east-1",
      ssoStartUrl: null,
      ssoRegion: null,
      ssoAccountId: null,
      ssoRoleName: null,
      ssoSession: null,
      roleArn: null,
      sourceProfile: null,
      hasStaticCredentials: true,
    },
  ];

  const gcpAdc: GcpAdcDetection = {
    found: true,
    kind: "authorized_user",
    source: "gcloud_adc",
    projectId: "cairn-analytics-prod",
    clientEmail: "analyst@cairn.example",
  };

  const awsReport: CloudDiscoveryReport = {
    provider: "aws",
    warnings: [],
    resources: [
      {
        provider: "aws",
        resourceKind: "RDS PostgreSQL",
        engine: "postgres",
        name: "orders-aurora-pg",
        region: "ap-northeast-1",
        host: "orders-aurora.cluster-xyz.ap-northeast-1.rds.amazonaws.com",
        port: 5432,
        database: "orders",
        endpointUrl: null,
        iamAuthSupported: true,
        status: "available",
        metadata: {},
        oneClickPreset: {
          name: "orders-aurora-pg",
          engine: "postgres",
          host: "orders-aurora.cluster-xyz.ap-northeast-1.rds.amazonaws.com",
          port: 5432,
          database: "orders",
          tlsEnabled: true,
          cloudAuth: {
            provider: "aws",
            auth_mode: "aws_rds_iam",
            aws_profile: "prod-readonly",
            aws_region: "ap-northeast-1",
          },
          extraOptions: {},
        },
      },
      {
        provider: "aws",
        resourceKind: "Amazon Athena",
        engine: "athena",
        name: "primary",
        region: "ap-northeast-1",
        host: null,
        port: 443,
        database: "default",
        endpointUrl: null,
        iamAuthSupported: true,
        status: "ENABLED",
        metadata: {},
        oneClickPreset: {
          name: "Athena (primary)",
          engine: "athena",
          host: null,
          port: 443,
          database: "default",
          tlsEnabled: true,
          cloudAuth: {
            provider: "aws",
            auth_mode: "aws_profile",
            aws_profile: "prod-readonly",
            aws_region: "ap-northeast-1",
            athena_workgroup: "primary",
            athena_catalog: "AwsDataCatalog",
            athena_output_location: "s3://cairn-athena-out/",
          },
          extraOptions: {},
        },
      },
    ],
  };

  const gcpReport: CloudDiscoveryReport = {
    provider: "gcp",
    warnings: [],
    resources: [
      {
        provider: "gcp",
        resourceKind: "Cloud Firestore",
        engine: "firestore",
        name: "(default)",
        region: "asia-northeast1",
        host: null,
        port: 443,
        database: "(default)",
        endpointUrl: null,
        iamAuthSupported: true,
        status: "ACTIVE",
        metadata: {},
        oneClickPreset: {
          name: "Firestore (cairn-analytics-prod)",
          engine: "firestore",
          host: null,
          port: 443,
          database: "(default)",
          tlsEnabled: true,
          cloudAuth: {
            provider: "gcp",
            auth_mode: "gcp_adc",
            gcp_project_id: "cairn-analytics-prod",
            firestore_database: "(default)",
          },
          extraOptions: {},
        },
      },
    ],
  };

  const azureReport: CloudDiscoveryReport = {
    provider: "azure",
    warnings: [],
    resources: [
      {
        provider: "azure",
        resourceKind: "Azure Cosmos DB",
        engine: "cosmos_db",
        name: "cairn-cosmos-acct",
        region: "japaneast",
        host: "https://cairn-cosmos-acct.documents.azure.com",
        port: 443,
        database: "catalog",
        endpointUrl: "https://cairn-cosmos-acct.documents.azure.com",
        iamAuthSupported: true,
        status: "Succeeded",
        metadata: {},
        oneClickPreset: {
          name: "cairn-cosmos-acct",
          engine: "cosmos_db",
          host: "https://cairn-cosmos-acct.documents.azure.com",
          port: 443,
          database: "catalog",
          tlsEnabled: true,
          cloudAuth: {
            provider: "azure",
            auth_mode: "azure_entra_device_code",
            azure_tenant_id: "tenant-123",
            azure_client_id: "client-456",
            cosmos_database: "catalog",
          },
          extraOptions: {},
        },
      },
    ],
  };

  return {
    connectSqlite: vi.fn(async () => okConn("sqlite")),
    connectPostgres: vi.fn(async () => okConn("postgres")),
    connectDuckdb: vi.fn(async () => okConn("duck_db")),
    connectSnowflake: vi.fn(async () => okConn("snowflake")),
    connectAthena: vi.fn(async () => okConn("athena")),
    connectOracle: vi.fn(async () => okConn("oracle")),
    connectCosmosdb: vi.fn(async () => okConn("cosmos_db")),
    connectFirestore: vi.fn(async () => okConn("firestore")),
    disconnectSource: vi.fn(async () => undefined),
    introspectSqlite: vi.fn(async () => ({ namespaces: [] })),
    introspectSchema: vi.fn(async () => ({ namespaces: [] })),
    executeSql: vi.fn(async () => ({
      requestId: "req-1",
      result: {
        session_id: "s1",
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
    saveProfile: vi.fn(async () => undefined),
    listProfiles: vi.fn(async () => []),
    listAwsProfiles: vi.fn(async () => awsProfiles),
    detectGcpAdc: vi.fn(async () => gcpAdc),
    startAzureDeviceLogin: vi.fn(async () => ({
      deviceCodeHandle: "flow-entra-1",
      userCode: "WXYZ-1234",
      verificationUri: "https://microsoft.com/devicelogin",
      expiresIn: 900,
      interval: 5,
      message: "Enter code WXYZ-1234",
    })),
    pollAzureDeviceLogin: vi.fn(async () => ({
      status: "issued" as const,
      expiresIn: 3600,
      scope: "https://ossrdbms-aad.database.windows.net/.default",
      savedToKeychain: true,
      sessionTokenId: "tok-azure-99",
    })),
    discoverCloudResources: vi.fn(async (req) => {
      if (req.provider === "aws") return awsReport;
      if (req.provider === "gcp") return gcpReport;
      return azureReport;
    }),
    ...overrides,
  };
}

describe("26-Engine Catalog, Cloud IAM Auth & Cloud Explorer", () => {
  it("renders all 26 engines in WelcomeWorkspace & ConnectionModal and routes Cosmos DB & Firestore to Document paradigm", async () => {
    expect(ENGINE_CATALOG).toHaveLength(26);

    // Exact paradigm mappings
    expect(engineToParadigm("duck_db")).toBe("relational");
    expect(engineToParadigm("snowflake")).toBe("relational");
    expect(engineToParadigm("athena")).toBe("relational");
    expect(engineToParadigm("oracle")).toBe("relational");
    expect(engineToParadigm("cosmos_db")).toBe("document");
    expect(engineToParadigm("firestore")).toBe("document");

    // 1. WelcomeWorkspace renders all 6 new engines + Cloud button
    const onSelectEngine = vi.fn();
    const onOpenCloud = vi.fn();
    const welcomeEl = mount(
      <WelcomeWorkspace
        profiles={[]}
        sqlitePathHints={null}
        isConnecting={false}
        onLaunchDemo={vi.fn()}
        onConnectSqlitePath={vi.fn()}
        onSelectEngine={onSelectEngine}
        onSelectProfile={vi.fn()}
        onDismiss={vi.fn()}
        onOpenPalette={vi.fn()}
        onOpenCloudExplorer={onOpenCloud}
      />,
    );

    const welcomeText = welcomeEl.textContent ?? "";
    for (const label of [
      "DuckDB",
      "Snowflake",
      "Amazon Athena",
      "Oracle",
      "Azure Cosmos DB",
      "Cloud Firestore",
    ]) {
      expect(welcomeText).toContain(label);
    }

    // 2. ConnectionModal lists all 26 <option> elements & renders engine-specific fields
    act(() => {
      activeRoot?.unmount();
      activeRoot = null;
    });
    activeContainer?.remove();
    activeContainer = null;

    const ipc = makeMockIpc();
    const store = createSessionStore(ipc);
    const modalEl = mount(
      <ConnectionModal open={true} onClose={vi.fn()} store={store} />,
    );

    const engineSelect = modalEl.querySelector<HTMLSelectElement>(
      'select[aria-label="Database engine"]',
    );
    expect(engineSelect).not.toBeNull();
    const optionValues = Array.from(engineSelect!.querySelectorAll("option")).map((o) => o.value);
    expect(optionValues).toHaveLength(26);
    expect(optionValues).toEqual(
      expect.arrayContaining([
        "duck_db",
        "snowflake",
        "athena",
        "oracle",
        "cosmos_db",
        "firestore",
      ]),
    );

    // Verify engine-specific fields appear cleanly for each new engine
    await act(async () => setSelectValue(engineSelect!, "duck_db"));
    expect(modalEl.querySelector('input[aria-label="DuckDB File Path"]')).not.toBeNull();
    expect(modalEl.querySelector('input[aria-label="DuckDB HTTP URL"]')).not.toBeNull();

    await act(async () => setSelectValue(engineSelect!, "snowflake"));
    expect(
      modalEl.querySelector('input[aria-label="Snowflake Account Identifier"]'),
    ).not.toBeNull();
    expect(modalEl.querySelector('input[aria-label="Snowflake Warehouse"]')).not.toBeNull();

    await act(async () => setSelectValue(engineSelect!, "athena"));
    expect(modalEl.querySelector('input[aria-label="Athena Workgroup"]')).not.toBeNull();
    expect(modalEl.querySelector('input[aria-label="Athena S3 Output Location"]')).not.toBeNull();

    await act(async () => setSelectValue(engineSelect!, "oracle"));
    expect(modalEl.querySelector('input[aria-label="Oracle ORDS Base URL"]')).not.toBeNull();
    expect(modalEl.querySelector('input[aria-label="Oracle Schema"]')).not.toBeNull();

    await act(async () => setSelectValue(engineSelect!, "cosmos_db"));
    expect(
      modalEl.querySelector('input[aria-label="Cosmos DB Account Endpoint"]'),
    ).not.toBeNull();
    expect(modalEl.querySelector('input[aria-label="Cosmos DB Master Key"]')).not.toBeNull();

    await act(async () => setSelectValue(engineSelect!, "firestore"));
    expect(modalEl.querySelector('input[aria-label="Firestore Project ID"]')).not.toBeNull();
    expect(modalEl.querySelector('input[aria-label="Firestore Emulator URL"]')).not.toBeNull();
  });

  it("renders AWS RDS IAM / GCP ADC / Azure Entra ID controls in ConnectionModal and keeps all secrets strictly out of cloud_auth", async () => {
    const savedRequests: SaveProfileRequest[] = [];
    const ipc = makeMockIpc({
      saveProfile: vi.fn(async (req) => {
        savedRequests.push(req);
      }),
    });
    const store = createSessionStore(ipc);
    store.getState().setEngine("postgres");

    const modalEl = mount(
      <ConnectionModal open={true} onClose={vi.fn()} store={store} />,
    );

    const providerSelect = modalEl.querySelector<HTMLSelectElement>(
      'select[aria-label="Cloud IAM Provider"]',
    );
    expect(providerSelect).not.toBeNull();

    // 1. AWS RDS IAM flow
    await act(async () => {
      setSelectValue(providerSelect!, "aws");
    });
    expect(ipc.listAwsProfiles).toHaveBeenCalled();

    const profileSelect = modalEl.querySelector<HTMLSelectElement>(
      'select[aria-label="AWS Profile"]',
    );
    expect(profileSelect).not.toBeNull();
    expect(profileSelect!.textContent).toContain("prod-readonly");

    const rdsCheckbox = modalEl.querySelector<HTMLInputElement>(
      'input[aria-label="Use RDS / Aurora IAM Auth Token"]',
    );
    expect(rdsCheckbox?.checked).toBe(true);

    const awsSecretInput = modalEl.querySelector<HTMLInputElement>(
      'input[aria-label="Cloud IAM AWS Secret Access Key"]',
    );
    expect(awsSecretInput).not.toBeNull();
    await act(async () => {
      setSelectValue(profileSelect!, "prod-readonly");
      setInputValue(awsSecretInput!, "SUPER_SECRET_AWS_KEY_VALUE");
    });

    await act(async () => {
      await store.getState().saveCurrentProfile();
    });

    expect(savedRequests).toHaveLength(1);
    const awsSaved = savedRequests[0]!;
    expect(awsSaved.profile.cloud_auth?.provider).toBe("aws");
    expect(awsSaved.profile.cloud_auth?.auth_mode).toBe("aws_rds_iam");
    expect(awsSaved.profile.cloud_auth?.aws_profile).toBe("prod-readonly");
    // Secrets MUST go strictly into OS Keychain `secrets`, NEVER into `cloud_auth`!
    expect(JSON.stringify(awsSaved.profile.cloud_auth)).not.toContain("SUPER_SECRET_AWS_KEY_VALUE");
    expect(awsSaved.secrets?.aws_secret_access_key).toBe("SUPER_SECRET_AWS_KEY_VALUE");

    // 2. GCP ADC & Service Account JSON flow
    await act(async () => {
      setSelectValue(providerSelect!, "gcp");
    });
    expect(ipc.detectGcpAdc).toHaveBeenCalled();
    expect(modalEl.textContent).toContain("analyst@cairn.example");

    const saInput = modalEl.querySelector<HTMLTextAreaElement>(
      'textarea[aria-label="GCP Service Account JSON"]',
    );
    expect(saInput).not.toBeNull();
    await act(async () => {
      setInputValue(saInput!, '{"type":"service_account","private_key":"SECRET_GCP_PEM"}');
    });
    const gcpCloudAuth = buildCloudAuthConfig(store.getState());
    expect(gcpCloudAuth?.provider).toBe("gcp");
    expect(gcpCloudAuth?.auth_mode).toBe("gcp_cloud_sql_iam");
    expect(JSON.stringify(gcpCloudAuth)).not.toContain("SECRET_GCP_PEM");

    // 3. Azure Entra ID Device Code interactive flow + Client Secret isolation
    await act(async () => {
      setSelectValue(providerSelect!, "azure");
    });
    const tenantInput = modalEl.querySelector<HTMLInputElement>(
      'input[aria-label="Azure Tenant ID"]',
    );
    const clientInput = modalEl.querySelector<HTMLInputElement>(
      'input[aria-label="Azure Client ID"]',
    );
    expect(tenantInput).not.toBeNull();
    expect(clientInput).not.toBeNull();

    await act(async () => {
      setInputValue(tenantInput!, "tenant-abc");
      setInputValue(clientInput!, "client-xyz");
    });

    const startBtn = Array.from(modalEl.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("Sign in with Device Code"),
    );
    expect(startBtn).toBeDefined();
    await act(async () => {
      startBtn!.click();
    });

    expect(ipc.startAzureDeviceLogin).toHaveBeenCalledWith({
      tenantId: "tenant-abc",
      clientId: "client-xyz",
    });
    expect(modalEl.textContent).toContain("WXYZ-1234");
    const verifyLink = modalEl.querySelector<HTMLAnchorElement>(
      'a[href="https://microsoft.com/devicelogin"]',
    );
    expect(verifyLink).not.toBeNull();

    const pollBtn = Array.from(modalEl.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("Check sign-in"),
    );
    expect(pollBtn).toBeDefined();
    await act(async () => {
      pollBtn!.click();
    });
    expect(ipc.pollAzureDeviceLogin).toHaveBeenCalled();
    expect(store.getState().azureSessionTokenId).toBe("tok-azure-99");

    // Switch to Client Secret mode and confirm secret stays out of cloud_auth
    const azureModeSelect = modalEl.querySelector<HTMLSelectElement>(
      'select[aria-label="Azure Entra Auth Mode"]',
    );
    await act(async () => {
      setSelectValue(azureModeSelect!, "azure_entra_client_secret");
    });
    const azureSecretInput = modalEl.querySelector<HTMLInputElement>(
      'input[aria-label="Azure Client Secret"]',
    );
    await act(async () => {
      setInputValue(azureSecretInput!, "AZURE_TOP_SECRET_VALUE");
    });
    await act(async () => {
      await store.getState().saveCurrentProfile();
    });
    const azureSaved = savedRequests[1]!;
    expect(azureSaved.profile.cloud_auth?.provider).toBe("azure");
    expect(azureSaved.profile.cloud_auth?.auth_mode).toBe("azure_entra_client_secret");
    expect(JSON.stringify(azureSaved.profile.cloud_auth)).not.toContain("AZURE_TOP_SECRET_VALUE");
    expect(azureSaved.secrets?.azure_client_secret).toBe("AZURE_TOP_SECRET_VALUE");
  });

  it("discovers AWS/GCP/Azure resources in CloudExplorerModal, supports 1-click Connect pre-fill, and blocks discovery in Air-Gapped mode", async () => {
    const ipc = makeMockIpc();
    const store = createSessionStore(ipc);
    const connectedResources: CloudDiscoveredResource[] = [];

    const explorerEl = mount(
      <CloudExplorerModal
        open={true}
        onClose={vi.fn()}
        store={store}
        onConnectResource={(res) => {
          connectedResources.push(res);
          store.getState().applyCloudPreset(res.oneClickPreset, res);
        }}
      />,
    );

    // 1. AWS Discovery + 1-click Connect pre-fill
    const discoverBtn = explorerEl.querySelector<HTMLButtonElement>(
      'button[data-testid="cloud-discover-btn"]',
    );
    expect(discoverBtn).not.toBeNull();
    await act(async () => {
      discoverBtn!.click();
    });
    expect(ipc.discoverCloudResources).toHaveBeenCalledWith(
      expect.objectContaining({ provider: "aws" }),
    );
    expect(explorerEl.textContent).toContain("orders-aurora-pg");
    expect(explorerEl.textContent).toContain("IAM");

    const firstConnectBtn = explorerEl.querySelector<HTMLButtonElement>(
      '[data-testid="cloud-resource-row"] button',
    );
    expect(firstConnectBtn).not.toBeNull();
    await act(async () => {
      firstConnectBtn!.click();
    });
    expect(connectedResources).toHaveLength(1);
    const st = store.getState();
    expect(st.engine).toBe("postgres");
    expect(st.host).toBe("orders-aurora.cluster-xyz.ap-northeast-1.rds.amazonaws.com");
    expect(st.port).toBe("5432");
    expect(st.tlsEnabled).toBe(true);
    expect(st.awsRegion).toBe("ap-northeast-1");
    expect(st.awsProfile).toBe("prod-readonly");
    expect(st.cloudAuthMode).toBe("aws_rds_iam");

    // 2. GCP Discovery
    const gcpTab = Array.from(explorerEl.querySelectorAll('[role="tab"]')).find(
      (b) => b.textContent === "GCP",
    ) as HTMLButtonElement | undefined;
    expect(gcpTab).toBeDefined();
    await act(async () => {
      gcpTab!.click();
    });
    await act(async () => {
      discoverBtn!.click();
    });
    expect(explorerEl.textContent).toContain("Cloud Firestore");
    expect(explorerEl.textContent).toContain("analyst@cairn.example");

    // 3. Azure Discovery
    const azureTab = Array.from(explorerEl.querySelectorAll('[role="tab"]')).find(
      (b) => b.textContent === "Azure",
    ) as HTMLButtonElement | undefined;
    expect(azureTab).toBeDefined();
    await act(async () => {
      azureTab!.click();
    });
    await act(async () => {
      discoverBtn!.click();
    });
    expect(explorerEl.textContent).toContain("cairn-cosmos-acct");

    // 4. Air-Gapped Mode cleanly blocks discovery and displays offline banner
    await act(async () => {
      store.setState((prev) => ({
        appSettings: { ...prev.appSettings, air_gapped: true },
        securityPolicy: {
          airGapped: true,
          updaterEnabled: false,
          requireSignedVersion: true,
          enforceReadOnlyProduction: false,
          managedByEnterprisePolicy: false,
          telemetryEnabled: false,
        },
      }));
    });

    const airGapBanner = explorerEl.querySelector('[data-testid="cloud-explorer-airgap-banner"]');
    expect(airGapBanner).not.toBeNull();
    expect(discoverBtn!.disabled).toBe(true);
    await expect(
      store.getState().discoverCloudResources({ provider: "aws", awsRegion: "us-east-1" }),
    ).rejects.toThrow(/Air-Gapped/i);
  });
});
