import { useEffect, useId, useRef } from "react";

import { useI18n } from "../../i18n";
import { copyTextWithToast } from "../../utils/clipboard";
import { isTopEscapeLayer, popEscapeLayer, pushEscapeLayer } from "../ui/ModalShell";

export interface TableDdlModalProps {
  open: boolean;
  title: string;
  ddl: string | null;
  error?: string | null | undefined;
  isLoading: boolean;
  onClose: () => void;
}

export function TableDdlModal({
  open,
  title,
  ddl,
  error = null,
  isLoading,
  onClose,
}: TableDdlModalProps) {
  const { t } = useI18n();
  const headingId = useId();
  const closeBtnRef = useRef<HTMLButtonElement | null>(null);
  const dialogRef = useRef<HTMLDivElement | null>(null);
  const previouslyFocusedRef = useRef<HTMLElement | null>(null);
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;

  useEffect(() => {
    if (!open) {
      if (previouslyFocusedRef.current?.isConnected) {
        previouslyFocusedRef.current.focus();
      }
      previouslyFocusedRef.current = null;
      return;
    }
    const layerToken = Symbol("table-ddl-modal");
    pushEscapeLayer(layerToken);
    previouslyFocusedRef.current =
      document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const rafId = requestAnimationFrame(() => closeBtnRef.current?.focus());
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape" && isTopEscapeLayer(layerToken)) {
        e.preventDefault();
        e.stopPropagation();
        onCloseRef.current();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => {
      popEscapeLayer(layerToken);
      cancelAnimationFrame(rafId);
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [open]);

  if (!open) {
    return null;
  }

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-labelledby={headingId}
      className="fixed inset-0 z-[60] flex items-center justify-center bg-black/50 p-6 backdrop-blur-[2px]"
      onClick={onClose}
      onKeyDown={(e) => {
        if (e.key === "Tab" && dialogRef.current) {
          const focusables = dialogRef.current.querySelectorAll<HTMLElement>(
            'button:not([disabled]), [tabindex]:not([tabindex="-1"])',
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
        style={{ boxShadow: "var(--shadow-modal)" }}
        className="flex max-h-[80vh] w-full max-w-2xl flex-col overflow-hidden rounded-xl border border-[var(--border-strong)] bg-[var(--bg-surface)] text-[var(--text-primary)]"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex items-center justify-between border-b border-[var(--border-subtle)] bg-[var(--bg-elevated)]/60 px-4 py-3">
          <h3 id={headingId} className="font-mono text-sm font-semibold text-[var(--text-primary)]">
            {t("modal.tableDdl")} — {title}
          </h3>
          <div className="flex items-center gap-2">
            {ddl ? (
              <button
                type="button"
                onClick={() => {
                  void copyTextWithToast(ddl, t("grid.copiedItem", { label: "DDL" }), 2000);
                }}
                className="rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 py-1 text-xs text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
              >
                {t("common.copy")} DDL
              </button>
            ) : null}
            <button
              ref={closeBtnRef}
              type="button"
              onClick={onClose}
              className="rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 py-1 text-xs text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
            >
              {t("common.close")}
            </button>
          </div>
        </div>

        {error && !isLoading ? (
          <div
            role="alert"
            className="m-4 rounded-lg border border-[var(--env-prod)]/40 bg-[var(--env-prod-soft)] p-3 font-mono text-xs text-[var(--env-prod)]"
          >
            {error}
          </div>
        ) : (
          <pre className="min-h-40 flex-1 overflow-auto bg-[var(--bg-canvas)] p-4 font-mono text-xs leading-relaxed text-[var(--text-primary)]">
            {isLoading ? t("common.loading") : (ddl || "-- DDL unavailable for this table.")}
          </pre>
        )}
      </div>
    </div>
  );
}
