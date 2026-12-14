import { beforeEach, describe, expect, it } from "vitest";

import type { DecodedArrowPage } from "../../ipc/tauriClient";
import {
  LOCAL_HISTORY_STORAGE_KEY,
  MAX_LOCAL_HISTORY_SNAPSHOTS_PER_TAB,
  clearLocalHistory,
  computeLineDiff,
  deleteLocalHistorySnapshot,
  loadLocalHistory,
  recordLocalHistorySnapshot,
} from "../localHistory";
import { compareResultPages, valuesEqualWithTolerance } from "../resultDiff";
import {
  extractExecutionTarget,
  extractResultTabName,
  parseScriptStructure,
  splitSqlStatements,
} from "../sqlExecutionScope";

function makePage(columns: string[], rows: (string | null)[][]): DecodedArrowPage {
  return {
    columns: columns.map((name) => ({ name, typeLabel: "Utf8" })),
    rows,
    rowCount: rows.length,
  };
}

describe("DataGrip SQL Execution Scope, Tab Naming & Script Structure", () => {
  it("handles quotes, comments, backticks, and PostgreSQL $$ dollar-quoted blocks without mis-splitting", () => {
    const script = [
      `-- First statement with semicolon; inside comment`,
      `SELECT 'hello; world', 'it''s ok', "col;name", \`tick;id\` FROM t1 /* block ; /* nested ; */ comment */;`,
      `CREATE FUNCTION f_test() RETURNS void AS $$`,
      `BEGIN`,
      `  PERFORM 1;`,
      `  PERFORM 2;`,
      `END;`,
      `$$ LANGUAGE plpgsql;`,
      `CREATE FUNCTION f_tagged() RETURNS text AS $body$ SELECT 'a;b'; $body$ LANGUAGE sql;`,
    ].join("\n");

    const stmts = splitSqlStatements(script);
    expect(stmts).toHaveLength(3);
    expect(stmts[0]?.sql).toContain("FROM t1");
    expect(stmts[1]?.sql).toContain("PERFORM 1;");
    expect(stmts[1]?.sql).toContain("LANGUAGE plpgsql");
    expect(stmts[2]?.sql).toContain("$body$");
  });

  it("extracts selection, cursor_statement, smallest_statement (innermost subquery), largest_statement, and full_script", () => {
    const script = [
      "SELECT * FROM users WHERE id IN (SELECT user_id FROM (SELECT user_id FROM orders WHERE total > 100) sub);",
      "SELECT count(*) FROM invoices;",
    ].join("\n");

    const innerStart = script.indexOf("SELECT user_id FROM orders");
    const cursorInInner = innerStart + 10;

    // smallest_statement extracts the innermost parenthesized SELECT
    const smallest = extractExecutionTarget(script, cursorInInner, 0, 0, "smallest_statement");
    expect(smallest.sql).toBe("SELECT user_id FROM orders WHERE total > 100");

    // largest_statement extracts the full outermost statement
    const largest = extractExecutionTarget(script, cursorInInner, 0, 0, "largest_statement");
    expect(largest.sql).toBe(
      "SELECT * FROM users WHERE id IN (SELECT user_id FROM (SELECT user_id FROM orders WHERE total > 100) sub)",
    );

    // cursor_statement on second line extracts second statement
    const secondCursor = script.indexOf("invoices");
    const cursorStmt = extractExecutionTarget(script, secondCursor, 0, 0, "cursor_statement");
    expect(cursorStmt.sql).toBe("SELECT count(*) FROM invoices");

    // selection mode extracts exact selection when non-empty
    const selStart = script.indexOf("SELECT count(*)");
    const selEnd = script.indexOf(";");
    const selection = extractExecutionTarget(script, 0, selStart, script.length, "selection");
    expect(selection.sql).toBe("SELECT count(*) FROM invoices;");
    expect(selEnd).toBeGreaterThan(0);

    // full_script extracts complete script
    const full = extractExecutionTarget(script, cursorInInner, 0, 0, "full_script");
    expect(full.sql).toBe(script);
  });

  it("extracts result tab names from -- @name, -- name:, concise comments, table names, and Result N fallback", () => {
    expect(extractResultTabName("-- @name Active Users\nSELECT * FROM users;")).toBe("Active Users");
    expect(extractResultTabName("-- name: Q1 Revenue\nSELECT sum(amount) FROM orders;")).toBe(
      "Q1 Revenue",
    );
    expect(extractResultTabName("/* @name Top Buyers */\nSELECT * FROM buyers;")).toBe(
      "Top Buyers",
    );
    expect(extractResultTabName("-- Recent signups\nSELECT * FROM accounts;")).toBe(
      "Recent signups",
    );
    expect(extractResultTabName("SELECT id FROM products LIMIT 10;")).toBe("products");
    expect(extractResultTabName("SELECT 1 + 1;", 2)).toBe("Result 3");
  });

  it("parses script structure outline with accurate 1-based lines, kinds, labels, and offsets", () => {
    const script = [
      "-- @name Seed Accounts",
      "INSERT INTO accounts (id) VALUES (1);",
      "",
      "SELECT * FROM accounts;",
      "UPDATE accounts SET active = 1 WHERE id = 1;",
    ].join("\n");

    const outline = parseScriptStructure(script);
    expect(outline).toHaveLength(3);
    expect(outline[0]).toMatchObject({
      index: 0,
      line: 2,
      kind: "INSERT",
      label: "Seed Accounts",
    });
    expect(outline[1]).toMatchObject({
      index: 1,
      line: 4,
      kind: "SELECT",
      label: "SELECT accounts",
    });
    expect(outline[2]).toMatchObject({
      index: 2,
      line: 5,
      kind: "UPDATE",
      label: "UPDATE accounts",
    });
    expect(script.slice(outline[1]!.startOffset, outline[1]!.endOffset)).toBe(
      "SELECT * FROM accounts",
    );
  });
});

describe("DataGrip Result Set Comparison Engine", () => {
  it("supports numeric tolerance, column exclusion, and maxDiffColumnsPerRow near-matches", () => {
    expect(valuesEqualWithTolerance("10.000", "10.005", 0.01)).toEqual({
      equal: true,
      withinTolerance: true,
    });
    expect(valuesEqualWithTolerance("10.000", "10.050", 0.01)).toEqual({
      equal: false,
      withinTolerance: false,
    });

    const left = makePage(
      ["id", "amount", "status", "updated_at"],
      [
        ["1", "100.00", "paid", "2026-01-01"],
        ["2", "50.00", "pending", "2026-01-01"],
        ["3", "75.00", "paid", "2026-01-01"],
      ],
    );
    const right = makePage(
      ["id", "amount", "status", "updated_at"],
      [
        ["1", "100.005", "paid", "2026-02-01"],
        ["2", "50.00", "shipped", "2026-02-01"],
        ["4", "20.00", "new", "2026-02-01"],
      ],
    );

    const strictDiff = compareResultPages(left, right, {
      keyColumn: "id",
      numericTolerance: 0,
      maxDiffColumnsPerRow: 0,
    });
    expect(strictDiff.summary).toMatchObject({
      total: 4,
      matched: 0,
      nearMatched: 0,
      changed: 2,
      onlyLeft: 1,
      onlyRight: 1,
    });

    // Exclude updated_at + apply numericTolerance 0.01 + maxDiffColumnsPerRow 1:
    // Row 1 becomes matched (amount within 0.01, updated_at excluded)
    // Row 2 differs only in `status` (1 col <= maxDiffColumnsPerRow=1) -> near_matched!
    const tolerantDiff = compareResultPages(left, right, {
      keyColumn: "id",
      numericTolerance: 0.01,
      maxDiffColumnsPerRow: 1,
      excludedColumns: ["updated_at"],
    });
    expect(tolerantDiff.summary).toMatchObject({
      total: 4,
      matched: 1,
      nearMatched: 1,
      changed: 0,
      onlyLeft: 1,
      onlyRight: 1,
    });
    const row1 = tolerantDiff.rows.find((r) => r.key === "1")!;
    expect(row1.status).toBe("matched");
    expect(row1.cells.find((c) => c.column === "amount")?.withinTolerance).toBe(true);
    expect(row1.cells.find((c) => c.column === "updated_at")?.excluded).toBe(true);

    const row2 = tolerantDiff.rows.find((r) => r.key === "2")!;
    expect(row2.status).toBe("near_matched");
    expect(row2.diffCount).toBe(1);
    expect(row2.cells.find((c) => c.column === "status")?.differs).toBe(true);
  });
});

describe("DataGrip Local History Storage & Line Diff", () => {
  beforeEach(() => {
    window.localStorage.clear();
  });

  it("captures deduplicated redacted snapshots bounded to 50 per tab and supports delete/clear", () => {
    const tabId = "tab-lh-1";
    const s1 = recordLocalHistorySnapshot(
      tabId,
      "SELECT * FROM users WHERE token = 'postgres://admin:supersecret@db.internal:5432/prod';",
      "execute",
      { tabTitle: "Query 1", timestampMs: 1000 },
    );
    expect(s1).not.toBeNull();
    // Zero plaintext credentials persisted
    const rawStorage = window.localStorage.getItem(LOCAL_HISTORY_STORAGE_KEY) ?? "";
    expect(rawStorage).not.toContain("supersecret");

    // Exact duplicate SQL is deduplicated
    const dup = recordLocalHistorySnapshot(
      tabId,
      "SELECT * FROM users WHERE token = 'postgres://admin:supersecret@db.internal:5432/prod';",
      "execute",
      { tabTitle: "Query 1", timestampMs: 2000 },
    );
    expect(dup?.id).toBe(s1?.id);
    expect(loadLocalHistory(tabId)).toHaveLength(1);

    // Bounded to MAX_LOCAL_HISTORY_SNAPSHOTS_PER_TAB (50)
    for (let i = 0; i < MAX_LOCAL_HISTORY_SNAPSHOTS_PER_TAB + 12; i += 1) {
      recordLocalHistorySnapshot(tabId, `SELECT ${i} AS n;`, "edit", {
        timestampMs: 3000 + i,
      });
    }
    const list = loadLocalHistory(tabId);
    expect(list).toHaveLength(MAX_LOCAL_HISTORY_SNAPSHOTS_PER_TAB);
    expect(list[0]?.sql).toBe(`SELECT ${MAX_LOCAL_HISTORY_SNAPSHOTS_PER_TAB + 11} AS n;`);

    // Delete single snapshot & clear
    const afterDel = deleteLocalHistorySnapshot(tabId, list[0]!.id);
    expect(afterDel).toHaveLength(MAX_LOCAL_HISTORY_SNAPSHOTS_PER_TAB - 1);
    clearLocalHistory(tabId);
    expect(loadLocalHistory(tabId)).toHaveLength(0);
  });

  it("computes clean line-by-line diffs for restore preview", () => {
    const diff = computeLineDiff("SELECT a\nFROM t1;", "SELECT a, b\nFROM t1;\nLIMIT 10;");
    expect(diff.some((d) => d.kind === "removed" && d.text === "SELECT a")).toBe(true);
    expect(diff.some((d) => d.kind === "added" && d.text === "SELECT a, b")).toBe(true);
    expect(diff.some((d) => d.kind === "same" && d.text === "FROM t1;")).toBe(true);
    expect(diff.some((d) => d.kind === "added" && d.text === "LIMIT 10;")).toBe(true);
  });
});
