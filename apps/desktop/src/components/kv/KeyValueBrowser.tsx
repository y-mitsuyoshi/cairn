import { useEffect, useMemo, useRef, useState } from "react";

import type {
  EnvironmentTag,
  KvKeySummary,
  KvTreeNode,
  KvValueEntry,
  KvValueType,
} from "../../ipc/tauriClient";
import type { PendingKvConfirmation } from "../../store/sessionStore";
import { useToastStore } from "../../store/toastStore";
import { matchKvCommandHints, parseCliCommandArgs } from "../../utils/cliUtils";

export type { KvTreeNode };
export type KvInspectedValue = KvValueEntry;

export interface KeyValueBrowserProps {
  tree: KvTreeNode[];
  keyMetadata?: Record<string, KvKeySummary> | undefined;
  nextCursor: number;
  nextCursorToken?: string | null | undefined;
  scanComplete?: boolean | undefined;
  scanAppend?: boolean | undefined;
  pattern?: string | undefined;
  delimiter: string;
  selectedValue: KvInspectedValue | null;
  cliOutput: string[];
  connected?: boolean | undefined;
  readOnly?: boolean | undefined;
  environment?: EnvironmentTag | undefined;
  isLoading?: boolean | undefined;
  errorMessage?: string | null | undefined;
  pendingConfirmation?: PendingKvConfirmation | null | undefined;
  onPatternChange?: ((pattern: string) => void) | undefined;
  onDelimiterChange: (delimiter: string) => void;
  onScanAppendChange?: ((append: boolean) => void) | undefined;
  onScanNext: (cursor: number, cursorToken?: string | null) => void;
  onSelectKey: (key: string) => void;
  onRunCommand: (parts: string[]) => void;
  onClearCliOutput?: (() => void) | undefined;
  onConfirmCommand?: (() => void) | undefined;
  onDismissConfirmation?: (() => void) | undefined;
  onSetValue?:
    | ((
        key: string,
        valueType: KvValueType,
        valueJson: string,
        ttlSeconds: number | null,
        confirmedDangerous?: boolean,
      ) => Promise<boolean> | void)
    | undefined;
  onUpdateTtl?:
    | ((
        key: string,
        ttlSeconds: number | null,
        confirmedDangerous?: boolean,
      ) => Promise<boolean> | void)
    | undefined;
  onDeleteKeys?:
    | ((keys: string[], confirmedDangerous?: boolean) => Promise<boolean> | void)
    | undefined;
  onClearError?: (() => void) | undefined;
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

interface HashRow {
  field: string;
  value: string;
}

interface ZSetRow {
  member: string;
  score: string;
}

function parseHashRows(payloadJson: string): HashRow[] {
  try {
    const parsed: unknown = JSON.parse(payloadJson);
    if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
      return Object.entries(parsed as Record<string, unknown>).map(([field, value]) => ({
        field,
        value: typeof value === "string" ? value : JSON.stringify(value),
      }));
    }
  } catch {
    // Fallback empty
  }
  return [];
}

function parseStringArray(payloadJson: string): string[] {
  try {
    const parsed: unknown = JSON.parse(payloadJson);
    if (Array.isArray(parsed)) {
      return parsed.map((v) => (typeof v === "string" ? v : JSON.stringify(v)));
    }
  } catch {
    // Fallback empty
  }
  return [];
}

function parseZSetRows(payloadJson: string): ZSetRow[] {
  try {
    const parsed: unknown = JSON.parse(payloadJson);
    if (Array.isArray(parsed)) {
      return parsed.map((item) => {
        if (item && typeof item === "object" && !Array.isArray(item)) {
          const rec = item as Record<string, unknown>;
          return {
            member: String(rec["member"] ?? ""),
            score: String(rec["score"] ?? "0"),
          };
        }
        return { member: String(item), score: "0" };
      });
    }
  } catch {
    // Fallback empty
  }
  return [];
}

function TreeBranch({
  node,
  depth,
  selectedKey,
  keyMetadata,
  onSelectKey,
}: {
  node: KvTreeNode;
  depth: number;
  selectedKey: string | null;
  keyMetadata: Record<string, KvKeySummary>;
  onSelectKey: (key: string) => void;
}) {
  const [expanded, setExpanded] = useState(depth < 2);
  const hasChildren = node.children.length > 0;
  const isSelected = node.is_leaf_key && selectedKey === node.full_prefix;
  const meta = node.is_leaf_key ? keyMetadata[node.full_prefix] : undefined;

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
        className={`flex w-full items-center justify-between gap-1 py-1 pr-2 text-left font-mono text-xs ${
          isSelected
            ? "bg-emerald-600/20 font-semibold text-emerald-900 dark:bg-emerald-600/25 dark:text-emerald-200"
            : "text-slate-700 hover:bg-slate-200/70 dark:text-slate-200 dark:hover:bg-slate-800/80"
        }`}
      >
        <span className="truncate">
          {hasChildren ? (expanded ? "▾ " : "▸ ") : "• "}
          {node.segment}
        </span>
        <span className="flex shrink-0 items-center gap-1">
          {meta?.value_type ? (
            <span className="rounded bg-sky-500/15 px-1 text-[9px] uppercase text-sky-700 dark:text-sky-300">
              {meta.value_type}
            </span>
          ) : null}
          {meta?.ttl_seconds !== null && meta?.ttl_seconds !== undefined ? (
            <span className="text-[9px] text-amber-700 dark:text-amber-300">
              {meta.ttl_seconds}s
            </span>
          ) : null}
          {hasChildren ? (
            <span className="rounded bg-slate-200 px-1 text-[10px] text-slate-600 dark:bg-slate-800 dark:text-slate-400">
              {node.key_count}
            </span>
          ) : null}
        </span>
      </button>
      {hasChildren && expanded ? (
        <ul>
          {node.children.map((child) => (
            <TreeBranch
              key={child.full_prefix}
              node={child}
              depth={depth + 1}
              selectedKey={selectedKey}
              keyMetadata={keyMetadata}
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
  keyMetadata = {},
  nextCursor,
  nextCursorToken = null,
  scanComplete = false,
  scanAppend = false,
  pattern = "",
  delimiter,
  selectedValue,
  cliOutput,
  connected = true,
  readOnly = false,
  environment = "development",
  isLoading = false,
  errorMessage = null,
  pendingConfirmation = null,
  onPatternChange,
  onDelimiterChange,
  onScanAppendChange,
  onScanNext,
  onSelectKey,
  onRunCommand,
  onClearCliOutput,
  onConfirmCommand,
  onDismissConfirmation,
  onSetValue,
  onUpdateTtl,
  onDeleteKeys,
  onClearError,
}: KeyValueBrowserProps) {
  const [cliInput, setCliInput] = useState("");
  const [history, setHistory] = useState<string[]>([]);
  const [historyIdx, setHistoryIdx] = useState(-1);

  // Value editor state synced to selectedValue
  const [editing, setEditing] = useState(false);
  const [stringDraft, setStringDraft] = useState("");
  const [hashRows, setHashRows] = useState<HashRow[]>([]);
  const [listItems, setListItems] = useState<string[]>([]);
  const [zsetRows, setZsetRows] = useState<ZSetRow[]>([]);
  const [zsetError, setZsetError] = useState<string | null>(null);
  const [ackTruncatedOverwrite, setAckTruncatedOverwrite] = useState(false);
  const [ttlDraft, setTtlDraft] = useState("");
  const [ttlDirty, setTtlDirty] = useState(false);
  const [confirmDeleteKey, setConfirmDeleteKey] = useState(false);

  // New key creation state
  const [newKeyOpen, setNewKeyOpen] = useState(false);
  const [newKeyName, setNewKeyName] = useState("");
  const [newKeyType, setNewKeyType] = useState<KvValueType>("string");
  const [newKeyValue, setNewKeyValue] = useState("");
  const [newKeyTtl, setNewKeyTtl] = useState("");

  const newKeyDialogRef = useRef<HTMLDivElement | null>(null);
  const isProd = environment === "production";
  const cliHints = useMemo(() => matchKvCommandHints(cliInput), [cliInput]);

  useEffect(() => {
    setEditing(false);
    setConfirmDeleteKey(false);
    setZsetError(null);
    setAckTruncatedOverwrite(false);
    setTtlDirty(false);
    if (!selectedValue) {
      setTtlDraft("");
      return;
    }
    setTtlDraft(selectedValue.ttl_seconds === null ? "" : String(selectedValue.ttl_seconds));
    if (selectedValue.value_type === "hash") {
      setHashRows(parseHashRows(selectedValue.payload_json));
    } else if (selectedValue.value_type === "list" || selectedValue.value_type === "set") {
      setListItems(parseStringArray(selectedValue.payload_json));
    } else if (selectedValue.value_type === "z_set") {
      setZsetRows(parseZSetRows(selectedValue.payload_json));
    } else {
      setStringDraft(formatPayloadDisplay(selectedValue.payload_json));
    }
  }, [selectedValue]);

  const submitCli = () => {
    const trimmed = cliInput.trim();
    if (!trimmed) {
      return;
    }
    const parts = parseCliCommandArgs(trimmed);
    if (parts.length === 0) {
      return;
    }
    setHistory((prev) => [trimmed, ...prev.slice(0, 49)]);
    setHistoryIdx(-1);
    setCliInput("");
    onRunCommand(parts);
  };

  const copyText = (text: string, label: string) => {
    if (typeof navigator !== "undefined" && navigator.clipboard?.writeText) {
      void navigator.clipboard.writeText(text).catch(() => undefined);
    }
    useToastStore.getState().pushToast(`Copied ${label}`, "info", 2000);
  };

  const saveEditedValue = async () => {
    if (!selectedValue || !onSetValue) return;
    if (selectedValue.truncated && !ackTruncatedOverwrite) {
      setZsetError("Acknowledge partial overwrite before saving a truncated collection.");
      return;
    }
    setZsetError(null);
    let payload = stringDraft;
    if (selectedValue.value_type === "hash") {
      const obj: Record<string, string> = {};
      for (const row of hashRows) {
        if (row.field.trim()) {
          obj[row.field] = row.value;
        }
      }
      payload = JSON.stringify(obj);
    } else if (selectedValue.value_type === "list" || selectedValue.value_type === "set") {
      payload = JSON.stringify(listItems);
    } else if (selectedValue.value_type === "z_set") {
      const parsedMembers: Array<{ member: string; score: number }> = [];
      for (const row of zsetRows) {
        if (row.member.length === 0) continue;
        const trimmedScore = row.score.trim();
        const scoreNum = Number(trimmedScore);
        if (trimmedScore === "" || !Number.isFinite(scoreNum)) {
          setZsetError(`Invalid ZSet score "${row.score}" for member "${row.member}".`);
          return;
        }
        parsedMembers.push({ member: row.member, score: scoreNum });
      }
      payload = JSON.stringify(parsedMembers);
    }

    // Preserve existing TTL unless user explicitly modified the TTL draft
    let ttlValue: number | null = selectedValue.ttl_seconds;
    if (ttlDirty) {
      const parsedTtl = ttlDraft.trim() ? Number.parseInt(ttlDraft.trim(), 10) : null;
      ttlValue =
        parsedTtl !== null && Number.isFinite(parsedTtl) && parsedTtl > 0 ? parsedTtl : null;
    }

    // P0 fix: always pass confirmedDangerous = false initially so PreExecutionPolicy runs.
    const ok = await onSetValue(
      selectedValue.key,
      selectedValue.value_type,
      payload,
      ttlValue,
      false,
    );
    if (ok !== false) {
      setEditing(false);
    }
  };

  const submitNewKey = async () => {
    if (!onSetValue || !newKeyName.trim()) return;
    const parsedTtl = newKeyTtl.trim() ? Number.parseInt(newKeyTtl.trim(), 10) : null;
    const ttlValue =
      parsedTtl !== null && Number.isFinite(parsedTtl) && parsedTtl > 0 ? parsedTtl : null;
    let valueJson = newKeyValue;
    if (newKeyType === "string") {
      valueJson = newKeyValue;
    } else if (!newKeyValue.trim()) {
      valueJson = newKeyType === "hash" ? "{}" : "[]";
    }
    // P0 fix: always pass confirmedDangerous = false initially so PreExecutionPolicy runs.
    const ok = await onSetValue(newKeyName.trim(), newKeyType, valueJson, ttlValue, false);
    if (ok !== false) {
      setNewKeyOpen(false);
      setNewKeyName("");
      setNewKeyValue("");
      setNewKeyTtl("");
    }
  };

  const scanCursorLabel = nextCursorToken ? nextCursorToken : String(nextCursor);
  const displayedItemCount = useMemo(() => {
    if (!selectedValue) return 0;
    if (selectedValue.value_type === "hash") return hashRows.length;
    if (selectedValue.value_type === "list" || selectedValue.value_type === "set") {
      return listItems.length;
    }
    if (selectedValue.value_type === "z_set") return zsetRows.length;
    return 0;
  }, [selectedValue, hashRows.length, listItems.length, zsetRows.length]);

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      {/* Top SCAN Controls */}
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-slate-200 bg-slate-100/80 px-3 py-1.5 text-xs dark:border-slate-800 dark:bg-slate-900/60">
        <div className="flex flex-wrap items-center gap-2">
          <span className="font-semibold text-emerald-700 dark:text-emerald-300">
            Redis / Valkey SCAN Browser
          </span>
          <label className="flex items-center gap-1 text-slate-600 dark:text-slate-400">
            <span>Pattern:</span>
            <input
              type="text"
              aria-label="SCAN pattern"
              value={pattern}
              onChange={(e) => onPatternChange?.(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && connected && !isLoading) {
                  onScanNext(0, null);
                }
              }}
              placeholder="*"
              className="w-32 rounded border border-slate-300 bg-white px-1.5 py-0.5 font-mono text-slate-900 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-100"
            />
          </label>
          <label className="flex items-center gap-1 text-slate-600 dark:text-slate-400">
            <span>Delimiter:</span>
            <input
              type="text"
              aria-label="Key delimiter"
              value={delimiter}
              onChange={(e) => onDelimiterChange(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && connected && !isLoading) {
                  onScanNext(0, null);
                }
              }}
              className="w-10 rounded border border-slate-300 bg-white px-1.5 py-0.5 font-mono text-slate-900 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-100"
            />
          </label>
          {onScanAppendChange ? (
            <label className="flex cursor-pointer items-center gap-1 text-slate-600 dark:text-slate-400">
              <input
                type="checkbox"
                aria-label="Append SCAN batches"
                checked={scanAppend}
                onChange={(e) => onScanAppendChange(e.target.checked)}
                className="h-3 w-3 accent-emerald-500"
              />
              <span>Append</span>
            </label>
          ) : null}
          {scanComplete && tree.length > 0 ? (
            <span className="rounded bg-emerald-500/15 px-1.5 py-0.5 text-[10px] font-medium text-emerald-700 dark:text-emerald-300">
              Scan Complete
            </span>
          ) : null}
        </div>
        <div className="flex items-center gap-1.5">
          {!readOnly && onSetValue ? (
            <button
              type="button"
              disabled={!connected}
              onClick={() => setNewKeyOpen(true)}
              className="rounded border border-emerald-600/50 bg-emerald-50 px-2 py-0.5 font-medium text-emerald-700 hover:bg-emerald-100 disabled:opacity-40 dark:bg-emerald-950/60 dark:text-emerald-200"
            >
              + New Key
            </button>
          ) : null}
          <button
            type="button"
            disabled={!connected || isLoading}
            onClick={() => onScanNext(0, null)}
            className="rounded border border-slate-300 bg-white px-2 py-0.5 font-mono text-slate-700 hover:bg-slate-200 disabled:opacity-40 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-300 dark:hover:bg-slate-800"
          >
            Reset
          </button>
          <button
            type="button"
            disabled={!connected || isLoading}
            onClick={() => onScanNext(nextCursor, nextCursorToken)}
            className="rounded border border-emerald-600/60 bg-emerald-50 px-2.5 py-0.5 font-mono text-emerald-800 hover:bg-emerald-100 disabled:opacity-40 dark:bg-emerald-950/60 dark:text-emerald-200 dark:hover:bg-emerald-900/60"
          >
            {isLoading ? "Scanning..." : `SCAN cursor=${scanCursorLabel}`}
          </button>
        </div>
      </div>

      {errorMessage ? (
        <div className="flex items-center justify-between gap-2 border-b border-red-500/40 bg-red-50 px-4 py-2 font-mono text-xs text-red-800 dark:bg-red-950/40 dark:text-red-200">
          <span className="break-all">{errorMessage}</span>
          {onClearError ? (
            <button
              type="button"
              aria-label="Dismiss error"
              onClick={onClearError}
              className="shrink-0 rounded px-1.5 py-0.5 hover:bg-red-500/20"
            >
              ✕
            </button>
          ) : null}
        </div>
      ) : null}

      {pendingConfirmation ? (
        <div className="flex items-center justify-between gap-3 border-b border-amber-500/50 bg-amber-50 px-4 py-2 text-xs text-amber-900 dark:bg-amber-950/40 dark:text-amber-200">
          <span>
            {pendingConfirmation.reason} ({pendingConfirmation.command.join(" ")})
          </span>
          <div className="flex shrink-0 items-center gap-2">
            <button
              type="button"
              onClick={() => onDismissConfirmation?.()}
              className="rounded border border-slate-400 px-2.5 py-1 text-slate-700 hover:bg-slate-200 dark:border-slate-600 dark:text-slate-200 dark:hover:bg-slate-800"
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
        {/* Prefix Tree Sidebar */}
        <div className="w-72 shrink-0 overflow-auto border-r border-slate-200 py-1 dark:border-slate-800">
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
                  selectedKey={selectedValue?.key ?? null}
                  keyMetadata={keyMetadata}
                  onSelectKey={onSelectKey}
                />
              ))}
            </ul>
          )}
        </div>

        {/* Value Inspector / Editor + Interactive CLI */}
        <div className="flex min-w-0 flex-1 flex-col">
          <div className="min-h-0 flex-1 overflow-auto p-3 font-mono text-xs">
            {selectedValue ? (
              <div className="space-y-2.5">
                <div className="flex flex-wrap items-center justify-between gap-2 text-slate-700 dark:text-slate-300">
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="font-semibold text-emerald-700 dark:text-emerald-300">
                      {selectedValue.key}
                    </span>
                    <span className="rounded bg-slate-200 px-1.5 py-0.5 text-[10px] uppercase dark:bg-slate-800">
                      {selectedValue.value_type}
                    </span>
                    <span className="text-slate-500 dark:text-slate-400">
                      TTL:{" "}
                      {selectedValue.ttl_seconds === null
                        ? "persistent"
                        : `${selectedValue.ttl_seconds}s`}
                    </span>
                    {selectedValue.truncated ? (
                      <span className="rounded border border-amber-500/50 bg-amber-500/15 px-1.5 py-0.5 text-[10px] font-semibold text-amber-800 dark:text-amber-300">
                        Truncated ({displayedItemCount} of{" "}
                        {selectedValue.total_count?.toLocaleString() ?? "?"} items)
                      </span>
                    ) : null}
                  </div>

                  <div className="flex flex-wrap items-center gap-1.5">
                    <button
                      type="button"
                      onClick={() => copyText(selectedValue.key, "key name")}
                      className="rounded border border-slate-300 px-1.5 py-0.5 text-[10px] text-slate-700 hover:bg-slate-200 dark:border-slate-700 dark:text-slate-300 dark:hover:bg-slate-800"
                    >
                      Copy Key
                    </button>
                    <button
                      type="button"
                      onClick={() =>
                        copyText(formatPayloadDisplay(selectedValue.payload_json), "key value")
                      }
                      className="rounded border border-slate-300 px-1.5 py-0.5 text-[10px] text-slate-700 hover:bg-slate-200 dark:border-slate-700 dark:text-slate-300 dark:hover:bg-slate-800"
                    >
                      Copy Value
                    </button>
                    {!readOnly && onSetValue && selectedValue.value_type !== "stream" ? (
                      <button
                        type="button"
                        onClick={() => setEditing((prev) => !prev)}
                        className="rounded border border-amber-500/50 px-2 py-0.5 text-[10px] font-medium text-amber-700 hover:bg-amber-500/15 dark:text-amber-300"
                      >
                        {editing ? "Cancel Edit" : "Edit Value"}
                      </button>
                    ) : null}
                    {!readOnly && onDeleteKeys ? (
                      confirmDeleteKey ? (
                        <div className="flex items-center gap-1">
                          <button
                            type="button"
                            onClick={() => {
                              setConfirmDeleteKey(false);
                              // P0 fix: pass confirmedDangerous = false initially so PreExecutionPolicy runs.
                              void onDeleteKeys([selectedValue.key], false);
                            }}
                            className="rounded bg-red-600 px-2 py-0.5 text-[10px] font-semibold text-white hover:bg-red-500"
                          >
                            {isProd ? "Confirm Prod Delete" : "Confirm Delete"}
                          </button>
                          <button
                            type="button"
                            onClick={() => setConfirmDeleteKey(false)}
                            className="rounded px-1.5 py-0.5 text-[10px] text-slate-500 hover:text-slate-800 dark:hover:text-slate-200"
                          >
                            Cancel
                          </button>
                        </div>
                      ) : (
                        <button
                          type="button"
                          onClick={() => setConfirmDeleteKey(true)}
                          className="rounded border border-red-500/40 px-2 py-0.5 text-[10px] text-red-600 hover:bg-red-500/15 dark:text-red-300"
                        >
                          Delete Key
                        </button>
                      )
                    ) : null}
                  </div>
                </div>

                {/* Inline TTL Editor */}
                {!readOnly && onUpdateTtl ? (
                  <div className="flex flex-wrap items-center gap-1.5 rounded border border-slate-200 bg-slate-50 px-2.5 py-1.5 text-[11px] dark:border-slate-800 dark:bg-slate-900/50">
                    <span className="text-slate-500">TTL (secs):</span>
                    <input
                      type="number"
                      aria-label="Key TTL seconds"
                      min={1}
                      value={ttlDraft}
                      onChange={(e) => {
                        setTtlDraft(e.target.value);
                        setTtlDirty(true);
                      }}
                      placeholder="persistent"
                      className="w-28 rounded border border-slate-300 bg-white px-2 py-0.5 text-slate-900 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-100"
                    />
                    <button
                      type="button"
                      disabled={!ttlDraft.trim()}
                      onClick={() => {
                        const secs = Number.parseInt(ttlDraft.trim(), 10);
                        if (Number.isFinite(secs) && secs > 0) {
                          void onUpdateTtl(selectedValue.key, secs, false);
                        }
                      }}
                      className="rounded border border-emerald-600/50 px-2 py-0.5 text-emerald-700 hover:bg-emerald-500/15 disabled:opacity-40 dark:text-emerald-300"
                    >
                      Set TTL
                    </button>
                    <button
                      type="button"
                      onClick={() => void onUpdateTtl(selectedValue.key, null, false)}
                      className="rounded border border-slate-300 px-2 py-0.5 text-slate-700 hover:bg-slate-200 dark:border-slate-700 dark:text-slate-300 dark:hover:bg-slate-800"
                    >
                      Persist
                    </button>
                  </div>
                ) : null}

                {/* Structured Editor vs Read-Only Display */}
                {editing ? (
                  <div className="space-y-2 rounded border border-amber-500/40 bg-amber-50/40 p-3 dark:bg-slate-900/70">
                    {selectedValue.truncated ? (
                      <div className="rounded border border-amber-500/50 bg-amber-100/70 p-2 text-[11px] text-amber-900 dark:bg-amber-950/50 dark:text-amber-200">
                        <p className="font-semibold">
                          Warning: This collection is truncated ({displayedItemCount} of{" "}
                          {selectedValue.total_count?.toLocaleString() ?? "many"} items loaded).
                          Saving here overwrites the entire key with only the loaded items.
                        </p>
                        <label className="mt-1 flex cursor-pointer items-center gap-1.5">
                          <input
                            type="checkbox"
                            checked={ackTruncatedOverwrite}
                            onChange={(e) => setAckTruncatedOverwrite(e.target.checked)}
                            className="h-3.5 w-3.5 accent-amber-600"
                          />
                          <span>I understand and want to overwrite this truncated key</span>
                        </label>
                      </div>
                    ) : null}

                    {selectedValue.value_type === "hash" ? (
                      <div className="space-y-1.5">
                        {hashRows.map((row, idx) => (
                          <div key={idx} className="flex gap-1.5">
                            <input
                              type="text"
                              value={row.field}
                              placeholder="field"
                              onChange={(e) =>
                                setHashRows((prev) =>
                                  prev.map((r, i) =>
                                    i === idx ? { ...r, field: e.target.value } : r,
                                  ),
                                )
                              }
                              className="w-40 rounded border border-slate-300 bg-white px-2 py-1 text-slate-900 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-100"
                            />
                            <input
                              type="text"
                              value={row.value}
                              placeholder="value"
                              onChange={(e) =>
                                setHashRows((prev) =>
                                  prev.map((r, i) =>
                                    i === idx ? { ...r, value: e.target.value } : r,
                                  ),
                                )
                              }
                              className="flex-1 rounded border border-slate-300 bg-white px-2 py-1 text-slate-900 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-100"
                            />
                            <button
                              type="button"
                              onClick={() =>
                                setHashRows((prev) => prev.filter((_, i) => i !== idx))
                              }
                              className="rounded px-2 text-red-500 hover:bg-red-500/15"
                            >
                              ✕
                            </button>
                          </div>
                        ))}
                        <button
                          type="button"
                          onClick={() =>
                            setHashRows((prev) => [...prev, { field: "", value: "" }])
                          }
                          className="rounded border border-slate-300 px-2 py-0.5 text-[11px] text-slate-700 hover:bg-slate-200 dark:border-slate-700 dark:text-slate-300 dark:hover:bg-slate-800"
                        >
                          + Add Field
                        </button>
                      </div>
                    ) : selectedValue.value_type === "list" ||
                      selectedValue.value_type === "set" ? (
                      <div className="space-y-1.5">
                        {listItems.map((item, idx) => (
                          <div key={idx} className="flex gap-1.5">
                            <input
                              type="text"
                              value={item}
                              onChange={(e) =>
                                setListItems((prev) =>
                                  prev.map((v, i) => (i === idx ? e.target.value : v)),
                                )
                              }
                              className="flex-1 rounded border border-slate-300 bg-white px-2 py-1 text-slate-900 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-100"
                            />
                            <button
                              type="button"
                              onClick={() =>
                                setListItems((prev) => prev.filter((_, i) => i !== idx))
                              }
                              className="rounded px-2 text-red-500 hover:bg-red-500/15"
                            >
                              ✕
                            </button>
                          </div>
                        ))}
                        <button
                          type="button"
                          onClick={() => setListItems((prev) => [...prev, ""])}
                          className="rounded border border-slate-300 px-2 py-0.5 text-[11px] text-slate-700 hover:bg-slate-200 dark:border-slate-700 dark:text-slate-300 dark:hover:bg-slate-800"
                        >
                          + Add {selectedValue.value_type === "list" ? "Element" : "Member"}
                        </button>
                      </div>
                    ) : selectedValue.value_type === "z_set" ? (
                      <div className="space-y-1.5">
                        {zsetRows.map((row, idx) => (
                          <div key={idx} className="flex gap-1.5">
                            <input
                              type="text"
                              aria-label={`ZSet member ${idx + 1}`}
                              value={row.member}
                              placeholder="member"
                              onChange={(e) =>
                                setZsetRows((prev) =>
                                  prev.map((r, i) =>
                                    i === idx ? { ...r, member: e.target.value } : r,
                                  ),
                                )
                              }
                              className="flex-1 rounded border border-slate-300 bg-white px-2 py-1 text-slate-900 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-100"
                            />
                            <input
                              type="text"
                              aria-label={`ZSet score ${idx + 1}`}
                              value={row.score}
                              placeholder="score"
                              onChange={(e) => {
                                setZsetError(null);
                                setZsetRows((prev) =>
                                  prev.map((r, i) =>
                                    i === idx ? { ...r, score: e.target.value } : r,
                                  ),
                                );
                              }}
                              className="w-28 rounded border border-slate-300 bg-white px-2 py-1 text-slate-900 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-100"
                            />
                            <button
                              type="button"
                              onClick={() =>
                                setZsetRows((prev) => prev.filter((_, i) => i !== idx))
                              }
                              className="rounded px-2 text-red-500 hover:bg-red-500/15"
                            >
                              ✕
                            </button>
                          </div>
                        ))}
                        <button
                          type="button"
                          onClick={() =>
                            setZsetRows((prev) => [...prev, { member: "", score: "0" }])
                          }
                          className="rounded border border-slate-300 px-2 py-0.5 text-[11px] text-slate-700 hover:bg-slate-200 dark:border-slate-700 dark:text-slate-300 dark:hover:bg-slate-800"
                        >
                          + Add Scored Member
                        </button>
                      </div>
                    ) : (
                      <textarea
                        aria-label="Edit String Value"
                        rows={8}
                        value={stringDraft}
                        onChange={(e) => setStringDraft(e.target.value)}
                        className="w-full rounded border border-slate-300 bg-white p-2 text-slate-900 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-100"
                      />
                    )}

                    {zsetError ? (
                      <p className="font-mono text-[11px] text-red-600 dark:text-red-400">
                        {zsetError}
                      </p>
                    ) : null}

                    <div className="flex justify-end gap-2">
                      <button
                        type="button"
                        onClick={() => {
                          setEditing(false);
                          setZsetError(null);
                        }}
                        className="rounded border border-slate-300 px-2.5 py-1 text-slate-700 hover:bg-slate-200 dark:border-slate-700 dark:text-slate-300 dark:hover:bg-slate-800"
                      >
                        Cancel
                      </button>
                      <button
                        type="button"
                        disabled={Boolean(selectedValue.truncated && !ackTruncatedOverwrite)}
                        onClick={() => void saveEditedValue()}
                        className="rounded bg-emerald-600 px-3 py-1 font-semibold text-white hover:bg-emerald-500 disabled:opacity-40"
                      >
                        Save Value
                      </button>
                    </div>
                  </div>
                ) : (
                  <pre className="overflow-auto whitespace-pre-wrap break-all rounded border border-slate-200 bg-slate-50 p-3 text-slate-800 dark:border-slate-800 dark:bg-slate-950 dark:text-slate-200">
                    {formatPayloadDisplay(selectedValue.payload_json)}
                  </pre>
                )}
              </div>
            ) : (
              <p className="text-slate-500">Select a key from the SCAN prefix tree to inspect.</p>
            )}
          </div>

          {/* Interactive CLI with Quoted Arg Parser + Hints */}
          <div className="border-t border-slate-200 bg-slate-50 p-2 font-mono text-xs dark:border-slate-800 dark:bg-slate-950">
            <div className="mb-1 flex items-center justify-between text-[10px] text-slate-500">
              <span>Interactive CLI (quoted args supported, guarded by PreExecutionPolicy)</span>
              {cliOutput.length > 0 && onClearCliOutput ? (
                <button
                  type="button"
                  onClick={onClearCliOutput}
                  className="rounded px-1.5 py-0.5 text-slate-600 hover:bg-slate-200 dark:text-slate-400 dark:hover:bg-slate-800"
                >
                  Clear
                </button>
              ) : null}
            </div>
            <div className="mb-1.5 max-h-24 space-y-0.5 overflow-auto text-[11px] text-slate-600 dark:text-slate-400">
              {cliOutput.map((line, idx) => (
                <div key={idx}>{line}</div>
              ))}
            </div>
            {cliHints.length > 0 ? (
              <div className="mb-1.5 flex flex-wrap gap-1">
                {cliHints.map((hint) => (
                  <button
                    key={hint.name}
                    type="button"
                    onClick={() => setCliInput(`${hint.name} `)}
                    title={hint.syntax}
                    className={`rounded border px-1.5 py-0.5 text-[10px] ${
                      hint.category === "dangerous"
                        ? "border-red-500/40 bg-red-50 text-red-700 dark:bg-red-950/40 dark:text-red-300"
                        : "border-slate-300 bg-white text-slate-700 hover:bg-slate-200 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-300 dark:hover:bg-slate-800"
                    }`}
                  >
                    {hint.syntax}
                  </button>
                ))}
              </div>
            ) : null}
            <div className="flex items-center gap-2">
              <span className="text-emerald-600 dark:text-emerald-400">&gt;</span>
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
                    e.preventDefault();
                    const nextIdx = Math.min(historyIdx + 1, history.length - 1);
                    setHistoryIdx(nextIdx);
                    setCliInput(history[nextIdx] ?? "");
                  } else if (e.key === "ArrowDown") {
                    e.preventDefault();
                    const nextIdx = historyIdx - 1;
                    setHistoryIdx(nextIdx);
                    setCliInput(nextIdx < 0 ? "" : (history[nextIdx] ?? ""));
                  }
                }}
                placeholder='e.g. SET greeting "hello world" EX 60'
                className="flex-1 bg-transparent text-slate-900 placeholder:text-slate-400 focus:outline-none disabled:opacity-40 dark:text-slate-100 dark:placeholder:text-slate-600"
              />
              <button
                type="button"
                disabled={!connected || !cliInput.trim()}
                onClick={submitCli}
                className="rounded border border-slate-300 bg-white px-2 py-0.5 text-[11px] text-slate-800 hover:bg-slate-200 disabled:opacity-40 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-200 dark:hover:bg-slate-800"
              >
                Run
              </button>
            </div>
          </div>
        </div>
      </div>

      {/* Create New Key Modal */}
      {newKeyOpen ? (
        <div
          role="dialog"
          aria-modal="true"
          aria-label="Create New Redis Key"
          className="fixed inset-0 z-50 flex items-center justify-center bg-slate-900/40 p-6 backdrop-blur-xs dark:bg-slate-950/75"
          onClick={() => setNewKeyOpen(false)}
          onKeyDown={(e) => {
            if (e.key === "Escape") {
              e.preventDefault();
              setNewKeyOpen(false);
            } else if (e.key === "Tab" && newKeyDialogRef.current) {
              const focusables = newKeyDialogRef.current.querySelectorAll<HTMLElement>(
                'input:not([disabled]), textarea:not([disabled]), select:not([disabled]), button:not([disabled])',
              );
              if (focusables.length > 0) {
                const first = focusables[0];
                const last = focusables[focusables.length - 1];
                if (e.shiftKey && document.activeElement === first) {
                  e.preventDefault();
                  last?.focus();
                } else if (!e.shiftKey && document.activeElement === last) {
                  e.preventDefault();
                  first?.focus();
                }
              }
            }
          }}
        >
          <div
            ref={newKeyDialogRef}
            className="flex w-full max-w-lg flex-col overflow-hidden rounded-lg border border-slate-300 bg-white shadow-2xl dark:border-slate-700 dark:bg-slate-900"
            onClick={(e) => e.stopPropagation()}
          >
            <div className="flex items-center justify-between border-b border-slate-200 px-4 py-3 dark:border-slate-800">
              <h3 className="text-sm font-semibold text-slate-900 dark:text-slate-100">
                Create New Key
              </h3>
              <button
                type="button"
                onClick={() => setNewKeyOpen(false)}
                className="rounded border border-slate-300 px-2 py-0.5 text-xs text-slate-700 hover:bg-slate-100 dark:border-slate-700 dark:text-slate-300 dark:hover:bg-slate-800"
              >
                Close
              </button>
            </div>
            <div className="space-y-3 p-4 text-xs">
              <div className="grid gap-2 sm:grid-cols-3">
                <label className="space-y-1 sm:col-span-2">
                  <span className="text-slate-600 dark:text-slate-400">Key Name</span>
                  <input
                    type="text"
                    aria-label="New key name"
                    value={newKeyName}
                    onChange={(e) => setNewKeyName(e.target.value)}
                    placeholder="app:feature:flag"
                    className="w-full rounded border border-slate-300 bg-white px-2 py-1 font-mono text-slate-900 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-100"
                  />
                </label>
                <label className="space-y-1">
                  <span className="text-slate-600 dark:text-slate-400">Type</span>
                  <select
                    aria-label="New key type"
                    value={newKeyType}
                    onChange={(e) => setNewKeyType(e.target.value as KvValueType)}
                    className="w-full rounded border border-slate-300 bg-white px-2 py-1 text-slate-900 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-100"
                  >
                    <option value="string">String</option>
                    <option value="hash">Hash (JSON object)</option>
                    <option value="list">List (JSON array)</option>
                    <option value="set">Set (JSON array)</option>
                    <option value="z_set">ZSet (JSON array)</option>
                  </select>
                </label>
              </div>
              <label className="block space-y-1">
                <span className="text-slate-600 dark:text-slate-400">
                  Value{" "}
                  {newKeyType === "hash"
                    ? '(e.g. {"field":"val"})'
                    : newKeyType === "z_set"
                      ? '(e.g. [{"member":"a","score":1}])'
                      : newKeyType === "list" || newKeyType === "set"
                        ? '(e.g. ["a","b"])'
                        : "(raw text or JSON)"}
                </span>
                <textarea
                  aria-label="New key value"
                  rows={5}
                  value={newKeyValue}
                  onChange={(e) => setNewKeyValue(e.target.value)}
                  className="w-full rounded border border-slate-300 bg-white p-2 font-mono text-slate-900 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-100"
                />
              </label>
              <label className="block space-y-1">
                <span className="text-slate-600 dark:text-slate-400">
                  TTL Seconds (optional, blank = persistent)
                </span>
                <input
                  type="number"
                  aria-label="New key TTL"
                  min={1}
                  value={newKeyTtl}
                  onChange={(e) => setNewKeyTtl(e.target.value)}
                  placeholder="e.g. 300"
                  className="w-36 rounded border border-slate-300 bg-white px-2 py-1 font-mono text-slate-900 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-100"
                />
              </label>
            </div>
            <div className="flex justify-end gap-2 border-t border-slate-200 px-4 py-3 text-xs dark:border-slate-800">
              <button
                type="button"
                onClick={() => setNewKeyOpen(false)}
                className="rounded border border-slate-300 px-3 py-1 text-slate-700 hover:bg-slate-100 dark:border-slate-700 dark:text-slate-300 dark:hover:bg-slate-800"
              >
                Cancel
              </button>
              <button
                type="button"
                disabled={!newKeyName.trim()}
                onClick={() => void submitNewKey()}
                className="rounded bg-emerald-600 px-3 py-1 font-semibold text-white hover:bg-emerald-500 disabled:opacity-40"
              >
                Create Key
              </button>
            </div>
          </div>
        </div>
      ) : null}
    </div>
  );
}
