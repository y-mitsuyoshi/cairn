import { type ReactNode, useEffect, useRef } from "react";

import { IconClose } from "./Icons";

export interface ModalShellProps {
  open: boolean;
  onClose: () => void;
  title?: string | undefined;
  subtitle?: string | undefined;
  headerRight?: ReactNode | undefined;
  footer?: ReactNode | undefined;
  maxWidthClass?: string | undefined;
  heightClass?: string | undefined;
  ariaLabel?: string | undefined;
  children: ReactNode;
  /** Render as a right-hand slide-over drawer instead of centered dialog. */
  variant?: "modal" | "drawer" | undefined;
  /** Disable default header when the child provides its own custom top bar (e.g. CommandPalette). */
  hideHeader?: boolean | undefined;
}

function getFocusableElements(container: HTMLElement): HTMLElement[] {
  const selector =
    'a[href], button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])';
  return Array.from(container.querySelectorAll<HTMLElement>(selector)).filter(
    (el) => el.offsetParent !== null || el === document.activeElement,
  );
}

/**
 * Accessible Warm Cairn Studio Modal / Drawer shell.
 * Fixes the Escape-before-click bug by listening on `window`, auto-focusing the dialog container
 * on open, trapping `Tab` navigation, and restoring previous focus on close.
 */
export function ModalShell({
  open,
  onClose,
  title,
  subtitle,
  headerRight,
  footer,
  maxWidthClass = "max-w-3xl",
  heightClass = "max-h-[88vh]",
  ariaLabel,
  children,
  variant = "modal",
  hideHeader = false,
}: ModalShellProps) {
  const dialogRef = useRef<HTMLDivElement | null>(null);
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;

  useEffect(() => {
    if (!open) return;

    const prevFocused =
      typeof document !== "undefined" && document.activeElement instanceof HTMLElement
        ? document.activeElement
        : null;

    // Auto-focus first input/button or the dialog container itself on open so Escape & Tab work immediately.
    const rafId =
      typeof requestAnimationFrame === "function"
        ? requestAnimationFrame(() => {
            const dlg = dialogRef.current;
            if (!dlg) return;
            if (dlg.contains(document.activeElement)) return;
            const autoInput = dlg.querySelector<HTMLElement>(
              "input:not([disabled]), textarea:not([disabled]), select:not([disabled])",
            );
            if (autoInput) {
              autoInput.focus();
            } else {
              dlg.focus();
            }
          })
        : null;

    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        onCloseRef.current();
        return;
      }
      if (e.key === "Tab" && dialogRef.current) {
        const focusables = getFocusableElements(dialogRef.current);
        if (focusables.length === 0) return;
        const first = focusables[0];
        const last = focusables[focusables.length - 1];
        if (!first || !last) return;
        if (e.shiftKey && document.activeElement === first) {
          e.preventDefault();
          last.focus();
        } else if (!e.shiftKey && document.activeElement === last) {
          e.preventDefault();
          first.focus();
        }
      }
    };

    window.addEventListener("keydown", handleKeyDown);
    return () => {
      if (rafId !== null && typeof cancelAnimationFrame === "function") {
        cancelAnimationFrame(rafId);
      }
      window.removeEventListener("keydown", handleKeyDown);
      if (prevFocused && typeof prevFocused.focus === "function" && prevFocused.isConnected) {
        prevFocused.focus();
      }
    };
  }, [open]);

  if (!open) return null;

  const isDrawer = variant === "drawer";

  return (
    <div
      className={
        isDrawer
          ? "fixed inset-0 z-50 flex justify-end bg-black/45 backdrop-blur-[2px]"
          : "fixed inset-0 z-50 flex items-center justify-center bg-black/50 p-4 backdrop-blur-[2px]"
      }
      onClick={() => onCloseRef.current()}
    >
      <div
        ref={dialogRef}
        role="dialog"
        aria-modal="true"
        aria-label={ariaLabel ?? title ?? "Dialog"}
        tabIndex={-1}
        onClick={(e) => e.stopPropagation()}
        onKeyDown={(e) => {
          if (e.key === "Escape") {
            e.preventDefault();
            e.stopPropagation();
            onCloseRef.current();
          }
        }}
        className={
          isDrawer
            ? `flex h-full w-full ${maxWidthClass} flex-col border-l border-[var(--border-strong)] bg-[var(--bg-surface)] text-[var(--text-primary)] outline-none`
            : `flex w-full ${maxWidthClass} ${heightClass} flex-col overflow-hidden rounded-xl border border-[var(--border-strong)] bg-[var(--bg-surface)] text-[var(--text-primary)] outline-none`
        }
        style={{ boxShadow: "var(--shadow-modal)" }}
      >
        {!hideHeader && (
          <div className="flex shrink-0 items-center justify-between gap-3 border-b border-[var(--border-subtle)] bg-[var(--bg-elevated)]/60 px-4 py-3">
            <div className="min-w-0">
              {title && (
                <h2 className="truncate text-sm font-semibold text-[var(--text-primary)]">
                  {title}
                </h2>
              )}
              {subtitle && (
                <p className="truncate text-[11px] text-[var(--text-secondary)]">{subtitle}</p>
              )}
            </div>
            <div className="flex shrink-0 items-center gap-2">
              {headerRight}
              <button
                type="button"
                aria-label="Close dialog"
                onClick={() => onCloseRef.current()}
                className="flex h-7 w-7 items-center justify-center rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] text-[var(--text-secondary)] transition hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
              >
                <IconClose size={14} />
              </button>
            </div>
          </div>
        )}

        <div className="min-h-0 flex-1 overflow-auto">{children}</div>

        {footer && (
          <div className="flex shrink-0 items-center justify-between gap-2 border-t border-[var(--border-subtle)] bg-[var(--bg-elevated)]/50 px-4 py-2.5">
            {footer}
          </div>
        )}
      </div>
    </div>
  );
}
