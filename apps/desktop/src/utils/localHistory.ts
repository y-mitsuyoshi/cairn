import { redactSqlForClientStorage } from "./sqlUtils";

export const LOCAL_HISTORY_STORAGE_KEY = "cairn_local_history_v1";
export const MAX_LOCAL_HISTORY_SNAPSHOTS_PER_TAB = 50;
const MAX_STORED_TABS = 30;
const MAX_SQL_CHARS = 32_000;

export type LocalHistoryReason = "execute" | "manual" | "edit" | "restore";

export interface LocalHistorySnapshot {
  id: string;
  tabId: string;
  tabTitle: string;
  sql: string;
  timestampMs: number;
  reason: LocalHistoryReason;
  label?: string;
}

export interface LineDiffItem {
  kind: "same" | "added" | "removed";
  text: string;
  oldLine?: number;
  newLine?: number;
}

interface StoredLocalHistory {
  version: 1;
  byTab: Record<string, LocalHistorySnapshot[]>;
}

function readAllHistory(): StoredLocalHistory {
  if (typeof window === "undefined" || !window.localStorage) {
    return { version: 1, byTab: {} };
  }
  try {
    const raw = window.localStorage.getItem(LOCAL_HISTORY_STORAGE_KEY);
    if (!raw) return { version: 1, byTab: {} };
    const parsed = JSON.parse(raw) as Partial<StoredLocalHistory>;
    if (!parsed || typeof parsed !== "object" || !parsed.byTab || typeof parsed.byTab !== "object") {
      return { version: 1, byTab: {} };
    }
    const cleanByTab: Record<string, LocalHistorySnapshot[]> = {};
    for (const [tabId, list] of Object.entries(parsed.byTab)) {
      if (!Array.isArray(list)) continue;
      cleanByTab[tabId] = list
        .filter(
          (item): item is LocalHistorySnapshot =>
            Boolean(item) &&
            typeof item.id === "string" &&
            typeof item.sql === "string" &&
            typeof item.timestampMs === "number",
        )
        .slice(0, MAX_LOCAL_HISTORY_SNAPSHOTS_PER_TAB);
    }
    return { version: 1, byTab: cleanByTab };
  } catch {
    return { version: 1, byTab: {} };
  }
}

function writeAllHistory(data: StoredLocalHistory): void {
  if (typeof window === "undefined" || !window.localStorage) return;
  try {
    // Keep only the most recently active tabs within storage budget
    const entries = Object.entries(data.byTab);
    if (entries.length > MAX_STORED_TABS) {
      entries.sort((a, b) => {
        const aTs = a[1][0]?.timestampMs ?? 0;
        const bTs = b[1][0]?.timestampMs ?? 0;
        return bTs - aTs;
      });
      const trimmed: Record<string, LocalHistorySnapshot[]> = {};
      for (const [k, v] of entries.slice(0, MAX_STORED_TABS)) {
        trimmed[k] = v;
      }
      window.localStorage.setItem(
        LOCAL_HISTORY_STORAGE_KEY,
        JSON.stringify({ version: 1, byTab: trimmed }),
      );
      return;
    }
    window.localStorage.setItem(LOCAL_HISTORY_STORAGE_KEY, JSON.stringify(data));
  } catch {
    // Ignore storage quota or private-mode errors
  }
}

/** Load newest-first snapshots for a workspace tab. */
export function loadLocalHistory(tabId: string): LocalHistorySnapshot[] {
  const all = readAllHistory();
  return all.byTab[tabId] ?? [];
}

/**
 * Record a timestamped SQL snapshot for a workspace tab.
 * Automatically redacts any embedded credentials/secrets and deduplicates against the latest snapshot.
 */
export function recordLocalHistorySnapshot(
  tabId: string,
  sql: string,
  reason: LocalHistoryReason,
  options?: {
    tabTitle?: string | undefined;
    label?: string | undefined;
    timestampMs?: number | undefined;
  },
): LocalHistorySnapshot | null {
  const redacted = redactSqlForClientStorage(sql).slice(0, MAX_SQL_CHARS);
  if (!redacted.trim()) {
    return null;
  }

  const all = readAllHistory();
  const existing = all.byTab[tabId] ?? [];
  const latest = existing[0];

  // Deduplicate identical SQL against the latest snapshot (unless manual snapshot provides a new label)
  if (
    latest &&
    latest.sql.trim() === redacted.trim() &&
    !(reason === "manual" && options?.label && options.label.trim() && options.label.trim() !== latest.label)
  ) {
    return latest;
  }

  const ts = options?.timestampMs ?? Date.now();
  const snap: LocalHistorySnapshot = {
    id: `lh-${ts}-${Math.random().toString(16).slice(2, 8)}`,
    tabId,
    tabTitle: options?.tabTitle?.trim() || "Query",
    sql: redacted,
    timestampMs: ts,
    reason,
    ...(options?.label?.trim() ? { label: options.label.trim().slice(0, 64) } : {}),
  };

  all.byTab[tabId] = [snap, ...existing].slice(0, MAX_LOCAL_HISTORY_SNAPSHOTS_PER_TAB);
  writeAllHistory(all);
  return snap;
}

export function deleteLocalHistorySnapshot(
  tabId: string,
  snapshotId: string,
): LocalHistorySnapshot[] {
  const all = readAllHistory();
  const next = (all.byTab[tabId] ?? []).filter((s) => s.id !== snapshotId);
  if (next.length === 0) {
    delete all.byTab[tabId];
  } else {
    all.byTab[tabId] = next;
  }
  writeAllHistory(all);
  return next;
}

export function clearLocalHistory(tabId: string): void {
  const all = readAllHistory();
  delete all.byTab[tabId];
  writeAllHistory(all);
}

/**
 * Bounded Myers/LCS line-by-line diff between a snapshot (`beforeText`) and current SQL (`afterText`).
 */
export function computeLineDiff(beforeText: string, afterText: string): LineDiffItem[] {
  const oldLines = beforeText.split(/\r?\n/);
  const newLines = afterText.split(/\r?\n/);

  // Guard against huge scripts so modal rendering stays instantaneous
  const MAX_LCS_LINES = 400;
  if (oldLines.length > MAX_LCS_LINES || newLines.length > MAX_LCS_LINES) {
    const out: LineDiffItem[] = [];
    const maxLen = Math.max(oldLines.length, newLines.length);
    for (let i = 0; i < maxLen; i += 1) {
      const a = oldLines[i];
      const b = newLines[i];
      if (a === b && a !== undefined) {
        out.push({ kind: "same", text: a, oldLine: i + 1, newLine: i + 1 });
      } else {
        if (a !== undefined) out.push({ kind: "removed", text: a, oldLine: i + 1 });
        if (b !== undefined) out.push({ kind: "added", text: b, newLine: i + 1 });
      }
    }
    return out;
  }

  const m = oldLines.length;
  const n = newLines.length;
  const dp: Uint16Array[] = Array.from({ length: m + 1 }, () => new Uint16Array(n + 1));

  for (let i = m - 1; i >= 0; i -= 1) {
    const row = dp[i]!;
    const nextRow = dp[i + 1]!;
    for (let j = n - 1; j >= 0; j -= 1) {
      if (oldLines[i] === newLines[j]) {
        row[j] = (nextRow[j + 1] ?? 0) + 1;
      } else {
        const down = nextRow[j] ?? 0;
        const right = row[j + 1] ?? 0;
        row[j] = down >= right ? down : right;
      }
    }
  }

  const result: LineDiffItem[] = [];
  let i = 0;
  let j = 0;
  while (i < m && j < n) {
    if (oldLines[i] === newLines[j]) {
      result.push({ kind: "same", text: oldLines[i]!, oldLine: i + 1, newLine: j + 1 });
      i += 1;
      j += 1;
    } else if ((dp[i + 1]?.[j] ?? 0) >= (dp[i]?.[j + 1] ?? 0)) {
      result.push({ kind: "removed", text: oldLines[i]!, oldLine: i + 1 });
      i += 1;
    } else {
      result.push({ kind: "added", text: newLines[j]!, newLine: j + 1 });
      j += 1;
    }
  }
  while (i < m) {
    result.push({ kind: "removed", text: oldLines[i]!, oldLine: i + 1 });
    i += 1;
  }
  while (j < n) {
    result.push({ kind: "added", text: newLines[j]!, newLine: j + 1 });
    j += 1;
  }

  return result;
}
