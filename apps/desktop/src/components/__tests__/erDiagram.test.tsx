import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { RelationalSchema } from "../../ipc/tauriClient";
import {
  buildErSvgMarkup,
  buildMermaidErDiagram,
  computeErLayout,
  inferFkCardinality,
} from "../../utils/erDiagramUtils";
import { ErDiagramView } from "../er/ErDiagramView";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const RICH_SCHEMA: RelationalSchema = {
  namespaces: [
    {
      name: "public",
      tables: [
        {
          name: "customers",
          kind: "table",
          columns: [
            { name: "id", data_type: "BIGINT", nullable: false, is_primary_key: true, default_expr: null },
            { name: "email", data_type: "TEXT", nullable: false, is_primary_key: false, default_expr: null },
            { name: "country", data_type: "TEXT", nullable: true, is_primary_key: false, default_expr: null },
          ],
          indexes: [],
        },
        {
          name: "customer_profiles",
          kind: "table",
          columns: [
            { name: "customer_id", data_type: "BIGINT", nullable: false, is_primary_key: true, default_expr: null },
            { name: "bio", data_type: "TEXT", nullable: true, is_primary_key: false, default_expr: null },
          ],
          indexes: [],
          foreign_keys: [
            {
              name: "fk_profile_customer",
              columns: ["customer_id"],
              referenced_table: "public.customers",
              referenced_columns: ["id"],
            },
          ],
        },
        {
          name: "orders",
          kind: "table",
          columns: [
            { name: "id", data_type: "BIGINT", nullable: false, is_primary_key: true, default_expr: null },
            { name: "customer_id", data_type: "BIGINT", nullable: false, is_primary_key: false, default_expr: null },
            { name: "referrer_id", data_type: "BIGINT", nullable: true, is_primary_key: false, default_expr: null },
            { name: "total_cents", data_type: "INTEGER", nullable: false, is_primary_key: false, default_expr: null },
          ],
          indexes: [],
          foreign_keys: [
            {
              name: "fk_orders_customer",
              columns: ["customer_id"],
              referenced_table: "customers",
              referenced_columns: ["id"],
            },
            {
              name: "fk_orders_referrer",
              columns: ["referrer_id"],
              referenced_table: "customers",
              referenced_columns: ["id"],
            },
          ],
        },
      ],
    },
    {
      name: "analytics",
      tables: [
        {
          name: "audit_events",
          kind: "table",
          columns: [
            { name: "id", data_type: "UUID", nullable: false, is_primary_key: true, default_expr: null },
            { name: "payload", data_type: "JSONB", nullable: true, is_primary_key: false, default_expr: null },
          ],
          indexes: [],
        },
      ],
    },
  ],
};

function setSelectValue(el: HTMLSelectElement, value: string): void {
  const setter = Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value")?.set;
  setter?.call(el, value);
  el.dispatchEvent(new Event("change", { bubbles: true }));
}

describe("ER Diagram Layout, Cardinality & Export Engine", () => {
  it("computes topological layered layout placing parent tables left of children", () => {
    const { nodes, edges, schemas } = computeErLayout(RICH_SCHEMA, {
      layoutMode: "layered",
      density: "all",
    });
    expect(schemas).toEqual(["public", "analytics"]);
    expect(nodes).toHaveLength(4);
    expect(edges).toHaveLength(3);

    const customers = nodes.find((n) => n.table.name === "customers")!;
    const orders = nodes.find((n) => n.table.name === "orders")!;
    const profiles = nodes.find((n) => n.table.name === "customer_profiles")!;
    expect(customers.layer).toBe(0);
    expect(orders.layer).toBe(1);
    expect(profiles.layer).toBe(1);
    expect(customers.x).toBeLessThan(orders.x);
    expect(customers.x).toBeLessThan(profiles.x);

    // Schema filter narrows cleanly
    const filtered = computeErLayout(RICH_SCHEMA, { schemaFilter: "analytics" });
    expect(filtered.nodes.map((n) => n.qualifiedName)).toEqual(["analytics.audit_events"]);
    expect(filtered.edges).toHaveLength(0);
  });

  it("infers crow's-foot cardinality accurately for 1:1, 1:0..1 (unique), 1:0..N, and 0..1:0..N", () => {
    const profileTbl = RICH_SCHEMA.namespaces[0]!.tables[1]!;
    const orderTbl = RICH_SCHEMA.namespaces[0]!.tables[2]!;

    // PK === FK, NOT NULL -> strict 1:1
    expect(inferFkCardinality(profileTbl, ["customer_id"])).toEqual({
      fromCardinality: "1",
      toCardinality: "1",
    });

    // Non-unique NOT NULL FK -> 1 : 0..N
    expect(inferFkCardinality(orderTbl, ["customer_id"])).toEqual({
      fromCardinality: "0..N",
      toCardinality: "1",
    });

    // Nullable non-unique FK -> 0..1 : 0..N
    expect(inferFkCardinality(orderTbl, ["referrer_id"])).toEqual({
      fromCardinality: "0..N",
      toCardinality: "0..1",
    });

    // UNIQUE index FK -> 1 : 0..1
    const uniqueFkTable = {
      name: "passports",
      kind: "table",
      columns: [
        { name: "id", data_type: "INT", nullable: false, is_primary_key: true, default_expr: null },
        { name: "person_id", data_type: "INT", nullable: false, is_primary_key: false, default_expr: null },
      ],
      indexes: [{ name: "uq_person", columns: ["person_id"], unique: true }],
    };
    expect(inferFkCardinality(uniqueFkTable, ["person_id"])).toEqual({
      fromCardinality: "0..1",
      toCardinality: "1",
    });
  });

  it("generates standalone Warm Cairn SVG markup and valid Mermaid erDiagram syntax", () => {
    const { nodes, edges } = computeErLayout(RICH_SCHEMA, { layoutMode: "layered", density: "all" });

    const lightSvg = buildErSvgMarkup({ nodes, edges, density: "all", isDark: false });
    expect(lightSvg.svg).toContain('xmlns="http://www.w3.org/2000/svg"');
    expect(lightSvg.svg).toContain('fill="#F6F7F5"');
    expect(lightSvg.svg).toContain('id="cairn-svg-0-n-start"');
    expect(lightSvg.svg).toContain('marker-end="url(#cairn-svg-1-end)"');
    expect(lightSvg.svg).toContain("customers");
    expect(lightSvg.svg).toContain("orders");

    const darkSvg = buildErSvgMarkup({ nodes, edges, density: "all", isDark: true });
    expect(darkSvg.svg).toContain('fill="#0E131A"');

    const mermaid = buildMermaidErDiagram(nodes, edges);
    expect(mermaid.startsWith("erDiagram")).toBe(true);
    expect(mermaid).toContain("BIGINT customer_id PK,FK");
    expect(mermaid).toContain("customers ||--|| customer_profiles");
    expect(mermaid).toContain("customers ||--o{ orders");
    expect(mermaid).toContain("customers |o--o{ orders");
  });
});

describe("Interactive Graphical ErDiagramView Component", () => {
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

  it("supports drag-reposition + Auto-Layout reset, zoom, density/schema filters, 1-hop focus inspector, minimap, and Mermaid copy", async () => {
    const onOpenTable = vi.fn();
    const onPreviewTable = vi.fn();
    const onInspectDdl = vi.fn();
    const writeText = vi.fn(async () => undefined);
    Object.defineProperty(navigator, "clipboard", {
      value: { writeText },
      configurable: true,
    });

    await act(async () => {
      root.render(
        <ErDiagramView
          schema={RICH_SCHEMA}
          engine="sql_server"
          onOpenTable={onOpenTable}
          onPreviewTable={onPreviewTable}
          onInspectDdl={onInspectDdl}
        />,
      );
    });

    // Preserves table/relation count and strictly 1 <path> per edge <g>
    expect(container.textContent).toContain("4 tables · 3 relations");
    expect(container.querySelectorAll("svg g path").length).toBe(3);
    expect(container.querySelector('[aria-label="ER diagram minimap"]')).not.toBeNull();

    // Drag orders card and verify position updates, then reset via Auto-Layout
    const ordersCard = container.querySelector('[data-er-node="orders"]') as HTMLDivElement;
    expect(ordersCard).not.toBeNull();
    const initialLeft = ordersCard.style.left;
    const ordersHeader = ordersCard.firstElementChild as HTMLDivElement;
    await act(async () => {
      ordersHeader.dispatchEvent(
        new MouseEvent("mousedown", { bubbles: true, clientX: 100, clientY: 100 }),
      );
      window.dispatchEvent(
        new MouseEvent("mousemove", { bubbles: true, clientX: 180, clientY: 145 }),
      );
      window.dispatchEvent(new MouseEvent("mouseup", { bubbles: true }));
    });
    expect(ordersCard.style.left).not.toBe(initialLeft);

    const autoLayoutBtn = Array.from(container.querySelectorAll("button")).find(
      (b) => b.textContent?.trim() === "Auto-Layout",
    )!;
    await act(async () => {
      autoLayoutBtn.click();
    });
    expect(ordersCard.style.left).toBe(initialLeft);

    // Clicking orders card activates 1-hop focus (dims unrelated analytics.audit_events!) & opens Inspector
    await act(async () => {
      ordersCard.click();
    });
    const inspector = container.querySelector('[aria-label="ER Relationship Inspector"]');
    expect(inspector).not.toBeNull();
    expect(inspector?.textContent).toContain("orders");
    const unrelatedCard = container.querySelector(
      '[data-er-node="analytics.audit_events"]',
    ) as HTMLDivElement;
    expect(unrelatedCard.className).toContain("opacity-25");

    // Inspector actions fire cleanly (with SQL Server TOP 100!)
    const previewBtn = Array.from(inspector!.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("Preview Rows"),
    )!;
    await act(async () => {
      previewBtn.click();
    });
    expect(onPreviewTable).toHaveBeenCalledWith("orders", "SELECT TOP 100 * FROM [orders];");

    const openTblBtn = Array.from(inspector!.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("Open Table"),
    )!;
    await act(async () => {
      openTblBtn.click();
    });
    expect(onOpenTable).toHaveBeenCalledWith("public", "orders");

    // Zoom in updates indicator
    const zoomInBtn = container.querySelector('button[aria-label="Zoom in"]') as HTMLButtonElement;
    await act(async () => {
      zoomInBtn.click();
    });
    expect(container.textContent).toContain("115%");

    // Density toggle "Keys Only" hides non-key column `email`
    expect(container.textContent).toContain("email");
    const keysOnlyBtn = Array.from(container.querySelectorAll("button")).find(
      (b) => b.textContent?.trim() === "Keys Only",
    )!;
    await act(async () => {
      keysOnlyBtn.click();
    });
    const customersCard = container.querySelector('[data-er-node="customers"]') as HTMLDivElement;
    expect(customersCard.textContent).not.toContain("email");

    // Export Popover -> Copy Mermaid copies valid erDiagram
    const exportBtn = Array.from(container.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("Export"),
    )!;
    await act(async () => {
      exportBtn.click();
    });
    const copyMermaidBtn = Array.from(container.querySelectorAll("button")).find((b) =>
      b.textContent?.includes("Copy Mermaid"),
    )!;
    await act(async () => {
      copyMermaidBtn.click();
    });
    expect(writeText).toHaveBeenCalledWith(expect.stringContaining("erDiagram"));

    // Schema filter isolates analytics schema
    const schemaSelect = container.querySelector(
      'select[aria-label="Filter ER schema"]',
    ) as HTMLSelectElement;
    await act(async () => {
      setSelectValue(schemaSelect, "analytics");
    });
    expect(container.textContent).toContain("1 tables · 0 relations");
  });
});
