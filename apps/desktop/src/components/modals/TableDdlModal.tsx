import { useEffect, useRef } from "react";

import { useToastStore } from "../../store/toastStore";

export interface TableDdlModalProps {
  open: boolean;
  title: string;
  ddl: string | null;
  isLoading: boolean;
  onClose: () => void;
}

export function TableDdlModal({
  open,
  title,
  ddl,
  isLoading,
  onClose,
}: TableDdlModalProps) {
  const closeBtnRef = useRef<HTMLButtonElement | null>(null);
  const dialogRef = useRef<HTMLDivElement | null>(null);
  const previouslyFocusedRef = useRef<HTMLElement | null>(null);
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;

  useEffect(() => {
    if (!open) {
      if (previouslyFocusedRef.current) {
        previouslyFocusedRef.current.focus();
        previouslyFocusedRef.current = null;
      }
      return;
    }
    previouslyFocusedRef.current =
      document.activeElement instanceof HTMLElement ? document.activeElement : null;
    requestAnimationFrame(() => closeBtnRef.current?.focus());
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        onCloseRef.current();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [open]);

  if (!open) {
    return null;
  }

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label={`Table DDL ${title}`}
      className="fixed inset-0 z-[60] flex items-center justify-center bg-slate-900/40 p-6 backdrop-blur-xs dark:bg-slate-950/75"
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
        className="flex max-h-[80vh] w-full max-w-2xl flex-col overflow-hidden rounded-lg border border-slate-300 bg-white shadow-2xl dark:border-slate-700 dark:bg-slate-900"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex items-center justify-between border-b border-slate-200 px-4 py-3 dark:border-slate-800">
          <h3 className="font-mono text-sm font-semibold text-slate-900 dark:text-slate-100">
            DDL — {title}
          </h3>
          <div className="flex items-center gap-2">
            {ddl ? (
              <button
                type="button"
                onClick={() => {
                  if (typeof navigator !== "undefined" && navigator.clipboard?.writeText) {
                    void navigator.clipboard.writeText(ddl).catch(() => undefined);
                  }
                  useToastStore.getState().pushToast("Copied DDL to clipboard", "info", 2000);
                }}
                className="rounded border border-slate-300 bg-white px-2 py-1 text-xs text-slate-700 hover:bg-slate-100 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-300 dark:hover:bg-slate-800"
              >
                Copy DDL
              </button>
            ) : null}
            <button
              ref={closeBtnRef}
              type="button"
              onClick={onClose}
              className="rounded border border-slate-300 bg-white px-2 py-1 text-xs text-slate-700 hover:bg-slate-100 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-300 dark:hover:bg-slate-800"
            >
              Close
            </button>
          </div>
        </div>

        <pre className="min-h-40 flex-1 overflow-auto bg-slate-100 p-4 font-mono text-xs leading-relaxed text-slate-900 dark:bg-slate-950 dark:text-emerald-300">
          {isLoading ? "Loading DDL..." : (ddl || "-- DDL unavailable for this table.")}
        </pre>
      </div>
    </div>
  );
}
