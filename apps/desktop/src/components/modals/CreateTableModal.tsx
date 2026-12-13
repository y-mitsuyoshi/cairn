import { useMemo, useState } from "react";

import { useI18n } from "../../i18n";
import type { EngineId } from "../../ipc/tauriClient";
import {
  type DdlColumnDraft,
  type SpannerDialectKind,
  buildDdlSqlLocal,
} from "../../utils/sqlUtils";
import { IconPlus, IconTrash } from "../ui/Icons";
import { ModalShell } from "../ui/ModalShell";

export interface CreateTableModalProps {
  open: boolean;
  engine: EngineId;
  spannerDialect?: SpannerDialectKind | undefined;
  readOnly: boolean;
  onClose: () => void;
  onExecuteDdl: (
    sql: string,
  ) => Promise<{ ok: boolean; needsConfirmation?: boolean | undefined; error?: string | undefined }>;
}

const DEFAULT_COLUMNS: DdlColumnDraft[] = [
  { name: "id", dataType: "INTEGER", nullable: false, isPrimaryKey: true, defaultExpr: null },
  { name: "name", dataType: "TEXT", nullable: false, isPrimaryKey: false, defaultExpr: null },
  {
    name: "created_at",
    dataType: "TIMESTAMP",
    nullable: false,
    isPrimaryKey: false,
    defaultExpr: "CURRENT_TIMESTAMP",
  },
];

export function CreateTableModal({
  open,
  engine,
  spannerDialect,
  readOnly,
  onClose,
  onExecuteDdl,
}: CreateTableModalProps) {
  const { t } = useI18n();
  const [namespace, setNamespace] = useState("");
  const [tableName, setTableName] = useState("new_table");
  const [columns, setColumns] = useState<DdlColumnDraft[]>(DEFAULT_COLUMNS);
  const [executing, setExecuting] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const validCols = useMemo(
    () => columns.filter((c) => c.name.trim().length > 0),
    [columns],
  );

  const previewSql = useMemo(() => {
    if (!tableName.trim() || validCols.length === 0) return "";
    return buildDdlSqlLocal(
      {
        kind: "create_table",
        namespace: namespace.trim() || null,
        table: tableName.trim(),
        columns: validCols,
      },
      engine,
      spannerDialect,
    );
  }, [namespace, tableName, validCols, engine, spannerDialect]);

  const handleExecute = async () => {
    if (!previewSql || readOnly) return;
    setExecuting(true);
    setError(null);
    const res = await onExecuteDdl(previewSql);
    setExecuting(false);
    if (res.ok || res.needsConfirmation) {
      onClose();
    } else if (res.error) {
      setError(res.error);
    }
  };

  return (
    <ModalShell
      open={open}
      onClose={onClose}
      title={t("table.createTitle")}
      maxWidthClass="max-w-3xl"
      ariaLabel="Create Table"
      footer={
        <>
          <button
            type="button"
            onClick={onClose}
            className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-3 py-1.5 text-xs hover:bg-[var(--bg-hover)]"
          >
            {t("conn.cancel")}
          </button>
          <button
            type="button"
            disabled={readOnly || executing || !previewSql}
            onClick={() => void handleExecute()}
            className="rounded-lg bg-[var(--accent-solid)] px-4 py-1.5 text-xs font-semibold text-[var(--accent-fg)] hover:bg-[var(--accent-solid-hover)] disabled:opacity-40"
          >
            {executing ? "Creating…" : t("table.executeDdl")}
          </button>
        </>
      }
    >
      <div className="space-y-4 p-4 text-xs">
        {error && (
          <div className="rounded-lg border border-[var(--env-prod)]/40 bg-[var(--env-prod-soft)] px-3 py-2 text-[var(--env-prod)]">
            {error}
          </div>
        )}

        <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
          <div>
            <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
              Schema / Namespace (optional)
            </label>
            <input
              type="text"
              value={namespace}
              onChange={(e) => setNamespace(e.target.value)}
              placeholder="public"
              className="w-full rounded-lg border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-2.5 py-1.5 font-mono text-xs"
            />
          </div>
          <div className="sm:col-span-2">
            <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
              Table Name
            </label>
            <input
              type="text"
              aria-label="Create table name"
              value={tableName}
              onChange={(e) => setTableName(e.target.value)}
              className="w-full rounded-lg border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-2.5 py-1.5 font-mono text-xs"
            />
          </div>
        </div>

        <div className="space-y-2">
          <div className="flex items-center justify-between">
            <span className="font-semibold text-[var(--text-primary)]">{t("schema.columns")}</span>
            <button
              type="button"
              onClick={() =>
                setColumns((prev) => [
                  ...prev,
                  {
                    name: `col_${prev.length + 1}`,
                    dataType: "TEXT",
                    nullable: true,
                    isPrimaryKey: false,
                    defaultExpr: null,
                  },
                ])
              }
              className="inline-flex items-center gap-1 rounded-lg border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2.5 py-1 text-[11px] hover:bg-[var(--bg-hover)]"
            >
              <IconPlus size={11} />
              {t("table.addColumn").replace(/^\+\s*/, "")}
            </button>
          </div>

          <div className="space-y-1.5">
            {columns.map((col, idx) => (
              <div
                key={idx}
                className="grid grid-cols-12 items-center gap-1.5 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-2"
              >
                <input
                  type="text"
                  aria-label={`Column ${idx + 1} name`}
                  value={col.name}
                  onChange={(e) =>
                    setColumns((prev) =>
                      prev.map((c, i) => (i === idx ? { ...c, name: e.target.value } : c)),
                    )
                  }
                  placeholder="name"
                  className="col-span-3 rounded border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 py-1 font-mono text-[11px]"
                />
                <input
                  type="text"
                  aria-label={`Column ${idx + 1} type`}
                  value={col.dataType}
                  onChange={(e) =>
                    setColumns((prev) =>
                      prev.map((c, i) => (i === idx ? { ...c, dataType: e.target.value } : c)),
                    )
                  }
                  placeholder="TEXT"
                  className="col-span-3 rounded border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 py-1 font-mono text-[11px]"
                />
                <input
                  type="text"
                  value={col.defaultExpr ?? ""}
                  onChange={(e) =>
                    setColumns((prev) =>
                      prev.map((c, i) =>
                        i === idx ? { ...c, defaultExpr: e.target.value || null } : c,
                      ),
                    )
                  }
                  placeholder="Default"
                  className="col-span-3 rounded border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 py-1 font-mono text-[11px]"
                />
                <label className="col-span-1 inline-flex items-center justify-center gap-1 text-[10px]">
                  <input
                    type="checkbox"
                    checked={col.isPrimaryKey}
                    onChange={(e) =>
                      setColumns((prev) =>
                        prev.map((c, i) =>
                          i === idx ? { ...c, isPrimaryKey: e.target.checked } : c,
                        ),
                      )
                    }
                  />
                  PK
                </label>
                <label className="col-span-1 inline-flex items-center justify-center gap-1 text-[10px]">
                  <input
                    type="checkbox"
                    checked={col.nullable}
                    onChange={(e) =>
                      setColumns((prev) =>
                        prev.map((c, i) => (i === idx ? { ...c, nullable: e.target.checked } : c)),
                      )
                    }
                  />
                  Null
                </label>
                <button
                  type="button"
                  aria-label={`Remove column ${idx + 1}`}
                  disabled={columns.length <= 1}
                  onClick={() => setColumns((prev) => prev.filter((_, i) => i !== idx))}
                  className="col-span-1 flex justify-center rounded p-1 text-[var(--env-prod)] hover:bg-[var(--env-prod-soft)] disabled:opacity-30"
                >
                  <IconTrash size={12} />
                </button>
              </div>
            ))}
          </div>
        </div>

        <div>
          <div className="mb-1 text-[11px] font-semibold text-[var(--text-secondary)]">
            {t("table.ddlPreview")}
          </div>
          <pre className="max-h-48 overflow-auto rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-3 font-mono text-[11px] text-[var(--text-primary)]">
            {previewSql || "-- Enter a table name and at least one column."}
          </pre>
        </div>
      </div>
    </ModalShell>
  );
}
