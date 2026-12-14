import { useMemo } from "react";

import { useI18n } from "../../i18n";
import { type ScriptOutlineItem, parseScriptStructure } from "../../utils/sqlExecutionScope";
import { IconList, IconPlay } from "../ui/Icons";
import { PopoverMenu } from "../ui/PopoverMenu";

export interface ScriptStructurePopoverProps {
  sql: string;
  disabled?: boolean | undefined;
  onJumpTo: (item: ScriptOutlineItem) => void;
  onRunItem: (item: ScriptOutlineItem) => void;
}

export function ScriptStructurePopover({
  sql,
  disabled = false,
  onJumpTo,
  onRunItem,
}: ScriptStructurePopoverProps) {
  const { t } = useI18n();
  const items = useMemo(() => parseScriptStructure(sql), [sql]);

  return (
    <PopoverMenu
      align="right"
      widthClass="w-80"
      trigger={({ toggle }) => (
        <button
          type="button"
          onClick={toggle}
          title={t("outline.title")}
          aria-label={t("editor.outline")}
          className="inline-flex items-center gap-1 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2 py-1 text-xs text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
        >
          <IconList size={12} />
          <span className="hidden lg:inline">{t("editor.outline")}</span>
          {items.length > 1 ? (
            <span className="font-mono text-[10px] tabular-nums text-[var(--text-muted)]">
              {items.length}
            </span>
          ) : null}
        </button>
      )}
    >
      {({ close }) => (
        <div data-testid="script-structure-popover" className="px-1 text-xs">
          <div className="flex items-center justify-between px-2 py-1 text-[10px] font-semibold tracking-wide text-[var(--text-muted)] uppercase">
            <span>{t("outline.title")}</span>
            <span className="font-mono tabular-nums">{items.length}</span>
          </div>
          {items.length === 0 ? (
            <div className="px-2 py-3 text-center text-[11px] text-[var(--text-muted)]">
              {t("outline.empty")}
            </div>
          ) : (
            <div className="max-h-72 space-y-0.5 overflow-y-auto">
              {items.map((item) => (
                <div
                  key={`${item.index}-${item.startOffset}`}
                  className="group flex items-center justify-between gap-1.5 rounded-lg px-2 py-1.5 hover:bg-[var(--bg-hover)]"
                >
                  <button
                    type="button"
                    onClick={() => {
                      onJumpTo(item);
                      close();
                    }}
                    className="min-w-0 flex-1 text-left"
                  >
                    <div className="flex items-center gap-1.5">
                      <span className="shrink-0 rounded bg-[var(--bg-elevated)] px-1 py-0.5 font-mono text-[9px] font-semibold text-[var(--accent)]">
                        {item.kind}
                      </span>
                      <span className="truncate font-medium text-[var(--text-primary)]">
                        {item.label}
                      </span>
                      <span className="ml-auto shrink-0 font-mono text-[10px] tabular-nums text-[var(--text-muted)]">
                        {t("outline.line", { line: item.line })}
                      </span>
                    </div>
                    <div className="mt-0.5 truncate font-mono text-[10px] text-[var(--text-muted)]">
                      {item.preview}
                    </div>
                  </button>
                  <button
                    type="button"
                    disabled={disabled}
                    aria-label={`${t("outline.run")} ${item.label}`}
                    title={t("outline.run")}
                    onClick={() => {
                      onRunItem(item);
                      close();
                    }}
                    className="shrink-0 rounded p-1 text-[var(--text-muted)] hover:bg-[var(--accent-soft)] hover:text-[var(--accent)] disabled:opacity-35"
                  >
                    <IconPlay size={10} />
                  </button>
                </div>
              ))}
            </div>
          )}
        </div>
      )}
    </PopoverMenu>
  );
}
