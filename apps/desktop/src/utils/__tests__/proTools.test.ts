import { describe, expect, it } from "vitest";

import type { RelationalSchema, TableMeta } from "../../ipc/tauriClient";
import { buildImportSql, parseImportPayload } from "../importWizard";
import {
  BUILTIN_LIVE_TEMPLATES,
  LIVE_TEMPLATES_STORAGE_KEY,
  SAVED_WORKSPACES_STORAGE_KEY,
  deleteCustomLiveTemplate,
  deleteSavedWorkspace,
  expandLiveTemplate,
  listLiveTemplates,
  listSavedWorkspaces,
  saveCustomLiveTemplate,
  saveWorkspaceSnapshot,
} from "../liveTemplates";
import {
  MAX_MOCK_ROW_COUNT,
  buildMockInsertSql,
  generateMockRows,
  inferColumnGeneratorKind,
} from "../mockDataGenerator";
import { buildVisualQuerySql, inferForeignKeyJoins } from "../queryBuilder";

class MemoryStorage implements Storage {
  private map = new Map<string, string>();
  get length(): number {
    return this.map.size;
  }
  clear(): void {
    this.map.clear();
  }
  getItem(key: string): string | null {
    return this.map.get(key) ?? null;
  }
  key(index: number): string | null {
    return Array.from(this.map.keys())[index] ?? null;
  }
  removeItem(key: string): void {
    this.map.delete(key);
  }
  setItem(key: string, value: string): void {
    this.map.set(key, String(value));
  }
}

const SAMPLE_SCHEMA: RelationalSchema = {
  namespaces: [
    {
      name: "public",
      tables: [
        {
          name: "customers",
          kind: "table",
          columns: [
            { name: "id", data_type: "BIGINT", nullable: false, is_primary_key: true, default_expr: null },
            { name: "full_name", data_type: "TEXT", nullable: false, is_primary_key: false, default_expr: null },
            { name: "email", data_type: "VARCHAR(255)", nullable: false, is_primary_key: false, default_expr: null },
          ],
          indexes: [],
          foreign_keys: [],
        },
        {
          name: "orders",
          kind: "table",
          columns: [
            { name: "id", data_type: "BIGINT", nullable: false, is_primary_key: true, default_expr: null },
            { name: "customer_id", data_type: "BIGINT", nullable: false, is_primary_key: false, default_expr: null },
            { name: "status", data_type: "TEXT", nullable: false, is_primary_key: false, default_expr: null },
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
      ],
    },
  ],
};

describe("Visual Query Builder (queryBuilder.ts)", () => {
  it("infers both outgoing and incoming foreign key joins accurately", () => {
    const outgoing = inferForeignKeyJoins(SAMPLE_SCHEMA, "orders", "public");
    expect(outgoing).toHaveLength(1);
    expect(outgoing[0]).toMatchObject({
      direction: "outgoing",
      targetTable: "customers",
      leftTable: "orders",
      leftColumn: "customer_id",
      rightColumn: "id",
    });

    const incoming = inferForeignKeyJoins(SAMPLE_SCHEMA, "customers", "public");
    expect(incoming).toHaveLength(1);
    expect(incoming[0]).toMatchObject({
      direction: "incoming",
      targetTable: "orders",
      leftTable: "customers",
      leftColumn: "id",
      rightColumn: "customer_id",
    });
  });

  it("builds multi-table JOINs, aggregates, aliases, GROUP BY, ORDER BY, DISTINCT, and safe WHERE filters", () => {
    const sql = buildVisualQuerySql(
      {
        baseTable: "orders",
        distinct: true,
        joins: [
          {
            id: "j1",
            joinType: "LEFT",
            table: "customers",
            leftTable: "orders",
            leftColumn: "customer_id",
            rightColumn: "id",
          },
        ],
        columns: [
          { id: "c1", table: "customers", column: "email", selected: true },
          { id: "c2", table: "orders", column: "total", aggregate: "SUM", alias: "gross_total", selected: true },
          { id: "c3", table: "orders", column: "id", aggregate: "COUNT", alias: "order_count", selected: true },
        ],
        filters: [
          { id: "f1", table: "orders", column: "status", operator: "IN", value: "paid, shipped", dataType: "TEXT" },
          { id: "f2", table: "orders", column: "total", operator: ">=", value: "100.5", dataType: "NUMERIC" },
          { id: "f3", table: "customers", column: "email", operator: "IS NOT NULL", value: "" },
        ],
        groupBy: [{ table: "customers", column: "email" }],
        orderBy: [{ id: "o1", table: "orders", column: "total", direction: "DESC" }],
        limit: 50,
      },
      "postgres",
    );

    expect(sql).toContain('SELECT DISTINCT "customers"."email", SUM("orders"."total") AS "gross_total", COUNT("orders"."id") AS "order_count"');
    expect(sql).toContain('FROM "orders"');
    expect(sql).toContain('LEFT JOIN "customers" ON "orders"."customer_id" = "customers"."id"');
    expect(sql).toContain(`"orders"."status" IN ('paid', 'shipped')`);
    expect(sql).toContain('"orders"."total" >= 100.5');
    expect(sql).toContain('"customers"."email" IS NOT NULL');
    expect(sql).toContain('GROUP BY "customers"."email"');
    expect(sql).toContain('ORDER BY "orders"."total" DESC');
    expect(sql).toContain("LIMIT 50;");
  });

  it("escapes SQL injection payloads safely and handles dialect-aware LIMIT / TOP / FETCH FIRST", () => {
    const injectedSql = buildVisualQuerySql(
      {
        baseTable: "users",
        filters: [
          {
            id: "f1",
            column: "email",
            operator: "=",
            value: "' OR '1'='1; DROP TABLE users; --",
            dataType: "TEXT",
          },
          {
            id: "f2",
            column: "age",
            operator: ">",
            value: "18; DROP TABLE users",
            dataType: "INTEGER",
          },
        ],
        limit: 25,
      },
      "postgres",
    );
    expect(injectedSql).toContain(`''' OR ''1''=''1; DROP TABLE users; --'`);
    expect(injectedSql).toContain(`'18; DROP TABLE users'`);

    const tsql = buildVisualQuerySql({ baseTable: "orders", limit: 20 }, "t_sql");
    expect(tsql).toContain("SELECT TOP 20 *");
    expect(tsql).toContain("FROM [orders]");
    expect(tsql).not.toContain("LIMIT 20");

    const oracle = buildVisualQuerySql({ baseTable: "orders", limit: 15 }, "oracle");
    expect(oracle).toContain("FETCH FIRST 15 ROWS ONLY;");

    const mysql = buildVisualQuerySql({ baseTable: "orders", limit: 10 }, "mysql");
    expect(mysql).toContain("FROM `orders`");
    expect(mysql).toContain("LIMIT 10;");
  });
});

describe("Mock / Seed Data Generator (mockDataGenerator.ts)", () => {
  const richTable: TableMeta = {
    name: "accounts",
    kind: "table",
    columns: [
      { name: "id", data_type: "INTEGER", nullable: false, is_primary_key: true, default_expr: null },
      { name: "external_uuid", data_type: "UUID", nullable: false, is_primary_key: false, default_expr: null },
      { name: "email", data_type: "TEXT", nullable: false, is_primary_key: false, default_expr: null },
      { name: "full_name", data_type: "TEXT", nullable: false, is_primary_key: false, default_expr: null },
      { name: "phone_number", data_type: "TEXT", nullable: true, is_primary_key: false, default_expr: null },
      { name: "website_url", data_type: "TEXT", nullable: true, is_primary_key: false, default_expr: null },
      { name: "birth_date", data_type: "DATE", nullable: true, is_primary_key: false, default_expr: null },
      { name: "created_at", data_type: "TIMESTAMPTZ", nullable: false, is_primary_key: false, default_expr: null },
      { name: "is_active", data_type: "BOOLEAN", nullable: false, is_primary_key: false, default_expr: null },
      { name: "balance", data_type: "NUMERIC(10,2)", nullable: false, is_primary_key: false, default_expr: null },
      { name: "metadata", data_type: "JSONB", nullable: true, is_primary_key: false, default_expr: null },
      { name: "notes", data_type: "TEXT", nullable: true, is_primary_key: false, default_expr: null },
    ],
    indexes: [],
    foreign_keys: [],
  };

  it("infers all 12 column generator kinds accurately", () => {
    expect(inferColumnGeneratorKind("external_uuid", "UUID")).toBe("uuid");
    expect(inferColumnGeneratorKind("email", "TEXT")).toBe("email");
    expect(inferColumnGeneratorKind("full_name", "TEXT")).toBe("full_name");
    expect(inferColumnGeneratorKind("phone_number", "TEXT")).toBe("phone");
    expect(inferColumnGeneratorKind("website_url", "TEXT")).toBe("url");
    expect(inferColumnGeneratorKind("birth_date", "DATE")).toBe("date");
    expect(inferColumnGeneratorKind("created_at", "TIMESTAMPTZ")).toBe("timestamp");
    expect(inferColumnGeneratorKind("is_active", "BOOLEAN")).toBe("boolean");
    expect(inferColumnGeneratorKind("id", "INTEGER")).toBe("integer");
    expect(inferColumnGeneratorKind("balance", "NUMERIC(10,2)")).toBe("decimal");
    expect(inferColumnGeneratorKind("metadata", "JSONB")).toBe("json");
    expect(inferColumnGeneratorKind("notes", "TEXT")).toBe("text");
  });

  it("generates deterministic reproducible zero-PII rows capped at MAX_MOCK_ROW_COUNT", () => {
    const a = generateMockRows(richTable, 5, 1337);
    const b = generateMockRows(richTable, 5, 1337);
    const c = generateMockRows(richTable, 5, 2025);

    expect(a).toEqual(b);
    expect(a).not.toEqual(c);
    expect(a).toHaveLength(5);

    for (const row of a) {
      expect(String(row["email"])).toMatch(/@example\.com$/);
      expect(String(row["website_url"])).toMatch(/^https:\/\/example\.com\//);
      expect(String(row["phone_number"])).toMatch(/^\+1-555-01\d\d$/);
      expect(String(row["external_uuid"])).toMatch(
        /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/,
      );
      expect(() => JSON.parse(String(row["metadata"]))).not.toThrow();
    }

    const capped = generateMockRows(richTable, 9999, 7);
    expect(capped).toHaveLength(MAX_MOCK_ROW_COUNT);
  });

  it("builds dialect-quoted batched INSERT statements with safe escaping", () => {
    const rows = [
      { id: 1, name: "O'Brien", active: true },
      { id: 2, name: "A\\B", active: false },
      { id: 3, name: null, active: true },
    ];
    const mysqlSql = buildMockInsertSql("customers", rows, "mysql", 2);
    expect(mysqlSql).toContain("INSERT INTO `customers` (`id`, `name`, `active`)");
    expect(mysqlSql).toContain(`(1, 'O''Brien', TRUE)`);
    expect(mysqlSql).toContain(`(2, 'A\\\\B', FALSE)`);
    expect(mysqlSql.split("INSERT INTO").length - 1).toBe(2);

    const tsql = buildMockInsertSql("customers", rows, "t_sql", 10);
    expect(tsql).toContain("INSERT INTO [customers] ([id], [name], [active])");
    expect(tsql).toContain("(1, 'O''Brien', 1)");
    expect(tsql).toContain("(3, NULL, 1)");
  });
});

describe("Cross-Format Import Wizard (importWizard.ts)", () => {
  it("parses RFC 4180 CSV with quoted commas, escaped double quotes, and CRLF", () => {
    const csv =
      'id,name,bio,active,score,created_at,meta\r\n' +
      '1,"Stone, Alex","Says ""hello""",true,98.5,2026-01-15T10:20:30Z,"{""tier"":1}"\r\n' +
      '2,"River, Sam","Line 1\nLine 2",false,82.0,2026-02-20T08:00:00Z,"{""tier"":2}"\r\n';

    const parsed = parseImportPayload(csv, "csv");
    expect(parsed.headers).toEqual(["id", "name", "bio", "active", "score", "created_at", "meta"]);
    expect(parsed.rows).toHaveLength(2);
    expect(parsed.rows[0]?.[1]).toBe("Stone, Alex");
    expect(parsed.rows[0]?.[2]).toBe('Says "hello"');
    expect(parsed.rows[1]?.[2]).toBe("Line 1\nLine 2");
    expect(parsed.inferredTypes).toEqual({
      id: "integer",
      name: "text",
      bio: "text",
      active: "boolean",
      score: "number",
      created_at: "timestamp",
      meta: "json",
    });
    expect(parsed.warnings).toHaveLength(0);
  });

  it("parses TSV, JSON arrays, and NDJSON (collecting warnings on malformed NDJSON lines)", () => {
    const tsv = parseImportPayload("id\tname\n10\tAlpha\n20\tBeta", "tsv");
    expect(tsv.headers).toEqual(["id", "name"]);
    expect(tsv.rows).toEqual([
      ["10", "Alpha"],
      ["20", "Beta"],
    ]);

    const json = parseImportPayload(
      JSON.stringify([
        { id: 1, email: "alex@example.com", active: true },
        { id: 2, email: "sam@example.com", active: false },
      ]),
      "json",
    );
    expect(json.headers).toEqual(["id", "email", "active"]);
    expect(json.inferredTypes["id"]).toBe("integer");
    expect(json.inferredTypes["active"]).toBe("boolean");

    const ndjson = parseImportPayload(
      '{"id":1,"name":"One"}\n{broken json}\n{"id":2,"name":"Two"}',
      "ndjson",
    );
    expect(ndjson.rows).toHaveLength(2);
    expect(ndjson.warnings.length).toBe(1);
    expect(ndjson.warnings[0]).toContain("Line 2");
  });

  it("builds dialect-accurate INSERT, UPSERT, and IGNORE SQL for Postgres, SQLite, and MySQL", () => {
    const mappings = [
      { sourceColumn: "id", targetColumn: "id", inferredType: "integer" as const },
      { sourceColumn: "email", targetColumn: "email", inferredType: "text" as const },
      { sourceColumn: "skip_me", targetColumn: "", inferredType: "text" as const },
    ];
    const sourceHeaders = ["id", "email", "skip_me"];
    const rows = [
      [1, "a@example.com", "ignored"],
      [2, "b's@example.com", "ignored"],
    ];

    const pgUpsert = buildImportSql({
      targetSchema: "public",
      targetTable: "users",
      mappings,
      sourceHeaders,
      rows,
      dialect: "postgres",
      mode: "upsert",
      conflictColumns: ["id"],
      batchSize: 50,
    });
    expect(pgUpsert).toContain('INSERT INTO "public"."users" ("id", "email")');
    expect(pgUpsert).toContain(`(2, 'b''s@example.com')`);
    expect(pgUpsert).toContain('ON CONFLICT ("id") DO UPDATE SET "email" = EXCLUDED."email";');

    const mysqlUpsert = buildImportSql({
      targetTable: "users",
      mappings,
      sourceHeaders,
      rows,
      dialect: "mysql",
      mode: "upsert",
      conflictColumns: ["id"],
    });
    expect(mysqlUpsert).toContain("INSERT INTO `users` (`id`, `email`)");
    expect(mysqlUpsert).toContain("ON DUPLICATE KEY UPDATE `email` = VALUES(`email`);");

    const mysqlIgnore = buildImportSql({
      targetTable: "users",
      mappings,
      sourceHeaders,
      rows,
      dialect: "mysql",
      mode: "ignore",
    });
    expect(mysqlIgnore).toContain("INSERT IGNORE INTO `users`");

    const sqliteIgnore = buildImportSql({
      targetTable: "users",
      mappings,
      sourceHeaders,
      rows,
      dialect: "sqlite",
      mode: "ignore",
    });
    expect(sqliteIgnore).toContain('INSERT OR IGNORE INTO "users"');
  });
});

describe("SQL Live Templates & Saved Workspaces (liveTemplates.ts)", () => {
  it("provides all 12 built-in SQL templates, supports custom CRUD, and expands $0 cursor offset", () => {
    const expectedTriggers = [
      "sel",
      "selw",
      "cte",
      "join",
      "agg",
      "ins",
      "upd",
      "upsert",
      "idx",
      "win",
      "case",
      "explain",
    ];
    const builtinTriggers = BUILTIN_LIVE_TEMPLATES.map((t) => t.trigger);
    for (const trig of expectedTriggers) {
      expect(builtinTriggers).toContain(trig);
    }

    const storage = new MemoryStorage();
    const saved = saveCustomLiveTemplate(
      {
        trigger: "top10",
        label: "Top 10 Rows",
        body: "SELECT * FROM {{table}} WHERE $0 LIMIT 10;",
        description: "Quick top-10 lookup",
      },
      storage,
    );
    expect(storage.getItem(LIVE_TEMPLATES_STORAGE_KEY)).toContain("top10");

    const all = listLiveTemplates(storage);
    expect(all.some((t) => t.trigger === "top10" && t.isCustom)).toBe(true);

    const expanded = expandLiveTemplate(saved, { table: "orders" });
    expect(expanded.text).toBe("SELECT * FROM orders WHERE  LIMIT 10;");
    expect(expanded.cursorOffset).toBe("SELECT * FROM orders WHERE ".length);

    expect(deleteCustomLiveTemplate("top10", storage)).toBe(true);
    expect(listLiveTemplates(storage).some((t) => t.trigger === "top10")).toBe(false);
    // Built-ins cannot be deleted
    expect(deleteCustomLiveTemplate("sel", storage)).toBe(false);
  });

  it("persists saved workspaces strictly without passwords, tokens, or connection secrets", () => {
    const storage = new MemoryStorage();
    const unsafeTab = {
      title: "Analytics",
      sql: "CREATE USER demo PASSWORD 'super-secret-pass'; -- postgres://admin:hunter2@db.example.com/prod",
      viewMode: "sql",
      password: "do-not-store-password",
      accessToken: "do-not-store-token",
    };

    const snapshot = saveWorkspaceSnapshot(
      {
        name: "Morning Review",
        activeTabIndex: 0,
        tabs: [unsafeTab],
      },
      storage,
    );

    const rawStored = storage.getItem(SAVED_WORKSPACES_STORAGE_KEY) ?? "";
    expect(rawStored).not.toContain("super-secret-pass");
    expect(rawStored).not.toContain("hunter2");
    expect(rawStored).not.toContain("do-not-store-password");
    expect(rawStored).not.toContain("do-not-store-token");
    expect(rawStored).toContain("[REDACTED]");

    const listed = listSavedWorkspaces(storage);
    expect(listed).toHaveLength(1);
    expect(listed[0]?.name).toBe("Morning Review");
    expect(listed[0]?.tabs[0]).toEqual({
      title: "Analytics",
      sql: snapshot.tabs[0]?.sql,
      viewMode: "sql",
    });

    expect(deleteSavedWorkspace(snapshot.id, storage)).toBe(true);
    expect(listSavedWorkspaces(storage)).toHaveLength(0);
  });
});
