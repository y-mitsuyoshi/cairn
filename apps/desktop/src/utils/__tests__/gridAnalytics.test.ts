import { describe, expect, it } from "vitest";

import {
  DEFAULT_ROW_GUTTER_WIDTH,
  buildFkJumpQuery,
  buildReverseFkJumpQuery,
  computeCellSelectionStats,
  computePinnedColumnOffsets,
  inferDefaultChartAxes,
  prepareChartSeries,
} from "../gridAnalytics";

describe("gridAnalytics utilities", () => {
  describe("computeCellSelectionStats", () => {
    it("computes exact count, nulls, distinct, sum, avg, min, max across numbers, bigints, and numeric strings", () => {
      const stats = computeCellSelectionStats([
        10,
        "20.5",
        30n,
        null,
        undefined,
        "10",
        10,
        "NaN",
        Number.NaN,
        Number.POSITIVE_INFINITY,
        "0x10",
        "   ",
        "Alice",
      ]);

      expect(stats.count).toBe(13);
      expect(stats.nullCount).toBe(2);
      expect(stats.nonNullCount).toBe(11);
      // Numeric values: 10, 20.5, 30, 10 ("10"), 10 (10) -> 5 numeric values
      expect(stats.numericCount).toBe(5);
      expect(stats.sum).toBeCloseTo(80.5, 6);
      expect(stats.avg).toBeCloseTo(16.1, 6);
      expect(stats.min).toBe(10);
      expect(stats.max).toBe(30);
      expect(stats.distinctCount).toBe(10); // `10` appears twice; `"10"` is distinct string key
      expect(stats.formattedSummary).toContain("Count: 13");
      expect(stats.formattedSummary).toContain("Nulls: 2");
      expect(stats.formattedSummary).toContain("Sum: 80.5");
      expect(stats.formattedSummary).toContain("Avg: 16.1");
      expect(stats.formattedSummary).toContain("Min: 10");
      expect(stats.formattedSummary).toContain("Max: 30");
    });

    it("returns null numeric aggregates for purely textual or empty selections", () => {
      const textStats = computeCellSelectionStats(["Tokyo", "Osaka", "Tokyo", null]);
      expect(textStats.count).toBe(4);
      expect(textStats.nullCount).toBe(1);
      expect(textStats.nonNullCount).toBe(3);
      expect(textStats.distinctCount).toBe(2);
      expect(textStats.numericCount).toBe(0);
      expect(textStats.sum).toBeNull();
      expect(textStats.avg).toBeNull();
      expect(textStats.min).toBeNull();
      expect(textStats.max).toBeNull();
      expect(textStats.formattedSummary).toBe("Count: 4 · Nulls: 1 · Distinct: 2");

      const emptyStats = computeCellSelectionStats([]);
      expect(emptyStats.count).toBe(0);
      expect(emptyStats.sum).toBeNull();
    });

    it("handles huge selections (100,000 cells) without stack overflow", () => {
      const huge = new Array<number>(100_000);
      for (let i = 0; i < huge.length; i += 1) {
        huge[i] = i + 1;
      }
      const stats = computeCellSelectionStats(huge);
      expect(stats.count).toBe(100_000);
      expect(stats.numericCount).toBe(100_000);
      expect(stats.min).toBe(1);
      expect(stats.max).toBe(100_000);
      expect(stats.sum).toBe(5_000_050_000);
      expect(stats.avg).toBe(50_000.5);
    });
  });

  describe("buildFkJumpQuery & buildReverseFkJumpQuery", () => {
    it("generates dialect-quoted queries for PostgreSQL, MySQL, MSSQL, and Oracle", () => {
      expect(buildFkJumpQuery("public", "customers", "id", 42, "postgres")).toBe(
        'SELECT * FROM "public"."customers" WHERE "id" = 42 LIMIT 100;',
      );

      expect(buildFkJumpQuery("sales", "orders", "customer_id", 9007199254740993n, "mysql", 50)).toBe(
        "SELECT * FROM `sales`.`orders` WHERE `customer_id` = 9007199254740993 LIMIT 50;",
      );

      expect(buildFkJumpQuery("dbo", "Invoices", "CustomerId", 7, "mssql", 25)).toBe(
        "SELECT TOP 25 * FROM [dbo].[Invoices] WHERE [CustomerId] = 7;",
      );

      expect(buildFkJumpQuery("HR", "EMPLOYEES", "DEPT_ID", 10, "oracle", 100)).toBe(
        'SELECT * FROM "HR"."EMPLOYEES" WHERE "DEPT_ID" = 10 FETCH FIRST 100 ROWS ONLY;',
      );
    });

    it("safely escapes SQL injection payloads, single quotes, NUL bytes, NULL, and booleans", () => {
      const injection = "1' OR '1'='1; DROP TABLE users; --\0";
      const pgSql = buildFkJumpQuery("public", "users", "email", injection, "postgres");
      expect(pgSql).toBe(
        `SELECT * FROM "public"."users" WHERE "email" = '1'' OR ''1''=''1; DROP TABLE users; --' LIMIT 100;`,
      );
      expect(pgSql).not.toContain("\0");

      const mysqlSql = buildFkJumpQuery(undefined, "items", "code", "O'Reilly\\path", "mysql");
      expect(mysqlSql).toBe(
        "SELECT * FROM `items` WHERE `code` = 'O''Reilly\\\\path' LIMIT 100;",
      );

      expect(buildFkJumpQuery("public", "orders", "coupon_id", null, "postgres")).toBe(
        'SELECT * FROM "public"."orders" WHERE "coupon_id" IS NULL LIMIT 100;',
      );

      expect(buildFkJumpQuery(undefined, "flags", "active", true, "postgres")).toBe(
        'SELECT * FROM "flags" WHERE "active" = TRUE LIMIT 100;',
      );
      expect(buildFkJumpQuery(undefined, "flags", "active", false, "sql_server")).toBe(
        "SELECT TOP 100 * FROM [flags] WHERE [active] = 0;",
      );
    });

    it("builds reverse FK jump queries for referencing child tables", () => {
      expect(buildReverseFkJumpQuery("public", "order_items", "order_id", 108, "postgres")).toBe(
        'SELECT * FROM "public"."order_items" WHERE "order_id" = 108 LIMIT 100;',
      );
    });
  });

  describe("inferDefaultChartAxes & prepareChartSeries", () => {
    it("auto-detects categorical X and non-ID numeric Y columns", () => {
      const cols = ["id", "region", "revenue", "notes"];
      const rows = [
        ["1", "APAC", "12500.5", "ok"],
        ["2", "EMEA", "9800", "ok"],
        ["3", "AMER", "15200.25", "ok"],
      ];
      const axes = inferDefaultChartAxes(cols, rows);
      expect(axes.numericColIndices).toEqual([0, 2]);
      expect(axes.xColIndex).toBe(1);
      expect(axes.yColIndex).toBe(2);

      const series = prepareChartSeries(cols, rows, axes.xColIndex, axes.yColIndex!);
      expect(series.xColumn).toBe("region");
      expect(series.yColumn).toBe("revenue");
      expect(series.points).toHaveLength(3);
      expect(series.points[0]?.value).toBe(12500.5);
      expect(series.minValue).toBe(9800);
      expect(series.maxValue).toBe(15200.25);
      expect(series.truncated).toBe(false);
    });

    it("returns null yColIndex when result set has no numeric columns and caps maxPoints", () => {
      const noNum = inferDefaultChartAxes(
        ["name", "city"],
        [
          ["Alice", "Tokyo"],
          ["Bob", "Osaka"],
        ],
      );
      expect(noNum.yColIndex).toBeNull();
      expect(noNum.numericColIndices).toEqual([]);

      const manyRows = Array.from({ length: 100 }, (_, i) => [`Row ${i + 1}`, BigInt(i * 10)]);
      const capped = prepareChartSeries(["label", "total"], manyRows, 0, 1, 20);
      expect(capped.points).toHaveLength(20);
      expect(capped.truncated).toBe(true);
      expect(capped.points[19]?.value).toBe(190);
    });
  });

  describe("computePinnedColumnOffsets", () => {
    it("computes deterministic cumulative sticky left offsets including row-index gutter", () => {
      const offsets = computePinnedColumnOffsets(
        ["id", "name", "email", "created_at"],
        new Set(["id", "email"]),
        { id: 120, name: 200 },
        180,
      );

      expect(offsets["id"]).toBe(DEFAULT_ROW_GUTTER_WIDTH);
      expect(offsets["name"]).toBeUndefined();
      expect(offsets["email"]).toBe(DEFAULT_ROW_GUTTER_WIDTH + 120);
      expect(offsets["created_at"]).toBeUndefined();
    });

    it("supports custom gutter offset cleanly", () => {
      const offsets = computePinnedColumnOffsets(
        ["a", "b", "c"],
        new Set(["a", "b", "c"]),
        { a: 100, b: 150, c: 200 },
        180,
        48,
      );
      expect(offsets).toEqual({ a: 48, b: 148, c: 298 });
    });
  });
});
