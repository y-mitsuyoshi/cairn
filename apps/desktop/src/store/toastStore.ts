import { create } from "zustand";

export type ToastKind = "success" | "info" | "warning" | "error";

export interface ToastAction {
  label: string;
  onClick: () => void;
}

export interface ToastItem {
  id: string;
  kind: ToastKind;
  message: string;
  action?: ToastAction | undefined;
}

export interface ToastState {
  toasts: ToastItem[];
  pushToast(
    message: string,
    kind?: ToastKind,
    durationMs?: number,
    action?: ToastAction,
  ): string;
  dismissToast(id: string): void;
  clearToasts(): void;
}

let toastSeq = 0;

export function createToastStore() {
  return create<ToastState>((set, get) => ({
    toasts: [],

    pushToast(message, kind = "info", durationMs = 3800, action) {
      toastSeq += 1;
      const id = `toast-${toastSeq}-${Date.now()}`;
      set((state) => ({
        toasts: [
          ...state.toasts.slice(-4),
          { id, kind, message, ...(action ? { action } : {}) },
        ],
      }));
      if (durationMs > 0 && typeof setTimeout === "function") {
        setTimeout(() => {
          get().dismissToast(id);
        }, durationMs);
      }
      return id;
    },

    dismissToast(id) {
      set((state) => ({
        toasts: state.toasts.filter((t) => t.id !== id),
      }));
    },

    clearToasts() {
      set({ toasts: [] });
    },
  }));
}

export const useToastStore = createToastStore();
