import { describe, expect, it } from "vitest";

import type { DecodedArrowPage } from "../../ipc/client";
import { exportArrowPage } from "../exportData";

const SAMPLE_PAGE: DecodedArrowPage = {
  columns: [
    { name: "id", typeLabel: "Int64" },
    { name: "note", typeLabel: "Utf8" },
  ],
  rows: [
    ["9007199254740993", 'hello, "world"'],
    ["2", null],
  ],
  rowCount: 2,
};

describe("exportArrowPage", () => {
  it("exports RFC 4180 CSV preserving BigInt strings and escaping quotes/commas", () => {
    const csv = exportArrowPage(SAMPLE_PAGE, "csv");
    expect(csv).toBe('id,note\n9007199254740993,"hello, ""world"""\n2,');
  });

  it("exports JSON and NDJSON losslessly", () => {
    const json = exportArrowPage(SAMPLE_PAGE, "json");
    const parsed = JSON.parse(json) as Array<Record<string, string | null>>;
    expect(parsed[0]?.["id"]).toBe("9007199254740993");
    expect(parsed[1]?.["note"]).toBeNull();

    const ndjson = exportArrowPage(SAMPLE_PAGE, "ndjson").split("\n");
    expect(ndjson).toHaveLength(2);
    expect(ndjson[0]).toContain("9007199254740993");
  });

  it("exports dialect-quoted SQL INSERT statements with NULL handling", () => {
    const sql = exportArrowPage(SAMPLE_PAGE, "sql", { tableName: "ledger", engine: "postgres" });
    expect(sql).toContain(
      `INSERT INTO "ledger" ("id", "note") VALUES ('9007199254740993', 'hello, "world"');`,
    );
    expect(sql).toContain(`INSERT INTO "ledger" ("id", "note") VALUES ('2', NULL);`);
  });
});
