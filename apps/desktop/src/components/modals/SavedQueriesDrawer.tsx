import { useEffect, useMemo, useRef, useState } from "react";

import { useI18n } from "../../i18n";
import type { EngineId, SaveQuerySnippetInput, SavedQuery } from "../../ipc/tauriClient";
import type { ActiveParadigm } from "../../store/sessionStore";
import { getEngineMeta } from "../../utils/engineCatalog";

export interface SavedQueriesDrawerProps {
  open: boolean;
  queries: SavedQuery[];
  folders: string[];
  currentSql: string;
  activeEngine: EngineId;
  activeParadigm: ActiveParadigm;
  onClose: () => void;
  onRefresh: (opts?: { folder?: string; search?: string; tag?: string }) => void;
  onSaveSnippet: (input: SaveQuerySnippetInput) => Promise<SavedQuery | null>;
  onDeleteSnippet: (id: string) => Promise<boolean>;
  onLoadIntoCurrentTab: (sql: string, paradigm?: ActiveParadigm) => void;
  onOpenInNewTab: (sql: string, title: string, paradigm?: ActiveParadigm) => void;
}

interface BuiltinSnippet {
  id: string;
  name: string;
  folder: string;
  engine: EngineId;
  tags: string[];
  query_text: string;
  description: string;
}

const BUILTIN_SNIPPETS: BuiltinSnippet[] = [
  {
    id: "builtin-pg-activity",
    name: "PostgreSQL Active Queries",
    folder: "Built-in Diagnostics",
    engine: "postgres",
    tags: ["diagnostics", "postgres"],
    query_text:
      "SELECT pid, usename, state, now() - query_start AS duration, left(query, 200) AS query\nFROM pg_stat_activity\nWHERE state <> 'idle'\nORDER BY duration DESC;",
    description: "Inspect active non-idle PostgreSQL sessions and durations.",
  },
  {
    id: "builtin-pg-sizes",
    name: "PostgreSQL Top Table Sizes",
    folder: "Built-in Diagnostics",
    engine: "postgres",
    tags: ["storage", "postgres"],
    query_text:
      "SELECT relname AS table_name, pg_size_pretty(pg_total_relation_size(relid)) AS total_size\nFROM pg_catalog.pg_statio_user_tables\nORDER BY pg_total_relation_size(relid) DESC\nLIMIT 25;",
    description: "Top 25 user tables by total disk footprint.",
  },
  {
    id: "builtin-mysql-processlist",
    name: "MySQL / TiDB Processlist",
    folder: "Built-in Diagnostics",
    engine: "mysql",
    tags: ["diagnostics", "mysql"],
    query_text: "SHOW FULL PROCESSLIST;",
    description: "Inspect running threads on MySQL, MariaDB, or TiDB.",
  },
  {
    id: "builtin-sqlite-tables",
    name: "SQLite Schema Overview",
    folder: "Built-in Diagnostics",
    engine: "sqlite",
    tags: ["schema", "sqlite"],
    query_text:
      "SELECT type, name, tbl_name, sql\nFROM sqlite_master\nWHERE type IN ('table', 'index', 'view')\nORDER BY type, name;",
    description: "List tables, views, and indexes in SQLite.",
  },
  {
    id: "builtin-spanner-tables",
    name: "Cloud Spanner Interleaved Hierarchy",
    folder: "Built-in Diagnostics",
    engine: "cloud_spanner",
    tags: ["schema", "spanner"],
    query_text:
      "SELECT table_name, parent_table_name, on_delete_action\nFROM information_schema.tables\nWHERE table_schema = ''\nORDER BY parent_table_name, table_name;",
    description: "Inspect Cloud Spanner GoogleSQL tables and interleaved parents.",
  },
];

export function SavedQueriesDrawer({
  open,
  queries,
  folders,
  currentSql,
  activeEngine,
  activeParadigm,
  onClose,
  onRefresh,
  onSaveSnippet,
  onDeleteSnippet,
  onLoadIntoCurrentTab,
  onOpenInNewTab,
}: SavedQueriesDrawerProps) {
  const { t } = useI18n();
  const dialogRef = useRef<HTMLDivElement | null>(null);
  const previouslyFocusedRef = useRef<HTMLElement | null>(null);
  const onRefreshRef = useRef(onRefresh);
  onRefreshRef.current = onRefresh;
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;
  const currentSqlRef = useRef(currentSql);
  currentSqlRef.current = currentSql;

  const [search, setSearch] = useState("");
  const [selectedFolder, setSelectedFolder] = useState<string>("all");
  const [selectedTag, setSelectedTag] = useState<string>("");
  const [showSaveForm, setShowSaveForm] = useState(false);
  const [draftName, setDraftName] = useState("");
  const [draftFolder, setDraftFolder] = useState("General");
  const [draftTags, setDraftTags] = useState("");
  const [draftDesc, setDraftDesc] = useState("");
  const [draftSql, setDraftSql] = useState("");
  const [confirmDeleteId, setConfirmDeleteId] = useState<string | null>(null);

  useEffect(() => {
    if (!open) {
      if (previouslyFocusedRef.current) {
        previouslyFocusedRef.current.focus();
        previouslyFocusedRef.current = null;
      }
      return;
    }
    previouslyFocusedRef.current =
      document.activeElement instanceof HTMLElement ? document.activeElement : null;
    setDraftSql(currentSqlRef.current);
    onRefreshRef.current();
    const onWinKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        onCloseRef.current();
      }
    };
    window.addEventListener("keydown", onWinKey);
    return () => window.removeEventListener("keydown", onWinKey);
  }, [open]);

  const allFolders = useMemo(() => {
    const set = new Set<string>(folders);
    for (const q of queries) {
      if (q.folder) set.add(q.folder);
    }
    return ["all", ...Array.from(set).sort(), "Built-in Diagnostics"];
  }, [folders, queries]);

  const allTags = useMemo(() => {
    const set = new Set<string>();
    for (const q of queries) {
      for (const t of q.tags) set.add(t);
    }
    for (const b of BUILTIN_SNIPPETS) {
      for (const t of b.tags) set.add(t);
    }
    return Array.from(set).sort();
  }, [queries]);

  const filteredSaved = useMemo(() => {
    if (selectedFolder === "Built-in Diagnostics") return [];
    const q = search.trim().toLowerCase();
    return queries.filter((item) => {
      if (selectedFolder !== "all" && item.folder !== selectedFolder) return false;
      if (selectedTag && !item.tags.includes(selectedTag)) return false;
      if (!q) return true;
      return (
        item.title.toLowerCase().includes(q) ||
        item.queryText.toLowerCase().includes(q) ||
        (item.description ?? "").toLowerCase().includes(q) ||
        item.tags.some((t) => t.toLowerCase().includes(q))
      );
    });
  }, [queries, selectedFolder, selectedTag, search]);

  const filteredBuiltins = useMemo(() => {
    if (selectedFolder !== "all" && selectedFolder !== "Built-in Diagnostics") return [];
    const q = search.trim().toLowerCase();
    return BUILTIN_SNIPPETS.filter((item) => {
      if (selectedTag && !item.tags.includes(selectedTag)) return false;
      if (!q) return true;
      return (
        item.name.toLowerCase().includes(q) ||
        item.query_text.toLowerCase().includes(q) ||
        item.description.toLowerCase().includes(q)
      );
    });
  }, [selectedFolder, selectedTag, search]);

  if (!open) {
    return null;
  }

  const handleSave = async () => {
    if (!draftName.trim() || !draftSql.trim()) return;
    const tags = draftTags
      .split(",")
      .map((tag) => tag.trim())
      .filter(Boolean);
    const saved = await onSaveSnippet({
      title: draftName.trim(),
      folder: draftFolder.trim() || "General",
      paradigm: activeParadigm,
      engine: activeEngine,
      queryText: draftSql,
      ...(draftDesc.trim() ? { description: draftDesc.trim() } : {}),
      tags,
    });
    if (saved) {
      setShowSaveForm(false);
      setDraftName("");
      setDraftTags("");
      setDraftDesc("");
    }
  };

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label="Saved Queries Library"
      className="fixed inset-0 z-50 flex justify-end bg-black/45 backdrop-blur-[2px]"
      onClick={onClose}
      onKeyDown={(e) => {
        if (e.key === "Escape") {
          e.preventDefault();
          onClose();
        } else if (e.key === "Tab" && dialogRef.current) {
          const focusables = dialogRef.current.querySelectorAll<HTMLElement>(
            'input:not([disabled]), textarea:not([disabled]), select:not([disabled]), button:not([disabled])',
          );
          if (focusables.length > 0) {
            const first = focusables[0];
            const last = focusables[focusables.length - 1];
            if (e.shiftKey && document.activeElement === first) {
              e.preventDefault();
              last?.focus();
            } else if (!e.shiftKey && document.activeElement === last) {
              e.preventDefault();
              first?.focus();
            }
          }
        }
      }}
    >
      <div
        ref={dialogRef}
        style={{ boxShadow: "var(--shadow-modal)" }}
        className="flex h-full w-full max-w-xl flex-col border-l border-[var(--border-strong)] bg-[var(--bg-surface)] text-[var(--text-primary)]"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex items-center justify-between border-b border-[var(--border-subtle)] bg-[var(--bg-elevated)]/60 px-4 py-3">
          <h2 className="text-sm font-semibold text-[var(--text-primary)]">
            {t("modal.savedQueries")} &amp; Snippets
          </h2>
          <div className="flex items-center gap-2">
            <button
              type="button"
              onClick={() => {
                setDraftSql(currentSql);
                setShowSaveForm((prev) => !prev);
              }}
              className="rounded-lg bg-[var(--accent-solid)] px-2.5 py-1 text-xs font-semibold text-[var(--accent-fg)] hover:bg-[var(--accent-solid-hover)]"
            >
              {showSaveForm ? "Cancel Save" : "+ Save Current"}
            </button>
            <button
              type="button"
              onClick={onClose}
              className="rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 py-1 text-xs text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
            >
              {t("common.close")}
            </button>
          </div>
        </div>

        {/* Inline Save Current Query Form */}
        {showSaveForm ? (
          <div className="space-y-2 border-b border-[var(--accent)]/30 bg-[var(--accent-soft)] p-3 text-xs">
            <div className="grid gap-2 sm:grid-cols-2">
              <input
                type="text"
                aria-label="Snippet name"
                value={draftName}
                onChange={(e) => setDraftName(e.target.value)}
                placeholder="Query name (e.g. Monthly Revenue)"
                className="rounded-md border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2 py-1 text-[var(--text-primary)] placeholder:text-[var(--text-muted)]"
              />
              <input
                type="text"
                aria-label="Snippet folder"
                value={draftFolder}
                onChange={(e) => setDraftFolder(e.target.value)}
                placeholder="Folder (e.g. Analytics)"
                className="rounded-md border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2 py-1 text-[var(--text-primary)] placeholder:text-[var(--text-muted)]"
              />
            </div>
            <div className="grid gap-2 sm:grid-cols-2">
              <input
                type="text"
                aria-label="Snippet tags"
                value={draftTags}
                onChange={(e) => setDraftTags(e.target.value)}
                placeholder="Tags (comma-separated)"
                className="rounded-md border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2 py-1 text-[var(--text-primary)] placeholder:text-[var(--text-muted)]"
              />
              <input
                type="text"
                aria-label="Snippet description"
                value={draftDesc}
                onChange={(e) => setDraftDesc(e.target.value)}
                placeholder="Short description (optional)"
                className="rounded-md border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2 py-1 text-[var(--text-primary)] placeholder:text-[var(--text-muted)]"
              />
            </div>
            <textarea
              aria-label="Snippet SQL text"
              rows={4}
              value={draftSql}
              onChange={(e) => setDraftSql(e.target.value)}
              className="w-full rounded-lg border border-[var(--border-strong)] bg-[var(--bg-surface)] p-2 font-mono text-xs text-[var(--text-primary)]"
            />
            <div className="flex justify-end">
              <button
                type="button"
                disabled={!draftName.trim() || !draftSql.trim()}
                onClick={() => void handleSave()}
                className="rounded-lg bg-[var(--accent-solid)] px-3 py-1 font-semibold text-[var(--accent-fg)] hover:bg-[var(--accent-solid-hover)] disabled:opacity-40"
              >
                {t("common.save")} Snippet
              </button>
            </div>
          </div>
        ) : null}

        {/* Search & Folder / Tag Filters */}
        <div className="space-y-2 border-b border-[var(--border-subtle)] bg-[var(--bg-canvas)]/70 p-3 text-xs">
          <div className="flex gap-2">
            <input
              type="text"
              aria-label="Search saved queries"
              value={search}
              onChange={(e) => setSearch(e.target.value)}
              placeholder="Search snippets by name, SQL, or tag..."
              className="flex-1 rounded-md border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2.5 py-1.5 text-[var(--text-primary)] placeholder:text-[var(--text-muted)]"
            />
            {allTags.length > 0 ? (
              <select
                aria-label="Filter by tag"
                value={selectedTag}
                onChange={(e) => setSelectedTag(e.target.value)}
                className="rounded-md border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2 py-1 text-[var(--text-secondary)]"
              >
                <option value="">All Tags</option>
                {allTags.map((tag) => (
                  <option key={tag} value={tag}>
                    #{tag}
                  </option>
                ))}
              </select>
            ) : null}
          </div>
          <div className="flex flex-wrap gap-1">
            {allFolders.map((folder) => (
              <button
                key={folder}
                type="button"
                onClick={() => setSelectedFolder(folder)}
                className={`rounded-md px-2 py-0.5 text-[11px] transition ${
                  selectedFolder === folder
                    ? "bg-[var(--accent-solid)] text-[var(--accent-fg)]"
                    : "border border-[var(--border-subtle)] bg-[var(--bg-surface)] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
                }`}
              >
                {folder === "all" ? "All Folders" : folder}
              </button>
            ))}
          </div>
        </div>

        {/* Snippet List */}
        <div className="min-h-0 flex-1 overflow-auto p-3 text-xs">
          {filteredSaved.length === 0 && filteredBuiltins.length === 0 ? (
            <p className="py-8 text-center text-[var(--text-muted)]">
              No saved queries match your filter. Click &quot;+ Save Current&quot; to bookmark a query.
            </p>
          ) : (
            <div className="space-y-2.5">
              {filteredSaved.map((q) => (
                <div
                  key={q.id}
                  className="rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-2.5"
                >
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div className="flex flex-wrap items-center gap-1.5">
                      <span className="font-semibold text-[var(--text-primary)]">
                        {q.title}
                      </span>
                      {q.folder ? (
                        <span className="rounded bg-[var(--bg-elevated)] px-1.5 py-0.5 text-[10px] text-[var(--text-secondary)]">
                          {q.folder}
                        </span>
                      ) : null}
                      {q.engine ? (
                        <span className="rounded bg-[var(--status-info-soft)] px-1.5 text-[10px] font-medium text-[var(--status-info)]">
                          {getEngineMeta(q.engine).shortLabel}
                        </span>
                      ) : null}
                      {q.tags.map((tag) => (
                        <span
                          key={tag}
                          className="rounded bg-[var(--accent-soft)] px-1 text-[10px] text-[var(--accent)]"
                        >
                          #{tag}
                        </span>
                      ))}
                    </div>
                    <div className="flex items-center gap-1">
                      <button
                        type="button"
                        onClick={() => {
                          const targetParadigm: ActiveParadigm =
                            q.paradigm === "document" || q.paradigm === "key_value"
                              ? q.paradigm
                              : "relational";
                          onLoadIntoCurrentTab(q.queryText, targetParadigm);
                          onClose();
                        }}
                        className="rounded-md border border-[var(--accent)]/50 bg-[var(--accent-soft)] px-1.5 py-0.5 text-[10px] font-medium text-[var(--accent)] hover:opacity-90"
                      >
                        Open
                      </button>
                      <button
                        type="button"
                        onClick={() => {
                          const targetParadigm: ActiveParadigm =
                            q.paradigm === "document" || q.paradigm === "key_value"
                              ? q.paradigm
                              : "relational";
                          onOpenInNewTab(q.queryText, q.title, targetParadigm);
                          onClose();
                        }}
                        className="rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-1.5 py-0.5 text-[10px] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
                      >
                        {t("app.newTab")}
                      </button>
                      {confirmDeleteId === q.id ? (
                        <button
                          type="button"
                          onClick={() => {
                            setConfirmDeleteId(null);
                            void onDeleteSnippet(q.id);
                          }}
                          className="rounded-md bg-[var(--env-prod)] px-1.5 py-0.5 text-[10px] font-semibold text-white"
                        >
                          {t("conn.confirmDelete")}
                        </button>
                      ) : (
                        <button
                          type="button"
                          aria-label={`Delete snippet ${q.title}`}
                          onClick={() => setConfirmDeleteId(q.id)}
                          className="rounded px-1.5 py-0.5 text-[10px] text-[var(--env-prod)] hover:bg-[var(--env-prod-soft)]"
                        >
                          Del
                        </button>
                      )}
                    </div>
                  </div>
                  {q.description ? (
                    <p className="mt-1 text-[11px] text-[var(--text-muted)]">{q.description}</p>
                  ) : null}
                  <pre className="mt-1.5 max-h-24 overflow-auto whitespace-pre-wrap rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-1.5 font-mono text-[11px] text-[var(--text-primary)]">
                    {q.queryText}
                  </pre>
                </div>
              ))}

              {filteredBuiltins.map((b) => (
                <div
                  key={b.id}
                  className="rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)]/80 p-2.5"
                >
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div className="flex flex-wrap items-center gap-1.5">
                      <span className="font-semibold text-[var(--text-primary)]">
                        {b.name}
                      </span>
                      <span className="rounded bg-[var(--tag-plum)]/15 px-1.5 py-0.5 text-[10px] text-[var(--tag-plum)]">
                        Built-in
                      </span>
                      <span className="rounded bg-[var(--status-info-soft)] px-1.5 text-[10px] font-medium text-[var(--status-info)]">
                        {getEngineMeta(b.engine).shortLabel}
                      </span>
                    </div>
                    <div className="flex items-center gap-1">
                      <button
                        type="button"
                        onClick={() => {
                          onLoadIntoCurrentTab(b.query_text, "relational");
                          onClose();
                        }}
                        className="rounded-md border border-[var(--accent)]/50 bg-[var(--accent-soft)] px-1.5 py-0.5 text-[10px] font-medium text-[var(--accent)] hover:opacity-90"
                      >
                        Open
                      </button>
                      <button
                        type="button"
                        onClick={() => {
                          onOpenInNewTab(b.query_text, b.name, "relational");
                          onClose();
                        }}
                        className="rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-1.5 py-0.5 text-[10px] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
                      >
                        {t("app.newTab")}
                      </button>
                    </div>
                  </div>
                  <p className="mt-1 text-[11px] text-[var(--text-muted)]">{b.description}</p>
                  <pre className="mt-1.5 max-h-24 overflow-auto whitespace-pre-wrap rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-1.5 font-mono text-[11px] text-[var(--text-primary)]">
                    {b.query_text}
                  </pre>
                </div>
              ))}
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
