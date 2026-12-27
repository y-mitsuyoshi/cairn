/**
 * Plain-language error translator mapping raw Rust/DB/TLS/SSH/policy IPC errors
 * into calm human-readable headlines, actionable hints, and contextual recovery actions.
 */

import { type TranslationKey, useI18nStore } from "../i18n";

export type ErrorRecoveryAction =
  | "open_connections"
  | "open_known_hosts"
  | "open_security"
  | "none";

export interface DiagnosedError {
  title: string;
  hint: string;
  action: ErrorRecoveryAction;
  raw: string;
}

export function diagnoseError(
  rawMessage: string,
  tFn?: (key: TranslationKey) => string,
): DiagnosedError {
  const t = tFn ?? ((key: TranslationKey) => useI18nStore.getState().t(key));
  const raw = rawMessage.trim();
  const lower = raw.toLowerCase();

  if (lower.includes("air-gapped") || lower.includes("air_gapped") || lower.includes("offline mode")) {
    return {
      title: t("error.airGappedTitle"),
      hint: t("error.airGappedHint"),
      action: "open_security",
      raw,
    };
  }

  if (
    lower.includes("host key") ||
    lower.includes("known_hosts") ||
    lower.includes("fingerprint") ||
    (lower.includes("ssh") && lower.includes("trust"))
  ) {
    return {
      title: t("error.sshHostKeyTitle"),
      hint: t("error.sshHostKeyHint"),
      action: "open_known_hosts",
      raw,
    };
  }

  if (
    lower.includes("read-only") ||
    lower.includes("read_only") ||
    lower.includes("readonly")
  ) {
    return {
      title: t("error.readOnlyTitle"),
      hint: t("error.readOnlyHint"),
      action: "none",
      raw,
    };
  }

  if (
    lower.includes("certificate") ||
    lower.includes("tls") ||
    lower.includes("ssl") ||
    lower.includes("handshake")
  ) {
    return {
      title: t("error.tlsTitle"),
      hint: t("error.tlsHint"),
      action: "open_connections",
      raw,
    };
  }

  if (
    lower.includes("authentication failed") ||
    lower.includes("access denied") ||
    lower.includes("invalid password") ||
    lower.includes("unauthorized") ||
    lower.includes("wrongpass") ||
    lower.includes("noauth") ||
    lower.includes("401")
  ) {
    return {
      title: t("error.authTitle"),
      hint: t("error.authHint"),
      action: "open_connections",
      raw,
    };
  }

  if (
    lower.includes("connection refused") ||
    lower.includes("econnrefused") ||
    lower.includes("timed out") ||
    lower.includes("timeout") ||
    lower.includes("dns") ||
    lower.includes("failed to lookup") ||
    lower.includes("unreachable")
  ) {
    return {
      title: t("error.unreachableTitle"),
      hint: t("error.unreachableHint"),
      action: "open_connections",
      raw,
    };
  }

  if (lower.includes("no such table") || lower.includes("does not exist") || lower.includes("unknown table")) {
    return {
      title: t("error.notFoundTitle"),
      hint: t("error.notFoundHint"),
      action: "none",
      raw,
    };
  }

  if (lower.includes("syntax error") || lower.includes("parse error") || lower.includes("near \"")) {
    return {
      title: t("error.syntaxTitle"),
      hint: t("error.syntaxHint"),
      action: "none",
      raw,
    };
  }

  if (lower.includes("cancelled") || lower.includes("canceled")) {
    return {
      title: t("error.cancelledTitle"),
      hint: t("error.cancelledHint"),
      action: "none",
      raw,
    };
  }

  return {
    title: t("error.genericTitle"),
    hint: raw.length <= 160 ? raw : t("error.genericHint"),
    action: "none",
    raw,
  };
}
