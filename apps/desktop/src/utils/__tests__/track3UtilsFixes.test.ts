import { beforeAll, describe, expect, it } from "vitest";

import { preloadAllLocales, translate } from "../../i18n";
import type { DecodedArrowPage, RelationalSchema } from "../../ipc/tauriClient";
import { diagnoseError } from "../errorDiagnosis";
import {
  buildRowJsonObject,
  disambiguateColumnNames,
  exportArrowPage,
} from "../exportData";
import { expandLiveTemplate, saveWorkspaceSnapshot } from "../liveTemplates";
import { clearLocalHistory, loadLocalHistory, recordLocalHistorySnapshot } from "../localHistory";
import { splitSqlStatements } from "../sqlExecutionScope";
import { inferTargetTableFromSql, redactSqlForClientStorage } from "../sqlUtils";

describe("Track 3 Utility Regression Tests (H1, H2, Execution Scope, i18n/Templates, JSON Columns)", () => {
  beforeAll(async () => {
    await preloadAllLocales();
  });

  describe("H1: redactSqlForClientStorage preserves column names & SQL keywords", () => {
    it("never destroys ordinary column identifiers or SQL keywords", () => {
      const queries = [
        "SELECT password FROM users;",
        "SELECT api_key, secret, token FROM credentials;",
        "SELECT password AS pwd, token::text, secret FROM auth_accounts WHERE passphrase IS NOT NULL;",
        "SELECT id FROM users WHERE password = $1 AND token = :tok AND secret = ?;",
        "SELECT a.id FROM users a JOIN audit b ON a.password = b.password WHERE a.token = NULL;",
      ];
      for (const sql of queries) {
        expect(redactSqlForClientStorage(sql)).toBe(sql);
      }
    });

    it("redacts actual secret values in DDL clauses, assignments, URIs, and Bearer headers", () => {
      expect(redactSqlForClientStorage("ALTER USER alice IDENTIFIED BY 'my-secret';")).toBe(
        "ALTER USER alice IDENTIFIED BY '[REDACTED]';",
      );
      expect(redactSqlForClientStorage("ALTER USER alice WITH PASSWORD 'my-secret';")).toBe(
        "ALTER USER alice WITH PASSWORD '[REDACTED]';",
      );
      expect(
        redactSqlForClientStorage("CREATE SECRET s3_key (TYPE S3, SECRET 'aws-s3-secret-val');"),
      ).toBe("CREATE SECRET s3_key (TYPE S3, SECRET '[REDACTED]');");
      expect(redactSqlForClientStorage("SET password = 'abc';")).toBe(
        "SET password = '[REDACTED]';",
      );
      expect(
        redactSqlForClientStorage("SELECT * FROM api_keys WHERE api_key = 'sk_live_987654';"),
      ).toBe("SELECT * FROM api_keys WHERE api_key = '[REDACTED]';");
      expect(redactSqlForClientStorage("postgres://user:pass@host/db")).toBe(
        "postgres://user@host/db",
      );
      expect(
        redactSqlForClientStorage("Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.payload.sig"),
      ).toBe("Authorization: Bearer [REDACTED]");
    });

    it("preserves SELECT password FROM users in localHistory and saved workspaces while redacting secret literals", () => {
      clearLocalHistory("tab-h1");
      const snap = recordLocalHistorySnapshot(
        "tab-h1",
        "SELECT password, api_key FROM users; SET password = 'super_secret_val';",
        "execute",
      );
      expect(snap?.sql).toContain("SELECT password, api_key FROM users;");
      expect(snap?.sql).not.toContain("super_secret_val");
      expect(loadLocalHistory("tab-h1")[0]?.sql).toContain("SET password = '[REDACTED]';");

      const ws = saveWorkspaceSnapshot({
        name: "H1 Check",
        tabs: [
          {
            title: "Audit",
            sql: "SELECT token FROM sessions; ALTER USER bob IDENTIFIED BY 'topsecret';",
            viewMode: "editor",
          },
        ],
      });
      expect(ws.tabs[0]?.sql).toContain("SELECT token FROM sessions;");
      expect(ws.tabs[0]?.sql).not.toContain("topsecret");
      expect(ws.tabs[0]?.sql).toContain("IDENTIFIED BY '[REDACTED]'");
    });
  });

  describe("H2: inferTargetTableFromSql ignores FROM inside literals, identifiers, comments, and functions", () => {
    const schema: RelationalSchema = {
      namespaces: [
        {
          name: "sales",
          tables: [
            {
              name: "order_items",
              kind: "table",
              columns: [
                {
                  name: "order_id",
                  data_type: "BIGINT",
                  nullable: false,
                  is_primary_key: true,
                  default_expr: null,
                },
                {
                  name: "qty",
                  data_type: "INT",
                  nullable: false,
                  is_primary_key: false,
                  default_expr: null,
                },
              ],
              indexes: [],
            },
          ],
        },
      ],
    };

    it("returns null when FROM appears only inside strings, quotes, dollar-quotes, or comments", () => {
      expect(inferTargetTableFromSql("SELECT 'FROM customers' AS note;", schema)).toBeNull();
      expect(inferTargetTableFromSql("SELECT 'it''s FROM customers' AS note;", schema)).toBeNull();
      expect(inferTargetTableFromSql('SELECT "FROM customers" AS note;', schema)).toBeNull();
      expect(inferTargetTableFromSql("SELECT $$FROM customers$$ AS note;", schema)).toBeNull();
      expect(
        inferTargetTableFromSql("SELECT $tag$FROM customers$tag$ AS note;", schema),
      ).toBeNull();
      expect(
        inferTargetTableFromSql("-- FROM fake1\nSELECT /* FROM fake2 */ 1;", schema),
      ).toBeNull();
    });

    it("extracts the real FROM table after string literals, comments, or EXTRACT(... FROM ...)", () => {
      expect(
        inferTargetTableFromSql("SELECT 'FROM fake' AS note FROM real_orders;", schema),
      ).toEqual({
        tableName: "real_orders",
        pkColumns: [],
      });
      expect(
        inferTargetTableFromSql(
          'SELECT EXTRACT(DAY FROM created_at) FROM "sales"."order_items" LIMIT 10;',
          schema,
        ),
      ).toEqual({
        tableName: "sales.order_items",
        namespace: "sales",
        pkColumns: ["order_id"],
      });
    });
  });

  describe("sqlExecutionScope: MySQL DELIMITER / BEGIN...END and T-SQL GO batches", () => {
    it("handles MySQL DELIMITER // and DELIMITER $$ without splitting routine bodies", () => {
      const mysqlScript = [
        "DELIMITER //",
        "CREATE PROCEDURE get_totals()",
        "BEGIN",
        "  SELECT 1;",
        "  SELECT 2;",
        "END //",
        "DELIMITER ;",
        "SELECT 3;",
      ].join("\n");

      const spans = splitSqlStatements(mysqlScript);
      expect(spans).toHaveLength(2);
      expect(spans[0]?.sql).toContain("CREATE PROCEDURE get_totals()");
      expect(spans[0]?.sql).toContain("SELECT 1;");
      expect(spans[0]?.sql).toContain("SELECT 2;");
      expect(spans[1]?.sql).toBe("SELECT 3");

      const dollarDelimScript = [
        "DELIMITER $$",
        "CREATE TRIGGER trg_log AFTER INSERT ON orders",
        "FOR EACH ROW",
        "BEGIN",
        "  INSERT INTO audit_log VALUES (NEW.id);",
        "END$$",
        "DELIMITER ;",
      ].join("\n");

      const triggerSpans = splitSqlStatements(dollarDelimScript);
      expect(triggerSpans).toHaveLength(1);
      expect(triggerSpans[0]?.sql).toContain("INSERT INTO audit_log VALUES (NEW.id);");
    });

    it("keeps BEGIN...END compound blocks intact while still splitting transaction BEGIN;", () => {
      const compoundScript = [
        "CREATE TRIGGER trg AFTER INSERT ON orders",
        "BEGIN",
        "  IF NEW.total > 0 THEN",
        "    INSERT INTO audit VALUES (CASE WHEN NEW.total > 10 THEN 1 ELSE 0 END);",
        "  END IF;",
        "  UPDATE stats SET c = c + 1;",
        "END;",
        "SELECT * FROM orders;",
      ].join("\n");

      const compoundSpans = splitSqlStatements(compoundScript);
      expect(compoundSpans).toHaveLength(2);
      expect(compoundSpans[0]?.sql).toContain("UPDATE stats SET c = c + 1;");
      expect(compoundSpans[0]?.sql).toContain("END");
      expect(compoundSpans[1]?.sql).toBe("SELECT * FROM orders");

      const txScript = "BEGIN; SELECT 1; COMMIT;";
      expect(splitSqlStatements(txScript).map((s) => s.sql)).toEqual([
        "BEGIN",
        "SELECT 1",
        "COMMIT",
      ]);

      const txFullScript = "BEGIN TRANSACTION; UPDATE t SET x = 1; COMMIT;";
      expect(splitSqlStatements(txFullScript).map((s) => s.sql)).toEqual([
        "BEGIN TRANSACTION",
        "UPDATE t SET x = 1",
        "COMMIT",
      ]);
    });

    it("splits T-SQL GO batch separators cleanly without splitting strings or identifiers", () => {
      const tsql = [
        "CREATE VIEW dbo.v_orders AS SELECT 1 AS id",
        "GO",
        "SELECT 'GO' AS label, go_date FROM dbo.v_orders",
        "GO 2 -- repeat batch",
        "SELECT 2;",
      ].join("\n");

      const spans = splitSqlStatements(tsql);
      expect(spans).toHaveLength(3);
      expect(spans[0]?.sql).toBe("CREATE VIEW dbo.v_orders AS SELECT 1 AS id");
      expect(spans[1]?.sql).toBe("SELECT 'GO' AS label, go_date FROM dbo.v_orders");
      expect(spans[2]?.sql).toBe("SELECT 2");
    });
  });

  describe("Replacement-pattern safety in i18n translate & expandLiveTemplate ($&, $', $$)", () => {
    it("preserves literal $&, $', and $$ in translate interpolation values", () => {
      expect(translate("en", "grid.fkBack", { table: "a$&b" })).toBe("Back to a$&b");
      expect(translate("en", "grid.fkBack", { table: "$$100" })).toBe("Back to $$100");
      expect(translate("en", "grid.fkBack", { table: "x$'y" })).toBe("Back to x$'y");
    });

    it("preserves literal $&, $', and $$ in expandLiveTemplate variable substitution", () => {
      expect(
        expandLiveTemplate({ body: "SELECT '{{val}}' AS note;$0" }, { val: "a$&b" }).text,
      ).toBe("SELECT 'a$&b' AS note;");
      expect(
        expandLiveTemplate({ body: "SELECT '{{val}}' AS price;$0" }, { val: "$$100" }).text,
      ).toBe("SELECT '$$100' AS price;");
      expect(
        expandLiveTemplate({ body: "SELECT '{{val}}' AS note;$0" }, { val: "x$'y" }).text,
      ).toBe("SELECT 'x$'y' AS note;");
    });
  });

  describe("Duplicate column disambiguation in JSON helpers & exportArrowPage", () => {
    it("disambiguates duplicate columns without overwriting earlier values or colliding", () => {
      expect(disambiguateColumnNames(["id", "id", "id"])).toEqual(["id", "id_2", "id_3"]);
      expect(disambiguateColumnNames(["id", "id_2", "id"])).toEqual(["id", "id_2", "id_3"]);

      const rowObj = buildRowJsonObject(["id", "id", "name"], ["1", "10", "Alice"]);
      expect(rowObj).toEqual({ id: "1", id_2: "10", name: "Alice" });

      const page: DecodedArrowPage = {
        columns: [
          { name: "id", typeLabel: "Int64" },
          { name: "id", typeLabel: "Int64" },
          { name: "name", typeLabel: "Utf8" },
        ],
        rows: [["1", "99", "Widget"]],
        rowCount: 1,
      };
      const exportedJson = JSON.parse(exportArrowPage(page, "json")) as Record<string, string | null>[];
      expect(exportedJson[0]).toEqual({ id: "1", id_2: "99", name: "Widget" });
      const exportedNdjson = JSON.parse(exportArrowPage(page, "ndjson")) as Record<string, string | null>;
      expect(exportedNdjson).toEqual({ id: "1", id_2: "99", name: "Widget" });
    });
  });

  describe("errorDiagnosis i18n localization", () => {
    it("translates error diagnosis titles and hints across locales", () => {
      const enDiag = diagnoseError("Connection is in read-only mode", (k) => translate("en", k));
      expect(enDiag.title).toBe("Connection is in Read-Only mode");

      const jaDiag = diagnoseError("Connection is in read-only mode", (k) => translate("ja", k));
      expect(jaDiag.title).toBe("接続は読み取り専用モードです");

      const zhDiag = diagnoseError("Connection is in read-only mode", (k) => translate("zh-CN", k));
      expect(zhDiag.title).toBe("连接处于只读模式");

      const esDiag = diagnoseError("Connection is in read-only mode", (k) => translate("es", k));
      expect(esDiag.title).toBe("La conexión está en modo solo lectura");
    });
  });
});
