import { useState } from "react";

import { useI18n } from "../../i18n";
import type { TableMeta } from "../../ipc/tauriClient";
import type { LocalDdlOperation } from "../../utils/sqlUtils";
import { IconKey, IconPlus, IconTrash } from "../ui/Icons";
import { ModalShell } from "../ui/ModalShell";

export interface TableStructureViewProps {
  namespace: string | null;
  table: TableMeta | null;
  readOnly: boolean;
  onBuildDdl: (op: LocalDdlOperation) => Promise<string>;
  onExecuteDdl: (
    sql: string,
  ) => Promise<{ ok: boolean; needsConfirmation?: boolean | undefined; error?: string | undefined }>;
}

export function TableStructureView({
  namespace,
  table,
  readOnly,
  onBuildDdl,
  onExecuteDdl,
}: TableStructureViewProps) {
  const { t } = useI18n();
  const [addColOpen, setAddColOpen] = useState(false);
  const [colName, setColName] = useState("");
  const [colType, setColType] = useState("TEXT");
  const [colNullable, setColNullable] = useState(true);
  const [colDefault, setColDefault] = useState("");

  const [addIdxOpen, setAddIdxOpen] = useState(false);
  const [idxName, setIdxName] = useState("");
  const [idxColumns, setIdxColumns] = useState("");
  const [idxUnique, setIdxUnique] = useState(false);

  const [pendingDdl, setPendingDdl] = useState<{ title: string; sql: string } | null>(null);
  const [executing, setExecuting] = useState(false);
  const [ddlError, setDdlError] = useState<string | null>(null);

  if (!table) {
    return (
      <div className="flex flex-1 items-center justify-center p-8 text-xs text-[var(--text-muted)]">
        Select a table from the Schema sidebar to inspect or alter its columns and indexes.
      </div>
    );
  }

  const previewOperation = async (title: string, op: LocalDdlOperation) => {
    setDdlError(null);
    const sql = await onBuildDdl(op);
    setPendingDdl({ title, sql });
  };

  const runPendingDdl = async () => {
    if (!pendingDdl) return;
    setExecuting(true);
    setDdlError(null);
    const res = await onExecuteDdl(pendingDdl.sql);
    setExecuting(false);
    if (res.ok) {
      setPendingDdl(null);
      setAddColOpen(false);
      setAddIdxOpen(false);
      setColName("");
      setColDefault("");
      setIdxName("");
      setIdxColumns("");
    } else if (res.needsConfirmation) {
      setPendingDdl(null);
    } else if (res.error) {
      setDdlError(res.error);
    }
  };

  return (
    <div className="flex min-h-0 flex-1 flex-col gap-5 overflow-y-auto bg-[var(--bg-canvas)] p-5 text-xs">
      {/* Columns Section */}
      <section className="rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-surface)]">
        <div className="flex items-center justify-between border-b border-[var(--border-subtle)] px-4 py-3">
          <div>
            <h2 className="text-sm font-semibold text-[var(--text-primary)]">
              {t("schema.columns")} — <span className="font-mono">{table.name}</span>
            </h2>
            <p className="text-[11px] text-[var(--text-muted)]">
              {table.columns.length} columns · {namespace ?? "default"}
            </p>
          </div>
          {!readOnly && (
            <button
              type="button"
              onClick={() => setAddColOpen((v) => !v)}
              className="inline-flex items-center gap-1 rounded-lg bg-[var(--accent-solid)] px-3 py-1.5 text-xs font-semibold text-[var(--accent-fg)] hover:bg-[var(--accent-solid-hover)]"
            >
              <IconPlus size={12} />
              {t("table.addColumn").replace(/^\+\s*/, "")}
            </button>
          )}
        </div>

        {addColOpen && !readOnly && (
          <div className="grid grid-cols-1 gap-2 border-b border-[var(--border-subtle)] bg-[var(--bg-elevated)]/50 p-3 sm:grid-cols-5">
            <input
              type="text"
              aria-label="New column name"
              value={colName}
              onChange={(e) => setColName(e.target.value)}
              placeholder="column_name"
              className="rounded-lg border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2.5 py-1.5 font-mono text-xs"
            />
            <input
              type="text"
              aria-label="New column type"
              value={colType}
              onChange={(e) => setColType(e.target.value)}
              placeholder="TEXT / BIGINT / TIMESTAMPTZ"
              className="rounded-lg border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2.5 py-1.5 font-mono text-xs"
            />
            <input
              type="text"
              aria-label="New column default"
              value={colDefault}
              onChange={(e) => setColDefault(e.target.value)}
              placeholder="DEFAULT (optional)"
              className="rounded-lg border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2.5 py-1.5 font-mono text-xs"
            />
            <label className="inline-flex items-center gap-1.5 px-1 text-xs text-[var(--text-secondary)]">
              <input
                type="checkbox"
                checked={colNullable}
                onChange={(e) => setColNullable(e.target.checked)}
              />
              Nullable
            </label>
            <button
              type="button"
              disabled={!colName.trim()}
              onClick={() =>
                void previewOperation(`Add Column "${colName.trim()}"`, {
                  kind: "add_column",
                  namespace,
                  table: table.name,
                  column: {
                    name: colName.trim(),
                    dataType: colType.trim() || "TEXT",
                    nullable: colNullable,
                    isPrimaryKey: false,
                    defaultExpr: colDefault.trim() || null,
                  },
                })
              }
              className="rounded-lg border border-[var(--accent)] bg-[var(--accent-soft)] px-3 py-1.5 text-xs font-semibold text-[var(--accent)] disabled:opacity-40"
            >
              Preview ALTER
            </button>
          </div>
        )}

        <div className="overflow-x-auto">
          <table className="w-full border-collapse text-left">
            <thead className="border-b border-[var(--border-subtle)] bg-[var(--bg-elevated)]/60 text-[11px] text-[var(--text-secondary)]">
              <tr>
                <th className="px-4 py-2 font-semibold">Column</th>
                <th className="px-4 py-2 font-semibold">Type</th>
                <th className="px-4 py-2 font-semibold">Nullable</th>
                <th className="px-4 py-2 font-semibold">Default</th>
                {!readOnly && <th className="px-4 py-2 text-right font-semibold">Action</th>}
              </tr>
            </thead>
            <tbody className="divide-y divide-[var(--border-subtle)]/70 font-mono text-xs">
              {table.columns.map((c) => (
                <tr key={c.name} className="hover:bg-[var(--bg-hover)]/50">
                  <td className="px-4 py-2.5 font-medium text-[var(--text-primary)]">
                    <span className="inline-flex items-center gap-1.5">
                      {c.is_primary_key && (
                        <span className="inline-flex items-center gap-0.5 rounded bg-[var(--env-staging-soft)] px-1 text-[9px] font-bold text-[var(--env-staging)]">
                          <IconKey size={9} />
                          PK
                        </span>
                      )}
                      {c.name}
                    </span>
                  </td>
                  <td className="px-4 py-2.5 text-[var(--text-secondary)]">{c.data_type}</td>
                  <td className="px-4 py-2.5">
                    <span
                      className={`rounded px-1.5 py-0.5 text-[10px] ${
                        c.nullable
                          ? "bg-[var(--bg-elevated)] text-[var(--text-muted)]"
                          : "bg-[var(--status-info-soft)] text-[var(--status-info)]"
                      }`}
                    >
                      {c.nullable ? "NULL" : "NOT NULL"}
                    </span>
                  </td>
                  <td className="px-4 py-2.5 text-[var(--text-muted)]">
                    {c.default_expr ?? "—"}
                  </td>
                  {!readOnly && (
                    <td className="px-4 py-2.5 text-right">
                      <button
                        type="button"
                        aria-label={`Drop column ${c.name}`}
                        onClick={() =>
                          void previewOperation(`Drop Column "${c.name}"`, {
                            kind: "drop_column",
                            namespace,
                            table: table.name,
                            columnName: c.name,
                          })
                        }
                        className="inline-flex items-center gap-1 rounded-md px-2 py-1 font-sans text-[11px] text-[var(--env-prod)] hover:bg-[var(--env-prod-soft)]"
                      >
                        <IconTrash size={11} />
                        {t("table.dropColumn")}
                      </button>
                    </td>
                  )}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </section>

      {/* Indexes Section */}
      <section className="rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-surface)]">
        <div className="flex items-center justify-between border-b border-[var(--border-subtle)] px-4 py-3">
          <div>
            <h2 className="text-sm font-semibold text-[var(--text-primary)]">
              {t("schema.indexes")}
            </h2>
            <p className="text-[11px] text-[var(--text-muted)]">{table.indexes.length} index(es)</p>
          </div>
          {!readOnly && (
            <button
              type="button"
              onClick={() => setAddIdxOpen((v) => !v)}
              className="inline-flex items-center gap-1 rounded-lg border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-3 py-1.5 text-xs font-medium text-[var(--text-primary)] hover:bg-[var(--bg-hover)]"
            >
              <IconPlus size={12} />
              {t("table.addIndex").replace(/^\+\s*/, "")}
            </button>
          )}
        </div>

        {addIdxOpen && !readOnly && (
          <div className="grid grid-cols-1 gap-2 border-b border-[var(--border-subtle)] bg-[var(--bg-elevated)]/50 p-3 sm:grid-cols-4">
            <input
              type="text"
              aria-label="New index name"
              value={idxName}
              onChange={(e) => setIdxName(e.target.value)}
              placeholder={`idx_${table.name}_col`}
              className="rounded-lg border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2.5 py-1.5 font-mono text-xs"
            />
            <input
              type="text"
              aria-label="Index columns"
              value={idxColumns}
              onChange={(e) => setIdxColumns(e.target.value)}
              placeholder="col1, col2"
              className="rounded-lg border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2.5 py-1.5 font-mono text-xs"
            />
            <label className="inline-flex items-center gap-1.5 px-1 text-xs text-[var(--text-secondary)]">
              <input
                type="checkbox"
                checked={idxUnique}
                onChange={(e) => setIdxUnique(e.target.checked)}
              />
              UNIQUE
            </label>
            <button
              type="button"
              disabled={!idxName.trim() || !idxColumns.trim()}
              onClick={() => {
                const cols = idxColumns
                  .split(",")
                  .map((s) => s.trim())
                  .filter(Boolean);
                if (cols.length === 0) return;
                void previewOperation(`Create Index "${idxName.trim()}"`, {
                  kind: "create_index",
                  namespace,
                  table: table.name,
                  indexName: idxName.trim(),
                  columns: cols,
                  unique: idxUnique,
                });
              }}
              className="rounded-lg border border-[var(--accent)] bg-[var(--accent-soft)] px-3 py-1.5 text-xs font-semibold text-[var(--accent)] disabled:opacity-40"
            >
              Preview CREATE INDEX
            </button>
          </div>
        )}

        {table.indexes.length === 0 ? (
          <div className="p-4 text-[11px] text-[var(--text-muted)]">No secondary indexes defined.</div>
        ) : (
          <div className="divide-y divide-[var(--border-subtle)]/70">
            {table.indexes.map((ix) => (
              <div
                key={ix.name}
                className="flex items-center justify-between gap-2 px-4 py-2.5 font-mono text-xs"
              >
                <div className="flex min-w-0 items-center gap-2">
                  {ix.unique && (
                    <span className="rounded bg-[var(--env-dev-soft)] px-1.5 py-0.5 text-[10px] font-semibold text-[var(--env-dev)]">
                      UNIQUE
                    </span>
                  )}
                  <span className="font-semibold text-[var(--text-primary)]">{ix.name}</span>
                  <span className="truncate text-[var(--text-muted)]">
                    ({ix.columns.join(", ")})
                  </span>
                </div>
                {!readOnly && (
                  <button
                    type="button"
                    onClick={() =>
                      void previewOperation(`Drop Index "${ix.name}"`, {
                        kind: "drop_index",
                        namespace,
                        table: table.name,
                        indexName: ix.name,
                      })
                    }
                    className="rounded-md px-2 py-1 font-sans text-[11px] text-[var(--env-prod)] hover:bg-[var(--env-prod-soft)]"
                  >
                    {t("table.dropIndex")}
                  </button>
                )}
              </div>
            ))}
          </div>
        )}
      </section>

      {/* Safe DDL Preview Modal before execution */}
      <ModalShell
        open={Boolean(pendingDdl)}
        onClose={() => setPendingDdl(null)}
        title={pendingDdl?.title ?? t("table.ddlPreview")}
        maxWidthClass="max-w-xl"
        footer={
          <>
            <button
              type="button"
              onClick={() => setPendingDdl(null)}
              className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-3 py-1.5 text-xs hover:bg-[var(--bg-hover)]"
            >
              {t("conn.cancel")}
            </button>
            <button
              type="button"
              disabled={executing}
              onClick={() => void runPendingDdl()}
              className="rounded-lg bg-[var(--accent-solid)] px-4 py-1.5 text-xs font-semibold text-[var(--accent-fg)] hover:bg-[var(--accent-solid-hover)] disabled:opacity-50"
            >
              {executing ? "Executing…" : t("table.executeDdl")}
            </button>
          </>
        }
      >
        <div className="space-y-3 p-4">
          {ddlError && (
            <div className="rounded-lg border border-[var(--env-prod)]/40 bg-[var(--env-prod-soft)] px-3 py-2 text-xs text-[var(--env-prod)]">
              {ddlError}
            </div>
          )}
          <pre className="overflow-auto rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-3 font-mono text-xs text-[var(--text-primary)]">
            {pendingDdl?.sql}
          </pre>
        </div>
      </ModalShell>
    </div>
  );
}
