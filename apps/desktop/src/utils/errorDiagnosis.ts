/**
 * Plain-language error translator mapping raw Rust/DB/TLS/SSH/policy IPC errors
 * into calm human-readable headlines, actionable hints, and contextual recovery actions.
 */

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

export function diagnoseError(rawMessage: string): DiagnosedError {
  const raw = rawMessage.trim();
  const lower = raw.toLowerCase();

  if (lower.includes("air-gapped") || lower.includes("air_gapped") || lower.includes("offline mode")) {
    return {
      title: "Blocked by Air-Gapped mode",
      hint: "External network actions are disabled while Air-Gapped mode is active. Check Security & Updates settings if you need to adjust this.",
      action: "open_security",
      raw,
    };
  }

  if (
    lower.includes("host key") ||
    lower.includes("known_hosts") ||
    lower.includes("fingerprint") ||
    lower.includes("ssh") && lower.includes("trust")
  ) {
    return {
      title: "SSH host fingerprint needs verification",
      hint: "The bastion host key is not yet trusted or changed since your last connection. Inspect and trust the SHA-256 fingerprint in SSH Known Hosts.",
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
      title: "Connection is in Read-Only mode",
      hint: "Write statements, imports, and mutations are blocked for safety. Switch the header toggle to Read/Write if your environment policy allows it.",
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
      title: "TLS / certificate verification failed",
      hint: "Verify that TLS is enabled on the server and provide a custom CA certificate PEM under the TLS / Certificates section if using a private CA.",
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
      title: "Authentication was rejected",
      hint: "Double-check your username, password, or API token in the Connection Manager. Saved passwords are loaded from your OS keychain.",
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
      title: "Could not reach the database server",
      hint: "Check the host, port, firewall/VPN, or SSH tunnel configuration, then try Test Connection.",
      action: "open_connections",
      raw,
    };
  }

  if (lower.includes("no such table") || lower.includes("does not exist") || lower.includes("unknown table")) {
    return {
      title: "Table or column was not found",
      hint: "Refresh the schema tree or verify that the right database / schema namespace is active.",
      action: "none",
      raw,
    };
  }

  if (lower.includes("syntax error") || lower.includes("parse error") || lower.includes("near \"")) {
    return {
      title: "SQL syntax error",
      hint: "Check the highlighted clause, quotes, and dialect keywords, then run again.",
      action: "none",
      raw,
    };
  }

  if (lower.includes("cancelled") || lower.includes("canceled")) {
    return {
      title: "Query was cancelled",
      hint: "Execution stopped before completion. You can adjust the query and run it again anytime.",
      action: "none",
      raw,
    };
  }

  return {
    title: "Operation failed",
    hint: raw.length <= 160 ? raw : "Expand Technical Details below for the exact engine diagnostic.",
    action: "none",
    raw,
  };
}
