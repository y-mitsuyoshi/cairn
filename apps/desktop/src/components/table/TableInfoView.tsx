import { useEffect, useState } from "react";

import { useI18n } from "../../i18n";
import type { TableInfoSummary, TableMeta } from "../../ipc/tauriClient";
import { useToastStore } from "../../store/toastStore";
import type { LocalDdlOperation } from "../../utils/sqlUtils";
import { IconAlertTriangle, IconCopy, IconDownload, IconRefresh } from "../ui/Icons";

export interface TableInfoViewProps {
  namespace: string | null;
  table: TableMeta | null;
  tableInfo: TableInfoSummary | null;
  loading: boolean;
  readOnly: boolean;
  onRefresh: () => void;
  onExportSqlDump: () => void;
  onBuildDdl: (op: LocalDdlOperation) => Promise<string>;
  onExecuteDdl: (
    sql: string,
  ) => Promise<{ ok: boolean; needsConfirmation?: boolean | undefined; error?: string | undefined }>;
}

function formatBytes(bytes?: number | null): string {
  if (bytes === null || bytes === undefined) return "—";
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

export function TableInfoView({
  namespace,
  table,
  tableInfo,
  loading,
  readOnly,
  onRefresh,
  onExportSqlDump,
  onBuildDdl,
  onExecuteDdl,
}: TableInfoViewProps) {
  const { t } = useI18n();
  const [confirmName, setConfirmName] = useState("");
  const [busyDanger, setBusyDanger] = useState(false);
  const [dangerError, setDangerError] = useState<string | null>(null);

  useEffect(() => {
    setConfirmName("");
    setDangerError(null);
  }, [table?.name, namespace]);

  if (!table) {
    return (
      <div className="flex flex-1 items-center justify-center p-8 text-xs text-[var(--text-muted)]">
        Select a table from the Schema sidebar to inspect row counts, storage size, and DDL.
      </div>
    );
  }

  const confirmedMatch = confirmName.trim() === table.name;

  const copyDdl = () => {
    const ddl = tableInfo?.ddl ?? "";
    if (!ddl) return;
    if (typeof navigator !== "undefined" && navigator.clipboard) {
      void navigator.clipboard.writeText(ddl).catch(() => undefined);
    }
    useToastStore.getState().pushToast("Copied table DDL", "info", 2000);
  };

  const runDanger = async (kind: "truncate_table" | "drop_table") => {
    if (!confirmedMatch || readOnly) return;
    setBusyDanger(true);
    setDangerError(null);
    const sql = await onBuildDdl({ kind, namespace, table: table.name });
    const res = await onExecuteDdl(sql);
    setBusyDanger(false);
    if (res.ok || res.needsConfirmation) {
      setConfirmName("");
    } else if (res.error) {
      setDangerError(res.error);
    }
  };

  return (
    <div className="flex min-h-0 flex-1 flex-col gap-5 overflow-y-auto bg-[var(--bg-canvas)] p-5 text-xs">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div>
          <h2 className="text-sm font-semibold text-[var(--text-primary)]">
            {t("table.infoTitle")} — <span className="font-mono">{table.name}</span>
          </h2>
          <p className="text-[11px] text-[var(--text-muted)]">
            {namespace ?? "default"} · {tableInfo?.engineName ?? tableInfo?.engine ?? table.kind}
            {tableInfo?.collation ? ` · ${tableInfo.collation}` : ""}
          </p>
        </div>

        <div className="flex items-center gap-2">
          <button
            type="button"
            disabled={loading}
            onClick={onRefresh}
            className="inline-flex items-center gap-1 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2.5 py-1.5 text-xs hover:bg-[var(--bg-hover)] disabled:opacity-50"
          >
            <IconRefresh size={12} className={loading ? "animate-spin" : ""} />
            {t("schema.refresh")}
          </button>
          <button
            type="button"
            onClick={onExportSqlDump}
            className="inline-flex items-center gap-1 rounded-lg bg-[var(--accent-solid)] px-3 py-1.5 text-xs font-semibold text-[var(--accent-fg)] hover:bg-[var(--accent-solid-hover)]"
          >
            <IconDownload size={12} />
            {t("tools.exportDump")}
          </button>
        </div>
      </div>

      {/* KPI Cards */}
      <div className="grid grid-cols-2 gap-3 sm:grid-cols-4">
        <div className="rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-3.5">
          <div className="text-[11px] text-[var(--text-muted)]">{t("table.rowCount")}</div>
          <div className="mt-1 font-mono text-lg font-semibold tabular-nums text-[var(--text-primary)]">
            {(() => {
              if (loading) return "…";
              const count = tableInfo?.exactRowCount ?? tableInfo?.rowCount;
              if (count === null || count === undefined) return "—";
              return `${tableInfo?.rowCountIsEstimate ? "~" : ""}${count.toLocaleString()}`;
            })()}
          </div>
        </div>
        <div className="rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-3.5">
          <div className="text-[11px] text-[var(--text-muted)]">{t("table.dataSize")}</div>
          <div className="mt-1 font-mono text-lg font-semibold tabular-nums text-[var(--text-primary)]">
            {formatBytes(tableInfo?.dataSizeBytes)}
          </div>
        </div>
        <div className="rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-3.5">
          <div className="text-[11px] text-[var(--text-muted)]">{t("table.indexSize")}</div>
          <div className="mt-1 font-mono text-lg font-semibold tabular-nums text-[var(--text-primary)]">
            {formatBytes(tableInfo?.indexSizeBytes)}
          </div>
        </div>
        <div className="rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-3.5">
          <div className="text-[11px] text-[var(--text-muted)]">{t("table.totalSize")}</div>
          <div className="mt-1 font-mono text-lg font-semibold tabular-nums text-[var(--text-primary)]">
            {formatBytes(tableInfo?.totalSizeBytes)}
          </div>
        </div>
      </div>

      {/* DDL Card */}
      <section className="rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-surface)]">
        <div className="flex items-center justify-between border-b border-[var(--border-subtle)] px-4 py-2.5">
          <span className="font-semibold text-[var(--text-primary)]">CREATE TABLE DDL</span>
          <button
            type="button"
            disabled={!tableInfo?.ddl}
            onClick={copyDdl}
            className="inline-flex items-center gap-1 rounded-md border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2 py-1 text-[11px] hover:bg-[var(--bg-hover)] disabled:opacity-40"
          >
            <IconCopy size={11} />
            {t("common.copy")}
          </button>
        </div>
        <pre className="max-h-72 overflow-auto p-4 font-mono text-xs text-[var(--text-primary)]">
          {loading ? t("common.loading") : (tableInfo?.ddl ?? "-- DDL unavailable for this engine.")}
        </pre>
      </section>

      {/* Danger Zone (Guarded by exact table name + disabled in Read-Only) */}
      <section className="rounded-xl border border-[var(--env-prod)]/40 bg-[var(--env-prod-soft)]/50 p-4">
        <div className="flex items-center gap-2 text-xs font-semibold text-[var(--env-prod)]">
          <IconAlertTriangle size={14} />
          {t("table.dangerZone")}
        </div>
        <p className="mt-1 text-[11px] text-[var(--text-secondary)]">
          {readOnly
            ? "Destructive table actions are disabled while Read-Only mode is active."
            : t("table.typeToConfirm", { name: table.name })}
        </p>
        {!readOnly && (
          <div className="mt-3 space-y-2">
            {dangerError ? (
              <div
                role="alert"
                className="rounded-lg border border-[var(--env-prod)]/40 bg-[var(--bg-surface)] px-2.5 py-1.5 text-xs text-[var(--env-prod)]"
              >
                {dangerError}
              </div>
            ) : null}
            <div className="flex flex-wrap items-center gap-2">
              <input
                type="text"
                aria-label="Confirm destructive table name"
                value={confirmName}
                onChange={(e) => setConfirmName(e.target.value)}
                placeholder={table.name}
                className="w-56 rounded-lg border border-[var(--env-prod)]/40 bg-[var(--bg-surface)] px-2.5 py-1.5 font-mono text-xs"
              />
              <button
                type="button"
                disabled={!confirmedMatch || busyDanger}
                onClick={() => void runDanger("truncate_table")}
                className="rounded-lg border border-[var(--env-prod)]/60 bg-[var(--bg-surface)] px-3 py-1.5 text-xs font-semibold text-[var(--env-prod)] hover:bg-[var(--env-prod-soft)] disabled:opacity-40"
              >
                {t("table.truncateTable")}
              </button>
              <button
                type="button"
                disabled={!confirmedMatch || busyDanger}
                onClick={() => void runDanger("drop_table")}
                className="rounded-lg bg-[var(--env-prod)] px-3 py-1.5 text-xs font-semibold text-white hover:opacity-90 disabled:opacity-40"
              >
                {t("table.dropTable")}
              </button>
            </div>
          </div>
        )}
      </section>
    </div>
  );
}
