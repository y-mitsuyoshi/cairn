import { useState } from "react";

import type { KvTreeNode, KvValueEntry } from "../../ipc/client";
import type { PendingKvConfirmation } from "../../store/sessionStore";

export type { KvTreeNode };
export type KvInspectedValue = KvValueEntry;

export interface KeyValueBrowserProps {
  tree: KvTreeNode[];
  nextCursor: number;
  pattern?: string | undefined;
  delimiter: string;
  selectedValue: KvInspectedValue | null;
  cliOutput: string[];
  connected?: boolean | undefined;
  isLoading?: boolean | undefined;
  errorMessage?: string | null | undefined;
  pendingConfirmation?: PendingKvConfirmation | null | undefined;
  onPatternChange?: ((pattern: string) => void) | undefined;
  onDelimiterChange: (delimiter: string) => void;
  onScanNext: (cursor: number) => void;
  onSelectKey: (key: string) => void;
  onRunCommand: (parts: string[]) => void;
  onConfirmCommand?: (() => void) | undefined;
  onDismissConfirmation?: (() => void) | undefined;
}

function formatPayloadDisplay(payloadJson: string): string {
  const trimmed = payloadJson.trim();
  if (!trimmed) {
    return "";
  }
  try {
    return JSON.stringify(JSON.parse(trimmed), null, 2);
  } catch {
    return payloadJson;
  }
}

function TreeBranch({
  node,
  depth,
  onSelectKey,
}: {
  node: KvTreeNode;
  depth: number;
  onSelectKey: (key: string) => void;
}) {
  const [expanded, setExpanded] = useState(depth < 2);
  const hasChildren = node.children.length > 0;

  return (
    <li>
      <button
        type="button"
        onClick={() => {
          if (node.is_leaf_key) {
            onSelectKey(node.full_prefix);
          }
          if (hasChildren) {
            setExpanded((prev) => !prev);
          }
        }}
        style={{ paddingLeft: `${depth * 12 + 8}px` }}
        className="flex w-full items-center justify-between py-1 pr-2 text-left font-mono text-xs text-slate-200 hover:bg-slate-800/80"
      >
        <span className="truncate">
          {hasChildren ? (expanded ? "▾ " : "▸ ") : "• "}
          {node.segment}
        </span>
        {hasChildren ? (
          <span className="rounded bg-slate-800 px-1 text-[10px] text-slate-400">
            {node.key_count}
          </span>
        ) : null}
      </button>
      {hasChildren && expanded ? (
        <ul>
          {node.children.map((child) => (
            <TreeBranch
              key={child.full_prefix}
              node={child}
              depth={depth + 1}
              onSelectKey={onSelectKey}
            />
          ))}
        </ul>
      ) : null}
    </li>
  );
}

export function KeyValueBrowser({
  tree,
  nextCursor,
  pattern = "",
  delimiter,
  selectedValue,
  cliOutput,
  connected = true,
  isLoading = false,
  errorMessage = null,
  pendingConfirmation = null,
  onPatternChange,
  onDelimiterChange,
  onScanNext,
  onSelectKey,
  onRunCommand,
  onConfirmCommand,
  onDismissConfirmation,
}: KeyValueBrowserProps) {
  const [cliInput, setCliInput] = useState("");
  const [history, setHistory] = useState<string[]>([]);
  const [historyIdx, setHistoryIdx] = useState(-1);

  const submitCli = () => {
    const trimmed = cliInput.trim();
    if (!trimmed) {
      return;
    }
    const parts = trimmed.split(/\s+/);
    setHistory((prev) => [trimmed, ...prev.slice(0, 49)]);
    setHistoryIdx(-1);
    setCliInput("");
    onRunCommand(parts);
  };

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-slate-800 bg-slate-900/60 px-3 py-1.5 text-xs">
        <div className="flex flex-wrap items-center gap-2">
          <span className="font-semibold text-emerald-300">Redis / Valkey SCAN Browser</span>
          <label className="flex items-center gap-1 text-slate-400">
            <span>Pattern:</span>
            <input
              type="text"
              aria-label="SCAN pattern"
              value={pattern}
              onChange={(e) => onPatternChange?.(e.target.value)}
              placeholder="*"
              className="w-32 rounded border border-slate-700 bg-slate-950 px-1.5 py-0.5 font-mono text-slate-100"
            />
          </label>
          <label className="flex items-center gap-1 text-slate-400">
            <span>Delimiter:</span>
            <input
              type="text"
              aria-label="Key delimiter"
              value={delimiter}
              onChange={(e) => onDelimiterChange(e.target.value)}
              className="w-10 rounded border border-slate-700 bg-slate-950 px-1.5 py-0.5 font-mono text-slate-100"
            />
          </label>
        </div>
        <div className="flex items-center gap-1.5">
          <button
            type="button"
            disabled={!connected || isLoading}
            onClick={() => onScanNext(0)}
            className="rounded border border-slate-700 bg-slate-950 px-2 py-0.5 font-mono text-slate-300 hover:bg-slate-800 disabled:opacity-40"
          >
            Reset
          </button>
          <button
            type="button"
            disabled={!connected || isLoading}
            onClick={() => onScanNext(nextCursor)}
            className="rounded border border-emerald-600/60 bg-emerald-950/60 px-2.5 py-0.5 font-mono text-emerald-200 hover:bg-emerald-900/60 disabled:opacity-40"
          >
            {isLoading ? "Scanning..." : `SCAN cursor=${nextCursor}`}
          </button>
        </div>
      </div>

      {errorMessage ? (
        <div className="border-b border-red-500/40 bg-red-950/40 px-4 py-2 font-mono text-xs text-red-200">
          {errorMessage}
        </div>
      ) : null}

      {pendingConfirmation ? (
        <div className="flex items-center justify-between gap-3 border-b border-amber-500/50 bg-amber-950/40 px-4 py-2 text-xs text-amber-200">
          <span>
            {pendingConfirmation.reason} ({pendingConfirmation.command.join(" ")})
          </span>
          <div className="flex shrink-0 items-center gap-2">
            <button
              type="button"
              onClick={() => onDismissConfirmation?.()}
              className="rounded border border-slate-600 px-2.5 py-1 text-slate-200 hover:bg-slate-800"
            >
              Cancel
            </button>
            <button
              type="button"
              onClick={() => onConfirmCommand?.()}
              className="rounded bg-amber-600 px-2.5 py-1 font-semibold text-white hover:bg-amber-500"
            >
              Confirm &amp; Execute
            </button>
          </div>
        </div>
      ) : null}

      <div className="flex min-h-0 flex-1">
        <div className="w-72 shrink-0 overflow-auto border-r border-slate-800 py-1">
          {!connected ? (
            <p className="p-3 text-xs text-slate-500">
              Connect to Redis or Valkey to browse keys via cursor SCAN.
            </p>
          ) : tree.length === 0 ? (
            <p className="p-3 text-xs text-slate-500">
              Click SCAN to browse keys safely without blocking production.
            </p>
          ) : (
            <ul>
              {tree.map((node) => (
                <TreeBranch
                  key={node.full_prefix}
                  node={node}
                  depth={0}
                  onSelectKey={onSelectKey}
                />
              ))}
            </ul>
          )}
        </div>

        <div className="flex min-w-0 flex-1 flex-col">
          <div className="min-h-0 flex-1 overflow-auto p-3 font-mono text-xs">
            {selectedValue ? (
              <div className="space-y-2">
                <div className="flex items-center gap-2 text-slate-300">
                  <span className="font-semibold text-emerald-300">{selectedValue.key}</span>
                  <span className="rounded bg-slate-800 px-1.5 py-0.5 uppercase text-[10px]">
                    {selectedValue.value_type}
                  </span>
                  <span className="text-slate-400">
                    TTL:{" "}
                    {selectedValue.ttl_seconds === null
                      ? "persistent"
                      : `${selectedValue.ttl_seconds}s`}
                  </span>
                </div>
                <pre className="rounded border border-slate-800 bg-slate-950 p-3 text-slate-200">
                  {formatPayloadDisplay(selectedValue.payload_json)}
                </pre>
              </div>
            ) : (
              <p className="text-slate-500">Select a key from the SCAN prefix tree to inspect.</p>
            )}
          </div>

          <div className="border-t border-slate-800 bg-slate-950 p-2 font-mono text-xs">
            <div className="mb-1.5 max-h-24 space-y-0.5 overflow-auto text-[11px] text-slate-400">
              {cliOutput.map((line, idx) => (
                <div key={idx}>{line}</div>
              ))}
            </div>
            <div className="flex items-center gap-2">
              <span className="text-emerald-400">&gt;</span>
              <input
                type="text"
                aria-label="Redis CLI command"
                value={cliInput}
                disabled={!connected}
                onChange={(e) => setCliInput(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter") {
                    submitCli();
                  } else if (e.key === "ArrowUp" && history.length > 0) {
                    const nextIdx = Math.min(historyIdx + 1, history.length - 1);
                    setHistoryIdx(nextIdx);
                    setCliInput(history[nextIdx] ?? "");
                  } else if (e.key === "ArrowDown") {
                    const nextIdx = historyIdx - 1;
                    setHistoryIdx(nextIdx);
                    setCliInput(nextIdx < 0 ? "" : (history[nextIdx] ?? ""));
                  }
                }}
                placeholder="Enter Redis/Valkey command (guarded by PreExecutionPolicy)..."
                className="flex-1 bg-transparent text-slate-100 placeholder:text-slate-600 focus:outline-none disabled:opacity-40"
              />
              <button
                type="button"
                disabled={!connected || !cliInput.trim()}
                onClick={submitCli}
                className="rounded border border-slate-700 bg-slate-900 px-2 py-0.5 text-[11px] text-slate-200 hover:bg-slate-800 disabled:opacity-40"
              >
                Run
              </button>
            </div>
          </div>
        </div>
      </div>
    </div>
  );
}
