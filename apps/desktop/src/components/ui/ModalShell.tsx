import { type ReactNode, useEffect, useId, useRef } from "react";

import { useI18n } from "../../i18n";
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

/**
 * Global LIFO Escape layer stack so nested dialogs (e.g. CommandPalette or sub-modals over
 * another modal) close strictly one layer at a time from top to bottom.
 */
const escapeLayerStack: symbol[] = [];

export function pushEscapeLayer(token: symbol): void {
  const idx = escapeLayerStack.indexOf(token);
  if (idx !== -1) escapeLayerStack.splice(idx, 1);
  escapeLayerStack.push(token);
}

export function popEscapeLayer(token: symbol): void {
  const idx = escapeLayerStack.indexOf(token);
  if (idx !== -1) escapeLayerStack.splice(idx, 1);
}

export function isTopEscapeLayer(token: symbol): boolean {
  return escapeLayerStack.length === 0 || escapeLayerStack[escapeLayerStack.length - 1] === token;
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
 * Supports LIFO nested Escape closing, auto-focus on open, full Tab / Shift+Tab focus trap
 * (including when the dialog container itself holds focus), and unmount-safe focus restoration.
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
  const { t } = useI18n();
  const titleId = useId();
  const subtitleId = useId();
  const dialogRef = useRef<HTMLDivElement | null>(null);
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;

  useEffect(() => {
    if (!open) return;

    const layerToken = Symbol("modal-shell");
    pushEscapeLayer(layerToken);

    const prevFocused =
      typeof document !== "undefined" && document.activeElement instanceof HTMLElement
        ? document.activeElement
        : null;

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
      if (!isTopEscapeLayer(layerToken)) return;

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
        const active = document.activeElement;
        if (e.shiftKey && (active === first || active === dialogRef.current)) {
          e.preventDefault();
          last.focus();
        } else if (!e.shiftKey && active === last) {
          e.preventDefault();
          first.focus();
        }
      }
    };

    window.addEventListener("keydown", handleKeyDown);
    return () => {
      popEscapeLayer(layerToken);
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
        aria-label={ariaLabel ?? (hideHeader || !title ? (title ?? t("common.dialog")) : undefined)}
        aria-labelledby={!ariaLabel && !hideHeader && title ? titleId : undefined}
        aria-describedby={!hideHeader && subtitle ? subtitleId : undefined}
        tabIndex={-1}
        onClick={(e) => e.stopPropagation()}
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
                <h2
                  id={titleId}
                  className="truncate text-sm font-semibold text-[var(--text-primary)]"
                >
                  {title}
                </h2>
              )}
              {subtitle && (
                <p id={subtitleId} className="truncate text-[11px] text-[var(--text-secondary)]">
                  {subtitle}
                </p>
              )}
            </div>
            <div className="flex shrink-0 items-center gap-2">
              {headerRight}
              <button
                type="button"
                aria-label={t("common.closeDialog")}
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
