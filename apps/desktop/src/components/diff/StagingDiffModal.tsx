import type { EngineId } from "../../ipc/client";
import { useStagingStore } from "../../store/stagingStore";

interface StagingDiffModalProps {
  open: boolean;
  engine: EngineId;
  readOnly: boolean;
  onClose: () => void;
  onCommitSql: (sql: string) => void;
}

export function StagingDiffModal({
  open,
  engine,
  readOnly,
  onClose,
  onCommitSql,
}: StagingDiffModalProps) {
  const updates = useStagingStore((s) => s.updates);
  const inserts = useStagingStore((s) => s.inserts);
  const deletes = useStagingStore((s) => s.deletes);
  const buildTransactionSql = useStagingStore((s) => s.buildTransactionSql);
  const clearAll = useStagingStore((s) => s.clearAll);

  if (!open) {
    return null;
  }

  const sqlPreview = buildTransactionSql(engine);
  const totalChanges =
    Object.keys(updates).length + inserts.length + Object.keys(deletes).length;

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label="Staged SQL Diff Preview"
      className="fixed inset-0 z-50 flex items-center justify-center bg-slate-950/80 p-6 backdrop-blur-xs"
      onClick={onClose}
    >
      <div
        className="flex max-h-[80vh] w-full max-w-2xl flex-col overflow-hidden rounded-lg border border-slate-700 bg-slate-900 shadow-2xl"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex items-center justify-between border-b border-slate-800 px-4 py-3">
          <div>
            <h3 className="text-sm font-semibold text-slate-100">
              Staged Changes &amp; SQL Diff Preview ({totalChanges})
            </h3>
            <p className="text-xs text-slate-400">
              Reviewed SQL executes atomically inside a single transaction (automatic rollback on
              error).
            </p>
          </div>
          <button
            type="button"
            onClick={onClose}
            className="rounded border border-slate-700 px-2 py-1 text-xs text-slate-300 hover:bg-slate-800"
          >
            Close
          </button>
        </div>

        <pre className="min-h-40 flex-1 overflow-auto bg-slate-950 p-4 font-mono text-xs leading-relaxed text-emerald-300">
          {sqlPreview || "-- No staged changes."}
        </pre>

        <div className="flex items-center justify-between border-t border-slate-800 bg-slate-900 px-4 py-3 text-xs">
          <button
            type="button"
            onClick={() => {
              clearAll();
              onClose();
            }}
            className="rounded border border-slate-700 px-3 py-1.5 text-slate-300 hover:bg-slate-800"
          >
            Discard All
          </button>
          <div className="flex items-center gap-2">
            {readOnly ? (
              <span className="text-amber-300">Read-Only mode prevents committing changes.</span>
            ) : null}
            <button
              type="button"
              disabled={readOnly || !sqlPreview}
              onClick={() => {
                onCommitSql(sqlPreview);
                clearAll();
                onClose();
              }}
              className="rounded bg-emerald-600 px-3 py-1.5 font-semibold text-white hover:bg-emerald-500 disabled:opacity-40"
            >
              Commit Transaction
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}
