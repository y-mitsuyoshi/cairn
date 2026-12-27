import { translate, useI18nStore } from "../i18n";
import { useToastStore } from "../store/toastStore";

/**
 * Write text to the system clipboard inside try/catch.
 * Returns true ONLY when the clipboard promise resolves; false when unavailable or rejected.
 */
export async function writeTextToClipboard(text: string): Promise<boolean> {
  if (typeof navigator === "undefined" || typeof navigator.clipboard?.writeText !== "function") {
    return false;
  }
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    return false;
  }
}

/**
 * Copy text to clipboard and show a toast ONLY after the clipboard write resolves.
 * Shows an error toast when clipboard access fails or is rejected.
 */
export async function copyTextWithToast(
  text: string,
  successMessage: string,
  durationMs = 2200,
): Promise<boolean> {
  const ok = await writeTextToClipboard(text);
  if (ok) {
    useToastStore.getState().pushToast(successMessage, "info", durationMs);
    return true;
  }
  const locale = useI18nStore.getState().locale;
  useToastStore.getState().pushToast(translate(locale, "common.copyFailed"), "error", 3200);
  return false;
}
