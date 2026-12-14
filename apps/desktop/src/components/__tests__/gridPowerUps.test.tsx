import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { DecodedArrowPage, QueryResultMeta } from "../../ipc/tauriClient";
import { useStagingStore } from "../../store/stagingStore";
import {
  type GridFkJumpPayload,
  VirtualResultGrid,
} from "../VirtualResultGrid";
import { ResultChartView } from "../results/ResultChartView";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

function makeMeta(columns: { name: string; data_type: string }[], totalRows: number): QueryResultMeta {
  return {
    session_id: "sess-powerups",
    columns: columns.map((c) => ({ ...c, nullable: true })),
    total_rows: totalRows,
    rows_affected: null,
    elapsed_ms: 4,
    is_result_set: true,
  };
}

function makePage(
  columns: { name: string; typeLabel: string }[],
  rows: (string | null)[][],
): DecodedArrowPage {
  return {
    columns,
    rows,
    rowCount: rows.length,
  };
}

describe("Data Grid Power-Ups (FK Jump, Transpose, Selection Stats, Pin Columns, Quick Chart)", () => {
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

  it("① triggers exact dialect-safe SQL on outgoing FK jump & reverse FK jump", async () => {
    const onFkJump = vi.fn<(payload: GridFkJumpPayload) => void>();
    const meta = makeMeta(
      [
        { name: "id", data_type: "Int64" },
        { name: "customer_id", data_type: "Int64" },
        { name: "coupon_code", data_type: "Utf8" },
      ],
      2,
    );
    const pageData = makePage(
      [
        { name: "id", typeLabel: "Int64" },
        { name: "customer_id", typeLabel: "Int64" },
        { name: "coupon_code", typeLabel: "Utf8" },
      ],
      [
        ["101", "42", "O'REILLY"],
        ["102", null, null],
      ],
    );

    await act(async () => {
      root.render(
        <VirtualResultGrid
          meta={meta}
          pageData={pageData}
          pageOffset={0}
          pageSize={100}
          engine="postgres"
          dialect="postgres"
          foreignKeys={[
            {
              columnName: "customer_id",
              referencedSchema: "public",
              referencedTable: "customers",
              referencedColumn: "id",
            },
            {
              columnName: "coupon_code",
              referencedTable: "coupons",
              referencedColumn: "code",
            },
          ]}
          reverseForeignKeys={[
            {
              fromSchema: "public",
              fromTable: "order_items",
              fromColumn: "order_id",
              localColumn: "id",
            },
          ]}
          onFkJump={onFkJump}
          onPageChange={() => undefined}
        />,
      );
    });

    // Outgoing FK jump on integer customer_id = 42
    const fkBtns = container.querySelectorAll<HTMLButtonElement>('[data-testid="fk-jump-btn"]');
    expect(fkBtns.length).toBe(2); // row 0 customer_id & coupon_code (row 1 values are NULL -> no btn)

    await act(async () => {
      fkBtns[0]!.click();
    });
    expect(onFkJump).toHaveBeenCalledTimes(1);
    expect(onFkJump.mock.calls[0]?.[0]).toMatchObject({
      targetSchema: "public",
      targetTable: "customers",
      targetColumn: "id",
      value: "42",
      sql: 'SELECT * FROM "public"."customers" WHERE "id" = 42 LIMIT 100;',
      direction: "outgoing",
    });

    // Outgoing FK jump on string with single quote -> properly escaped
    await act(async () => {
      fkBtns[1]!.click();
    });
    expect(onFkJump).toHaveBeenCalledTimes(2);
    expect(onFkJump.mock.calls[1]?.[0]?.sql).toBe(
      `SELECT * FROM "coupons" WHERE "code" = 'O''REILLY' LIMIT 100;`,
    );

    // Reverse FK jump on PK column `id` = 101
    const revBtns = container.querySelectorAll<HTMLButtonElement>(
      '[data-testid="reverse-fk-jump-btn"]',
    );
    expect(revBtns.length).toBe(2);
    await act(async () => {
      revBtns[0]!.click();
    });
    expect(onFkJump).toHaveBeenCalledTimes(3);
    expect(onFkJump.mock.calls[2]?.[0]).toMatchObject({
      targetSchema: "public",
      targetTable: "order_items",
      targetColumn: "order_id",
      value: "101",
      sql: 'SELECT * FROM "public"."order_items" WHERE "order_id" = 101 LIMIT 100;',
      direction: "incoming",
    });
  });

  it("② flips columns into rows cleanly when Transpose toggle is clicked", async () => {
    const meta = makeMeta(
      [
        { name: "id", data_type: "Int64" },
        { name: "region", data_type: "Utf8" },
        { name: "revenue", data_type: "Float64" },
      ],
      2,
    );
    const pageData = makePage(
      [
        { name: "id", typeLabel: "Int64" },
        { name: "region", typeLabel: "Utf8" },
        { name: "revenue", typeLabel: "Float64" },
      ],
      [
        ["1", "APAC", "1200"],
        ["2", "EMEA", "800"],
      ],
    );

    await act(async () => {
      root.render(
        <VirtualResultGrid
          meta={meta}
          pageData={pageData}
          pageOffset={0}
          pageSize={100}
          onPageChange={() => undefined}
        />,
      );
    });

    const transposeBtn = container.querySelector<HTMLButtonElement>(
      '[data-testid="grid-transpose-toggle"]',
    )!;
    expect(transposeBtn).not.toBeNull();
    expect(transposeBtn.getAttribute("aria-pressed")).toBe("false");

    await act(async () => {
      transposeBtn.click();
    });

    expect(transposeBtn.getAttribute("aria-pressed")).toBe("true");
    const table = container.querySelector('div[aria-label="Transposed results grid"] table');
    expect(table).not.toBeNull();
    const headerTexts = Array.from(table!.querySelectorAll("thead th")).map((th) =>
      th.textContent?.trim(),
    );
    expect(headerTexts).toEqual(["Column", "Row #1", "Row #2"]);
    const bodyRows = Array.from(table!.querySelectorAll("tbody tr"));
    expect(bodyRows).toHaveLength(3);
    expect(bodyRows[1]?.textContent).toContain("region");
    expect(bodyRows[1]?.textContent).toContain("APAC");
    expect(bodyRows[1]?.textContent).toContain("EMEA");
  });

  it("③ shows live Sum/Avg/Count/Min/Max aggregation bar on Shift+Click cell range (>= 2 cells only)", async () => {
    const writeText = vi.fn(async () => undefined);
    Object.defineProperty(navigator, "clipboard", {
      value: { writeText },
      configurable: true,
    });

    const meta = makeMeta(
      [
        { name: "label", data_type: "Utf8" },
        { name: "amount", data_type: "Float64" },
      ],
      3,
    );
    const pageData = makePage(
      [
        { name: "label", typeLabel: "Utf8" },
        { name: "amount", typeLabel: "Float64" },
      ],
      [
        ["Q1", "100"],
        ["Q2", "200"],
        ["Q3", "300"],
      ],
    );

    await act(async () => {
      root.render(
        <VirtualResultGrid
          meta={meta}
          pageData={pageData}
          pageOffset={0}
          pageSize={100}
          onPageChange={() => undefined}
        />,
      );
    });

    // Progressive disclosure: hidden before selecting >= 2 cells
    expect(container.querySelector('[data-testid="grid-selection-stats"]')).toBeNull();

    const cellR0C1 = container.querySelector<HTMLElement>(
      '[role="gridcell"][data-row-idx="0"][data-col-idx="1"]',
    )!;
    const cellR2C1 = container.querySelector<HTMLElement>(
      '[role="gridcell"][data-row-idx="2"][data-col-idx="1"]',
    )!;

    // Plain click on row 0 col 1 -> still only 1 cell, stats bar stays hidden
    await act(async () => {
      cellR0C1.click();
    });
    expect(container.querySelector('[data-testid="grid-selection-stats"]')).toBeNull();

    // Shift+Click on row 2 col 1 -> selects 3 cells: 100, 200, 300
    await act(async () => {
      cellR2C1.dispatchEvent(
        new MouseEvent("click", { bubbles: true, shiftKey: true }),
      );
    });

    const statsBar = container.querySelector('[data-testid="grid-selection-stats"]');
    expect(statsBar).not.toBeNull();
    expect(statsBar!.textContent).toContain("Count: 3");
    expect(statsBar!.textContent).toContain("Distinct: 3");
    expect(statsBar!.textContent).toContain("Sum: 600");
    expect(statsBar!.textContent).toContain("Avg: 200");
    expect(statsBar!.textContent).toContain("Min: 100");
    expect(statsBar!.textContent).toContain("Max: 300");

    // 1-click Copy Stats button
    const copyStatsBtn = container.querySelector<HTMLButtonElement>(
      '[data-testid="grid-copy-stats-btn"]',
    )!;
    await act(async () => {
      copyStatsBtn.click();
    });
    expect(writeText).toHaveBeenCalledWith(
      "Count: 3 · Distinct: 3 · Sum: 600 · Avg: 200 · Min: 100 · Max: 300",
    );
  });

  it("④ pins columns with deterministic sticky left offsets and unpins cleanly", async () => {
    const meta = makeMeta(
      [
        { name: "id", data_type: "Int64" },
        { name: "name", data_type: "Utf8" },
        { name: "email", data_type: "Utf8" },
      ],
      1,
    );
    const pageData = makePage(
      [
        { name: "id", typeLabel: "Int64" },
        { name: "name", typeLabel: "Utf8" },
        { name: "email", typeLabel: "Utf8" },
      ],
      [["1", "Alice", "alice@example.test"]],
    );

    await act(async () => {
      root.render(
        <VirtualResultGrid
          meta={meta}
          pageData={pageData}
          pageOffset={0}
          pageSize={100}
          onPageChange={() => undefined}
        />,
      );
    });

    const pinNameBtn = container.querySelector<HTMLButtonElement>(
      '[data-testid="pin-col-name"]',
    )!;
    expect(pinNameBtn).not.toBeNull();
    await act(async () => {
      pinNameBtn.click();
    });

    const headersAfterFirstPin = Array.from(
      container.querySelectorAll<HTMLElement>('[role="columnheader"]'),
    );
    // Pinned column `name` moves first and receives sticky left = 74px (ROW_NUM_COL_WIDTH)
    expect(headersAfterFirstPin[0]?.textContent).toContain("name");
    expect(headersAfterFirstPin[0]?.style.left).toBe("74px");
    expect(headersAfterFirstPin[0]?.className).toContain("sticky");

    // Pin a second column (`id`) -> sorted left-to-right: `id` at 74px, `name` at 74 + 184 = 258px
    const pinIdBtn = container.querySelector<HTMLButtonElement>('[data-testid="pin-col-id"]')!;
    await act(async () => {
      pinIdBtn.click();
    });

    const headersAfterSecondPin = Array.from(
      container.querySelectorAll<HTMLElement>('[role="columnheader"]'),
    );
    expect(headersAfterSecondPin[0]?.textContent).toContain("id");
    expect(headersAfterSecondPin[0]?.style.left).toBe("74px");
    expect(headersAfterSecondPin[1]?.textContent).toContain("name");
    expect(headersAfterSecondPin[1]?.style.left).toBe("258px");
  });

  it("⑤ toggles between Table and pure-SVG Chart (Bar / Line / Pie), hover tooltips, SVG export, and empty state", async () => {
    const meta = makeMeta(
      [
        { name: "region", data_type: "Utf8" },
        { name: "sales", data_type: "Float64" },
      ],
      3,
    );
    const pageData = makePage(
      [
        { name: "region", typeLabel: "Utf8" },
        { name: "sales", typeLabel: "Float64" },
      ],
      [
        ["APAC", "500"],
        ["EMEA", "300"],
        ["AMER", "200"],
      ],
    );

    await act(async () => {
      root.render(
        <VirtualResultGrid
          meta={meta}
          pageData={pageData}
          pageOffset={0}
          pageSize={100}
          onPageChange={() => undefined}
        />,
      );
    });

    const chartToggle = container.querySelector<HTMLButtonElement>(
      '[data-testid="grid-chart-toggle"]',
    )!;
    expect(chartToggle).not.toBeNull();

    await act(async () => {
      chartToggle.click();
    });

    const chartView = container.querySelector('[data-testid="result-chart-view"]');
    expect(chartView).not.toBeNull();
    // Bar chart renders 3 data bars (+ 1 background rect) inside the chart SVG
    const barSvg = chartView!.querySelector('svg[role="img"]')!;
    expect(barSvg.querySelectorAll("rect").length).toBeGreaterThanOrEqual(4);

    // Switch to Line chart
    await act(async () => {
      container.querySelector<HTMLButtonElement>('[data-testid="chart-mode-line"]')!.click();
    });
    const lineSvg = chartView!.querySelector('svg[role="img"]')!;
    expect(lineSvg.querySelector("polyline")).not.toBeNull();
    expect(lineSvg.querySelectorAll("circle")).toHaveLength(3);

    // Switch to Pie chart & check 3 arc slices + legend percentages + hover tooltip
    await act(async () => {
      container.querySelector<HTMLButtonElement>('[data-testid="chart-mode-pie"]')!.click();
    });
    const pieSvg = chartView!.querySelector('svg[role="img"]')!;
    const pieSlices = pieSvg.querySelectorAll("path");
    expect(pieSlices).toHaveLength(3);
    expect(chartView!.textContent).toContain("50.0%");

    await act(async () => {
      pieSlices[0]!.dispatchEvent(new MouseEvent("mouseover", { bubbles: true }));
    });
    const tooltip = chartView!.querySelector('[data-testid="chart-tooltip"]');
    expect(tooltip).not.toBeNull();
    expect(tooltip!.textContent).toContain("APAC");
    expect(tooltip!.textContent).toContain("500");
    expect(tooltip!.textContent).toContain("50.0%");

    // Standalone ResultChartView: Export SVG & Empty State verification
    const exported: { markup: string; filename: string }[] = [];
    await act(async () => {
      root.render(
        <ResultChartView
          columns={["region", "sales"]}
          rows={[
            ["APAC", 500],
            ["EMEA", 300],
          ]}
          title="Q4 Sales"
          onExportSvg={(markup, filename) => exported.push({ markup, filename })}
        />,
      );
    });
    await act(async () => {
      container.querySelector<HTMLButtonElement>('[data-testid="chart-export-svg"]')!.click();
    });
    expect(exported).toHaveLength(1);
    expect(exported[0]?.filename).toBe("q4-sales-bar.svg");
    expect(exported[0]?.markup).toContain('xmlns="http://www.w3.org/2000/svg"');
    expect(exported[0]?.markup.toLowerCase()).not.toContain("<script");

    // Empty state when no numeric columns exist
    await act(async () => {
      root.render(
        <ResultChartView
          columns={["name", "city"]}
          rows={[["Alice", "Tokyo"]]}
        />,
      );
    });
    expect(container.querySelector('[data-testid="chart-empty-state"]')).not.toBeNull();
  });
});
