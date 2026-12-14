/**
 * Zero-dependency ECMA-376 OOXML (.xlsx) and GitHub-Flavored Markdown (.md) exporters.
 *
 * Security:
 * - Neutralizes Excel/Calc formula injection on untrusted string cells starting with
 *   `=`, `+`, `-`, `@`, `\t`, `\r`, or `\n` (and leading whitespace followed by `=`, `+`, `-`, `@`).
 * - Strips illegal XML 1.0 control characters and escapes `&`, `<`, `>`, `"`, `'`.
 * - Pure TypeScript PKZIP (Stored method 0) with IEEE 802.3 CRC-32; zero external packages.
 */

const textEncoder = new TextEncoder();

// Precompute IEEE 802.3 CRC-32 lookup table (polynomial 0xEDB88320).
const CRC32_TABLE = new Uint32Array(256);
for (let i = 0; i < 256; i++) {
  let c = i;
  for (let k = 0; k < 8; k++) {
    c = (c & 1) !== 0 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
  }
  CRC32_TABLE[i] = c >>> 0;
}

/** Compute standard IEEE 802.3 CRC-32 checksum for a byte buffer. */
export function computeCrc32(bytes: Uint8Array): number {
  let crc = 0xffffffff;
  for (let i = 0; i < bytes.length; i++) {
    crc = CRC32_TABLE[(crc ^ bytes[i]!) & 0xff]! ^ (crc >>> 8);
  }
  return (crc ^ 0xffffffff) >>> 0;
}

export interface ZipEntryInput {
  name: string;
  data: Uint8Array;
}

/** Build a standards-compliant PKZIP archive (Stored method 0) with local headers, central directory, and EOCD. */
export function buildStoredZip(entries: ReadonlyArray<ZipEntryInput>): Uint8Array {
  const encodedEntries = entries.map((entry) => {
    const nameBytes = textEncoder.encode(entry.name);
    const crc = computeCrc32(entry.data);
    return {
      nameBytes,
      data: entry.data,
      crc,
      size: entry.data.length,
    };
  });

  // Fixed DOS timestamp: 1980-01-01 00:00:00 (deterministic, zero clock skew).
  const dosTime = 0x0000;
  const dosDate = 0x0021;
  // UTF-8 filename flag (bit 11).
  const utf8Flag = 0x0800;

  let localTotal = 0;
  let centralTotal = 0;
  for (const e of encodedEntries) {
    localTotal += 30 + e.nameBytes.length + e.size;
    centralTotal += 46 + e.nameBytes.length;
  }
  const eocdSize = 22;
  const out = new Uint8Array(localTotal + centralTotal + eocdSize);
  const view = new DataView(out.buffer, out.byteOffset, out.byteLength);

  const offsets: number[] = [];
  let offset = 0;

  // 1. Local file headers + uncompressed payloads
  for (const e of encodedEntries) {
    offsets.push(offset);
    view.setUint32(offset, 0x04034b50, true); // Local file header signature
    view.setUint16(offset + 4, 20, true); // Version needed to extract (2.0)
    view.setUint16(offset + 6, utf8Flag, true); // General purpose bit flag
    view.setUint16(offset + 8, 0, true); // Compression method: 0 (Stored)
    view.setUint16(offset + 10, dosTime, true);
    view.setUint16(offset + 12, dosDate, true);
    view.setUint32(offset + 14, e.crc, true);
    view.setUint32(offset + 18, e.size, true); // Compressed size
    view.setUint32(offset + 22, e.size, true); // Uncompressed size
    view.setUint16(offset + 26, e.nameBytes.length, true);
    view.setUint16(offset + 28, 0, true); // Extra field length
    out.set(e.nameBytes, offset + 30);
    offset += 30 + e.nameBytes.length;
    out.set(e.data, offset);
    offset += e.size;
  }

  const centralDirOffset = offset;

  // 2. Central directory headers
  for (let i = 0; i < encodedEntries.length; i++) {
    const e = encodedEntries[i]!;
    const localOffset = offsets[i]!;
    view.setUint32(offset, 0x02014b50, true); // Central directory file header signature
    view.setUint16(offset + 4, 20, true); // Version made by
    view.setUint16(offset + 6, 20, true); // Version needed to extract
    view.setUint16(offset + 8, utf8Flag, true);
    view.setUint16(offset + 10, 0, true); // Compression method: 0 (Stored)
    view.setUint16(offset + 12, dosTime, true);
    view.setUint16(offset + 14, dosDate, true);
    view.setUint32(offset + 16, e.crc, true);
    view.setUint32(offset + 20, e.size, true);
    view.setUint32(offset + 24, e.size, true);
    view.setUint16(offset + 28, e.nameBytes.length, true);
    view.setUint16(offset + 30, 0, true); // Extra field length
    view.setUint16(offset + 32, 0, true); // File comment length
    view.setUint16(offset + 34, 0, true); // Disk number start
    view.setUint16(offset + 36, 0, true); // Internal file attributes
    view.setUint32(offset + 38, 0, true); // External file attributes
    view.setUint32(offset + 42, localOffset, true);
    out.set(e.nameBytes, offset + 46);
    offset += 46 + e.nameBytes.length;
  }

  const centralDirSize = offset - centralDirOffset;

  // 3. End of central directory record (EOCD)
  view.setUint32(offset, 0x06054b50, true); // EOCD signature
  view.setUint16(offset + 4, 0, true); // Number of this disk
  view.setUint16(offset + 6, 0, true); // Disk with central directory
  view.setUint16(offset + 8, encodedEntries.length, true); // Entries on this disk
  view.setUint16(offset + 10, encodedEntries.length, true); // Total entries
  view.setUint32(offset + 12, centralDirSize, true);
  view.setUint32(offset + 16, centralDirOffset, true);
  view.setUint16(offset + 20, 0, true); // ZIP file comment length

  return out;
}

// Strip illegal XML 1.0 control characters (keep \t=0x09, \n=0x0A, \r=0x0D).
// eslint-disable-next-line no-control-regex
const ILLEGAL_XML10_RE = /[\u0000-\u0008\u000B\u000C\u000E-\u001F\u007F\uFFFE\uFFFF]/g;

/** Strip illegal XML 1.0 control chars and escape XML entities (`& < > " '`). */
export function escapeXml(raw: string): string {
  return raw
    .replace(ILLEGAL_XML10_RE, "")
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&apos;");
}

/**
 * Neutralize spreadsheet formula injection on string cells:
 * prefixes leading `=`, `+`, `-`, `@`, `\t`, `\r`, `\n` (and leading whitespace before `=`, `+`, `-`, `@`)
 * with a single apostrophe `'`.
 */
export function neutralizeXlsxFormula(value: string): string {
  if (/^[=+\-@\t\r\n]/.test(value)) {
    return `'${value}`;
  }
  const trimmed = value.trimStart();
  if (trimmed.length > 0 && /^[=+\-@]/.test(trimmed)) {
    return `'${value}`;
  }
  return value;
}

/** Sanitize Excel worksheet name: <= 31 chars, no `[]:*?/\`, no leading/trailing apostrophes. */
export function sanitizeSheetName(raw?: string): string {
  const cleaned = (raw ?? "")
    .replace(ILLEGAL_XML10_RE, "")
    .replace(/[[\]:*?/\\]/g, "_")
    .trim()
    .replace(/^'+|'+$/g, "")
    .slice(0, 31)
    .trim();
  return cleaned.length > 0 ? cleaned : "Sheet1";
}

/** Convert 0-based column index to Excel column reference (`0 -> A`, `25 -> Z`, `26 -> AA`). */
export function columnIndexToLetter(index: number): string {
  let n = index + 1;
  let result = "";
  while (n > 0) {
    const rem = (n - 1) % 26;
    result = String.fromCharCode(65 + rem) + result;
    n = Math.floor((n - 1) / 26);
  }
  return result;
}

function serializeNonNumericCell(value: unknown): string {
  if (typeof value === "string") return value;
  if (typeof value === "boolean" || typeof value === "bigint") return String(value);
  if (typeof value === "number") return String(value);
  if (value instanceof Date) return value.toISOString();
  try {
    return JSON.stringify(value);
  } catch {
    return String(value);
  }
}

const CONTENT_TYPES_XML = `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
  <Default Extension="xml" ContentType="application/xml"/>
  <Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>
  <Override PartName="/xl/worksheets/sheet1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>
  <Override PartName="/xl/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml"/>
</Types>`;

const ROOT_RELS_XML = `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>`;

const WORKBOOK_RELS_XML = `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
</Relationships>`;

const STYLES_XML = `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <fonts count="2">
    <font><sz val="11"/><name val="Calibri"/></font>
    <font><b/><sz val="11"/><name val="Calibri"/></font>
  </fonts>
  <fills count="2">
    <fill><patternFill patternType="none"/></fill>
    <fill><patternFill patternType="gray125"/></fill>
  </fills>
  <borders count="1">
    <border><left/><right/><top/><bottom/><diagonal/></border>
  </borders>
  <cellStyleXfs count="1">
    <xf numFmtId="0" fontId="0" fillId="0" borderId="0"/>
  </cellStyleXfs>
  <cellXfs count="2">
    <xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/>
    <xf numFmtId="0" fontId="1" fillId="0" borderId="0" xfId="0" applyFont="1"/>
  </cellXfs>
  <cellStyles count="1">
    <cellStyle name="Normal" xfId="0" builtinId="0"/>
  </cellStyles>
</styleSheet>`;

function buildWorkbookXml(safeSheetName: string): string {
  return `<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets>
    <sheet name="${escapeXml(safeSheetName)}" sheetId="1" r:id="rId1"/>
  </sheets>
</workbook>`;
}

function buildWorksheetXml(columns: string[], rows: unknown[][]): string {
  const parts: string[] = [
    '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>',
    '<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">',
    "<sheetData>",
  ];

  // Row 1: Bold header row (s="1")
  if (columns.length > 0) {
    const headerCells: string[] = [];
    for (let c = 0; c < columns.length; c++) {
      const ref = `${columnIndexToLetter(c)}1`;
      const text = escapeXml(neutralizeXlsxFormula(columns[c] ?? ""));
      headerCells.push(`<c r="${ref}" s="1" t="inlineStr"><is><t xml:space="preserve">${text}</t></is></c>`);
    }
    parts.push(`<row r="1">${headerCells.join("")}</row>`);
  }

  // Data rows (row 2+)
  const colCount = columns.length;
  for (let r = 0; r < rows.length; r++) {
    const row = rows[r] ?? [];
    const excelRowNum = r + 2;
    const width = Math.max(colCount, row.length);
    const cells: string[] = [];
    for (let c = 0; c < width; c++) {
      const val = row[c];
      if (val === null || val === undefined) {
        continue;
      }
      const ref = `${columnIndexToLetter(c)}${excelRowNum}`;
      if (typeof val === "number" && Number.isFinite(val)) {
        cells.push(`<c r="${ref}" t="n"><v>${val}</v></c>`);
      } else {
        const rawText = serializeNonNumericCell(val);
        const safeText = escapeXml(neutralizeXlsxFormula(rawText));
        cells.push(`<c r="${ref}" t="inlineStr"><is><t xml:space="preserve">${safeText}</t></is></c>`);
      }
    }
    parts.push(`<row r="${excelRowNum}">${cells.join("")}</row>`);
  }

  parts.push("</sheetData>", "</worksheet>");
  return parts.join("\n");
}

/**
 * Build a valid, zero-dependency ECMA-376 `.xlsx` workbook buffer.
 * - Preserves finite JS numbers as numeric `<c t="n">`.
 * - Encodes string cells as `<c t="inlineStr">` with formula-injection neutralization.
 * - Styles the header row bold (`s="1"`).
 */
export function buildXlsxBytes(
  columns: string[],
  rows: unknown[][],
  sheetName = "Sheet1",
): Uint8Array {
  const safeName = sanitizeSheetName(sheetName);
  const workbookXml = buildWorkbookXml(safeName);
  const sheetXml = buildWorksheetXml(columns, rows);

  return buildStoredZip([
    { name: "[Content_Types].xml", data: textEncoder.encode(CONTENT_TYPES_XML) },
    { name: "_rels/.rels", data: textEncoder.encode(ROOT_RELS_XML) },
    { name: "xl/workbook.xml", data: textEncoder.encode(workbookXml) },
    { name: "xl/_rels/workbook.xml.rels", data: textEncoder.encode(WORKBOOK_RELS_XML) },
    { name: "xl/styles.xml", data: textEncoder.encode(STYLES_XML) },
    { name: "xl/worksheets/sheet1.xml", data: textEncoder.encode(sheetXml) },
  ]);
}

function escapeMarkdownCell(value: unknown): string {
  if (value === null || value === undefined) {
    return "NULL";
  }
  const str = serializeNonNumericCell(value);
  return str.replace(/\|/g, "\\|").replace(/\r\n|\r|\n/g, "<br>");
}

/**
 * Format tabular results as a clean GitHub-Flavored Markdown (GFM) table,
 * safely escaping pipe characters (`|`) and newlines.
 */
export function formatMarkdownTable(columns: string[], rows: unknown[][]): string {
  if (columns.length === 0) {
    return "";
  }
  const header = `| ${columns.map((c) => escapeMarkdownCell(c)).join(" | ")} |`;
  const sep = `| ${columns.map(() => "---").join(" | ")} |`;
  const body = rows.map(
    (row) => `| ${columns.map((_, idx) => escapeMarkdownCell(row?.[idx] ?? null)).join(" | ")} |`,
  );
  return [header, sep, ...body].join("\n");
}
