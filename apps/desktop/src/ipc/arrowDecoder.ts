import { tableFromIPC } from "apache-arrow";

import type { DecodedArrowColumn, DecodedArrowPage } from "./tauriClient";

/** Maximum raw bytes retained per binary BLOB cell for Full-Hex inspection (prevents OOM on large BLOBs). */
export const MAX_RAW_BINARY_CELL_BYTES = 64 * 1024;
/** Maximum total raw binary bytes retained across all cells in a single decoded Arrow page. */
export const MAX_RAW_BINARY_PAGE_BYTES = 4 * 1024 * 1024;

function formatBinaryHex(bytes: Uint8Array): string {
  const previewLen = Math.min(bytes.length, 32);
  let hex = "0x";
  for (let i = 0; i < previewLen; i += 1) {
    const byteVal = bytes[i] ?? 0;
    hex += byteVal.toString(16).padStart(2, "0");
  }
  if (bytes.length > previewLen) {
    hex += `… (${bytes.length} B)`;
  }
  return hex;
}

/**
 * Format an Apache Arrow scalar cell value to a lossless display string.
 * Preserves 64-bit `bigint` values verbatim (never converts to IEEE-754 `number`).
 */
export function formatArrowCell(value: unknown): string | null {
  if (value === null || value === undefined) {
    return null;
  }
  if (typeof value === "bigint") {
    return value.toString();
  }
  if (typeof value === "string") {
    return value;
  }
  if (typeof value === "number" || typeof value === "boolean") {
    return String(value);
  }
  if (value instanceof Uint8Array) {
    return formatBinaryHex(value);
  }
  if (ArrayBuffer.isView(value)) {
    const view = new Uint8Array(value.buffer, value.byteOffset, value.byteLength);
    return formatBinaryHex(view);
  }
  if (value instanceof Date) {
    return value.toISOString();
  }
  return JSON.stringify(value);
}

/**
 * Decode raw Apache Arrow IPC bytes received from Tauri Binary IPC (`tauri::ipc::Response`)
 * into column descriptors, formatted string cells, and lossless raw binary bytes for Full-Hex inspection.
 */
export function decodeArrowIpcBytes(bytes: ArrayBuffer | Uint8Array): DecodedArrowPage {
  const buffer = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
  if (buffer.byteLength === 0) {
    return { columns: [], rows: [], rowCount: 0 };
  }

  const table = tableFromIPC(buffer);
  const columns: DecodedArrowColumn[] = table.schema.fields.map((field) => ({
    name: field.name,
    typeLabel: String(field.type),
  }));

  const rowCount = table.numRows;
  const colVectors = columns.map((_, idx) => table.getChildAt(idx));
  const rows: (string | null)[][] = new Array(rowCount);
  const rawBinaryCells: Record<string, Uint8Array> = {};
  let hasBinary = false;
  let remainingBinaryBudget = MAX_RAW_BINARY_PAGE_BYTES;

  for (let r = 0; r < rowCount; r += 1) {
    const rowValues: (string | null)[] = new Array(columns.length);
    for (let c = 0; c < columns.length; c += 1) {
      const vec = colVectors[c];
      const raw = vec ? vec.get(r) : null;
      if (raw instanceof Uint8Array) {
        if (remainingBinaryBudget > 0) {
          const cap = Math.min(raw.byteLength, MAX_RAW_BINARY_CELL_BYTES, remainingBinaryBudget);
          rawBinaryCells[`${r}:${c}`] = new Uint8Array(
            raw.buffer.slice(raw.byteOffset, raw.byteOffset + cap),
          );
          remainingBinaryBudget -= cap;
          hasBinary = true;
        }
      } else if (ArrayBuffer.isView(raw)) {
        if (remainingBinaryBudget > 0) {
          const cap = Math.min(raw.byteLength, MAX_RAW_BINARY_CELL_BYTES, remainingBinaryBudget);
          rawBinaryCells[`${r}:${c}`] = new Uint8Array(
            raw.buffer.slice(raw.byteOffset, raw.byteOffset + cap),
          );
          remainingBinaryBudget -= cap;
          hasBinary = true;
        }
      }
      rowValues[c] = formatArrowCell(raw);
    }
    rows[r] = rowValues;
  }

  return hasBinary
    ? { columns, rows, rowCount, rawBinaryCells }
    : { columns, rows, rowCount };
}
