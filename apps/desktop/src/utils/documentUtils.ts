/**
 * Extended JSON lossless flattening, JSON validation/diffing, and NDJSON page parsing helpers
 * for the Document paradigm (MongoDB JSON Tree View & Flatten Table View).
 */

export interface FlattenedDocumentTable {
  columns: string[];
  rows: (string | null)[][];
}

export interface JsonDiffLine {
  kind: "same" | "add" | "remove";
  text: string;
}

/** Format MongoDB Extended JSON special wrappers cleanly without losing precision. */
export function formatExtendedJsonLeaf(value: unknown): string | null {
  if (value === null || value === undefined) {
    return null;
  }
  if (typeof value === "string" || typeof value === "number" || typeof value === "boolean") {
    return String(value);
  }
  if (typeof value === "object" && !Array.isArray(value)) {
    const obj = value as Record<string, unknown>;
    if (typeof obj["$oid"] === "string") {
      return `ObjectId("${obj["$oid"]}")`;
    }
    if (typeof obj["$numberLong"] === "string") {
      return obj["$numberLong"];
    }
    if (typeof obj["$numberDecimal"] === "string") {
      return obj["$numberDecimal"];
    }
    if (obj["$date"] !== undefined) {
      const d = obj["$date"];
      if (typeof d === "string") {
        return d;
      }
      if (typeof d === "object" && d !== null) {
        const ms = (d as Record<string, unknown>)["$numberLong"];
        if (typeof ms === "string") {
          const num = Number(ms);
          return Number.isFinite(num) ? new Date(num).toISOString() : ms;
        }
      }
    }
    if (obj["$binary"] !== undefined) {
      const bin = obj["$binary"] as Record<string, unknown>;
      return `Binary(${String(bin["base64"] ?? "")})`;
    }
  }
  return JSON.stringify(value);
}

export function isExtendedJsonWrapper(obj: Record<string, unknown>): boolean {
  return (
    "$oid" in obj ||
    "$numberLong" in obj ||
    "$numberDecimal" in obj ||
    "$date" in obj ||
    "$binary" in obj
  );
}

function flattenObject(
  input: Record<string, unknown>,
  prefix: string,
  target: Record<string, string | null>,
  depth = 0,
): void {
  for (const [key, val] of Object.entries(input)) {
    const colKey = prefix ? `${prefix}.${key}` : key;
    if (
      val !== null &&
      typeof val === "object" &&
      !Array.isArray(val) &&
      depth < 4 &&
      !isExtendedJsonWrapper(val as Record<string, unknown>)
    ) {
      flattenObject(val as Record<string, unknown>, colKey, target, depth + 1);
    } else {
      target[colKey] = formatExtendedJsonLeaf(val);
    }
  }
}

/** Parse UTF-8 NDJSON slice into raw JSON objects. */
export function parseNdjsonSlice(rawText: string): Record<string, unknown>[] {
  const lines = rawText.split("\n");
  const docs: Record<string, unknown>[] = [];
  for (const line of lines) {
    const trimmed = line.trim();
    if (!trimmed) {
      continue;
    }
    const parsed: unknown = JSON.parse(trimmed);
    if (typeof parsed === "object" && parsed !== null && !Array.isArray(parsed)) {
      docs.push(parsed as Record<string, unknown>);
    } else {
      docs.push({ value: parsed });
    }
  }
  return docs;
}

/** Convert a slice of Extended JSON documents into a flattened columnar table. */
export function flattenDocuments(docs: Record<string, unknown>[]): FlattenedDocumentTable {
  const colSet = new Set<string>();
  const flatMaps: Record<string, string | null>[] = docs.map((doc) => {
    const rowMap: Record<string, string | null> = {};
    flattenObject(doc, "", rowMap);
    for (const k of Object.keys(rowMap)) {
      colSet.add(k);
    }
    return rowMap;
  });

  const columns = Array.from(colSet);
  const rows = flatMaps.map((m) => columns.map((c) => m[c] ?? null));
  return { columns, rows };
}

/** Compute bounded viewport pagination offsets for arbitrarily large result sets (e.g. 1,000,000 rows). */
export function computeBoundedPageWindow(
  totalRows: number,
  requestedOffset: number,
  pageSize: number,
): { offset: number; count: number; totalPages: number; currentPage: number } {
  const safeSize = Math.max(1, Math.min(pageSize, 2_000));
  const safeTotal = Math.max(0, totalRows);
  const maxOffset = Math.max(0, safeTotal - 1);
  const offset = safeTotal === 0 ? 0 : Math.max(0, Math.min(requestedOffset, maxOffset));
  const count = Math.min(safeSize, Math.max(0, safeTotal - offset));
  const totalPages = safeTotal === 0 ? 1 : Math.ceil(safeTotal / safeSize);
  const currentPage = Math.floor(offset / safeSize) + 1;
  return { offset, count, totalPages, currentPage };
}

/** Validate a JSON string as an object (or array when `expectArray` is true). */
export function validateJsonText(
  raw: string,
  expectArray = false,
): { valid: true; parsed: unknown } | { valid: false; error: string } {
  const trimmed = raw.trim();
  if (!trimmed) {
    return { valid: false, error: "JSON cannot be empty." };
  }
  try {
    const parsed: unknown = JSON.parse(trimmed);
    if (expectArray && !Array.isArray(parsed)) {
      return { valid: false, error: "Expected a JSON array (e.g. [{\"$match\": {}}])." };
    }
    if (!expectArray && (typeof parsed !== "object" || parsed === null || Array.isArray(parsed))) {
      return { valid: false, error: "Expected a JSON object (e.g. {\"status\": \"active\"})." };
    }
    return { valid: true, parsed };
  } catch (err) {
    return { valid: false, error: err instanceof Error ? err.message : String(err) };
  }
}

/**
 * Extract a safe single-document filter for inline Edit / Delete.
 * MongoDB, CouchDB, and Elasticsearch documents expose `_id`; DynamoDB items use
 * arbitrary partition/sort key attributes so the driver extracts the table's key schema
 * from the full document JSON.
 */
export function extractDocumentIdFilter(
  doc: Record<string, unknown>,
  engine?: string,
): string | null {
  if ("_id" in doc && doc["_id"] !== undefined) {
    return JSON.stringify({ _id: doc["_id"] });
  }
  if (engine === "dynamo_db" && Object.keys(doc).length > 0) {
    return JSON.stringify(doc);
  }
  return null;
}

/** Compute a simple readable line-based JSON diff for MongoDB inline document edit review. */
export function computeJsonDiffLines(beforeText: string, afterText: string): JsonDiffLine[] {
  const a = beforeText.split("\n");
  const b = afterText.split("\n");
  const m = a.length;
  const n = b.length;

  // Guard LCS table size for huge documents
  if (m * n > 250_000) {
    return [
      ...a.map((text): JsonDiffLine => ({ kind: "remove", text })),
      ...b.map((text): JsonDiffLine => ({ kind: "add", text })),
    ];
  }

  const dp: number[][] = Array.from({ length: m + 1 }, () => new Array<number>(n + 1).fill(0));
  for (let i = m - 1; i >= 0; i -= 1) {
    const row = dp[i];
    const nextRow = dp[i + 1];
    if (!row || !nextRow) continue;
    for (let j = n - 1; j >= 0; j -= 1) {
      if (a[i] === b[j]) {
        row[j] = (nextRow[j + 1] ?? 0) + 1;
      } else {
        row[j] = Math.max(nextRow[j] ?? 0, row[j + 1] ?? 0);
      }
    }
  }

  const out: JsonDiffLine[] = [];
  let i = 0;
  let j = 0;
  while (i < m && j < n) {
    if (a[i] === b[j]) {
      out.push({ kind: "same", text: a[i] ?? "" });
      i += 1;
      j += 1;
    } else if ((dp[i + 1]?.[j] ?? 0) >= (dp[i]?.[j + 1] ?? 0)) {
      out.push({ kind: "remove", text: a[i] ?? "" });
      i += 1;
    } else {
      out.push({ kind: "add", text: b[j] ?? "" });
      j += 1;
    }
  }
  while (i < m) {
    out.push({ kind: "remove", text: a[i] ?? "" });
    i += 1;
  }
  while (j < n) {
    out.push({ kind: "add", text: b[j] ?? "" });
    j += 1;
  }
  return out;
}
