#!/usr/bin/env bash
set -euo pipefail

# Comprehensive reproducible benchmark runner for cairn (Release build).
# Covers: SQLite 1M rows, Wide 100k x 50 cols, BLOB 2k x 128 KiB, 1M-row streaming export,
# 16-tab concurrent session pressure, Schema Diff (100 tables x 15 cols), optional PostgreSQL 1M rows,
# NDJSON 100k docs, optional Valkey/Redis 100k keys SCAN + prefix tree, SQL Lexer 10k stmts,
# and frontend Arrow IPC decoding (standard, wide, and BLOB-capped).

ROOT_DIR="$(cd "$(dirname "$0")/../.." && pwd)"
TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT_DIR/target}"
RUNS="${BENCH_RUNS:-3}"
PG_HOST="${BENCH_PG_HOST:-}"
PG_PORT="${BENCH_PG_PORT:-5432}"
PG_USER="${BENCH_PG_USER:-postgres}"
PG_PASS="${BENCH_PG_PASS:-benchpass}"
PG_DB="${BENCH_PG_DB:-bench}"
VALKEY_URL="${BENCH_VALKEY_URL:-}"

cd "$ROOT_DIR"

echo "== Building release benchmark binaries =="
cargo build --release -p cairn-drivers-sql --example bench_sql_pager
cargo build --release -p cairn-drivers-nosql --example bench_kv_scan

SQL_BIN="$TARGET_DIR/release/examples/bench_sql_pager"
KV_BIN="$TARGET_DIR/release/examples/bench_kv_scan"
TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR" "$ROOT_DIR/apps/desktop/.bench_arrow_decode_tmp.mjs"' EXIT

echo "== 1. SQLite 1,000,000 rows x 8 cols =="
"$SQL_BIN" --setup-sqlite "$TMP_DIR/bench_1m.sqlite" 1000000
for i in $(seq 1 "$RUNS"); do
  if [ "$i" -eq 1 ]; then
    "$SQL_BIN" --bench-sqlite-cairn "$TMP_DIR/bench_1m.sqlite" "$TMP_DIR/page_std.arrow"
  else
    "$SQL_BIN" --bench-sqlite-cairn "$TMP_DIR/bench_1m.sqlite"
  fi
done
for _ in $(seq 1 "$RUNS"); do
  "$SQL_BIN" --bench-sqlite-naive "$TMP_DIR/bench_1m.sqlite"
done

echo "== 2. Wide Table 100,000 rows x 50 cols =="
"$SQL_BIN" --setup-wide "$TMP_DIR/bench_wide.sqlite" 100000
for i in $(seq 1 "$RUNS"); do
  if [ "$i" -eq 1 ]; then
    "$SQL_BIN" --bench-wide-cairn "$TMP_DIR/bench_wide.sqlite" "$TMP_DIR/page_wide.arrow"
  else
    "$SQL_BIN" --bench-wide-cairn "$TMP_DIR/bench_wide.sqlite"
  fi
done
for _ in $(seq 1 "$RUNS"); do
  "$SQL_BIN" --bench-wide-naive "$TMP_DIR/bench_wide.sqlite"
done

echo "== 3. BLOB Table 2,000 rows x 128 KiB (256 MiB raw binary) =="
"$SQL_BIN" --setup-blob "$TMP_DIR/bench_blob.sqlite" 2000 128
for i in $(seq 1 "$RUNS"); do
  if [ "$i" -eq 1 ]; then
    "$SQL_BIN" --bench-blob-cairn "$TMP_DIR/bench_blob.sqlite" "$TMP_DIR/page_blob.arrow"
  else
    "$SQL_BIN" --bench-blob-cairn "$TMP_DIR/bench_blob.sqlite"
  fi
done
for _ in $(seq 1 "$RUNS"); do
  "$SQL_BIN" --bench-blob-naive "$TMP_DIR/bench_blob.sqlite"
done

echo "== 4. Full 1,000,000-row Streaming Export (CSV & JSON) =="
for _ in $(seq 1 "$RUNS"); do
  "$SQL_BIN" --bench-export "$TMP_DIR/bench_1m.sqlite"
done

echo "== 5. Multi-Tab Pressure (16 live tabs x 100,000 rows = 1.6M active rows) =="
for _ in $(seq 1 "$RUNS"); do
  "$SQL_BIN" --bench-multitab "$TMP_DIR/bench_1m.sqlite" 16
done

echo "== 6. Schema Diff (100 tables x 15 cols = 1,500 cols) =="
for _ in $(seq 1 "$RUNS"); do
  "$SQL_BIN" --bench-schema-diff 100 15
done

if [ -n "$PG_HOST" ]; then
  echo "== 7. PostgreSQL 17 1,000,000 rows x 8 cols (TCP) =="
  "$SQL_BIN" --setup-postgres "$PG_HOST" "$PG_PORT" "$PG_USER" "$PG_PASS" "$PG_DB" 1000000
  for _ in $(seq 1 "$RUNS"); do
    "$SQL_BIN" --bench-postgres-cairn "$PG_HOST" "$PG_PORT" "$PG_USER" "$PG_PASS" "$PG_DB"
  done
  for _ in $(seq 1 "$RUNS"); do
    "$SQL_BIN" --bench-postgres-naive "$PG_HOST" "$PG_PORT" "$PG_USER" "$PG_PASS" "$PG_DB"
  done
fi

echo "== 8. NDJSON 100,000 nested docs =="
for _ in $(seq 1 "$RUNS"); do
  "$SQL_BIN" --bench-ndjson-cairn 100000
done
for _ in $(seq 1 "$RUNS"); do
  "$SQL_BIN" --bench-ndjson-naive 100000
done

if [ -n "$VALKEY_URL" ]; then
  echo "== 9. Valkey/Redis 100,000 keys cursor SCAN + Prefix Tree =="
  "$KV_BIN" --setup-valkey "$VALKEY_URL" 100000
  for _ in $(seq 1 "$RUNS"); do
    "$KV_BIN" --bench-valkey-scan "$VALKEY_URL" 50
  done
fi
for _ in $(seq 1 "$RUNS"); do
  "$KV_BIN" --bench-prefix-tree 10000
done

echo "== 10. SQL Lexer 10,000 statements =="
for _ in $(seq 1 "$RUNS"); do
  "$SQL_BIN" --bench-lexer 10000
done

echo "== 11. Frontend Arrow IPC Decode (Standard, Wide 50-col, BLOB 128 KiB Cap) =="
cp "$ROOT_DIR/scripts/bench/bench_arrow_decode.mjs" "$ROOT_DIR/apps/desktop/.bench_arrow_decode_tmp.mjs"
node "$ROOT_DIR/apps/desktop/.bench_arrow_decode_tmp.mjs" STD "$TMP_DIR/page_std.arrow"
node "$ROOT_DIR/apps/desktop/.bench_arrow_decode_tmp.mjs" WIDE "$TMP_DIR/page_wide.arrow"
node "$ROOT_DIR/apps/desktop/.bench_arrow_decode_tmp.mjs" BLOB "$TMP_DIR/page_blob.arrow"
