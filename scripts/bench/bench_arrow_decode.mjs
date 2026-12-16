import fs from "node:fs";
import { performance } from "node:perf_hooks";
import { tableFromIPC } from "apache-arrow";

const MAX_RAW_BINARY_CELL_BYTES = 64 * 1024;
const MAX_RAW_BINARY_PAGE_BYTES = 4 * 1024 * 1024;

const label = process.argv[2] || "PAGE";
const arrowPath = process.argv[3];
if (!arrowPath) {
  console.error("Usage: node bench_arrow_decode.mjs <label> <path-to-arrow-ipc-page>");
  process.exit(1);
}

const bytes = new Uint8Array(fs.readFileSync(arrowPath));

function decodeCairnPage(buffer, enforceCap) {
  const table = tableFromIPC(buffer);
  const columns = table.schema.fields.map((field) => ({
    name: field.name,
    typeLabel: String(field.type),
  }));
  const rowCount = table.numRows;
  const colVectors = columns.map((_, idx) => table.getChildAt(idx));
  const rows = new Array(rowCount);
  const rawBinaryCells = {};
  let retainedBinaryBytes = 0;
  let remainingBinaryBudget = MAX_RAW_BINARY_PAGE_BYTES;

  for (let r = 0; r < rowCount; r += 1) {
    const rowValues = new Array(columns.length);
    for (let c = 0; c < columns.length; c += 1) {
      const raw = colVectors[c] ? colVectors[c].get(r) : null;
      if (raw instanceof Uint8Array) {
        if (enforceCap) {
          if (remainingBinaryBudget > 0) {
            const cap = Math.min(raw.byteLength, MAX_RAW_BINARY_CELL_BYTES, remainingBinaryBudget);
            rawBinaryCells[`${r}:${c}`] = new Uint8Array(
              raw.buffer.slice(raw.byteOffset, raw.byteOffset + cap)
            );
            remainingBinaryBudget -= cap;
            retainedBinaryBytes += cap;
          }
        } else {
          rawBinaryCells[`${r}:${c}`] = new Uint8Array(
            raw.buffer.slice(raw.byteOffset, raw.byteOffset + raw.byteLength)
          );
          retainedBinaryBytes += raw.byteLength;
        }
        rowValues[c] = `0x... (${raw.byteLength} B)`;
      } else if (raw === null || raw === undefined) {
        rowValues[c] = null;
      } else if (typeof raw === "bigint") {
        rowValues[c] = raw.toString();
      } else if (typeof raw === "string") {
        rowValues[c] = raw;
      } else {
        rowValues[c] = String(raw);
      }
    }
    rows[r] = rowValues;
  }
  return { columns, rows, rowCount, retainedBinaryBytes };
}

const iters = bytes.byteLength > 2 * 1024 * 1024 ? 20 : 100;
for (let i = 0; i < 5; i += 1) {
  decodeCairnPage(bytes, true);
}

const samplesCapped = [];
let lastCapped = null;
for (let i = 0; i < iters; i += 1) {
  const t0 = performance.now();
  lastCapped = decodeCairnPage(bytes, true);
  samplesCapped.push(performance.now() - t0);
}
samplesCapped.sort((a, b) => a - b);
const p50 = samplesCapped[Math.floor(samplesCapped.length * 0.5)];
const p95 = samplesCapped[Math.floor(samplesCapped.length * 0.95)];

const uncapped = decodeCairnPage(bytes, false);

console.log(
  `ARROW_JS_DECODE_${label} ipc_mib=${(bytes.byteLength / (1024 * 1024)).toFixed(3)} rows=${lastCapped.rowCount} cols=${lastCapped.columns.length} p50_ms=${p50.toFixed(3)} p95_ms=${p95.toFixed(3)} retained_blob_mib=${(lastCapped.retainedBinaryBytes / (1024 * 1024)).toFixed(2)} uncapped_blob_mib=${(uncapped.retainedBinaryBytes / (1024 * 1024)).toFixed(2)}`
);
