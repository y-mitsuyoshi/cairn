import { useEffect, useRef, useState } from "react";

import type { EngineId, RelationalSchema } from "../../ipc/tauriClient";
import type { ExecuteSqlTextResult } from "../../store/sessionStore";
import { useStagingStore } from "../../store/stagingStore";
import { useToastStore } from "../../store/toastStore";
import { type SpannerDialectKind, listSchemaTableNames } from "../../utils/sqlUtils";

interface StagingDiffModalProps {
  open: boolean;
  engine: EngineId;
  spannerDialect?: SpannerDialectKind | undefined;
  schema?: RelationalSchema | null | undefined;
  readOnly: boolean;
  onClose: () => void;
  onCommitSql: (sql: string) => Promise<ExecuteSqlTextResult> | void;
}

export function StagingDiffModal({
  open,
  engine,
  spannerDialect,
  schema,
  readOnly,
  onClose,
  onCommitSql,
}: StagingDiffModalProps) {
  const tableName = useStagingStore((s) => s.tableName);
  const setTableName = useStagingStore((s) => s.setTableName);
  const updates = useStagingStore((s) => s.updates);
  const inserts = useStagingStore((s) => s.inserts);
  const deletes = useStagingStore((s) => s.deletes);
  const buildTransactionSql = useStagingStore((s) => s.buildTransactionSql);
  const clearAll = useStagingStore((s) => s.clearAll);

  const [isCommitting, setIsCommitting] = useState(false);
  const [commitError, setCommitError] = useState<string | null>(null);
  const dialogRef = useRef<HTMLDivElement | null>(null);
  const closeBtnRef = useRef<HTMLButtonElement | null>(null);
  const previouslyFocusedRef = useRef<HTMLElement | null>(null);
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;

  useEffect(() => {
    if (!open) {
      setCommitError(null);
      setIsCommitting(false);
      if (previouslyFocusedRef.current) {
        previouslyFocusedRef.current.focus();
        previouslyFocusedRef.current = null;
      }
      return;
    }
    previouslyFocusedRef.current =
      document.activeElement instanceof HTMLElement ? document.activeElement : null;
    requestAnimationFrame(() => closeBtnRef.current?.focus());
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        onCloseRef.current();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [open]);

  if (!open) {
    return null;
  }

  const sqlPreview = buildTransactionSql(engine, spannerDialect);
  const totalChanges =
    Object.keys(updates).length + inserts.length + Object.keys(deletes).length;
  const schemaTables = listSchemaTableNames(schema);

  const handleCommit = async () => {
    if (readOnly || !sqlPreview || isCommitting) {
      return;
    }
    setIsCommitting(true);
    setCommitError(null);
    try {
      const outcome = await onCommitSql(sqlPreview);
      if (!outcome || outcome.ok) {
        clearAll();
        onClose();
        useToastStore.getState().pushToast("Staged transaction committed", "success");
      } else if (outcome.needsConfirmation) {
        onClose();
      } else {
        setCommitError(outcome.error ?? "Transaction failed; staged edits were preserved.");
      }
    } catch (err) {
      setCommitError(err instanceof Error ? err.message : String(err));
    } finally {
      setIsCommitting(false);
    }
  };

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label="Staged SQL Diff Preview"
      className="fixed inset-0 z-50 flex items-center justify-center bg-slate-900/40 p-6 backdrop-blur-xs dark:bg-slate-950/80"
      onClick={onClose}
      onKeyDown={(e) => {
        if (e.key === "Tab" && dialogRef.current) {
          const focusables = dialogRef.current.querySelectorAll<HTMLElement>(
            'input, select, button:not([disabled]), [tabindex]:not([tabindex="-1"])',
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
        ref={dialogRef}
        className="flex max-h-[82vh] w-full max-w-2xl flex-col overflow-hidden rounded-lg border border-slate-300 bg-white shadow-2xl dark:border-slate-700 dark:bg-slate-900"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex items-center justify-between border-b border-slate-200 px-4 py-3 dark:border-slate-800">
          <div>
            <h3 className="text-sm font-semibold text-slate-900 dark:text-slate-100">
              Staged Changes &amp; SQL Diff Preview ({totalChanges})
            </h3>
            <p className="text-xs text-slate-500 dark:text-slate-400">
              Executes atomically without overwriting your active SQL editor. Staged edits are
              preserved if commit fails or requires confirmation.
            </p>
          </div>
          <button
            ref={closeBtnRef}
            type="button"
            onClick={onClose}
            className="rounded border border-slate-300 bg-white px-2 py-1 text-xs text-slate-700 hover:bg-slate-100 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-300 dark:hover:bg-slate-800"
          >
            Close
          </button>
        </div>

        <div className="flex flex-wrap items-center gap-2 border-b border-slate-200 bg-slate-50 px-4 py-2 text-xs dark:border-slate-800 dark:bg-slate-950/60">
          <label className="flex items-center gap-1.5 text-slate-600 dark:text-slate-400">
            <span>Target Table:</span>
            <input
              type="text"
              aria-label="Staging target table"
              list="cairn-staging-tables"
              value={tableName}
              onChange={(e) => setTableName(e.target.value)}
              className="w-52 rounded border border-slate-300 bg-white px-2 py-0.5 font-mono text-xs text-slate-900 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-100"
            />
            <datalist id="cairn-staging-tables">
              {schemaTables.map((name) => (
                <option key={name} value={name} />
              ))}
            </datalist>
          </label>
          <span className="ml-auto font-mono text-[11px] text-slate-500">
            {Object.keys(updates).length} update · {inserts.length} insert ·{" "}
            {Object.keys(deletes).length} delete
          </span>
        </div>

        {commitError ? (
          <div className="border-b border-red-500/40 bg-red-50 px-4 py-2 font-mono text-xs text-red-800 dark:bg-red-950/50 dark:text-red-200">
            {commitError}
          </div>
        ) : null}

        <pre className="min-h-40 flex-1 overflow-auto bg-slate-100 p-4 font-mono text-xs leading-relaxed text-slate-900 dark:bg-slate-950 dark:text-emerald-300">
          {sqlPreview || "-- No staged changes."}
        </pre>

        <div className="flex items-center justify-between border-t border-slate-200 bg-slate-50 px-4 py-3 text-xs dark:border-slate-800 dark:bg-slate-900">
          <div className="flex items-center gap-2">
            <button
              type="button"
              onClick={() => {
                clearAll();
                onClose();
              }}
              className="rounded border border-slate-300 bg-white px-3 py-1.5 text-slate-700 hover:bg-slate-200 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-300 dark:hover:bg-slate-800"
            >
              Discard All
            </button>
            <button
              type="button"
              disabled={!sqlPreview}
              onClick={() => {
                if (typeof navigator !== "undefined" && navigator.clipboard?.writeText) {
                  void navigator.clipboard.writeText(sqlPreview).catch(() => undefined);
                }
                useToastStore.getState().pushToast("Copied staged SQL diff", "info", 2000);
              }}
              className="rounded border border-slate-300 bg-white px-2.5 py-1.5 text-slate-700 hover:bg-slate-200 disabled:opacity-40 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-300 dark:hover:bg-slate-800"
            >
              Copy SQL
            </button>
          </div>
          <div className="flex items-center gap-2">
            {readOnly ? (
              <span className="text-amber-700 dark:text-amber-300">
                Read-Only mode prevents committing changes.
              </span>
            ) : null}
            <button
              type="button"
              disabled={readOnly || !sqlPreview || isCommitting}
              onClick={() => void handleCommit()}
              className="rounded bg-emerald-600 px-3 py-1.5 font-semibold text-white hover:bg-emerald-500 disabled:opacity-40"
            >
              {isCommitting ? "Committing..." : "Commit Transaction"}
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}
