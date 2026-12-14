import { describe, expect, it } from "vitest";

import {
  type DecodedArrowPage,
  type RelationalSchema,
  diffSchemasLocal,
  searchSchemaObjectsLocal,
} from "../../ipc/tauriClient";
import { exportArrowPage, exportArrowPageXlsx } from "../exportData";
import {
  buildXlsxBytes,
  computeCrc32,
  formatMarkdownTable,
  sanitizeSheetName,
} from "../exportFormats";

interface ParsedZipEntry {
  name: string;
  crc: number;
  computedCrc: number;
  text: string;
}

/** Minimal strict PKZIP parser for validating stored ZIP structure, CRC-32, Central Directory, and EOCD. */
function parseAndValidateZip(bytes: Uint8Array): {
  entries: Map<string, ParsedZipEntry>;
  eocdCount: number;
} {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const decoder = new TextDecoder("utf-8");

  // Validate PK\x03\x04 magic at byte 0
  expect(bytes[0]).toBe(0x50);
  expect(bytes[1]).toBe(0x4b);
  expect(bytes[2]).toBe(0x03);
  expect(bytes[3]).toBe(0x04);

  const entries = new Map<string, ParsedZipEntry>();
  let offset = 0;

  while (offset + 4 <= bytes.length && view.getUint32(offset, true) === 0x04034b50) {
    const method = view.getUint16(offset + 8, true);
    expect(method).toBe(0); // Stored method 0
    const crc = view.getUint32(offset + 14, true);
    const compSize = view.getUint32(offset + 18, true);
    const uncompSize = view.getUint32(offset + 22, true);
    expect(compSize).toBe(uncompSize);
    const nameLen = view.getUint16(offset + 26, true);
    const extraLen = view.getUint16(offset + 28, true);
    const name = decoder.decode(bytes.subarray(offset + 30, offset + 30 + nameLen));
    const dataStart = offset + 30 + nameLen + extraLen;
    const payload = bytes.subarray(dataStart, dataStart + compSize);
    const computedCrc = computeCrc32(payload);
    expect(computedCrc).toBe(crc);

    entries.set(name, {
      name,
      crc,
      computedCrc,
      text: decoder.decode(payload),
    });
    offset = dataStart + compSize;
  }

  // Validate Central Directory headers (PK\x01\x02)
  let cdCount = 0;
  while (offset + 4 <= bytes.length && view.getUint32(offset, true) === 0x02014b50) {
    cdCount += 1;
    const nameLen = view.getUint16(offset + 28, true);
    const extraLen = view.getUint16(offset + 30, true);
    const commentLen = view.getUint16(offset + 32, true);
    offset += 46 + nameLen + extraLen + commentLen;
  }

  // Validate EOCD signature (PK\x05\x06)
  expect(view.getUint32(offset, true)).toBe(0x06054b50);
  const eocdCount = view.getUint16(offset + 10, true);
  expect(eocdCount).toBe(cdCount);
  expect(eocdCount).toBe(entries.size);
  expect(offset + 22).toBe(bytes.length);

  return { entries, eocdCount };
}

describe("Zero-Dependency XLSX & Markdown Exporters", () => {
  it("builds a valid ECMA-376 OOXML .xlsx PKZIP archive with CRC-32, bold headers, numeric cells, and strict XML escaping", () => {
    const xlsx = buildXlsxBytes(
      ["id", "label", "amount"],
      [
        [42, 'A & B <tag> "quoted" \u0001clean', 19.95],
        [null, "日本語テスト", -7],
      ],
      "Sales:[2026]/Q1*?\\LongSheetNameExceedingLimit",
    );

    const { entries, eocdCount } = parseAndValidateZip(xlsx);
    expect(eocdCount).toBe(6);
    expect(entries.has("[Content_Types].xml")).toBe(true);
    expect(entries.has("_rels/.rels")).toBe(true);
    expect(entries.has("xl/workbook.xml")).toBe(true);
    expect(entries.has("xl/_rels/workbook.xml.rels")).toBe(true);
    expect(entries.has("xl/styles.xml")).toBe(true);
    expect(entries.has("xl/worksheets/sheet1.xml")).toBe(true);

    // Sheet name sanitization: <= 31 chars, no []:*?/\
    const sanitized = sanitizeSheetName("Sales:[2026]/Q1*?\\LongSheetNameExceedingLimit");
    expect(sanitized.length).toBeLessThanOrEqual(31);
    expect(/[[\]:*?/\\]/.test(sanitized)).toBe(false);
    expect(entries.get("xl/workbook.xml")!.text).toContain(`name="${sanitized}"`);

    const sheetXml = entries.get("xl/worksheets/sheet1.xml")!.text;
    // Bold header row (s="1")
    expect(sheetXml).toContain('<c r="A1" s="1" t="inlineStr"><is><t xml:space="preserve">id</t></is></c>');
    // Finite numbers preserved as numeric cells
    expect(sheetXml).toContain('<c r="A2" t="n"><v>42</v></c>');
    expect(sheetXml).toContain('<c r="C2" t="n"><v>19.95</v></c>');
    expect(sheetXml).toContain('<c r="C3" t="n"><v>-7</v></c>');
    // XML entities escaped & illegal XML 1.0 control char \u0001 stripped
    expect(sheetXml).toContain("A &amp; B &lt;tag&gt; &quot;quoted&quot; clean");
    expect(sheetXml).not.toContain("\u0001");
    // UTF-8 preserved cleanly
    expect(sheetXml).toContain("日本語テスト");
  });

  it("neutralizes spreadsheet formula injection in .xlsx string cells and headers", () => {
    const xlsx = buildXlsxBytes(
      ["=HEADER_INJ", "payload"],
      [
        ['=CMD("calc")', "+SUM(A1:A2)"],
        ["-2+3", "@IMPORTXML(A1)"],
        ["\t=1+1", "\r=2+2"],
        ["   =HYPERLINK()", "safe text"],
      ],
    );

    const { entries } = parseAndValidateZip(xlsx);
    const sheetXml = entries.get("xl/worksheets/sheet1.xml")!.text;
    expect(sheetXml).toContain("&apos;=HEADER_INJ");
    expect(sheetXml).toContain("&apos;=CMD(&quot;calc&quot;)");
    expect(sheetXml).toContain("&apos;+SUM(A1:A2)");
    expect(sheetXml).toContain("&apos;-2+3");
    expect(sheetXml).toContain("&apos;@IMPORTXML(A1)");
    expect(sheetXml).toContain("&apos;\t=1+1");
    expect(sheetXml).toContain("&apos;\r=2+2");
    expect(sheetXml).toContain("&apos;   =HYPERLINK()");
    expect(sheetXml).toContain(">safe text<");
  });

  it("preserves safe numbers and lossless >15-digit BigInt strings via exportArrowPageXlsx", () => {
    const page: DecodedArrowPage = {
      columns: [
        { name: "snowflake_id", typeLabel: "Int64" },
        { name: "qty", typeLabel: "Int32" },
        { name: "note", typeLabel: "Utf8" },
      ],
      rows: [["9007199254740993", "12", "=EVIL()"]],
      rowCount: 1,
    };
    const bytes = exportArrowPageXlsx(page, "orders");
    const { entries } = parseAndValidateZip(bytes);
    const sheetXml = entries.get("xl/worksheets/sheet1.xml")!.text;
    // 16-digit BigInt stays inlineStr to prevent IEEE-754 precision loss
    expect(sheetXml).toContain('<c r="A2" t="inlineStr"><is><t xml:space="preserve">9007199254740993</t></is></c>');
    // Normal integer becomes native numeric cell
    expect(sheetXml).toContain('<c r="B2" t="n"><v>12</v></c>');
    // Untrusted formula string neutralized
    expect(sheetXml).toContain("&apos;=EVIL()");
  });

  it("formats GitHub-Flavored Markdown tables with pipe & newline escaping", () => {
    const md = formatMarkdownTable(
      ["id", "desc|meta"],
      [
        [1, "line1\nline2 | pipe"],
        [2, null],
      ],
    );
    expect(md).toBe(
      "| id | desc\\|meta |\n| --- | --- |\n| 1 | line1<br>line2 \\| pipe |\n| 2 | NULL |",
    );

    const page: DecodedArrowPage = {
      columns: [
        { name: "a", typeLabel: "Utf8" },
        { name: "b", typeLabel: "Utf8" },
      ],
      rows: [["x|y", "top\r\nbottom"]],
      rowCount: 1,
    };
    expect(exportArrowPage(page, "md")).toBe("| a | b |\n| --- | --- |\n| x\\|y | top<br>bottom |");
  });
});

describe("Local Schema Diff & Schema Object Search Fallbacks", () => {
  const SOURCE_SCHEMA: RelationalSchema = {
    namespaces: [
      {
        name: "public",
        tables: [
          {
            name: "users",
            kind: "table",
            columns: [
              { name: "id", data_type: "BIGINT", nullable: false, is_primary_key: true, default_expr: null },
              { name: "email", data_type: "TEXT", nullable: false, is_primary_key: false, default_expr: null },
              { name: "bio", data_type: "TEXT", nullable: true, is_primary_key: false, default_expr: null },
            ],
            indexes: [{ name: "idx_users_email", columns: ["email"], unique: true }],
            foreign_keys: [],
          },
          {
            name: "audit_log",
            kind: "table",
            columns: [
              { name: "id", data_type: "BIGINT", nullable: false, is_primary_key: true, default_expr: null },
            ],
            indexes: [],
            foreign_keys: [],
          },
        ],
      },
    ],
  };

  const TARGET_SCHEMA: RelationalSchema = {
    namespaces: [
      {
        name: "public",
        tables: [
          {
            name: "users",
            kind: "table",
            columns: [
              { name: "id", data_type: "BIGINT", nullable: false, is_primary_key: true, default_expr: null },
              { name: "email", data_type: "VARCHAR(255)", nullable: false, is_primary_key: false, default_expr: null },
              { name: "legacy_col", data_type: "TEXT", nullable: true, is_primary_key: false, default_expr: null },
            ],
            indexes: [],
            foreign_keys: [],
          },
          {
            name: "obsolete_tmp",
            kind: "table",
            columns: [
              { name: "id", data_type: "INT", nullable: false, is_primary_key: true, default_expr: null },
            ],
            indexes: [],
            foreign_keys: [],
          },
        ],
      },
    ],
  };

  it("omits destructive DROP statements by default and includes them only when includeDestructive is true", () => {
    const safeReport = diffSchemasLocal(SOURCE_SCHEMA, TARGET_SCHEMA, "postgres", false);
    expect(safeReport.summary.tablesAdded).toBe(1);
    expect(safeReport.summary.tablesRemoved).toBe(1);
    expect(safeReport.summary.tablesModified).toBe(1);
    expect(safeReport.summary.columnsAdded).toBe(1);
    expect(safeReport.summary.columnsRemoved).toBe(1);
    expect(safeReport.summary.columnsModified).toBe(1);
    expect(safeReport.summary.destructiveCount).toBe(2);
    expect(safeReport.combinedSql).toContain('CREATE TABLE "public"."audit_log"');
    expect(safeReport.combinedSql).toContain('ADD COLUMN "bio"');
    expect(safeReport.combinedSql).not.toContain("DROP TABLE");
    expect(safeReport.combinedSql).not.toContain("DROP COLUMN");
    expect(safeReport.warnings.length).toBeGreaterThan(0);

    const destructiveReport = diffSchemasLocal(SOURCE_SCHEMA, TARGET_SCHEMA, "postgres", true);
    expect(destructiveReport.combinedSql).toContain('DROP TABLE "public"."obsolete_tmp"');
    expect(destructiveReport.combinedSql).toContain('DROP COLUMN "legacy_col"');
  });

  it("produces zero diffs for identical schemas and searches schema objects locally", () => {
    const same = diffSchemasLocal(SOURCE_SCHEMA, SOURCE_SCHEMA, "mysql", false);
    expect(same.items).toHaveLength(0);
    expect(same.combinedSql).toBe("");

    const searchRes = searchSchemaObjectsLocal(SOURCE_SCHEMA, "email", {
      scope: "objects",
      caseSensitive: false,
    });
    expect(searchRes.tablesScanned).toBe(2);
    expect(searchRes.matches.some((m) => m.objectType === "column" && m.column === "email")).toBe(true);
    expect(searchRes.matches.some((m) => m.objectType === "index" && m.matchedText === "idx_users_email")).toBe(true);
  });
});
