# cairn Reproducible Benchmarks

This document records **reproducible, release-mode (`--release`) measurements** of `cairn` (`v0.3.0`) across 15 backend/frontend workloads — including **10,000,000-row progressive first-page streaming** and **real Chromium 1,000,000-row continuous virtual-scroll FPS** — plus live **Windows 11 Microsoft Store (`v0.2.2.0`)** launch time and memory usage.

> **Fairness & Legal Policy**: All comparative measurements below are run **on the exact same machine and identical datasets** against open, self-contained **naive in-memory materialization baselines** (loading all rows/documents into RAM, as non-spilling database clients typically do) and **generic desktop runtime architectures**. No third-party commercial database client products are named or benchmarked here.

---

## 1. Test Environment

| Component | Details |
|---|---|
| **CPU** | AMD Ryzen 7 5700X (8 cores / 16 threads) |
| **Host RAM** | 32 GiB (WSL2 guest: 11 GiB) |
| **Desktop OS (Live Store App)** | Windows 11 x64 — `YumaMitsuyoshi.cairnDB` **`v0.2.2.0`** (compared against `v0.2.1.0` on the same machine) |
| **Core Benchmark OS** | WSL2 Linux 6.6.87 (`x86_64`), `rustc 1.100.1 --release`, `Node.js v24.22.1` |
| **Database Servers** | SQLite (bundled `rusqlite`), PostgreSQL 17 (`postgres:17-alpine`), Valkey 8 (`valkey/valkey:8-alpine`) |
| **Methodology** | Independent OS processes per run (`--release`); values report the **median** (with min–max range). Linux RSS / Peak RSS come from `/proc/self/status` (`VmRSS` / `VmHWM`); Windows memory comes from CIM `Win32_PerfFormattedData_PerfProc_Process` (`WorkingSetPrivate`, matching Windows Task Manager). |

---

## 2. Live Windows 11 Desktop App: Launch Speed & Memory (`v0.2.2.0` vs `v0.2.1.0`)

Measured directly on the installed Microsoft Store MSIX package (`YumaMitsuyoshi.cairnDB`) on Windows 11 x64:

### Launch Latency (`v0.2.2.0`, 3 launches)
- **Cold Launch (Run 1)**: Process spawn `583 ms` → **Main window visible `635 ms`**
- **Warm Launches (Runs 2–3)**: Main window visible **`457 ms`** / **`337 ms`**
- **Median time to visible window**: **`457 ms`** (~0.46 s)

### Settled Idle Memory (8s after launch, full 7-process tree)

| Metric | `v0.2.1.0` | **`v0.2.2.0`** | Delta |
|---|---:|---:|---:|
| **`cairn-desktop.exe` (Rust + Tauri) Threads** | 25 | **19** | **-6 threads (-24%)** |
| **`cairn-desktop.exe` Task Mgr `WorkingSetPrivate`** | 5.71 MiB | **5.67 MiB** | -0.04 MiB |
| **`msedgewebview2.exe` (6 OS WebView2 children) `WorkingSetPrivate`** | 92.66 MiB | **88.28 MiB** | **-4.38 MiB** |
| **Full App Total Task Mgr `WorkingSetPrivate`** | 98.38 MiB | **93.95 MiB** | **-4.43 MiB (< 95 MiB)** |
| **Full App Committed `PrivateBytes`** | 229.25 MiB | **222.09 MiB** | **-7.16 MiB** |
| **Full App Total `WorkingSet` (incl. shared OS DLLs)** | 408.43 MiB | **378.64 MiB** | **-29.79 MiB (-7.3%)** |

---

## 3. Large-Result & Stress Benchmarks: `cairn` vs. Naive In-Memory Baselines

### 3.1 Relational & Document Spill Benchmarks (3-run median, `--release`)

| Workload | `cairn` Time | `cairn` Peak RSS (`VmHWM`) | Naive In-Memory Time | Naive Peak RSS | RAM Savings |
|---|---:|---:|---:|---:|---:|
| **PostgreSQL 17 (TCP, 1,000,000 rows × 8 cols)** | **1,774.1 ms** (1,599–1,843) | **12.34 MiB** (spill: 9.43 MiB) | 2,382.2 ms | **847.38 MiB** | **-98.5% (~69× less)** |
| **SQLite (96.2 MiB DB, 1,000,000 rows × 8 cols)** | **788.3 ms** (776–792) | **18.22 MiB** (spill: 13.78 MiB) | 950.4 ms | **449.75 MiB** | **-95.9% (~25× less)** |
| **Wide Table (SQLite, 100,000 rows × 50 cols = 5M cells)** | **394.6 ms** (382–431) | **41.13 MiB** (25.9–41.1) | 538.7 ms | **277.88 MiB** | **-85.2% (~6.8× less)** |
| **NDJSON (100,000 nested JSON docs, 14.9 MiB)** | **41.7 ms** (40.5–43.0) | **4.00 MiB** (3.88–4.00) | 188.7 ms | **188.00 MiB** | **-97.9% (~47× less)** |
| **BLOB Heavy (2,000 rows × 128 KiB = 250 MiB raw binary)** | **430.8 ms** (420–484) | **80.54 MiB** (spill: **31.41 MiB**) | 214.9 ms | **263.50 MiB** | **-69.4% total / -88.1% during spill** |

*BLOB Byte-Budget Optimization*: All streaming SQL drivers (`sqlite`, `postgres`, `mysql`, `duckdb`) flush Arrow `RecordBatch`es at `4,096` rows **or** `8 MiB` payload (`STREAM_BATCH_MAX_BYTES`), whichever comes first, with exact `BinaryBuilder`/`StringBuilder` pre-sizing. On a 250 MiB raw BLOB table, this cuts spill peak RSS from `508.6 MiB` down to **`31.41 MiB`** (`-93.8%`), overall peak RSS (including materializing a 25 MiB 200-row IPC page) from `532.6 MiB` down to **`80.54 MiB`** (`-84.9%`, 3.3× lower than naive in-memory), and Page 0 slicing from `207 ms` down to **`57.5 ms`** (3.6× faster). On the frontend side, `cairn`'s `64 KiB/cell` & `4 MiB/page` BLOB cap further limits retained JS binary memory to **`4.00 MiB`** instead of `25.00 MiB` per page (`-84%`).

### 3.2 Random Paging, Multi-Tab Pressure, Streaming Export & Workbench Operations

| Workload | Measured Result (3-run median) | Peak RSS (`VmHWM`) | Notes |
|---|---:|---:|---|
| **1M-row Random Page Seek (PostgreSQL, 200 rows/page)** | **p50 0.077 ms** / p95 0.340 ms | 12.34 MiB | 100 random seeks across 5,000 pages |
| **1M-row Random Page Seek (SQLite, 200 rows/page)** | **p50 0.080 ms** / p95 0.372 ms | 18.22 MiB | Page 0: `0.625 ms`, Row 500k: `0.506 ms`, Last: `0.095 ms` |
| **50-col Wide Random Page Seek (200 rows/page)** | **p50 0.388 ms** / p95 1.691 ms | 41.13 MiB | 134 KiB Arrow IPC slice per page |
| **100k-doc NDJSON Random Page Seek (100 docs/page)** | **p50 0.009 ms** / p95 0.011 ms | 4.00 MiB | O(1) offset-index seek |
| **16 Simultaneous Open Tabs (16 × 100k = 1.6M active rows)** | All 16 handles open + paged | **15.00 MiB** (14.74–16.68) | `all_unlinked=true` on drop (0 leaked temp files) |
| **1,000,000-row Streaming CSV Export (`93.56 MiB`)** | **406.5 ms** (**230.1 MiB/s**) | **18.24 MiB** | O(1)-RAM streaming (`csv_formula_guard: true`) |
| **1,000,000-row Streaming JSON Export (`179.93 MiB`)** | **240.2 ms** (**749.1 MiB/s**) | **18.24 MiB** | O(1)-RAM streaming |
| **Valkey 8 `SCAN` (100k keys, 50 pages / 10,560 keys)** | **31.1 ms** (**p50 0.606 ms/page**) | **4.38 MiB** | Zero `KEYS *` usage |
| **Valkey Prefix Tree Build (`10,000` hierarchical keys)** | **5.495 ms** | — | `:` delimiter grouping |
| **Schema Diff (`100` tables × `15` cols = 1,500 cols)** | **0.662 ms** | — | Full PostgreSQL migration DDL generation (45 diffs) |
| **SQL Lexer + Safety Classifier (`10,000` stmts / `854 KiB`)** | **9.43 ms** (**86.3 MiB/s**) | — | Full read/write/DDL/transaction classification |

### 3.3 Progressive First-Page Streaming (1,000,000 & 10,000,000 Rows, 3-run median, `--release`)

`cairn v0.3.0` introduces multi-segment progressive Apache Arrow IPC streaming (`ProgressiveArrowHandle`) for SQLite and PostgreSQL. Queries within `<= 16,384` rows / `8 MiB` / `50 ms` complete synchronously with zero streaming UI overhead; larger or slower queries finalize Segment 0 immediately so Page 0 renders in milliseconds while remaining segments (`65,536` rows / `32 MiB` / `250 ms` cadence) stream into immutable `0600` spill files in the background with bounded RAM and full cancellation support:

| Workload | TTFR (Page 0 Ready) | Full Background Spill | Speedup to First Page | Mid / Tail Seek (200 rows) | Peak RSS (`VmHWM`) | Leaked Spill Files |
|---|---:|---:|---:|---:|---:|---:|
| **SQLite 1,000,000 rows (`orders`, 96.2 MiB DB)** | **17.31 ms** (16.6–19.1) | **727.0 ms** (716–796) | **42× faster** | Tail: **0.156 ms** | **14.13 MiB** (14.0–14.1) | **0** |
| **SQLite 10,000,000 rows (10M-row recursive CTE)** | **12.83 ms** (12.5–13.6) | **6,515.8 ms** (6,168–6,750) | **508× faster** | Mid 5M: **0.497 ms** / Tail: **0.060 ms** | **9.61 MiB** (9.5–9.7) | **0** |
| **PostgreSQL 17 1,000,000 rows (TCP, `bench_orders`)** | **28.04 ms** (27.6–30.1) | **1,376.8 ms** (1,374–1,382) | **49× faster** | Tail: **0.200 ms** | **12.69 MiB** (12.6–12.8) | **0** |
| **PostgreSQL 17 10,000,000 rows (TCP, `generate_series`)** | **669.80 ms** (608–674)* | **8,820.0 ms** (8,503–9,252) | **13× faster** | Tail: **0.277 ms** | **10.84 MiB** (10.4–12.6) | **0** |

*\*Note*: PostgreSQL's set-returning function `generate_series(1, 10000000)` materializes its server-side tuplestore (~600–650 ms) before emitting row 1; against a regular heap table (`bench_orders`), Page 0 arrives in **28.0 ms**. Even across **10,000,000 rows**, client peak RSS stays at **`9.6–10.8 MiB`**.

### 3.4 Frontend Arrow IPC Page Decode & Real Chromium 1,000,000-Row Continuous-Scroll FPS

#### Arrow IPC Page Decode (`apache-arrow`, 200 rows/page)

| Page Shape | Arrow IPC Size | Decode p50 | Decode p95 | Retained Binary (`rawBinaryCells`) | Uncapped Binary |
|---|---:|---:|---:|---:|---:|
| **Standard (200 rows × 8 cols)** | `24 KiB` | **0.385 ms** | 1.005 ms | `0.00 MiB` | `0.00 MiB` |
| **Wide (200 rows × 50 cols)** | `128 KiB` | **1.430 ms** | 2.751 ms | `0.00 MiB` | `0.00 MiB` |
| **BLOB-Heavy (200 rows × 128 KiB)** | `25.01 MiB` | **0.822 ms** | 4.555 ms | **`4.00 MiB`** (**-84%**) | `25.00 MiB` |

#### Real Chromium Continuous Virtual-Scroll FPS (`VirtualResultGrid`, 1,000,000 rows, `1440×900`, 3-run median)

Measured against the production `apps/desktop/dist` bundle inside real headless Chromium (`scripts/bench/bench_grid_fps.py`, Chrome DevTools Protocol `requestAnimationFrame` + `Performance.getMetrics`) serving real `24.5 KiB` 200-row Apache Arrow IPC stream buffers across `1,000,000` virtual rows (`33,554,432 px` scroll height):

| Scroll Pattern (1,000,000 virtual rows) | Avg FPS | Frame Time p50 / p95 / p99 | Dropped Frames (>33.3 ms) | Live Arrow IPC Fetches | Rendered DOM Grid Rows | Chromium JS Heap Used |
|---|---:|---:|---:|---:|---:|---:|
| **Smooth Continuous Scroll** (`239` rAF frames, `+680 px/frame`) | **60.0 FPS** (`60.0` all 3 runs) | **16.7 / 16.7 / 16.8 ms** (max `16.8 ms`) | **0 / 239** | `24` | **39** | **22.49 MiB** (base `11.75 MiB`) |
| **Full-Range 1M-Row Scrub** (`119` rAF frames, row `1` → `1,000,000`) | **59.5 FPS** (`58.5–60.0`) | **16.7 / 16.8 / 16.8 ms** (max `16.8–33.3 ms`) | **0 / 119** | `261` | **40** | **28.07 MiB** (27.1–32.6 MiB) |

---

## 4. Package Footprint & Generic Architecture Context

| Artifact (`v0.2.0` / Store `0.2.2.0`) | Size |
|---|---:|
| Windows x64 NSIS Installer (`cairn-windows-x64-setup.exe`) | **13.9 MiB** |
| Windows x64 Microsoft Store MSIX (`0.2.2.0`, incl. Cloud Spanner sidecar) | **20.0 MiB** |
| macOS Apple Silicon DMG (`cairn-macos-arm64.dmg`) | **18.2 MiB** |
| Linux Debian/Ubuntu `.deb` (`cairn-linux-x64.deb`) | **20.2 MiB** |

| Architectural Dimension | Native Rust + OS WebView (`cairn`) | Bundled Chromium (Electron-class) | JVM-Based Desktop Runtime |
|---|---|---|---|
| **UI Runtime** | Shared OS WebView (WebView2 / WKWebView / WebKitGTK) | Private Chromium + Node.js bundled per app | Embedded/external JVM + UI toolkit |
| **Installer Size** | ~14–20 MiB | Commonly 80–200+ MiB | Commonly 100–250+ MiB |
| **Cold Launch to Window** | ~0.34–0.64 s (measured on Windows 11) | Typically 1.5–4+ s | Typically 3–10+ s (JVM warmup + plugin init) |
| **Settled Idle Private Memory** | ~94 MiB total (~5.7 MiB Rust + ~88 MiB WebView2) | Typically 200–450+ MiB | Typically 350–800+ MiB |
| **1M-Row Query Backend RAM** | ~12–18 MiB (Arrow IPC `0600` disk spill + 1-batch LRU) | Often spikes hundreds of MiB–GiB without disk spill | Bounded only by fetch-size / JVM heap (`-Xmx`) |

---

## 5. How to Reproduce

```bash
# Core suite (SQLite 1M, Wide 50-col, BLOB 256 MiB, 1M CSV/JSON export, 16-tab pressure, Schema Diff, NDJSON, Lexer, JS Arrow decode):
bash scripts/bench/run_benchmarks.sh

# Full suite including live PostgreSQL 17 (1M rows) and Valkey 8 (100k keys):
docker run -d --rm --name bench-pg -p 55432:5432 -e POSTGRES_PASSWORD=benchpass -e POSTGRES_DB=bench postgres:17-alpine
docker run -d --rm --name bench-vk -p 56379:6379 valkey/valkey:8-alpine
BENCH_PG_HOST=127.0.0.1 BENCH_PG_PORT=55432 BENCH_VALKEY_URL=redis://127.0.0.1:56379 \
  bash scripts/bench/run_benchmarks.sh
docker stop bench-pg bench-vk
# Progressive 10M-row TTFR & real Chromium 1M-row continuous-scroll FPS:
cargo run --release -p cairn-drivers-sql --example bench_sql_pager -- --bench-sqlite-progressive-cte 10000000
python3 scripts/bench/bench_grid_fps.py apps/desktop/dist /tmp/page0_1m.arrow 1000000
```
