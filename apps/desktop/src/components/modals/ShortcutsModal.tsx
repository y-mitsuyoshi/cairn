import { useI18n } from "../../i18n";
import { APP_SHORTCUTS } from "../../utils/platform";
import { Kbd } from "../ui/Kbd";
import { ModalShell } from "../ui/ModalShell";

export interface ShortcutsModalProps {
  open: boolean;
  onClose: () => void;
}

const GROUPS = ["General", "Workspace", "SQL Editor", "Data Grid"] as const;

export function ShortcutsModal({ open, onClose }: ShortcutsModalProps) {
  const { t } = useI18n();

  return (
    <ModalShell
      open={open}
      onClose={onClose}
      title={t("shortcuts.title")}
      subtitle="Platform-aware keyboard shortcuts for fast navigation"
      maxWidthClass="max-w-2xl"
      ariaLabel="Keyboard Shortcuts"
    >
      <div className="grid grid-cols-1 gap-4 p-4 sm:grid-cols-2">
        {GROUPS.map((grp) => (
          <div
            key={grp}
            className="rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)]/70 p-3"
          >
            <h3 className="mb-2 text-[11px] font-semibold tracking-wide text-[var(--text-muted)] uppercase">
              {grp}
            </h3>
            <ul className="space-y-2 text-xs">
              {APP_SHORTCUTS.filter((s) => s.group === grp).map((entry) => (
                <li key={entry.id} className="flex items-center justify-between gap-2">
                  <span className="text-[var(--text-primary)]">{entry.label}</span>
                  <Kbd shortcut={entry.shortcut} />
                </li>
              ))}
            </ul>
          </div>
        ))}
      </div>
    </ModalShell>
  );
}
