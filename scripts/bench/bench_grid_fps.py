#!/usr/bin/env python3
"""
Zero-dependency real-Chromium continuous-scroll FPS & DOM/Heap benchmark for cairn's
VirtualResultGrid backed by 1,000,000 virtual rows and real Apache Arrow IPC streams.

Drives Chromium directly via Chrome DevTools Protocol (CDP) using only Python 3 stdlib.

Usage:
    python3 scripts/bench/bench_grid_fps.py <dist_dir> <arrow_page_path> [total_rows]
"""

import base64
import functools
import glob
import hashlib
import http.server
import json
import os
import shutil
import socket
import socketserver
import struct
import subprocess
import sys
import tempfile
import threading
import time
import urllib.request
from pathlib import Path


class QuietHandler(http.server.SimpleHTTPRequestHandler):
    def log_message(self, format, *args):  # noqa: A002
        pass


def start_static_server(dist_dir: Path):
    handler = functools.partial(QuietHandler, directory=str(dist_dir))
    httpd = socketserver.TCPServer(("127.0.0.1", 0), handler)
    port = httpd.server_address[1]
    thread = threading.Thread(target=httpd.serve_forever, daemon=True)
    thread.start()
    return httpd, port


def find_chromium():
    env_bin = os.environ.get("CHROME_BIN")
    if env_bin and os.path.isfile(env_bin):
        return env_bin
    for pat in (
        "/ms-playwright/chromium-*/chrome-linux64/chrome",
        "/ms-playwright/chromium-*/chrome-linux/chrome",
        "/ms-playwright/chromium_headless_shell-*/chrome-linux/headless_shell",
    ):
        matches = sorted(glob.glob(pat))
        if matches:
            return matches[-1]
    for name in ("google-chrome", "chromium", "chromium-browser", "msedge"):
        found = shutil.which(name)
        if found:
            return found
    raise RuntimeError("No Chromium/Chrome executable found (set CHROME_BIN)")


class SimpleCdpClient:
    """Minimal RFC 6455 WebSocket + CDP JSON-RPC client using Python 3 stdlib only."""

    def __init__(self, ws_url: str):
        assert ws_url.startswith("ws://")
        rest = ws_url[len("ws://") :]
        host_port, path = rest.split("/", 1)
        path = "/" + path
        host, port_s = host_port.split(":")
        self.sock = socket.create_connection((host, int(port_s)), timeout=30)
        key = base64.b64encode(os.urandom(16)).decode("ascii")
        req = (
            f"GET {path} HTTP/1.1\r\n"
            f"Host: {host_port}\r\n"
            "Upgrade: websocket\r\n"
            "Connection: Upgrade\r\n"
            f"Sec-WebSocket-Key: {key}\r\n"
            "Sec-WebSocket-Version: 13\r\n\r\n"
        )
        self.sock.sendall(req.encode("ascii"))
        buf = b""
        while b"\r\n\r\n" not in buf:
            chunk = self.sock.recv(4096)
            if not chunk:
                raise RuntimeError("WebSocket handshake closed")
            buf += chunk
        header_end = buf.index(b"\r\n\r\n") + 4
        header_text = buf[:header_end].decode("ascii", errors="replace")
        if "101 " not in header_text.splitlines()[0]:
            raise RuntimeError(f"WebSocket upgrade failed: {header_text}")
        self._buf = bytearray(buf[header_end:])
        self._next_id = 1

    def _recv_exact(self, n: int) -> bytes:
        while len(self._buf) < n:
            chunk = self.sock.recv(max(4096, n - len(self._buf)))
            if not chunk:
                raise RuntimeError("WebSocket connection closed")
            self._buf.extend(chunk)
        out = bytes(self._buf[:n])
        del self._buf[:n]
        return out

    def _send_text(self, text: str):
        payload = text.encode("utf-8")
        mask = os.urandom(4)
        header = bytearray([0x81])  # FIN + text frame
        length = len(payload)
        if length < 126:
            header.append(0x80 | length)
        elif length < 65536:
            header.append(0x80 | 126)
            header.extend(struct.pack("!H", length))
        else:
            header.append(0x80 | 127)
            header.extend(struct.pack("!Q", length))
        header.extend(mask)
        masked = bytes(b ^ mask[i & 3] for i, b in enumerate(payload))
        self.sock.sendall(bytes(header) + masked)

    def _recv_message(self) -> str:
        fragments = []
        while True:
            b1, b2 = self._recv_exact(2)
            fin = (b1 & 0x80) != 0
            opcode = b1 & 0x0F
            masked = (b2 & 0x80) != 0
            length = b2 & 0x7F
            if length == 126:
                (length,) = struct.unpack("!H", self._recv_exact(2))
            elif length == 127:
                (length,) = struct.unpack("!Q", self._recv_exact(8))
            mask_key = self._recv_exact(4) if masked else b""
            data = self._recv_exact(length)
            if masked:
                data = bytes(b ^ mask_key[i & 3] for i, b in enumerate(data))
            if opcode == 0x8:
                raise RuntimeError("WebSocket closed by browser")
            if opcode == 0x9:  # ping -> pong
                continue
            if opcode in (0x1, 0x0):
                fragments.append(data)
                if fin:
                    return b"".join(fragments).decode("utf-8")

    def call(self, method: str, params=None):
        req_id = self._next_id
        self._next_id += 1
        msg = {"id": req_id, "method": method}
        if params is not None:
            msg["params"] = params
        self._send_text(json.dumps(msg))
        while True:
            raw = self._recv_message()
            obj = json.loads(raw)
            if obj.get("id") == req_id:
                if "error" in obj:
                    raise RuntimeError(f"CDP {method} error: {obj['error']}")
                return obj.get("result", {})

    def eval(self, expression: str, await_promise: bool = True):
        res = self.call(
            "Runtime.evaluate",
            {
                "expression": expression,
                "returnByValue": True,
                "awaitPromise": await_promise,
            },
        )
        if "exceptionDetails" in res:
            raise RuntimeError(f"JS exception: {res['exceptionDetails']}")
        return res.get("result", {}).get("value")

    def close(self):
        try:
            self.sock.close()
        except Exception:
            pass


def percentile(sorted_vals, pct):
    if not sorted_vals:
        return 0.0
    idx = min(len(sorted_vals) - 1, int(round((pct / 100.0) * (len(sorted_vals) - 1))))
    return sorted_vals[idx]


def summarize_frames(deltas):
    clean = [d for d in deltas[1:] if d > 0]
    if not clean:
        return {}
    s = sorted(clean)
    avg_ms = sum(clean) / len(clean)
    avg_fps = 1000.0 / avg_ms if avg_ms > 0 else 0.0
    under_16_7 = sum(1 for d in clean if d <= 16.75)
    under_33_3 = sum(1 for d in clean if d <= 33.4)
    return {
        "frames": len(clean),
        "avg_fps": round(avg_fps, 2),
        "avg_ms": round(avg_ms, 2),
        "p50_ms": round(percentile(s, 50), 2),
        "p95_ms": round(percentile(s, 95), 2),
        "p99_ms": round(percentile(s, 99), 2),
        "max_ms": round(s[-1], 2),
        "pct_60fps": round(100.0 * under_16_7 / len(clean), 1),
        "pct_30fps": round(100.0 * under_33_3 / len(clean), 1),
        "dropped_over_33ms": len(clean) - under_33_3,
    }


def main():
    if len(sys.argv) < 3:
        print(
            "Usage: bench_grid_fps.py <dist_dir> <arrow_page_path> [total_rows]",
            file=sys.stderr,
        )
        sys.exit(2)

    dist_dir = Path(sys.argv[1]).resolve()
    arrow_page_path = Path(sys.argv[2]).resolve()
    total_rows = int(sys.argv[3]) if len(sys.argv) > 3 else 1_000_000

    arrow_bytes = arrow_page_path.read_bytes()
    arrow_b64 = base64.b64encode(arrow_bytes).decode("ascii")

    httpd, port = start_static_server(dist_dir)
    url = f"http://127.0.0.1:{port}/index.html"
    chrome_bin = find_chromium()
    user_data_dir = tempfile.mkdtemp(prefix="cairn-cdp-")

    # Find free debug port
    s_tmp = socket.socket()
    s_tmp.bind(("127.0.0.1", 0))
    debug_port = s_tmp.getsockname()[1]
    s_tmp.close()

    init_script = f"""
    (() => {{
      const rawBin = atob("{arrow_b64}");
      const arrowBuf = new Uint8Array(rawBin.length);
      for (let i = 0; i < rawBin.length; i++) arrowBuf[i] = rawBin.charCodeAt(i);
      window.__CAIRN_BENCH_IPC_FETCHES__ = 0;
      const TOTAL_ROWS = {total_rows};
      const COLS = [
        {{ name: "id", data_type: "Int64", nullable: false }},
        {{ name: "customer_id", data_type: "Int64", nullable: false }},
        {{ name: "status", data_type: "Utf8", nullable: false }},
        {{ name: "region", data_type: "Utf8", nullable: false }},
        {{ name: "amount", data_type: "Float64", nullable: false }},
        {{ name: "discount", data_type: "Float64", nullable: false }},
        {{ name: "created_at", data_type: "Utf8", nullable: false }},
        {{ name: "notes", data_type: "Utf8", nullable: false }},
      ];
      const SCHEMA = {{
        namespaces: [
          {{
            name: "main",
            tables: [
              {{
                name: "orders",
                kind: "table",
                columns: COLS.map((c, idx) => ({{
                  name: c.name,
                  data_type: c.data_type,
                  nullable: c.nullable,
                  is_primary_key: idx === 0,
                  default_expr: null,
                }})),
                indexes: [],
                foreign_keys: [],
              }},
            ],
          }},
        ],
      }};
      const CONN = {{
        connectionId: "bench-conn-1",
        engine: "sqlite",
        paradigm: "relational",
        environment: "development",
        readOnly: true,
        health: {{ ok: true, latency_ms: 1, server_version: "SQLite 3", detail: "read-only" }},
      }};
      window.__TAURI_INTERNALS__ = {{
        metadata: {{ currentWindow: {{ label: "main" }}, currentWebview: {{ label: "main" }} }},
        transformCallback: (cb) => {{
          const id = Math.floor(Math.random() * 1e9);
          window["_" + id] = cb;
          return id;
        }},
        invoke: async (cmd, args) => {{
          switch (cmd) {{
            case "get_app_settings":
              return {{
                air_gapped: true,
                update_channel: "stable",
                auto_check_updates: false,
                skipped_update_version: null,
                locale: "en",
                ui_zoom_percent: 100,
              }};
            case "get_effective_security_policy":
              return {{
                airGapped: true,
                updaterEnabled: false,
                requireSignedVersion: true,
                enforceReadOnlyProduction: false,
                forbidInvalidTlsCerts: false,
                telemetryEnabled: false,
                managedByEnterprisePolicy: false,
              }};
            case "list_profiles":
            case "list_query_history":
            case "list_saved_queries":
            case "list_saved_query_folders":
            case "list_known_hosts":
            case "list_databases":
              return [];
            case "get_sqlite_path_hints":
              return {{ dataDir: "/tmp", scratchDbPath: "/tmp/s.db", demoDbPath: "/tmp/d.db" }};
            case "get_ai_config":
              return {{ enabled: false, provider: "openai", model: "", baseUrl: "", hasApiKey: false, shareSchemaOnly: true, maxTokens: 1024, timeoutMs: 30000 }};
            case "get_mcp_status":
              return {{ enabled: false, readOnly: true, running: false, activeConnections: 0 }};
            case "connect_demo_sqlite":
              return {{
                connection: CONN,
                schema: SCHEMA,
                starterSql: "SELECT * FROM orders",
                seededQueryCount: 1,
                demoPath: "/tmp/demo.sqlite",
              }};
            case "introspect_schema":
            case "get_cached_schema":
              return SCHEMA;
            case "execute_sql":
              return {{
                requestId: "bench-req-1",
                result: {{
                  session_id: "bench-sess-1m",
                  columns: COLS,
                  total_rows: TOTAL_ROWS,
                  rows_affected: null,
                  elapsed_ms: 8,
                  is_result_set: true,
                  is_streaming: false,
                  stream_error: null,
                }},
                results: [
                  {{
                    statementIndex: 0,
                    sqlPreview: "SELECT * FROM orders",
                    resultId: "bench-sess-1m",
                    columns: COLS,
                    totalRows: TOTAL_ROWS,
                    rowsAffected: null,
                    elapsedMs: 8,
                    isResultSet: true,
                    isStreaming: false,
                    streamError: null,
                  }},
                ],
              }};
            case "fetch_arrow_page":
              window.__CAIRN_BENCH_IPC_FETCHES__ += 1;
              return arrowBuf.buffer.slice(0);
            case "close_result_session":
            case "cancel_query":
            case "set_ui_zoom":
              return null;
            default:
              return null;
          }}
        }},
      }};
    }})();
    """

    proc = subprocess.Popen(
        [
            chrome_bin,
            "--headless=new",
            "--no-sandbox",
            "--disable-dev-shm-usage",
            "--disable-gpu-sandbox",
            "--window-size=1440,900",
            f"--remote-debugging-port={debug_port}",
            f"--user-data-dir={user_data_dir}",
            "about:blank",
        ],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )

    cdp = None
    try:
        # Wait for DevTools JSON endpoint
        ws_url = None
        for _ in range(60):
            try:
                with urllib.request.urlopen(f"http://127.0.0.1:{debug_port}/json/list", timeout=1) as resp:
                    targets = json.loads(resp.read().decode("utf-8"))
                    pages = [t for t in targets if t.get("type") == "page" and "webSocketDebuggerUrl" in t]
                    if pages:
                        ws_url = pages[0]["webSocketDebuggerUrl"]
                        break
            except Exception:
                time.sleep(0.1)
        if not ws_url:
            raise RuntimeError("Timed out waiting for Chromium CDP endpoint")

        cdp = SimpleCdpClient(ws_url)
        cdp.call("Page.enable")
        cdp.call("Runtime.enable")
        cdp.call("Performance.enable")
        cdp.call(
            "Emulation.setDeviceMetricsOverride",
            {"width": 1440, "height": 900, "deviceScaleFactor": 1, "mobile": False},
        )
        cdp.call("Page.addScriptToEvaluateOnNewDocument", {"source": init_script})
        cdp.call("Page.navigate", {"url": url})

        # Wait for Welcome screen Launch Demo button, then click it
        clicked = False
        for _ in range(100):
            found = cdp.eval(
                """(() => {
                  const btns = Array.from(document.querySelectorAll('button'));
                  const target = btns.find(b => /Launch Interactive Demo|Launch Demo|デモ/i.test(b.textContent || ''));
                  if (target) { target.click(); return true; }
                  return false;
                })()""",
                await_promise=False,
            )
            if found:
                clicked = True
                break
            time.sleep(0.1)
        if not clicked:
            raise RuntimeError("Could not find Launch Demo button on Welcome screen")

        # Wait for VirtualResultGrid to mount and load Page 0
        grid_ready = False
        for _ in range(100):
            ready = cdp.eval(
                """(() => {
                  const g = document.querySelector('[role="grid"][aria-label="Query results grid"]');
                  return Boolean(g && g.scrollHeight > 1000000 && g.querySelectorAll('[role="row"]').length > 5);
                })()""",
                await_promise=False,
            )
            if ready:
                grid_ready = True
                break
            time.sleep(0.1)
        if not grid_ready:
            raise RuntimeError("Timed out waiting for 1,000,000-row VirtualResultGrid")
        time.sleep(0.3)

        def get_metrics():
            m = {item["name"]: item["value"] for item in cdp.call("Performance.getMetrics")["metrics"]}
            return {
                "js_heap_used_mib": round(m.get("JSHeapUsedSize", 0) / (1024 * 1024), 2),
                "js_heap_total_mib": round(m.get("JSHeapTotalSize", 0) / (1024 * 1024), 2),
                "dom_nodes": int(m.get("Nodes", 0)),
            }

        metrics_before = get_metrics()

        # Benchmark A: Smooth continuous scroll (240 rAF frames, +680 px/frame = ~4,800 rows across 24 Arrow IPC pages)
        smooth_res = cdp.eval(
            """new Promise((resolve) => {
              const grid = document.querySelector('[role="grid"][aria-label="Query results grid"]');
              const startFetches = window.__CAIRN_BENCH_IPC_FETCHES__ || 0;
              const maxScroll = Math.max(1, grid.scrollHeight - grid.clientHeight);
              const deltas = [];
              let last = performance.now();
              let frame = 0;
              const TOTAL_FRAMES = 240;
              grid.scrollTop = 0;
              function step(now) {
                deltas.push(now - last);
                last = now;
                frame += 1;
                grid.scrollTop = Math.min(maxScroll, frame * 680);
                if (frame < TOTAL_FRAMES) {
                  requestAnimationFrame(step);
                } else {
                  resolve({
                    deltas,
                    scrollHeight: grid.scrollHeight,
                    finalScrollTop: grid.scrollTop,
                    ipcFetches: (window.__CAIRN_BENCH_IPC_FETCHES__ || 0) - startFetches,
                    renderedRows: grid.querySelectorAll('[role="row"]').length,
                  });
                }
              }
              requestAnimationFrame(step);
            })"""
        )
        time.sleep(0.15)
        metrics_after_smooth = get_metrics()

        # Benchmark B: High-speed full-range 1,000,000-row scrub (120 rAF frames across full 34M px height)
        scrub_res = cdp.eval(
            """new Promise((resolve) => {
              const grid = document.querySelector('[role="grid"][aria-label="Query results grid"]');
              const startFetches = window.__CAIRN_BENCH_IPC_FETCHES__ || 0;
              const maxScroll = Math.max(1, grid.scrollHeight - grid.clientHeight);
              const deltas = [];
              let last = performance.now();
              let frame = 0;
              const TOTAL_FRAMES = 120;
              function step(now) {
                deltas.push(now - last);
                last = now;
                frame += 1;
                grid.scrollTop = Math.floor((frame / TOTAL_FRAMES) * maxScroll);
                if (frame < TOTAL_FRAMES) {
                  requestAnimationFrame(step);
                } else {
                  resolve({
                    deltas,
                    scrollHeight: grid.scrollHeight,
                    finalScrollTop: grid.scrollTop,
                    ipcFetches: (window.__CAIRN_BENCH_IPC_FETCHES__ || 0) - startFetches,
                    renderedRows: grid.querySelectorAll('[role="row"]').length,
                  });
                }
              }
              requestAnimationFrame(step);
            })"""
        )
        time.sleep(0.15)
        metrics_after_scrub = get_metrics()

        out = {
            "total_rows": total_rows,
            "arrow_page_bytes": len(arrow_bytes),
            "metrics_before": metrics_before,
            "smooth_scroll": {
                **summarize_frames(smooth_res["deltas"]),
                "scroll_height_px": smooth_res["scrollHeight"],
                "ipc_fetches": smooth_res["ipcFetches"],
                "rendered_dom_rows": smooth_res["renderedRows"],
            },
            "metrics_after_smooth": metrics_after_smooth,
            "full_range_scrub": {
                **summarize_frames(scrub_res["deltas"]),
                "scroll_height_px": scrub_res["scrollHeight"],
                "ipc_fetches": scrub_res["ipcFetches"],
                "rendered_dom_rows": scrub_res["renderedRows"],
            },
            "metrics_after_scrub": metrics_after_scrub,
        }
        print("GRID_FPS_BENCH=" + json.dumps(out))
    finally:
        if cdp is not None:
            cdp.close()
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except Exception:
            proc.kill()
        httpd.shutdown()
        shutil.rmtree(user_data_dir, ignore_errors=True)


if __name__ == "__main__":
    main()
