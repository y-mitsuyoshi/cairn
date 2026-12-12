import { useI18n } from "../../i18n";
import { useStagingStore } from "../../store/stagingStore";
import { IconCheck, IconClose } from "../ui/Icons";

export interface PendingChangesBarProps {
  readOnly: boolean;
  isProduction?: boolean | undefined;
  onPreviewSql: () => void;
  onCommitDirect: () => void;
}

/**
 * TablePlus-inspired slim warm-ochre Pending Changes dock mounted right above StatusBar
 * whenever local staged edits, inserts, or deletes exist.
 */
export function PendingChangesBar({
  readOnly,
  isProduction = false,
  onPreviewSql,
  onCommitDirect,
}: PendingChangesBarProps) {
  const { t } = useI18n();
  const tableName = useStagingStore((s) => s.tableName);
  const updates = useStagingStore((s) => s.updates);
  const inserts = useStagingStore((s) => s.inserts);
  const deletes = useStagingStore((s) => s.deletes);
  const clearAll = useStagingStore((s) => s.clearAll);

  const count =
    Object.keys(updates).length + inserts.length + Object.keys(deletes).length;

  if (count === 0) {
    return null;
  }

  return (
    <div
      role="region"
      aria-label="Pending staged changes"
      className={`flex shrink-0 items-center justify-between gap-3 border-t px-4 py-1.5 text-xs ${
        isProduction
          ? "border-[var(--env-prod)]/40 bg-[var(--env-prod-soft)] text-[var(--text-primary)]"
          : "border-[var(--env-staging)]/40 bg-[var(--env-staging-soft)] text-[var(--text-primary)]"
      }`}
    >
      <div className="flex min-w-0 items-center gap-2">
        <span
          className="h-2 w-2 shrink-0 rounded-full"
          style={{
            backgroundColor: isProduction ? "var(--env-prod)" : "var(--env-staging)",
          }}
        />
        <span className="truncate font-medium">
          {t("staging.pending", { count, table: tableName })}
        </span>
      </div>

      <div className="flex shrink-0 items-center gap-1.5">
        <button
          type="button"
          onClick={onPreviewSql}
          className="rounded-md border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2.5 py-1 text-[11px] font-medium text-[var(--text-primary)] hover:bg-[var(--bg-hover)]"
        >
          {t("staging.previewSql")}
        </button>
        <button
          type="button"
          onClick={clearAll}
          className="inline-flex items-center gap-1 rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2.5 py-1 text-[11px] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
        >
          <IconClose size={11} />
          {t("staging.discard")}
        </button>
        <button
          type="button"
          disabled={readOnly}
          onClick={onCommitDirect}
          className="inline-flex items-center gap-1 rounded-md bg-[var(--accent-solid)] px-3 py-1 text-[11px] font-semibold text-[var(--accent-fg)] hover:bg-[var(--accent-solid-hover)] disabled:opacity-40"
        >
          <IconCheck size={12} />
          {t("staging.commit")}
        </button>
      </div>
    </div>
  );
}
