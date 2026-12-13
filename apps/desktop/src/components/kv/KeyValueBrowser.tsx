import { useEffect, useMemo, useRef, useState } from "react";

import { useI18n } from "../../i18n";
import type {
  EngineId,
  EnvironmentTag,
  KvKeySummary,
  KvTreeNode,
  KvValueEntry,
  KvValueType,
} from "../../ipc/tauriClient";
import type { PendingKvConfirmation } from "../../store/sessionStore";
import { useToastStore } from "../../store/toastStore";
import { matchKvCommandHints, parseCliCommandArgs } from "../../utils/cliUtils";
import { getEngineMeta } from "../../utils/engineCatalog";

export type { KvTreeNode };
export type KvInspectedValue = KvValueEntry;

export interface KeyValueBrowserProps {
  engine?: EngineId | undefined;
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
  onFixWithAi?: (() => void) | undefined;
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
        className={`flex w-full items-center justify-between gap-1 py-1 pr-2 text-left font-mono text-xs transition ${
          isSelected
            ? "bg-[var(--accent-soft)] font-semibold text-[var(--accent)]"
            : "text-[var(--text-primary)] hover:bg-[var(--bg-hover)]"
        }`}
      >
        <span className="truncate">
          {hasChildren ? (expanded ? "▾ " : "▸ ") : "• "}
          {node.segment}
        </span>
        <span className="flex shrink-0 items-center gap-1">
          {meta?.value_type ? (
            <span className="rounded bg-[var(--status-info-soft)] px-1 text-[9px] uppercase text-[var(--status-info)]">
              {meta.value_type}
            </span>
          ) : null}
          {meta?.ttl_seconds !== null && meta?.ttl_seconds !== undefined ? (
            <span className="tabular-nums text-[9px] text-[var(--env-staging)]">
              {meta.ttl_seconds}s
            </span>
          ) : null}
          {hasChildren ? (
            <span className="rounded bg-[var(--bg-elevated)] px-1 tabular-nums text-[10px] text-[var(--text-secondary)]">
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
  engine = "redis",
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
  onFixWithAi,
}: KeyValueBrowserProps) {
  const { t } = useI18n();
  const engineLabel = getEngineMeta(engine).label;
  const isMemcached = engine === "memcached";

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

  // Memcached only supports string keys
  useEffect(() => {
    if (isMemcached) {
      setNewKeyType("string");
    }
  }, [isMemcached]);

  // P1 Production CONFIRMATION_REQUIRED fix: close sub-modals immediately when
  // pendingConfirmation triggers so the inline confirmation banner isn't trapped behind it.
  useEffect(() => {
    if (pendingConfirmation) {
      setNewKeyOpen(false);
      setEditing(false);
      setConfirmDeleteKey(false);
    }
  }, [pendingConfirmation]);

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

    // P0/P1 fix: pass confirmedDangerous = false initially so PreExecutionPolicy runs,
    // and close editor even when ok === false so pendingConfirmation banner is immediately visible.
    const ok = await onSetValue(
      selectedValue.key,
      selectedValue.value_type,
      payload,
      ttlValue,
      false,
    );
    setEditing(false);
    if (ok !== false) {
      setZsetError(null);
    }
  };

  const submitNewKey = async () => {
    if (!onSetValue || !newKeyName.trim()) return;
    const effectiveType: KvValueType = isMemcached ? "string" : newKeyType;
    const parsedTtl = newKeyTtl.trim() ? Number.parseInt(newKeyTtl.trim(), 10) : null;
    const ttlValue =
      parsedTtl !== null && Number.isFinite(parsedTtl) && parsedTtl > 0 ? parsedTtl : null;
    let valueJson = newKeyValue;
    if (effectiveType === "string") {
      valueJson = newKeyValue;
    } else if (!newKeyValue.trim()) {
      valueJson = effectiveType === "hash" ? "{}" : "[]";
    }
    // P0/P1 fix: always pass confirmedDangerous = false initially so PreExecutionPolicy runs,
    // and close modal immediately even when ok === false so inline confirmation banner is visible.
    const ok = await onSetValue(newKeyName.trim(), effectiveType, valueJson, ttlValue, false);
    setNewKeyOpen(false);
    if (ok !== false) {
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
    <div className="flex min-h-0 flex-1 flex-col bg-[var(--bg-canvas)] text-[var(--text-primary)]">
      {/* Top SCAN Controls */}
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--border-subtle)] bg-[var(--bg-surface)] px-3 py-1.5 text-xs">
        <div className="flex flex-wrap items-center gap-2">
          <span className="font-semibold text-[var(--accent)]">
            {engineLabel} {t("kv.keys")}
          </span>
          <label className="flex items-center gap-1 text-[var(--text-secondary)]">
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
              className="w-32 rounded-md border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-1.5 py-0.5 font-mono text-[var(--text-primary)] placeholder:text-[var(--text-muted)]"
            />
          </label>
          <label className="flex items-center gap-1 text-[var(--text-secondary)]">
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
              className="w-10 rounded-md border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-1.5 py-0.5 font-mono text-[var(--text-primary)]"
            />
          </label>
          {onScanAppendChange ? (
            <label className="flex cursor-pointer items-center gap-1 text-[var(--text-secondary)]">
              <input
                type="checkbox"
                aria-label="Append SCAN batches"
                checked={scanAppend}
                onChange={(e) => onScanAppendChange(e.target.checked)}
                className="h-3 w-3 accent-[var(--accent-solid)]"
              />
              <span>Append</span>
            </label>
          ) : null}
          {scanComplete && tree.length > 0 ? (
            <span className="rounded bg-[var(--env-dev-soft)] px-1.5 py-0.5 text-[10px] font-medium text-[var(--env-dev)]">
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
              className="rounded-lg border border-[var(--accent)]/50 bg-[var(--accent-soft)] px-2 py-0.5 font-medium text-[var(--accent)] hover:opacity-90 disabled:opacity-40"
            >
              {t("kv.newKey")}
            </button>
          ) : null}
          <button
            type="button"
            disabled={!connected || isLoading}
            onClick={() => onScanNext(0, null)}
            className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2 py-0.5 font-mono text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)] disabled:opacity-40"
          >
            Reset
          </button>
          <button
            type="button"
            disabled={!connected || isLoading}
            onClick={() => onScanNext(nextCursor, nextCursorToken)}
            className="rounded-lg bg-[var(--accent-solid)] px-2.5 py-0.5 font-mono font-medium text-[var(--accent-fg)] hover:bg-[var(--accent-solid-hover)] disabled:opacity-40"
          >
            {isLoading ? "Scanning..." : `${t("kv.scan")} cursor=${scanCursorLabel}`}
          </button>
        </div>
      </div>

      {errorMessage ? (
        <div className="flex items-center justify-between gap-2 border-b border-[var(--env-prod)]/40 bg-[var(--env-prod-soft)] px-4 py-2 font-mono text-xs text-[var(--env-prod)]">
          <span className="break-all">{errorMessage}</span>
          <div className="flex shrink-0 items-center gap-1.5">
            {onFixWithAi ? (
              <button
                type="button"
                onClick={onFixWithAi}
                className="rounded-md border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2 py-0.5 font-sans text-[11px] font-medium text-[var(--text-primary)] hover:bg-[var(--bg-hover)]"
              >
                {t("ai.fixWithAi")}
              </button>
            ) : null}
            {onClearError ? (
              <button
                type="button"
                aria-label="Dismiss error"
                onClick={onClearError}
                className="shrink-0 rounded px-1.5 py-0.5 hover:bg-[var(--env-prod)]/20"
              >
                ✕
              </button>
            ) : null}
          </div>
        </div>
      ) : null}

      {pendingConfirmation ? (
        <div className="flex items-center justify-between gap-3 border-b border-[var(--env-staging)]/50 bg-[var(--env-staging-soft)] px-4 py-2 text-xs text-[var(--text-primary)]">
          <span className="text-[var(--env-staging)]">
            {pendingConfirmation.reason} ({pendingConfirmation.command.join(" ")})
          </span>
          <div className="flex shrink-0 items-center gap-2">
            <button
              type="button"
              onClick={() => onDismissConfirmation?.()}
              className="rounded-lg border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2.5 py-1 text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]"
            >
              {t("conn.cancel")}
            </button>
            <button
              type="button"
              onClick={() => onConfirmCommand?.()}
              className="rounded-lg bg-[var(--env-staging)] px-2.5 py-1 font-semibold text-white hover:opacity-90"
            >
              {t("common.confirmExecute")}
            </button>
          </div>
        </div>
      ) : null}

      <div className="flex min-h-0 flex-1">
        {/* Prefix Tree Sidebar */}
        <div className="w-72 shrink-0 overflow-auto border-r border-[var(--border-subtle)] bg-[var(--bg-surface)] py-1">
          {!connected ? (
            <p className="p-3 text-xs text-[var(--text-muted)]">
              Connect to {engineLabel} to browse keys via cursor SCAN.
            </p>
          ) : tree.length === 0 ? (
            <p className="p-3 text-xs text-[var(--text-muted)]">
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
          <div className="min-h-0 flex-1 overflow-auto bg-[var(--bg-canvas)] p-3 font-mono text-xs">
            {selectedValue ? (
              <div className="space-y-2.5">
                <div className="flex flex-wrap items-center justify-between gap-2 text-[var(--text-secondary)]">
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="font-semibold text-[var(--accent)]">
                      {selectedValue.key}
                    </span>
                    <span className="rounded bg-[var(--bg-elevated)] px-1.5 py-0.5 text-[10px] uppercase text-[var(--text-secondary)]">
                      {selectedValue.value_type}
                    </span>
                    <span className="tabular-nums text-[var(--text-muted)]">
                      {t("kv.ttl")}:{" "}
                      {selectedValue.ttl_seconds === null
                        ? "persistent"
                        : `${selectedValue.ttl_seconds}s`}
                    </span>
                    {selectedValue.truncated ? (
                      <span className="rounded border border-[var(--env-staging)]/50 bg-[var(--env-staging-soft)] px-1.5 py-0.5 text-[10px] font-semibold text-[var(--env-staging)]">
                        Truncated ({displayedItemCount} of{" "}
                        {selectedValue.total_count?.toLocaleString() ?? "?"} items)
                      </span>
                    ) : null}
                  </div>

                  <div className="flex flex-wrap items-center gap-1.5">
                    <button
                      type="button"
                      onClick={() => copyText(selectedValue.key, "key name")}
                      className="rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-1.5 py-0.5 text-[10px] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
                    >
                      Copy Key
                    </button>
                    <button
                      type="button"
                      onClick={() =>
                        copyText(formatPayloadDisplay(selectedValue.payload_json), "key value")
                      }
                      className="rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-1.5 py-0.5 text-[10px] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
                    >
                      Copy Value
                    </button>
                    {!readOnly && onSetValue && selectedValue.value_type !== "stream" ? (
                      <button
                        type="button"
                        onClick={() => setEditing((prev) => !prev)}
                        className="rounded-md border border-[var(--env-staging)]/50 bg-[var(--env-staging-soft)] px-2 py-0.5 text-[10px] font-medium text-[var(--env-staging)] hover:opacity-90"
                      >
                        {editing ? "Cancel Edit" : t("kv.editValue")}
                      </button>
                    ) : null}
                    {!readOnly && onDeleteKeys ? (
                      confirmDeleteKey ? (
                        <div className="flex items-center gap-1">
                          <button
                            type="button"
                            onClick={() => {
                              setConfirmDeleteKey(false);
                              // P0/P1 fix: pass confirmedDangerous = false initially so PreExecutionPolicy runs.
                              void Promise.resolve(onDeleteKeys([selectedValue.key], false)).then(
                                (ok) => {
                                  if (ok === false) {
                                    setEditing(false);
                                    setNewKeyOpen(false);
                                  }
                                },
                              );
                            }}
                            className="rounded-md bg-[var(--env-prod)] px-2 py-0.5 text-[10px] font-semibold text-white hover:opacity-90"
                          >
                            {isProd ? "Confirm Prod Delete" : "Confirm Delete"}
                          </button>
                          <button
                            type="button"
                            onClick={() => setConfirmDeleteKey(false)}
                            className="rounded px-1.5 py-0.5 text-[10px] text-[var(--text-muted)] hover:text-[var(--text-primary)]"
                          >
                            {t("conn.cancel")}
                          </button>
                        </div>
                      ) : (
                        <button
                          type="button"
                          onClick={() => setConfirmDeleteKey(true)}
                          className="rounded-md border border-[var(--env-prod)]/40 bg-[var(--env-prod-soft)] px-2 py-0.5 text-[10px] text-[var(--env-prod)] hover:opacity-90"
                        >
                          {t("kv.deleteKey")}
                        </button>
                      )
                    ) : null}
                  </div>
                </div>

                {/* Inline TTL Editor */}
                {!readOnly && onUpdateTtl ? (
                  <div className="flex flex-wrap items-center gap-1.5 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2.5 py-1.5 text-[11px]">
                    <span className="text-[var(--text-muted)]">{t("kv.ttl")} (secs):</span>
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
                      className="w-28 rounded-md border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-2 py-0.5 text-[var(--text-primary)] placeholder:text-[var(--text-muted)]"
                    />
                    <button
                      type="button"
                      disabled={!ttlDraft.trim()}
                      onClick={() => {
                        const secs = Number.parseInt(ttlDraft.trim(), 10);
                        if (Number.isFinite(secs) && secs > 0) {
                          void Promise.resolve(onUpdateTtl(selectedValue.key, secs, false)).then(
                            (ok) => {
                              if (ok === false) {
                                setEditing(false);
                                setNewKeyOpen(false);
                              }
                            },
                          );
                        }
                      }}
                      className="rounded-md border border-[var(--accent)]/50 bg-[var(--accent-soft)] px-2 py-0.5 text-[var(--accent)] hover:opacity-90 disabled:opacity-40"
                    >
                      Set TTL
                    </button>
                    <button
                      type="button"
                      onClick={() => {
                        void Promise.resolve(onUpdateTtl(selectedValue.key, null, false)).then(
                          (ok) => {
                            if (ok === false) {
                              setEditing(false);
                              setNewKeyOpen(false);
                            }
                          },
                        );
                      }}
                      className="rounded-md border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2 py-0.5 text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
                    >
                      Persist
                    </button>
                  </div>
                ) : null}

                {/* Structured Editor vs Read-Only Display */}
                {editing ? (
                  <div className="space-y-2 rounded-xl border border-[var(--env-staging)]/40 bg-[var(--bg-surface)] p-3">
                    {selectedValue.truncated ? (
                      <div className="rounded-lg border border-[var(--env-staging)]/50 bg-[var(--env-staging-soft)] p-2 text-[11px] text-[var(--text-primary)]">
                        <p className="font-semibold text-[var(--env-staging)]">
                          Warning: This collection is truncated ({displayedItemCount} of{" "}
                          {selectedValue.total_count?.toLocaleString() ?? "many"} items loaded).
                          Saving here overwrites the entire key with only the loaded items.
                        </p>
                        <label className="mt-1 flex cursor-pointer items-center gap-1.5">
                          <input
                            type="checkbox"
                            checked={ackTruncatedOverwrite}
                            onChange={(e) => setAckTruncatedOverwrite(e.target.checked)}
                            className="h-3.5 w-3.5 accent-[var(--env-staging)]"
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
                              className="w-40 rounded-md border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-2 py-1 text-[var(--text-primary)]"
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
                              className="flex-1 rounded-md border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-2 py-1 text-[var(--text-primary)]"
                            />
                            <button
                              type="button"
                              onClick={() =>
                                setHashRows((prev) => prev.filter((_, i) => i !== idx))
                              }
                              className="rounded px-2 text-[var(--env-prod)] hover:bg-[var(--env-prod-soft)]"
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
                          className="rounded-md border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2 py-0.5 text-[11px] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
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
                              className="flex-1 rounded-md border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-2 py-1 text-[var(--text-primary)]"
                            />
                            <button
                              type="button"
                              onClick={() =>
                                setListItems((prev) => prev.filter((_, i) => i !== idx))
                              }
                              className="rounded px-2 text-[var(--env-prod)] hover:bg-[var(--env-prod-soft)]"
                            >
                              ✕
                            </button>
                          </div>
                        ))}
                        <button
                          type="button"
                          onClick={() => setListItems((prev) => [...prev, ""])}
                          className="rounded-md border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2 py-0.5 text-[11px] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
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
                              className="flex-1 rounded-md border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-2 py-1 text-[var(--text-primary)]"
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
                              className="w-28 rounded-md border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-2 py-1 text-[var(--text-primary)]"
                            />
                            <button
                              type="button"
                              onClick={() =>
                                setZsetRows((prev) => prev.filter((_, i) => i !== idx))
                              }
                              className="rounded px-2 text-[var(--env-prod)] hover:bg-[var(--env-prod-soft)]"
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
                          className="rounded-md border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2 py-0.5 text-[11px] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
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
                        className="w-full rounded-lg border border-[var(--border-strong)] bg-[var(--bg-canvas)] p-2 text-[var(--text-primary)]"
                      />
                    )}

                    {zsetError ? (
                      <p className="font-mono text-[11px] text-[var(--env-prod)]">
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
                        className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2.5 py-1 text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
                      >
                        {t("conn.cancel")}
                      </button>
                      <button
                        type="button"
                        disabled={Boolean(selectedValue.truncated && !ackTruncatedOverwrite)}
                        onClick={() => void saveEditedValue()}
                        className="rounded-lg bg-[var(--accent-solid)] px-3 py-1 font-semibold text-[var(--accent-fg)] hover:bg-[var(--accent-solid-hover)] disabled:opacity-40"
                      >
                        Save Value
                      </button>
                    </div>
                  </div>
                ) : (
                  <pre className="overflow-auto whitespace-pre-wrap break-all rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-3 text-[var(--text-primary)]">
                    {formatPayloadDisplay(selectedValue.payload_json)}
                  </pre>
                )}
              </div>
            ) : (
              <p className="font-sans text-[var(--text-muted)]">
                Select a key from the SCAN prefix tree to inspect.
              </p>
            )}
          </div>

          {/* Interactive CLI with Quoted Arg Parser + Hints */}
          <div className="border-t border-[var(--border-subtle)] bg-[var(--bg-surface)] p-2 font-mono text-xs">
            <div className="mb-1 flex items-center justify-between text-[10px] text-[var(--text-muted)]">
              <span>{t("kv.cli")}</span>
              {cliOutput.length > 0 && onClearCliOutput ? (
                <button
                  type="button"
                  onClick={onClearCliOutput}
                  className="rounded px-1.5 py-0.5 text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
                >
                  {t("kv.clear")}
                </button>
              ) : null}
            </div>
            <div className="mb-1.5 max-h-24 space-y-0.5 overflow-auto text-[11px] text-[var(--text-secondary)]">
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
                        ? "border-[var(--env-prod)]/40 bg-[var(--env-prod-soft)] text-[var(--env-prod)]"
                        : "border-[var(--border-subtle)] bg-[var(--bg-canvas)] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
                    }`}
                  >
                    {hint.syntax}
                  </button>
                ))}
              </div>
            ) : null}
            <div className="flex items-center gap-2">
              <span className="font-semibold text-[var(--accent)]">&gt;</span>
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
                className="flex-1 bg-transparent text-[var(--text-primary)] placeholder:text-[var(--text-muted)] focus:outline-none disabled:opacity-40"
              />
              <button
                type="button"
                disabled={!connected || !cliInput.trim()}
                onClick={submitCli}
                className="rounded-md border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2 py-0.5 text-[11px] text-[var(--text-primary)] hover:bg-[var(--bg-hover)] disabled:opacity-40"
              >
                {t("kv.run")}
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
          aria-label={`Create New ${engineLabel} Key`}
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/50 p-6 backdrop-blur-[2px]"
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
            style={{ boxShadow: "var(--shadow-modal)" }}
            className="flex w-full max-w-lg flex-col overflow-hidden rounded-xl border border-[var(--border-strong)] bg-[var(--bg-surface)] text-[var(--text-primary)]"
            onClick={(e) => e.stopPropagation()}
          >
            <div className="flex items-center justify-between border-b border-[var(--border-subtle)] bg-[var(--bg-elevated)]/60 px-4 py-3">
              <h3 className="text-sm font-semibold text-[var(--text-primary)]">
                Create New Key
              </h3>
              <button
                type="button"
                onClick={() => setNewKeyOpen(false)}
                className="rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 py-0.5 text-xs text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
              >
                {t("common.close")}
              </button>
            </div>
            <div className="space-y-3 p-4 text-xs">
              <div className="grid gap-2 sm:grid-cols-3">
                <label className="space-y-1 sm:col-span-2">
                  <span className="text-[var(--text-secondary)]">Key Name</span>
                  <input
                    type="text"
                    aria-label="New key name"
                    value={newKeyName}
                    onChange={(e) => setNewKeyName(e.target.value)}
                    placeholder="app:feature:flag"
                    className="w-full rounded-md border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-2 py-1 font-mono text-[var(--text-primary)] placeholder:text-[var(--text-muted)]"
                  />
                </label>
                <label className="space-y-1">
                  <span className="text-[var(--text-secondary)]">Type</span>
                  <select
                    aria-label="New key type"
                    value={isMemcached ? "string" : newKeyType}
                    onChange={(e) =>
                      setNewKeyType(isMemcached ? "string" : (e.target.value as KvValueType))
                    }
                    className="w-full rounded-md border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-2 py-1 text-[var(--text-primary)]"
                  >
                    <option value="string">String</option>
                    {!isMemcached ? (
                      <>
                        <option value="hash">Hash (JSON object)</option>
                        <option value="list">List (JSON array)</option>
                        <option value="set">Set (JSON array)</option>
                        <option value="z_set">ZSet (JSON array)</option>
                      </>
                    ) : null}
                  </select>
                </label>
              </div>
              <label className="block space-y-1">
                <span className="text-[var(--text-secondary)]">
                  Value{" "}
                  {!isMemcached && newKeyType === "hash"
                    ? '(e.g. {"field":"val"})'
                    : !isMemcached && newKeyType === "z_set"
                      ? '(e.g. [{"member":"a","score":1}])'
                      : !isMemcached && (newKeyType === "list" || newKeyType === "set")
                        ? '(e.g. ["a","b"])'
                        : "(raw text or JSON)"}
                </span>
                <textarea
                  aria-label="New key value"
                  rows={5}
                  value={newKeyValue}
                  onChange={(e) => setNewKeyValue(e.target.value)}
                  className="w-full rounded-lg border border-[var(--border-strong)] bg-[var(--bg-canvas)] p-2 font-mono text-[var(--text-primary)]"
                />
              </label>
              <label className="block space-y-1">
                <span className="text-[var(--text-secondary)]">
                  TTL Seconds (optional, blank = persistent)
                </span>
                <input
                  type="number"
                  aria-label="New key TTL"
                  min={1}
                  value={newKeyTtl}
                  onChange={(e) => setNewKeyTtl(e.target.value)}
                  placeholder="e.g. 300"
                  className="w-36 rounded-md border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-2 py-1 font-mono text-[var(--text-primary)] placeholder:text-[var(--text-muted)]"
                />
              </label>
            </div>
            <div className="flex justify-end gap-2 border-t border-[var(--border-subtle)] bg-[var(--bg-elevated)]/50 px-4 py-3 text-xs">
              <button
                type="button"
                onClick={() => setNewKeyOpen(false)}
                className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-3 py-1 text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
              >
                {t("conn.cancel")}
              </button>
              <button
                type="button"
                disabled={!newKeyName.trim()}
                onClick={() => void submitNewKey()}
                className="rounded-lg bg-[var(--accent-solid)] px-3 py-1 font-semibold text-[var(--accent-fg)] hover:bg-[var(--accent-solid-hover)] disabled:opacity-40"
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
