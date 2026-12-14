import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { RelationalSchema } from "../../ipc/tauriClient";
import {
  ActivityMonitorModal,
  type ActiveDbSession,
} from "../modals/ActivityMonitorModal";
import { ImportWizardModal } from "../modals/ImportWizardModal";
import { MockDataModal } from "../modals/MockDataModal";
import { VisualQueryBuilderModal } from "../modals/VisualQueryBuilderModal";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

function setInputValue(
  el: HTMLInputElement | HTMLTextAreaElement | HTMLSelectElement,
  value: string,
): void {
  const proto =
    el instanceof HTMLTextAreaElement
      ? HTMLTextAreaElement.prototype
      : el instanceof HTMLSelectElement
        ? HTMLSelectElement.prototype
        : HTMLInputElement.prototype;
  const setter = Object.getOwnPropertyDescriptor(proto, "value")?.set;
  setter?.call(el, value);
  el.dispatchEvent(new Event("input", { bubbles: true }));
  el.dispatchEvent(new Event("change", { bubbles: true }));
}

const TEST_SCHEMA: RelationalSchema = {
  namespaces: [
    {
      name: "public",
      tables: [
        {
          name: "orders",
          kind: "table",
          columns: [
            { name: "id", data_type: "BIGINT", nullable: false, is_primary_key: true, default_expr: null },
            { name: "customer_id", data_type: "BIGINT", nullable: false, is_primary_key: false, default_expr: null },
            { name: "total", data_type: "NUMERIC(10,2)", nullable: false, is_primary_key: false, default_expr: null },
          ],
          indexes: [],
          foreign_keys: [
            {
              name: "fk_orders_customer",
              columns: ["customer_id"],
              referenced_table: "customers",
              referenced_columns: ["id"],
            },
          ],
        },
        {
          name: "customers",
          kind: "table",
          columns: [
            { name: "id", data_type: "BIGINT", nullable: false, is_primary_key: true, default_expr: null },
            { name: "email", data_type: "TEXT", nullable: false, is_primary_key: false, default_expr: null },
            { name: "full_name", data_type: "TEXT", nullable: false, is_primary_key: false, default_expr: null },
          ],
          indexes: [],
          foreign_keys: [],
        },
      ],
    },
  ],
};

describe("Pro Workbench Tool Modals", () => {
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

  it("VisualQueryBuilderModal: auto-suggests FK joins, updates live SQL preview, and inserts/runs SQL", async () => {
    const onClose = vi.fn();
    const onInsertSql = vi.fn();
    const onRunSql = vi.fn();

    await act(async () => {
      root.render(
        <VisualQueryBuilderModal
          open={true}
          schema={TEST_SCHEMA}
          dialect="postgres"
          initialTable="orders"
          onClose={onClose}
          onInsertSql={onInsertSql}
          onRunSql={onRunSql}
        />,
      );
    });

    const preview = container.querySelector('[data-testid="vqb-sql-preview"]');
    expect(preview?.textContent).toContain('FROM "orders"');

    // Click FK auto-join suggestion chip for customers
    const fkChip = container.querySelector(
      '[data-testid="vqb-fk-chip-customers"]',
    ) as HTMLButtonElement | null;
    expect(fkChip).not.toBeNull();
    await act(async () => {
      fkChip!.click();
    });

    expect(preview?.textContent).toContain(
      'INNER JOIN "customers" ON "orders"."customer_id" = "customers"."id"',
    );

    const insertBtn = container.querySelector(
      '[data-testid="vqb-insert-btn"]',
    ) as HTMLButtonElement;
    await act(async () => {
      insertBtn.click();
    });
    expect(onInsertSql).toHaveBeenCalledTimes(1);
    expect(onInsertSql.mock.calls[0]?.[0]).toContain('INNER JOIN "customers"');
    expect(onClose).toHaveBeenCalledTimes(1);

    // Run button also triggers onRunSql
    const runBtn = container.querySelector('[data-testid="vqb-run-btn"]') as HTMLButtonElement;
    await act(async () => {
      runBtn.click();
    });
    expect(onRunSql).toHaveBeenCalledTimes(1);
  });

  it("MockDataModal: generates synthetic example.com SQL and enforces hard Production execution guard", async () => {
    const onExecuteSql = vi.fn();
    const onOpenInEditor = vi.fn();

    // 1. Production environment: Run in Transaction MUST be disabled with visible guard banner
    await act(async () => {
      root.render(
        <MockDataModal
          open={true}
          schema={TEST_SCHEMA}
          dialect="postgres"
          environment="production"
          initialTable="customers"
          onClose={() => undefined}
          onOpenInEditor={onOpenInEditor}
          onExecuteSql={onExecuteSql}
        />,
      );
    });

    const prodGuard = container.querySelector('[data-testid="mock-prod-guard"]');
    expect(prodGuard).not.toBeNull();
    expect(prodGuard?.textContent).toContain("Production safety guard");

    const runBtnProd = container.querySelector(
      '[data-testid="mock-run-tx-btn"]',
    ) as HTMLButtonElement;
    expect(runBtnProd.disabled).toBe(true);

    const sqlPreview = container.querySelector('[data-testid="mock-sql-preview"]');
    expect(sqlPreview?.textContent).toContain("@example.com");

    // 2. Development environment: Run in Transaction is enabled and executes transactional SQL
    await act(async () => {
      root.render(
        <MockDataModal
          open={true}
          schema={TEST_SCHEMA}
          dialect="postgres"
          environment="development"
          initialTable="customers"
          onClose={() => undefined}
          onOpenInEditor={onOpenInEditor}
          onExecuteSql={onExecuteSql}
        />,
      );
    });

    const runBtnDev = container.querySelector(
      '[data-testid="mock-run-tx-btn"]',
    ) as HTMLButtonElement;
    expect(runBtnDev.disabled).toBe(false);
    await act(async () => {
      runBtnDev.click();
      await Promise.resolve();
    });
    expect(onExecuteSql).toHaveBeenCalledTimes(1);
    expect(onExecuteSql.mock.calls[0]?.[0]).toContain("BEGIN;");
    expect(onExecuteSql.mock.calls[0]?.[0]).toContain("COMMIT;");
  });

  it("ImportWizardModal: walks through 3-step CSV -> Map/Upsert -> Review SQL flow with Production guard", async () => {
    const onOpenInEditor = vi.fn();
    const onExecuteSql = vi.fn();

    await act(async () => {
      root.render(
        <ImportWizardModal
          open={true}
          schema={TEST_SCHEMA}
          dialect="postgres"
          environment="production"
          initialTable="customers"
          onClose={() => undefined}
          onOpenInEditor={onOpenInEditor}
          onExecuteSql={onExecuteSql}
        />,
      );
    });

    // Step 1: Paste CSV
    const textarea = container.querySelector(
      'textarea[aria-label="Import raw payload"]',
    ) as HTMLTextAreaElement;
    await act(async () => {
      setInputValue(
        textarea,
        "id,email,full_name\n1,alex@example.com,Alex Stone\n2,sam@example.com,Sam River",
      );
    });

    const nextStep1 = container.querySelector(
      '[data-testid="import-next-step1"]',
    ) as HTMLButtonElement;
    await act(async () => {
      nextStep1.click();
    });

    // Step 2: Verify preview & switch to UPSERT mode
    expect(container.textContent).toContain("alex@example.com");
    const modeSelect = container.querySelector(
      'select[aria-label="Write mode"]',
    ) as HTMLSelectElement;
    await act(async () => {
      setInputValue(modeSelect, "upsert");
    });

    const nextStep2 = container.querySelector(
      '[data-testid="import-next-step2"]',
    ) as HTMLButtonElement;
    await act(async () => {
      nextStep2.click();
    });

    // Step 3: Verify generated UPSERT SQL & Production guard disabling direct execution
    const sqlPreview = container.querySelector('[data-testid="import-sql-preview"]');
    expect(sqlPreview?.textContent).toContain('INSERT INTO "customers" ("id", "email", "full_name")');
    expect(sqlPreview?.textContent).toContain("ON CONFLICT");
    expect(container.querySelector('[data-testid="import-prod-guard"]')).not.toBeNull();

    const runBtn = container.querySelector(
      '[data-testid="import-run-tx-btn"]',
    ) as HTMLButtonElement;
    expect(runBtn.disabled).toBe(true);

    const openEditorBtn = container.querySelector(
      '[data-testid="import-open-editor-btn"]',
    ) as HTMLButtonElement;
    await act(async () => {
      openEditorBtn.click();
    });
    expect(onOpenInEditor).toHaveBeenCalledTimes(1);
    expect(onOpenInEditor.mock.calls[0]?.[0]).toContain("ON CONFLICT");
  });

  it("ActivityMonitorModal: displays sessions with cairn badge, filters, refreshes, and confirms cancel", async () => {
    const sessions: ActiveDbSession[] = [
      {
        pid: "101",
        user: "app_user",
        database: "analytics",
        state: "active",
        durationMs: 1450,
        queryPreview: "SELECT count(*) FROM orders;",
        isCairnTracked: true,
      },
      {
        pid: "202",
        user: "reporter",
        database: "analytics",
        state: "idle",
        durationMs: 220,
        queryPreview: "SELECT 1;",
        isCairnTracked: false,
      },
    ];
    const onRefresh = vi.fn();
    const onCancelSession = vi.fn();

    await act(async () => {
      root.render(
        <ActivityMonitorModal
          open={true}
          sessions={sessions}
          onClose={() => undefined}
          onRefresh={onRefresh}
          onCancelSession={onCancelSession}
        />,
      );
    });

    expect(container.textContent).toContain("101");
    expect(container.textContent).toContain("202");
    expect(container.querySelector('[data-testid="activity-cairn-badge-101"]')).not.toBeNull();
    expect(container.querySelector('[data-testid="activity-cairn-badge-202"]')).toBeNull();

    // Refresh
    const refreshBtn = container.querySelector(
      '[data-testid="activity-refresh-btn"]',
    ) as HTMLButtonElement;
    await act(async () => {
      refreshBtn.click();
    });
    expect(onRefresh).toHaveBeenCalledTimes(1);

    // Filter by query
    const filterInput = container.querySelector(
      'input[aria-label="Filter sessions"]',
    ) as HTMLInputElement;
    await act(async () => {
      setInputValue(filterInput, "orders");
    });
    expect(container.textContent).toContain("101");
    expect(container.textContent).not.toContain("reporter");

    // 2-step cancel confirmation
    const cancelBtn = container.querySelector(
      '[data-testid="activity-cancel-101"]',
    ) as HTMLButtonElement;
    await act(async () => {
      cancelBtn.click();
    });
    expect(onCancelSession).not.toHaveBeenCalled();

    const confirmBtn = container.querySelector(
      '[data-testid="activity-confirm-cancel-101"]',
    ) as HTMLButtonElement;
    await act(async () => {
      confirmBtn.click();
      await Promise.resolve();
    });
    expect(onCancelSession).toHaveBeenCalledTimes(1);
    expect(onCancelSession).toHaveBeenCalledWith(sessions[0]);
  });
});
