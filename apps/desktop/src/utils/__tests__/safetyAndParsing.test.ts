import { describe, expect, it } from "vitest";

import type { DecodedArrowPage, RelationalSchema } from "../../ipc/tauriClient";
import { createStagingStore } from "../../store/stagingStore";
import { matchKvCommandHints, parseCliCommandArgs } from "../cliUtils";
import { computeJsonDiffLines, extractDocumentIdFilter, validateJsonText } from "../documentUtils";
import {
  exportArrowPage,
  formatSqlLiteral,
  quoteQualifiedTableName,
  quoteSqlIdentifier,
} from "../exportData";
import {
  classifyCellType,
  formatFullHexDump,
  inferTargetTableFromSql,
} from "../sqlUtils";
import { sanitizeUriList, sanitizeUriPassword } from "../uriUtils";

describe("URI Redaction & Security Helpers", () => {
  it("redacts embedded URI passwords while preserving scheme, user, host, and query params", () => {
    expect(sanitizeUriPassword("mongodb://alice:S3cr3t!@db.prod:27017/app?tls=true")).toBe(
      "mongodb://alice@db.prod:27017/app?tls=true",
    );
    expect(sanitizeUriPassword("redis://:onlypass@127.0.0.1:6379/0")).toBe(
      "redis://127.0.0.1:6379/0",
    );
    expect(sanitizeUriList("redis://u:p1@n1:7000, rediss://u:p2@n2:7001")).toBe(
      "redis://u@n1:7000, rediss://u@n2:7001",
    );
  });
});

describe("Dialect Quoting, Escaping & CSV Formula Guard", () => {
  it("quotes schema-qualified tables per dialect and escapes backslashes for MySQL/TiDB/Spanner GoogleSQL", () => {
    expect(quoteQualifiedTableName("public.user_accounts", "postgres")).toBe(
      '"public"."user_accounts"',
    );
    expect(quoteQualifiedTableName("shop.orders", "ti_db")).toBe("`shop`.`orders`");
    expect(quoteQualifiedTableName("analytics.events", "cloud_spanner", "google_sql")).toBe(
      "`analytics`.`events`",
    );
    expect(quoteQualifiedTableName("analytics.events", "cloud_spanner", "postgres")).toBe(
      '"analytics"."events"',
    );
    expect(quoteSqlIdentifier("col`name", "mysql")).toBe("`col``name`");

    // Backslash escape prevents breaking out of string literals in MySQL/TiDB/Spanner GoogleSQL
    expect(formatSqlLiteral("C:\\temp\\'evil\0", "mysql")).toBe("'C:\\\\temp\\\\''evil'");
    expect(formatSqlLiteral("C:\\temp\\'evil\0", "ti_db")).toBe("'C:\\\\temp\\\\''evil'");
    expect(formatSqlLiteral("C:\\temp\\'evil\0", "cloud_spanner", "google_sql")).toBe(
      "'C:\\\\temp\\\\''evil'",
    );
    // Standard SQLite/PostgreSQL only doubles single quotes and strips NUL
    expect(formatSqlLiteral("O'Connor\0", "postgres")).toBe("'O''Connor'");
    expect(formatSqlLiteral(null, "mysql")).toBe("NULL");
  });

  it("applies optional CSV formula-injection guard when enabled", () => {
    const page: DecodedArrowPage = {
      columns: [
        { name: "expr", typeLabel: "Utf8" },
        { name: "normal", typeLabel: "Utf8" },
      ],
      rows: [["=HYPERLINK(\"http://evil\")", "safe"]],
      rowCount: 1,
    };
    const guarded = exportArrowPage(page, "csv", { csvFormulaGuard: true });
    expect(guarded).toContain(`"'=HYPERLINK(""http://evil"")",safe`);
  });
});

describe("Staged SQL Diff — Composite PK, Backslash Escape & Cell Revert", () => {
  it("generates composite-PK WHERE predicates, MySQL backslash escapes, and supports reverting a single cell", () => {
    const store = createStagingStore();
    store.getState().setTableName("billing.line_items");

    store.getState().stageCellEdit({
      rowKey: "tenant_id=7|item_id=99",
      pkColumn: "tenant_id",
      pkValue: "7",
      pkValues: { tenant_id: "7", item_id: "99" },
      column: "memo",
      originalValue: "old",
      nextValue: "path\\to\\'file",
    });

    const mysqlSql = store.getState().buildTransactionSql("mysql");
    expect(mysqlSql).toContain(
      "UPDATE `billing`.`line_items` SET `memo` = 'path\\\\to\\\\''file' WHERE `tenant_id` = '7' AND `item_id` = '99';",
    );

    store.getState().revertCellEdit("tenant_id=7|item_id=99", "memo");
    expect(store.getState().pendingCount()).toBe(0);
    expect(store.getState().buildTransactionSql("mysql")).toBe("");
  });
});

describe("Redis CLI Quoted Tokenizer & Hints", () => {
  it("parses single/double quoted arguments with spaces and escape sequences", () => {
    expect(parseCliCommandArgs(`SET greeting "hello world" EX 60`)).toEqual([
      "SET",
      "greeting",
      "hello world",
      "EX",
      "60",
    ]);
    expect(parseCliCommandArgs(`HSET user:1 'full name' "Alice \\"A\\" Smith"`)).toEqual([
      "HSET",
      "user:1",
      "full name",
      'Alice "A" Smith',
    ]);
    expect(matchKvCommandHints("FLUS").some((h) => h.name === "FLUSHALL" && h.category === "dangerous")).toBe(true);
  });
});

describe("SQL Target Inference, Cell Classification, Hex Dump & JSON Diff", () => {
  it("infers target table and real PK columns from SQL + RelationalSchema", () => {
    const schema: RelationalSchema = {
      namespaces: [
        {
          name: "sales",
          tables: [
            {
              name: "order_items",
              kind: "table",
              columns: [
                { name: "order_id", data_type: "BIGINT", nullable: false, is_primary_key: true, default_expr: null },
                { name: "line_no", data_type: "INT", nullable: false, is_primary_key: true, default_expr: null },
                { name: "qty", data_type: "INT", nullable: false, is_primary_key: false, default_expr: null },
              ],
              indexes: [],
            },
          ],
        },
      ],
    };

    const inferred = inferTargetTableFromSql('SELECT * FROM "sales"."order_items" LIMIT 100;', schema);
    expect(inferred).toEqual({
      tableName: "sales.order_items",
      namespace: "sales",
      pkColumns: ["order_id", "line_no"],
    });
  });

  it("classifies BigInt, Decimal, Binary, JSON, NULL cells and formats full hex dumps", () => {
    expect(classifyCellType("Int64", "9007199254740993")).toMatchObject({
      category: "bigint",
      rightAlign: true,
      badge: "I64",
    });
    expect(classifyCellType("Decimal128", "12.34")).toMatchObject({
      category: "decimal",
      rightAlign: true,
      badge: "DEC",
    });
    expect(classifyCellType("Utf8", null)).toMatchObject({ category: "null", badge: "NULL" });
    expect(classifyCellType("Utf8", '{"ok":true}')).toMatchObject({
      category: "json",
      badge: "JSON",
    });

    const dump = formatFullHexDump(new Uint8Array([0x48, 0x69, 0x21, 0x00]));
    expect(dump).toContain("00000000  48 69 21 00");
    expect(dump).toContain("|Hi!.|");
  });

  it("validates JSON objects/arrays and computes line diffs for Document editing", () => {
    expect(validateJsonText('{"a": 1}', false).valid).toBe(true);
    expect(validateJsonText('[{"$match": {}}]', true).valid).toBe(true);
    expect(validateJsonText('{"notArray": 1}', true).valid).toBe(false);
    expect(extractDocumentIdFilter({ _id: { $oid: "abc" }, x: 1 })).toBe('{"_id":{"$oid":"abc"}}');

    const diff = computeJsonDiffLines('{\n  "status": "open"\n}', '{\n  "status": "closed"\n}');
    expect(diff.some((l) => l.kind === "remove" && l.text.includes('"open"'))).toBe(true);
    expect(diff.some((l) => l.kind === "add" && l.text.includes('"closed"'))).toBe(true);
  });
});
