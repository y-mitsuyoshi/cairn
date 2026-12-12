import { describe, expect, it } from "vitest";

import { createStagingStore } from "../../store/stagingStore";

describe("stagingStore SQL Diff transaction generation", () => {
  it("batches staged cell edits, inserts, and deletes into an atomic dialect-quoted transaction", () => {
    const store = createStagingStore();
    store.getState().setTableName("user_accounts");

    store.getState().stageCellEdit({
      rowKey: "42",
      pkColumn: "id",
      pkValue: "42",
      column: "display_name",
      originalValue: "Alice",
      nextValue: "Alice O'Connor",
    });
    store.getState().stageCellEdit({
      rowKey: "42",
      pkColumn: "id",
      pkValue: "42",
      column: "bio",
      originalValue: "old",
      nextValue: null,
    });
    store.getState().stageRowInsert({
      id: "9007199254740993",
      display_name: "Bob",
    });
    store.getState().toggleRowDelete({
      rowKey: "99",
      pkColumn: "id",
      pkValue: "99",
    });

    expect(store.getState().pendingCount()).toBe(4);

    const pgSql = store.getState().buildTransactionSql("postgres");
    expect(pgSql).toContain("BEGIN;");
    expect(pgSql).toContain(
      `UPDATE "user_accounts" SET "display_name" = 'Alice O''Connor', "bio" = NULL WHERE "id" = '42';`,
    );
    expect(pgSql).toContain(
      `INSERT INTO "user_accounts" ("id", "display_name") VALUES ('9007199254740993', 'Bob');`,
    );
    expect(pgSql).toContain(`DELETE FROM "user_accounts" WHERE "id" = '99';`);
    expect(pgSql).toContain("COMMIT;");

    // TiDB / MySQL uses backtick quoting
    const tidbSql = store.getState().buildTransactionSql("ti_db");
    expect(tidbSql).toContain("UPDATE `user_accounts` SET `display_name` = 'Alice O''Connor'");
  });

  it("reverts a staged cell edit when value is restored to original", () => {
    const store = createStagingStore();
    store.getState().stageCellEdit({
      rowKey: "1",
      pkColumn: "id",
      pkValue: "1",
      column: "name",
      originalValue: "alpha",
      nextValue: "beta",
    });
    expect(store.getState().pendingCount()).toBe(1);

    store.getState().stageCellEdit({
      rowKey: "1",
      pkColumn: "id",
      pkValue: "1",
      column: "name",
      originalValue: "alpha",
      nextValue: "alpha",
    });
    expect(store.getState().pendingCount()).toBe(0);
    expect(store.getState().buildTransactionSql("sqlite")).toBe("");
  });
});
