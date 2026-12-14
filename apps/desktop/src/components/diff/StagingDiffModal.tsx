import { useMemo, useState } from "react";

import type { DecodedArrowColumn, EngineId, RelationalSchema } from "../../ipc/tauriClient";
import type { ExecuteSqlTextResult } from "../../store/sessionStore";
import { resolveTableColumnTypes, useStagingStore } from "../../store/stagingStore";
import { useToastStore } from "../../store/toastStore";
import { type SpannerDialectKind, listSchemaTableNames } from "../../utils/sqlUtils";
import { IconCopy } from "../ui/Icons";
import { ModalShell } from "../ui/ModalShell";

interface StagingDiffModalProps {
  open: boolean;
  engine: EngineId;
  spannerDialect?: SpannerDialectKind | undefined;
  schema?: RelationalSchema | null | undefined;
  pageColumns?: readonly DecodedArrowColumn[] | null | undefined;
  inManualTx?: boolean | undefined;
  readOnly: boolean;
  onClose: () => void;
  onCommitSql: (sql: string) => Promise<ExecuteSqlTextResult> | void;
}

export function StagingDiffModal({
  open,
  engine,
  spannerDialect,
  schema,
  pageColumns,
  inManualTx = false,
  readOnly,
  onClose,
  onCommitSql,
}: StagingDiffModalProps) {
  const tableName = useStagingStore((s) => s.tableName);
  // Use renameTargetTable (NOT setTableName) so explicit target override preserves staged edits!
  const renameTargetTable = useStagingStore((s) => s.renameTargetTable);
  const updates = useStagingStore((s) => s.updates);
  const inserts = useStagingStore((s) => s.inserts);
  const deletes = useStagingStore((s) => s.deletes);
  const buildTransactionSql = useStagingStore((s) => s.buildTransactionSql);
  const clearAll = useStagingStore((s) => s.clearAll);

  const [isCommitting, setIsCommitting] = useState(false);
  const [commitError, setCommitError] = useState<string | null>(null);

  const columnTypes = useMemo(
    () => resolveTableColumnTypes(tableName, schema, pageColumns),
    [tableName, schema, pageColumns],
  );
  const sqlPreview = buildTransactionSql(engine, spannerDialect, {
    inManualTx,
    columnTypes,
  });
  const totalChanges =
    Object.keys(updates).length + inserts.length + Object.keys(deletes).length;
  const schemaTables = listSchemaTableNames(schema);

  const handleClose = () => {
    setCommitError(null);
    setIsCommitting(false);
    onClose();
  };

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
        handleClose();
        useToastStore.getState().pushToast("Staged transaction committed", "success");
      } else if (outcome.needsConfirmation) {
        handleClose();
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
    <ModalShell
      open={open}
      onClose={handleClose}
      title={`Staged SQL Diff (${totalChanges})`}
      maxWidthClass="max-w-2xl"
      ariaLabel="Staged SQL Diff Preview"
      footer={
        <>
          <div className="flex items-center gap-2">
            <button
              type="button"
              onClick={() => {
                clearAll();
                handleClose();
              }}
              className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-3 py-1.5 text-xs hover:bg-[var(--bg-hover)]"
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
              className="inline-flex items-center gap-1 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2.5 py-1.5 text-xs hover:bg-[var(--bg-hover)] disabled:opacity-40"
            >
              <IconCopy size={12} />
              Copy SQL
            </button>
          </div>
          <div className="flex items-center gap-2">
            {readOnly ? (
              <span className="text-[11px] text-[var(--env-staging)]">
                Read-Only mode prevents committing changes.
              </span>
            ) : null}
            <button
              type="button"
              disabled={readOnly || !sqlPreview || isCommitting}
              onClick={() => void handleCommit()}
              className="rounded-lg bg-[var(--accent-solid)] px-4 py-1.5 text-xs font-semibold text-[var(--accent-fg)] hover:bg-[var(--accent-solid-hover)] disabled:opacity-40"
            >
              {isCommitting ? "Committing..." : "Commit Transaction"}
            </button>
          </div>
        </>
      }
    >
      <div className="flex flex-col">
        <div className="flex flex-wrap items-center gap-2 border-b border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-4 py-2 text-xs">
          <label className="flex items-center gap-1.5 text-[var(--text-secondary)]">
            <span>Target Table:</span>
            <input
              type="text"
              aria-label="Staging target table"
              list="cairn-staging-tables"
              value={tableName}
              onChange={(e) => renameTargetTable(e.target.value)}
              className="w-52 rounded-lg border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2 py-0.5 font-mono text-xs text-[var(--text-primary)]"
            />
            <datalist id="cairn-staging-tables">
              {schemaTables.map((name) => (
                <option key={name} value={name} />
              ))}
            </datalist>
          </label>
          <span className="ml-auto font-mono text-[11px] tabular-nums text-[var(--text-muted)]">
            {Object.keys(updates).length} update · {inserts.length} insert ·{" "}
            {Object.keys(deletes).length} delete
          </span>
        </div>

        {commitError ? (
          <div className="border-b border-[var(--env-prod)]/40 bg-[var(--env-prod-soft)] px-4 py-2 font-mono text-xs text-[var(--env-prod)]">
            {commitError}
          </div>
        ) : null}

        <pre className="min-h-44 overflow-auto bg-[var(--bg-canvas)] p-4 font-mono text-xs leading-relaxed text-[var(--text-primary)]">
          {sqlPreview || "-- No staged changes."}
        </pre>
      </div>
    </ModalShell>
  );
}
