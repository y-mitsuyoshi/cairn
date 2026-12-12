import { useMemo, useState } from "react";

import { useI18n } from "../../i18n";
import type { EngineId, TableMeta } from "../../ipc/tauriClient";
import type { WorkspaceTab } from "../../store/sessionStore";
import { useToastStore } from "../../store/toastStore";
import { type SpannerDialectKind, diffTableSchemasLocal } from "../../utils/sqlUtils";
import { IconCopy } from "../ui/Icons";
import { ModalShell } from "../ui/ModalShell";

export interface SchemaDiffModalProps {
  open: boolean;
  tabs: WorkspaceTab[];
  engine: EngineId;
  spannerDialect?: SpannerDialectKind | undefined;
  onClose: () => void;
  onOpenSqlInEditor: (sql: string) => void;
}

interface TableOption {
  key: string;
  label: string;
  namespace: string;
  table: TableMeta;
}

export function SchemaDiffModal({
  open,
  tabs,
  engine,
  spannerDialect,
  onClose,
  onOpenSqlInEditor,
}: SchemaDiffModalProps) {
  const { t } = useI18n();

  const options = useMemo<TableOption[]>(() => {
    const out: TableOption[] = [];
    for (const tab of tabs) {
      if (!tab.schema) continue;
      for (const ns of tab.schema.namespaces) {
        for (const tbl of ns.tables) {
          out.push({
            key: `${tab.id}::${ns.name}::${tbl.name}`,
            label: `${tab.title} · ${ns.name}.${tbl.name}`,
            namespace: ns.name,
            table: tbl,
          });
        }
      }
    }
    return out;
  }, [tabs]);

  const [sourceKey, setSourceKey] = useState<string>("");
  const [targetKey, setTargetKey] = useState<string>("");
  const [diffsOnly, setDiffsOnly] = useState(false);

  const effectiveSource =
    options.find((o) => o.key === sourceKey) ?? options[0] ?? null;
  const effectiveTarget =
    options.find((o) => o.key === targetKey) ?? options[1] ?? options[0] ?? null;

  const diff = useMemo(() => {
    if (!effectiveSource || !effectiveTarget) return null;
    return diffTableSchemasLocal(
      effectiveSource.table,
      effectiveTarget.table,
      engine,
      effectiveTarget.namespace,
      spannerDialect,
    );
  }, [effectiveSource, effectiveTarget, engine, spannerDialect]);

  const visibleCols = useMemo(() => {
    if (!diff) return [];
    return diffsOnly ? diff.columns.filter((c) => c.kind !== "unchanged") : diff.columns;
  }, [diff, diffsOnly]);

  const migrationText = diff?.migrationSql.join("\n\n") ?? "";

  const copySql = () => {
    if (!migrationText) return;
    if (typeof navigator !== "undefined" && navigator.clipboard) {
      void navigator.clipboard.writeText(migrationText).catch(() => undefined);
    }
    useToastStore.getState().pushToast("Copied migration SQL", "info", 2000);
  };

  return (
    <ModalShell
      open={open}
      onClose={onClose}
      title={t("diff.schemaTitle")}
      subtitle="Compare table structures across any open tabs and preview migration DDL (never auto-executed)"
      maxWidthClass="max-w-4xl"
      ariaLabel="Compare Table Schemas"
    >
      <div className="space-y-4 p-4 text-xs">
        {options.length === 0 ? (
          <div className="rounded-xl border border-dashed border-[var(--border-subtle)] p-8 text-center text-[var(--text-muted)]">
            Connect to at least one SQL database with tables to compare schemas.
          </div>
        ) : (
          <>
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
              <div>
                <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
                  {t("diff.source")} (Desired)
                </label>
                <select
                  aria-label="Source table"
                  value={effectiveSource?.key ?? ""}
                  onChange={(e) => setSourceKey(e.target.value)}
                  className="w-full rounded-lg border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-2.5 py-1.5 font-mono text-xs"
                >
                  {options.map((o) => (
                    <option key={o.key} value={o.key}>
                      {o.label}
                    </option>
                  ))}
                </select>
              </div>
              <div>
                <label className="mb-1 block text-[11px] font-medium text-[var(--text-secondary)]">
                  {t("diff.target")} (To Migrate)
                </label>
                <select
                  aria-label="Target table"
                  value={effectiveTarget?.key ?? ""}
                  onChange={(e) => setTargetKey(e.target.value)}
                  className="w-full rounded-lg border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-2.5 py-1.5 font-mono text-xs"
                >
                  {options.map((o) => (
                    <option key={o.key} value={o.key}>
                      {o.label}
                    </option>
                  ))}
                </select>
              </div>
            </div>

            <div className="flex items-center justify-between">
              <label className="inline-flex cursor-pointer items-center gap-1.5 text-xs text-[var(--text-secondary)]">
                <input
                  type="checkbox"
                  checked={diffsOnly}
                  onChange={(e) => setDiffsOnly(e.target.checked)}
                />
                {t("diff.differencesOnly")}
              </label>
              <span className="text-[11px] text-[var(--text-muted)]">
                {diff ? diff.columns.filter((c) => c.kind !== "unchanged").length : 0} difference(s)
              </span>
            </div>

            <div className="overflow-hidden rounded-xl border border-[var(--border-subtle)]">
              <table className="w-full border-collapse text-left font-mono text-xs">
                <thead className="border-b border-[var(--border-subtle)] bg-[var(--bg-elevated)] text-[11px] text-[var(--text-secondary)]">
                  <tr>
                    <th className="px-3 py-2 font-semibold">Column</th>
                    <th className="px-3 py-2 font-semibold">Status</th>
                    <th className="px-3 py-2 font-semibold">Source</th>
                    <th className="px-3 py-2 font-semibold">Target</th>
                  </tr>
                </thead>
                <tbody className="divide-y divide-[var(--border-subtle)]/70">
                  {visibleCols.length === 0 ? (
                    <tr>
                      <td colSpan={4} className="p-4 text-center font-sans text-[var(--text-muted)]">
                        {t("diff.noDifferences")}
                      </td>
                    </tr>
                  ) : (
                    visibleCols.map((c) => (
                      <tr
                        key={c.columnName}
                        className={
                          c.kind === "added"
                            ? "bg-[var(--env-dev-soft)]/60"
                            : c.kind === "removed"
                              ? "bg-[var(--env-prod-soft)]/60"
                              : c.kind === "changed"
                                ? "bg-[var(--env-staging-soft)]/60"
                                : ""
                        }
                      >
                        <td className="px-3 py-2 font-semibold">{c.columnName}</td>
                        <td className="px-3 py-2 uppercase text-[10px]">{c.kind}</td>
                        <td className="px-3 py-2 text-[var(--text-secondary)]">
                          {c.left
                            ? `${c.left.data_type}${c.left.nullable ? "" : " NOT NULL"}`
                            : "—"}
                        </td>
                        <td className="px-3 py-2 text-[var(--text-secondary)]">
                          {c.right
                            ? `${c.right.data_type}${c.right.nullable ? "" : " NOT NULL"}`
                            : "—"}
                        </td>
                      </tr>
                    ))
                  )}
                </tbody>
              </table>
            </div>

            {/* Migration Preview */}
            <div>
              <div className="mb-1.5 flex items-center justify-between">
                <span className="font-semibold text-[var(--text-primary)]">
                  {t("diff.migrationPreview")}
                </span>
                <div className="flex items-center gap-1.5">
                  <button
                    type="button"
                    disabled={!migrationText}
                    onClick={copySql}
                    className="inline-flex items-center gap-1 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2.5 py-1 text-[11px] hover:bg-[var(--bg-hover)] disabled:opacity-40"
                  >
                    <IconCopy size={11} />
                    {t("diff.copyMigration")}
                  </button>
                  <button
                    type="button"
                    disabled={!migrationText}
                    onClick={() => {
                      onOpenSqlInEditor(migrationText);
                      onClose();
                    }}
                    className="rounded-lg bg-[var(--accent-solid)] px-3 py-1 text-[11px] font-semibold text-[var(--accent-fg)] hover:bg-[var(--accent-solid-hover)] disabled:opacity-40"
                  >
                    {t("diff.openInEditor")}
                  </button>
                </div>
              </div>
              <pre className="max-h-44 overflow-auto rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-3 font-mono text-[11px] text-[var(--text-primary)]">
                {migrationText || "-- Schemas match; no migration statements needed."}
              </pre>
            </div>
          </>
        )}
      </div>
    </ModalShell>
  );
}
