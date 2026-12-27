import { redactSqlForClientStorage } from "./sqlUtils";

export const LIVE_TEMPLATES_STORAGE_KEY = "cairn_live_templates_v1";
export const SAVED_WORKSPACES_STORAGE_KEY = "cairn_saved_workspaces_v1";

export type LiveTemplateCategory = "query" | "dml" | "ddl" | "analytics" | "custom";

export interface LiveTemplate {
  id: string;
  trigger: string;
  label: string;
  body: string;
  description: string;
  category: LiveTemplateCategory;
  isCustom?: boolean | undefined;
}

export interface SaveLiveTemplateInput {
  id?: string | undefined;
  trigger: string;
  label: string;
  body: string;
  description?: string | undefined;
}

export interface ExpandedLiveTemplate {
  text: string;
  cursorOffset: number;
}

export interface SavedWorkspaceTab {
  title: string;
  sql: string;
  viewMode: string;
}

export interface SavedWorkspaceSnapshot {
  id: string;
  name: string;
  savedAt: string;
  activeTabIndex: number;
  tabs: SavedWorkspaceTab[];
}

export interface SaveWorkspaceSnapshotInput {
  id?: string | undefined;
  name: string;
  activeTabIndex?: number | undefined;
  tabs: ReadonlyArray<{
    title: string;
    sql: string;
    viewMode?: string | undefined;
  }>;
}

/** Crisp built-in SQL live templates (compatible with CodeMirror autocomplete & `$0` cursor marker). */
export const BUILTIN_LIVE_TEMPLATES: ReadonlyArray<LiveTemplate> = [
  {
    id: "builtin-sel",
    trigger: "sel",
    label: "SELECT ... LIMIT",
    description: "Select rows from a table with a safe row limit",
    category: "query",
    body: "SELECT *\nFROM $0\nLIMIT 100;",
  },
  {
    id: "builtin-selw",
    trigger: "selw",
    label: "SELECT ... WHERE",
    description: "Select rows filtered by a WHERE predicate",
    category: "query",
    body: "SELECT *\nFROM table_name\nWHERE $0\nLIMIT 100;",
  },
  {
    id: "builtin-cte",
    trigger: "cte",
    label: "WITH CTE",
    description: "Common Table Expression (WITH ... AS)",
    category: "query",
    body: "WITH cte AS (\n  SELECT $0\n  FROM table_name\n)\nSELECT *\nFROM cte\nLIMIT 100;",
  },
  {
    id: "builtin-join",
    trigger: "join",
    label: "SELECT ... LEFT JOIN",
    description: "Join two tables on matching keys",
    category: "query",
    body: "SELECT a.*, b.*\nFROM table_a AS a\nLEFT JOIN table_b AS b ON a.id = b.$0\nLIMIT 100;",
  },
  {
    id: "builtin-agg",
    trigger: "agg",
    label: "GROUP BY Aggregate",
    description: "Group rows and count totals descending",
    category: "analytics",
    body: "SELECT $0, COUNT(*) AS row_count\nFROM table_name\nGROUP BY 1\nORDER BY row_count DESC\nLIMIT 50;",
  },
  {
    id: "builtin-ins",
    trigger: "ins",
    label: "INSERT INTO",
    description: "Insert a new row with explicit column list",
    category: "dml",
    body: "INSERT INTO table_name (col1, col2)\nVALUES ($0);",
  },
  {
    id: "builtin-upd",
    trigger: "upd",
    label: "UPDATE ... WHERE",
    description: "Update matching rows with a mandatory WHERE clause",
    category: "dml",
    body: "UPDATE table_name\nSET col1 = $0\nWHERE id = 1;",
  },
  {
    id: "builtin-upsert",
    trigger: "upsert",
    label: "INSERT ... ON CONFLICT",
    description: "Insert or update on key conflict",
    category: "dml",
    body: "INSERT INTO table_name (id, col1)\nVALUES ($0)\nON CONFLICT (id) DO UPDATE SET col1 = EXCLUDED.col1;",
  },
  {
    id: "builtin-idx",
    trigger: "idx",
    label: "CREATE INDEX",
    description: "Create a B-tree index on a table column",
    category: "ddl",
    body: "CREATE INDEX idx_table_col ON table_name ($0);",
  },
  {
    id: "builtin-win",
    trigger: "win",
    label: "Window ROW_NUMBER",
    description: "Rank rows within partitions using ROW_NUMBER()",
    category: "analytics",
    body: "SELECT *,\n  ROW_NUMBER() OVER (PARTITION BY $0 ORDER BY created_at DESC) AS rn\nFROM table_name\nLIMIT 100;",
  },
  {
    id: "builtin-case",
    trigger: "case",
    label: "CASE WHEN",
    description: "Conditional CASE expression",
    category: "query",
    body: "CASE\n  WHEN $0 THEN 'value'\n  ELSE 'other'\nEND",
  },
  {
    id: "builtin-explain",
    trigger: "explain",
    label: "EXPLAIN ANALYZE",
    description: "Inspect execution plan for a query",
    category: "analytics",
    body: "EXPLAIN ANALYZE\nSELECT $0\nFROM table_name;",
  },
];

function resolveStorage(explicit?: Storage): Storage | null {
  if (explicit) return explicit;
  try {
    if (typeof globalThis !== "undefined" && "localStorage" in globalThis && globalThis.localStorage) {
      return globalThis.localStorage;
    }
  } catch {
    // Storage access blocked (private mode / SSR)
  }
  return null;
}

function readCustomTemplates(storage?: Storage): LiveTemplate[] {
  const store = resolveStorage(storage);
  if (!store) return [];
  try {
    const raw = store.getItem(LIVE_TEMPLATES_STORAGE_KEY);
    if (!raw) return [];
    const parsed = JSON.parse(raw) as unknown;
    if (!Array.isArray(parsed)) return [];
    const out: LiveTemplate[] = [];
    for (const item of parsed) {
      if (typeof item !== "object" || item === null) continue;
      const rec = item as Record<string, unknown>;
      const trigger = typeof rec["trigger"] === "string" ? rec["trigger"].trim() : "";
      const body = typeof rec["body"] === "string" ? rec["body"] : "";
      if (!trigger || !body) continue;
      const id =
        typeof rec["id"] === "string" && rec["id"].trim()
          ? rec["id"].trim()
          : `custom-${trigger}`;
      const label =
        typeof rec["label"] === "string" && rec["label"].trim()
          ? rec["label"].trim()
          : trigger;
      const description =
        typeof rec["description"] === "string" ? rec["description"].trim() : "";
      out.push({
        id,
        trigger,
        label,
        body,
        description,
        category: "custom",
        isCustom: true,
      });
    }
    return out;
  } catch {
    return [];
  }
}

function writeCustomTemplates(templates: ReadonlyArray<LiveTemplate>, storage?: Storage): void {
  const store = resolveStorage(storage);
  if (!store) return;
  try {
    store.setItem(LIVE_TEMPLATES_STORAGE_KEY, JSON.stringify(templates));
  } catch {
    // Ignore storage quota errors cleanly
  }
}

/**
 * List all available SQL live templates (built-in + persisted user custom templates).
 * Custom templates with the same trigger override the built-in entry.
 */
export function listLiveTemplates(storage?: Storage): LiveTemplate[] {
  const custom = readCustomTemplates(storage);
  const customTriggers = new Set(custom.map((t) => t.trigger.toLowerCase()));
  const builtins = BUILTIN_LIVE_TEMPLATES.filter(
    (b) => !customTriggers.has(b.trigger.toLowerCase()),
  );
  return [...builtins, ...custom];
}

/** Create or update a custom SQL live template in `localStorage` (`cairn_live_templates_v1`). */
export function saveCustomLiveTemplate(
  input: SaveLiveTemplateInput,
  storage?: Storage,
): LiveTemplate {
  const trigger = input.trigger.trim();
  const body = input.body;
  if (!trigger) {
    throw new Error("Template trigger cannot be empty.");
  }
  if (!body.trim()) {
    throw new Error("Template body cannot be empty.");
  }

  const existing = readCustomTemplates(storage);
  const id = input.id?.trim() || `custom-${trigger.toLowerCase().replace(/[^a-z0-9_-]/g, "_")}-${Date.now()}`;
  const entry: LiveTemplate = {
    id,
    trigger,
    label: input.label.trim() || trigger,
    body,
    description: (input.description ?? "").trim(),
    category: "custom",
    isCustom: true,
  };

  const next = existing.filter(
    (item) => item.id !== id && item.trigger.toLowerCase() !== trigger.toLowerCase(),
  );
  next.push(entry);
  writeCustomTemplates(next, storage);
  return entry;
}

/** Delete a custom live template by `id` or `trigger`. Built-in templates cannot be deleted. */
export function deleteCustomLiveTemplate(idOrTrigger: string, storage?: Storage): boolean {
  const key = idOrTrigger.trim().toLowerCase();
  if (!key) return false;
  const existing = readCustomTemplates(storage);
  const next = existing.filter(
    (item) => item.id.toLowerCase() !== key && item.trigger.toLowerCase() !== key,
  );
  if (next.length === existing.length) {
    return false;
  }
  writeCustomTemplates(next, storage);
  return true;
}

/**
 * Expand a live template body, substituting optional `{{var}}` placeholders
 * and computing the final `$0` cursor offset.
 */
export function expandLiveTemplate(
  template: Pick<LiveTemplate, "body">,
  variables?: Record<string, string>,
): ExpandedLiveTemplate {
  let body = template.body;
  if (variables) {
    for (const [k, v] of Object.entries(variables)) {
      body = body.replaceAll(`{{${k}}}`, () => v);
    }
  }
  const markerIdx = body.indexOf("$0");
  if (markerIdx === -1) {
    return { text: body, cursorOffset: body.length };
  }
  const text = `${body.slice(0, markerIdx)}${body.slice(markerIdx + 2)}`;
  return { text, cursorOffset: markerIdx };
}

/** List saved workspace tab snapshots (`cairn_saved_workspaces_v1`). Never reads or stores secrets. */
export function listSavedWorkspaces(storage?: Storage): SavedWorkspaceSnapshot[] {
  const store = resolveStorage(storage);
  if (!store) return [];
  try {
    const raw = store.getItem(SAVED_WORKSPACES_STORAGE_KEY);
    if (!raw) return [];
    const parsed = JSON.parse(raw) as unknown;
    if (!Array.isArray(parsed)) return [];
    const snapshots: SavedWorkspaceSnapshot[] = [];
    for (const item of parsed) {
      if (typeof item !== "object" || item === null) continue;
      const rec = item as Record<string, unknown>;
      const id = typeof rec["id"] === "string" ? rec["id"].trim() : "";
      const name = typeof rec["name"] === "string" ? rec["name"].trim() : "";
      const savedAt =
        typeof rec["savedAt"] === "string" ? rec["savedAt"] : new Date(0).toISOString();
      const rawTabs = Array.isArray(rec["tabs"]) ? rec["tabs"] : [];
      if (!id || !name) continue;
      const tabs: SavedWorkspaceTab[] = [];
      for (const rawTab of rawTabs) {
        if (typeof rawTab !== "object" || rawTab === null) continue;
        const t = rawTab as Record<string, unknown>;
        tabs.push({
          title: typeof t["title"] === "string" ? t["title"] : "Query",
          sql: typeof t["sql"] === "string" ? t["sql"] : "",
          viewMode: typeof t["viewMode"] === "string" ? t["viewMode"] : "sql",
        });
      }
      const activeIdx =
        typeof rec["activeTabIndex"] === "number" && Number.isInteger(rec["activeTabIndex"])
          ? Math.max(0, Math.min(rec["activeTabIndex"], Math.max(0, tabs.length - 1)))
          : 0;
      snapshots.push({
        id,
        name,
        savedAt,
        activeTabIndex: activeIdx,
        tabs,
      });
    }
    return snapshots;
  } catch {
    return [];
  }
}

/**
 * Save a workspace snapshot (`cairn_saved_workspaces_v1`).
 * Strictly stores ONLY tab `title`, redacted `sql`, and `viewMode` — NEVER passwords,
 * tokens, connection strings, or secrets.
 */
export function saveWorkspaceSnapshot(
  input: SaveWorkspaceSnapshotInput,
  storage?: Storage,
): SavedWorkspaceSnapshot {
  const name = input.name.trim();
  if (!name) {
    throw new Error("Workspace name cannot be empty.");
  }

  // Explicitly allowlist ONLY non-secret tab fields and redact any embedded SQL credentials.
  const sanitizedTabs: SavedWorkspaceTab[] = input.tabs.map((tab, idx) => ({
    title: tab.title.trim() || `Tab ${idx + 1}`,
    sql: redactSqlForClientStorage(tab.sql ?? ""),
    viewMode: (tab.viewMode ?? "sql").trim() || "sql",
  }));

  const activeTabIndex = Math.max(
    0,
    Math.min(
      Math.floor(input.activeTabIndex ?? 0),
      Math.max(0, sanitizedTabs.length - 1),
    ),
  );

  const id = input.id?.trim() || `ws-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`;
  const snapshot: SavedWorkspaceSnapshot = {
    id,
    name,
    savedAt: new Date().toISOString(),
    activeTabIndex,
    tabs: sanitizedTabs,
  };

  const existing = listSavedWorkspaces(storage).filter((w) => w.id !== id);
  const next = [snapshot, ...existing].slice(0, 50);

  const store = resolveStorage(storage);
  if (store) {
    try {
      store.setItem(SAVED_WORKSPACES_STORAGE_KEY, JSON.stringify(next));
    } catch {
      // Ignore storage quota errors cleanly
    }
  }
  return snapshot;
}

/** Delete a saved workspace snapshot by `id`. */
export function deleteSavedWorkspace(id: string, storage?: Storage): boolean {
  const cleanId = id.trim();
  if (!cleanId) return false;
  const existing = listSavedWorkspaces(storage);
  const next = existing.filter((w) => w.id !== cleanId);
  if (next.length === existing.length) {
    return false;
  }
  const store = resolveStorage(storage);
  if (store) {
    try {
      store.setItem(SAVED_WORKSPACES_STORAGE_KEY, JSON.stringify(next));
    } catch {
      // Ignore storage errors
    }
  }
  return true;
}
