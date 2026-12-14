import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { SqlParamsModal } from "../../components/modals/SqlParamsModal";
import {
  type SchemaSnapshot,
  type SqlQuickFix,
  analyzeSqlAgainstSchema,
  renameAliasInStatement,
  resolveSymbolAtOffset,
} from "../sqlAnalysis";
import {
  type SqlParamBinding,
  bindNamedSqlParams,
  extractNamedSqlParams,
} from "../sqlParams";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const SAMPLE_SCHEMA: SchemaSnapshot = {
  namespaces: [
    {
      name: "public",
      tables: [
        {
          name: "users",
          kind: "table",
          columns: [
            { name: "id", data_type: "bigint", nullable: false, is_primary_key: true },
            { name: "email", data_type: "text", nullable: false, is_primary_key: false },
            { name: "name", data_type: "text", nullable: true, is_primary_key: false },
            { name: "order", data_type: "integer", nullable: true, is_primary_key: false },
          ],
        },
        {
          name: "orders",
          kind: "table",
          columns: [
            { name: "id", data_type: "bigint", nullable: false, is_primary_key: true },
            { name: "user_id", data_type: "bigint", nullable: false, is_primary_key: false },
            { name: "total_cents", data_type: "integer", nullable: false, is_primary_key: false },
            { name: "status", data_type: "text", nullable: false, is_primary_key: false },
          ],
        },
      ],
    },
    {
      name: "analytics",
      tables: [
        {
          name: "events",
          kind: "table",
          columns: [
            { name: "event_id", data_type: "uuid", nullable: false, is_primary_key: true },
            { name: "event_type", data_type: "text", nullable: false, is_primary_key: false },
          ],
        },
      ],
    },
  ],
};

function applyFix(sql: string, fix: SqlQuickFix): string {
  return sql.slice(0, fix.from) + fix.replacement + sql.slice(fix.to);
}

describe("SQL Schema Analysis (sqlAnalysis.ts)", () => {
  it("offers expand_star info diagnostic & Quick-Fix for SELECT * and SELECT u.* (quoting reserved columns)", () => {
    const bareSql = "SELECT * FROM users;";
    const bareDiags = analyzeSqlAgainstSchema(bareSql, SAMPLE_SCHEMA, "postgres");
    const bareStar = bareDiags.find((d) => d.code === "expand_star");
    expect(bareStar).toBeDefined();
    expect(bareStar?.severity).toBe("info");
    expect(bareStar?.quickFix).toBeDefined();
    expect(applyFix(bareSql, bareStar!.quickFix!)).toBe(
      'SELECT id, email, name, "order" FROM users;',
    );

    const aliasedSql = "SELECT u.*, o.status FROM users u JOIN orders o ON u.id = o.user_id;";
    const aliasedDiags = analyzeSqlAgainstSchema(aliasedSql, SAMPLE_SCHEMA, "mysql");
    const aliasedStar = aliasedDiags.find((d) => d.code === "expand_star");
    expect(aliasedStar).toBeDefined();
    expect(aliasedStar?.quickFix).toBeDefined();
    expect(applyFix(aliasedSql, aliasedStar!.quickFix!)).toBe(
      "SELECT u.id, u.email, u.name, u.`order`, o.status FROM users u JOIN orders o ON u.id = o.user_id;",
    );

    // COUNT(*) must NOT trigger expand_star
    const countDiags = analyzeSqlAgainstSchema(
      "SELECT COUNT(*) FROM users;",
      SAMPLE_SCHEMA,
      "postgres",
    );
    expect(countDiags.some((d) => d.code === "expand_star")).toBe(false);
  });

  it("warns on unknown_table with Levenshtein Quick-Fix and NEVER flags CTEs", () => {
    const typoSql = "SELECT id FROM usres;";
    const typoDiags = analyzeSqlAgainstSchema(typoSql, SAMPLE_SCHEMA, "postgres");
    const unknownTable = typoDiags.find((d) => d.code === "unknown_table");
    expect(unknownTable).toBeDefined();
    expect(unknownTable?.severity).toBe("warning");
    expect(unknownTable?.quickFix).toBeDefined();
    expect(applyFix(typoSql, unknownTable!.quickFix!)).toBe("SELECT id FROM users;");

    // CTEs must NOT be flagged as unknown tables
    const cteSql = `
      WITH active_users AS (
        SELECT u.id, u.email FROM users u
      )
      SELECT au.id, au.email FROM active_users au;
    `;
    const cteDiags = analyzeSqlAgainstSchema(cteSql, SAMPLE_SCHEMA, "postgres");
    expect(cteDiags.filter((d) => d.code === "unknown_table")).toHaveLength(0);
    expect(cteDiags.filter((d) => d.code === "unknown_column")).toHaveLength(0);
  });

  it("warns on unknown_column for both qualified alias.col and single-table unqualified col with typo Quick-Fix", () => {
    // Qualified alias.col typo
    const qualSql = "SELECT u.emial FROM users u;";
    const qualDiags = analyzeSqlAgainstSchema(qualSql, SAMPLE_SCHEMA, "postgres");
    const qualWarn = qualDiags.find((d) => d.code === "unknown_column");
    expect(qualWarn).toBeDefined();
    expect(qualWarn?.severity).toBe("warning");
    expect(qualWarn?.quickFix).toBeDefined();
    expect(applyFix(qualSql, qualWarn!.quickFix!)).toBe("SELECT u.email FROM users u;");

    // Single-table unqualified column typo
    const unqualSql = "SELECT id, emial FROM users WHERE nmae = 'Ada';";
    const unqualDiags = analyzeSqlAgainstSchema(unqualSql, SAMPLE_SCHEMA, "postgres");
    const colWarns = unqualDiags.filter((d) => d.code === "unknown_column");
    expect(colWarns).toHaveLength(2);
    expect(colWarns[0]?.quickFix?.replacement).toBe("email");
    expect(colWarns[1]?.quickFix?.replacement).toBe("name");

    // Strings, comments, dollar-quotes, casts, and named params are never falsely flagged
    const safeSql = `
      -- SELECT bogus_col FROM bogus_table
      SELECT id, email::text AS contact
      FROM users
      WHERE email = 'bogus_col'
        AND name = $$not_a_col$$
        AND id = :user_id
      ORDER BY contact;
    `;
    expect(analyzeSqlAgainstSchema(safeSql, SAMPLE_SCHEMA, "postgres")).toHaveLength(0);
  });

  it("warns on ambiguous_column across JOIN and provides a qualify Quick-Fix (while skipping USING)", () => {
    const sql = "SELECT id, u.email FROM users u JOIN orders o ON u.id = o.user_id;";
    const diags = analyzeSqlAgainstSchema(sql, SAMPLE_SCHEMA, "postgres");
    const amb = diags.find((d) => d.code === "ambiguous_column");
    expect(amb).toBeDefined();
    expect(amb?.severity).toBe("warning");
    expect(amb?.quickFix).toBeDefined();
    expect(applyFix(sql, amb!.quickFix!)).toBe(
      "SELECT u.id, u.email FROM users u JOIN orders o ON u.id = o.user_id;",
    );

    // USING (id) requires unqualified column names and must not warn
    const usingSql = "SELECT u.email FROM users u JOIN orders o USING (id);";
    const usingDiags = analyzeSqlAgainstSchema(usingSql, SAMPLE_SCHEMA, "postgres");
    expect(usingDiags.filter((d) => d.code === "ambiguous_column")).toHaveLength(0);
  });

  it("resolves table, alias, qualified alias.col, and unqualified col via resolveSymbolAtOffset", () => {
    const sql = "SELECT u.email, o.total_cents FROM public.users u JOIN orders o ON u.id = o.user_id;";

    // 1. Table token (`users`)
    const usersPos = sql.indexOf("users") + 2;
    expect(resolveSymbolAtOffset(sql, usersPos, SAMPLE_SCHEMA)).toMatchObject({
      kind: "table",
      schemaName: "public",
      tableName: "users",
      aliasName: "u",
    });

    // 2. Alias qualifier (`u` in `u.email`)
    const uQualPos = sql.indexOf("u.email");
    expect(resolveSymbolAtOffset(sql, uQualPos, SAMPLE_SCHEMA)).toMatchObject({
      kind: "table",
      schemaName: "public",
      tableName: "users",
      aliasName: "u",
    });

    // 3. Qualified column (`email` in `u.email`)
    const emailPos = sql.indexOf("email") + 2;
    expect(resolveSymbolAtOffset(sql, emailPos, SAMPLE_SCHEMA)).toMatchObject({
      kind: "column",
      schemaName: "public",
      tableName: "users",
      columnName: "email",
      aliasName: "u",
    });

    // 4. Unqualified column in single-table query
    const singleSql = "SELECT email FROM users WHERE id = 1;";
    expect(resolveSymbolAtOffset(singleSql, singleSql.indexOf("email") + 1, SAMPLE_SCHEMA)).toMatchObject({
      kind: "column",
      schemaName: "public",
      tableName: "users",
      columnName: "email",
    });

    // 5. SQL keyword returns null
    expect(resolveSymbolAtOffset(sql, 2, SAMPLE_SCHEMA)).toBeNull();
  });

  it("safely renames aliases in the current statement without touching strings, comments, dollar quotes, or other statements", () => {
    const sql = [
      "-- u.id inside line comment",
      "SELECT u.id, u.email, 'u.name' AS label, $$u.secret$$ AS body /* u.ignored */",
      "FROM users AS u",
      "JOIN orders o ON o.user_id = u.id;",
      "SELECT u.id FROM users u;",
    ].join("\n");

    const cursorOnAlias = sql.indexOf("u.email");
    const renamed = renameAliasInStatement(sql, cursorOnAlias, "usr");
    expect(renamed).not.toBeNull();
    expect(renamed?.oldAlias).toBe("u");
    expect(renamed?.newAlias).toBe("usr");
    expect(renamed?.editCount).toBe(4); // u.id, u.email, AS u, u.id in ON
    expect(renamed?.sql).toBe(
      [
        "-- u.id inside line comment",
        "SELECT usr.id, usr.email, 'u.name' AS label, $$u.secret$$ AS body /* u.ignored */",
        "FROM users AS usr",
        "JOIN orders o ON o.user_id = usr.id;",
        "SELECT u.id FROM users u;",
      ].join("\n"),
    );

    // Rejects SQL keywords or invalid identifiers as new alias
    expect(renameAliasInStatement(sql, cursorOnAlias, "WHERE")).toBeNull();
    expect(renameAliasInStatement(sql, cursorOnAlias, "bad;drop")).toBeNull();
  });
});

describe("Named SQL Parameter Extraction & Safe Binding (sqlParams.ts)", () => {
  it("extracts :param, ${param}, and @param while ignoring ::casts, strings, comments, $$ blocks, @@sysvars, and emails", () => {
    const sql = [
      "-- :ignored_line_comment ${also_ignored}",
      "/* :ignored_block_comment /* nested :deep */ */",
      "SELECT",
      "  id::int,",
      "  '2026-01-01'::date,",
      "  'a:b ${c} @d' AS lit,",
      '  "col:quoted",',
      "  `tick:quoted`,",
      "  $$ :ignored_dollar ${nope} $$ AS body,",
      "  $tag$ :ignored_tagged $tag$ AS body2,",
      "  @@version,",
      "  @@global.max_connections",
      "FROM users",
      "WHERE id = :id",
      "  AND status = ${status}",
      "  AND tenant_id = @tenant_id",
      "  AND backup_id = :id",
      "  AND contact = 'alice@example.com';",
    ].join("\n");

    const params = extractNamedSqlParams(sql);
    expect(params.map((p) => p.name)).toEqual(["id", "status", "tenant_id"]);
    expect(params[0]?.style).toBe("colon");
    expect(params[0]?.occurrences).toHaveLength(2);
    expect(params[1]?.style).toBe("brace");
    expect(params[1]?.occurrences).toHaveLength(1);
    expect(params[2]?.style).toBe("at");
    expect(params[2]?.occurrences).toHaveLength(1);
  });

  it("safely escapes SQL injection attempts in text, rejects injection in number/raw_ident, and prevents double-substitution", () => {
    // 1. SQL injection string escaping
    const injSql = "SELECT * FROM users WHERE name = :name AND active = :active AND deleted_at IS :deleted;";
    const bound = bindNamedSqlParams(injSql, {
      name: { kind: "text", value: "' OR 1=1 --" },
      active: { kind: "boolean", value: true },
      deleted: { kind: "null" },
    });
    expect(bound).toBe(
      "SELECT * FROM users WHERE name = ''' OR 1=1 --' AND active = TRUE AND deleted_at IS NULL;",
    );

    // 2. Numeric validation rejects injection & non-finite numbers
    const numSql = "SELECT * FROM orders WHERE id = :id AND total >= :min_total;";
    expect(
      bindNamedSqlParams(numSql, {
        id: { kind: "number", value: 42 },
        min_total: { kind: "number", value: "19.95" },
      }),
    ).toBe("SELECT * FROM orders WHERE id = 42 AND total >= 19.95;");

    expect(() =>
      bindNamedSqlParams(numSql, {
        id: { kind: "number", value: "1; DROP TABLE orders" },
      }),
    ).toThrow(/Invalid numeric parameter/);

    expect(() =>
      bindNamedSqlParams(numSql, {
        id: { kind: "number", value: Number.NaN },
      }),
    ).toThrow(/Invalid numeric parameter/);

    // 3. Safe identifier quoting & injection rejection
    const identSql = "SELECT * FROM ${tbl};";
    expect(
      bindNamedSqlParams(identSql, { tbl: { kind: "raw_ident", value: "public.users" } }, "postgres"),
    ).toBe('SELECT * FROM "public"."users";');
    expect(
      bindNamedSqlParams(identSql, { tbl: { kind: "raw_ident", value: "users" } }, "mysql"),
    ).toBe("SELECT * FROM `users`;");
    expect(() =>
      bindNamedSqlParams(identSql, { tbl: { kind: "raw_ident", value: "users; DROP TABLE x" } }),
    ).toThrow(/Invalid SQL identifier/);

    // 4. Right-to-left substitution prevents double-substitution when bound value contains `:other`
    const chainSql = "SELECT :first AS a, :second AS b;";
    const noDoubleSub = bindNamedSqlParams(chainSql, {
      first: { kind: "text", value: "literal :second and ${second}" },
      second: { kind: "text", value: "REPLACED" },
    });
    expect(noDoubleSub).toBe(
      "SELECT 'literal :second and ${second}' AS a, 'REPLACED' AS b;",
    );
  });
});

function setInputValue(el: HTMLInputElement, value: string): void {
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set;
  setter?.call(el, value);
  el.dispatchEvent(new Event("input", { bubbles: true }));
  el.dispatchEvent(new Event("change", { bubbles: true }));
}

describe("SqlParamsModal component", () => {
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

  it("renders type pills, live SQL preview, blocks invalid numbers, submits on form submit, and cancels on Esc", async () => {
    const sql = "SELECT * FROM orders WHERE id = :id AND status = ${status};";
    const params = extractNamedSqlParams(sql);
    const onClose = vi.fn();
    let submitted: Record<string, SqlParamBinding> | null = null;

    await act(async () => {
      root.render(
        createElement(SqlParamsModal, {
          isOpen: true,
          params,
          sql,
          initialValues: {
            id: { kind: "number", value: 42 },
            status: { kind: "text", value: "paid" },
          },
          onClose,
          onExecute: (vals) => {
            submitted = vals;
          },
        }),
      );
    });

    const preview = () =>
      container.querySelector('[data-testid="sql-params-preview"]')?.textContent ?? "";
    expect(preview()).toBe("SELECT * FROM orders WHERE id = 42 AND status = 'paid';");

    // Inject invalid number -> disables execute button and displays error alert
    const idInput = container.querySelector<HTMLInputElement>('input[aria-label="Value for id"]')!;
    await act(async () => {
      setInputValue(idInput, "1; DROP TABLE orders");
    });
    const execBtn = container.querySelector<HTMLButtonElement>(
      '[data-testid="sql-params-execute-btn"]',
    )!;
    expect(execBtn.disabled).toBe(true);
    expect(container.querySelector('[role="alert"]')?.textContent).toContain("numeric");

    // Restore valid number & switch status to NULL pill
    await act(async () => {
      setInputValue(idInput, "99");
    });
    const statusRow = container.querySelector('[data-testid="sql-param-row-status"]')!;
    const nullPill = Array.from(statusRow.querySelectorAll("button")).find(
      (b) => b.textContent?.trim() === "NULL",
    )!;
    await act(async () => {
      nullPill.click();
    });
    expect(preview()).toBe("SELECT * FROM orders WHERE id = 99 AND status = NULL;");
    expect(execBtn.disabled).toBe(false);

    // Submit form
    const form = container.querySelector("form")!;
    await act(async () => {
      form.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    });
    expect(submitted).toEqual({
      id: { kind: "number", value: "99" },
      status: { kind: "null", value: null },
    });

    // Escape closes modal
    await act(async () => {
      window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    });
    expect(onClose).toHaveBeenCalledTimes(1);
  });
});
