import { useToastStore, type ToastKind } from "../store/toastStore";

const TOAST_STYLES: Record<ToastKind, string> = {
  success:
    "border-emerald-500/60 bg-emerald-50 text-emerald-900 dark:bg-emerald-950/90 dark:text-emerald-100",
  info: "border-slate-300 bg-white text-slate-900 dark:border-slate-700 dark:bg-slate-900/95 dark:text-slate-100",
  warning:
    "border-amber-500/60 bg-amber-50 text-amber-900 dark:bg-amber-950/90 dark:text-amber-100",
  error: "border-red-500/60 bg-red-50 text-red-900 dark:bg-red-950/90 dark:text-red-100",
};

export function ToastContainer() {
  const toasts = useToastStore((s) => s.toasts);
  const dismissToast = useToastStore((s) => s.dismissToast);

  if (toasts.length === 0) {
    return null;
  }

  return (
    <div
      role="status"
      aria-live="polite"
      aria-label="Notifications"
      className="pointer-events-none fixed right-4 bottom-4 z-50 flex max-w-sm flex-col gap-2"
    >
      {toasts.map((toast) => (
        <div
          key={toast.id}
          className={`pointer-events-auto flex items-center justify-between gap-3 rounded-md border px-3 py-2 text-xs shadow-lg backdrop-blur-xs ${TOAST_STYLES[toast.kind]}`}
        >
          <span className="break-words">{toast.message}</span>
          <button
            type="button"
            aria-label="Dismiss notification"
            onClick={() => dismissToast(toast.id)}
            className="shrink-0 rounded px-1 py-0.5 text-[10px] opacity-70 hover:opacity-100"
          >
            ✕
          </button>
        </div>
      ))}
    </div>
  );
}
