import { useI18n } from "../../i18n";
import { useToastStore, type ToastKind } from "../../store/toastStore";
import { IconClose } from "./Icons";

const BORDER_BY_KIND: Record<ToastKind, string> = {
  success: "border-l-[var(--env-dev)]",
  info: "border-l-[var(--status-info)]",
  warning: "border-l-[var(--env-staging)]",
  error: "border-l-[var(--env-prod)]",
};

export function ToastContainer() {
  const { t } = useI18n();
  const toasts = useToastStore((s) => s.toasts);
  const dismissToast = useToastStore((s) => s.dismissToast);

  if (toasts.length === 0) {
    return null;
  }

  return (
    <div
      aria-live="polite"
      className="pointer-events-none fixed right-4 bottom-10 z-50 flex max-w-md flex-col gap-2"
    >
      {toasts.map((toast) => (
        <div
          key={toast.id}
          role="status"
          className={`pointer-events-auto flex items-center justify-between gap-3 rounded-lg border border-[var(--border-strong)] border-l-4 ${BORDER_BY_KIND[toast.kind]} bg-[var(--bg-surface)] px-3 py-2 text-xs text-[var(--text-primary)]`}
          style={{ boxShadow: "var(--shadow-popover)" }}
        >
          <span className="min-w-0 flex-1 break-words">{toast.message}</span>
          <div className="flex shrink-0 items-center gap-1.5">
            {toast.action && (
              <button
                type="button"
                onClick={() => {
                  toast.action?.onClick();
                  dismissToast(toast.id);
                }}
                className="rounded-md bg-[var(--accent-soft)] px-2 py-0.5 text-[11px] font-medium text-[var(--accent)] hover:opacity-90"
              >
                {toast.action.label}
              </button>
            )}
            <button
              type="button"
              aria-label={t("toast.dismiss")}
              onClick={() => dismissToast(toast.id)}
              className="rounded p-0.5 text-[var(--text-muted)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
            >
              <IconClose size={12} />
            </button>
          </div>
        </div>
      ))}
    </div>
  );
}
