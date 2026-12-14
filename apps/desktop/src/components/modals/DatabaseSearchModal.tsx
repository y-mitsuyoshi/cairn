import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import { useI18n } from "../../i18n";
import {
  type DatabaseSearchMatch,
  type DatabaseSearchRequest,
  type DatabaseSearchResponse,
  type DatabaseSearchScope,
  type EngineId,
  type RelationalSchema,
  isTauriRuntime,
  searchDatabaseFulltext,
  searchSchemaObjectsLocal,
} from "../../ipc/tauriClient";
import { buildFkJumpQuery } from "../../utils/gridAnalytics";
import { type SpannerDialectKind, engineToSqlDialect } from "../../utils/sqlUtils";
import { IconDatabase, IconSearch, IconTable } from "../ui/Icons";
import { ModalShell } from "../ui/ModalShell";

export interface DatabaseSearchModalProps {
  open: boolean;
  connectionId: string | null;
  engine: EngineId;
  spannerDialect?: SpannerDialectKind | undefined;
  schema: RelationalSchema | null;
  onClose: () => void;
  onJumpToObject: (match: {
    schema: string;
    table: string;
    column?: string | undefined;
    objectType?: string | undefined;
  }) => void;
  onJumpToData: (payload: {
    schema: string;
    table: string;
    column?: string | undefined;
    sql: string;
    label: string;
  }) => void;
  onSearchDatabase?:
    | ((request: DatabaseSearchRequest) => Promise<DatabaseSearchResponse>)
    | undefined;
}

const SCOPES: ReadonlyArray<DatabaseSearchScope> = ["all", "objects", "data"];

export function DatabaseSearchModal({
  open,
  connectionId,
  engine,
  spannerDialect,
  schema,
  onClose,
  onJumpToObject,
  onJumpToData,
  onSearchDatabase,
}: DatabaseSearchModalProps) {
  const { t } = useI18n();
  const inputRef = useRef<HTMLInputElement | null>(null);

  const [query, setQuery] = useState("");
  const [scope, setScope] = useState<DatabaseSearchScope>("all");
  const [caseSensitive, setCaseSensitive] = useState(false);
  const [isSearching, setIsSearching] = useState(false);
  const [response, setResponse] = useState<DatabaseSearchResponse | null>(null);
  const [errorMessage, setErrorMessage] = useState<string | null>(null);

  useEffect(() => {
    if (!open) return;
    setErrorMessage(null);
    requestAnimationFrame(() => inputRef.current?.focus());
  }, [open]);

  const dialect = useMemo(
    () => engineToSqlDialect(engine, spannerDialect),
    [engine, spannerDialect],
  );

  const runSearch = useCallback(async () => {
    const trimmed = query.trim();
    if (!trimmed) {
      setResponse(null);
      setErrorMessage(null);
      return;
    }
    if (!connectionId && !schema && !onSearchDatabase) {
      setErrorMessage(t("searchDb.notConnected"));
      return;
    }

    setIsSearching(true);
    setErrorMessage(null);
    const req: DatabaseSearchRequest = {
      connectionId: connectionId ?? "",
      query: trimmed,
      scope,
      caseSensitive,
      maxTotalMatches: 200,
    };

    try {
      let res: DatabaseSearchResponse;
      if (onSearchDatabase) {
        res = await onSearchDatabase(req);
      } else if (isTauriRuntime() && connectionId) {
        res = await searchDatabaseFulltext(req);
      } else {
        res = searchSchemaObjectsLocal(schema, trimmed, {
          scope,
          caseSensitive,
          maxTotalMatches: 200,
        });
      }
      setResponse(res);
    } catch (err) {
      setErrorMessage(err instanceof Error ? err.message : String(err));
      setResponse(null);
    } finally {
      setIsSearching(false);
    }
  }, [caseSensitive, connectionId, onSearchDatabase, query, schema, scope, t]);

  const { objectMatches, dataMatches } = useMemo(() => {
    const objs: DatabaseSearchMatch[] = [];
    const rows: DatabaseSearchMatch[] = [];
    for (const m of response?.matches ?? []) {
      if (m.kind === "data") {
        rows.push(m);
      } else {
        objs.push(m);
      }
    }
    return { objectMatches: objs, dataMatches: rows };
  }, [response]);

  const handleObjectClick = (m: DatabaseSearchMatch) => {
    onJumpToObject({
      schema: m.schema,
      table: m.table,
      column: m.column,
      objectType: m.objectType,
    });
    onClose();
  };

  const handleDataClick = (m: DatabaseSearchMatch) => {
    const filterCol = m.rowKeyColumn || m.column || "id";
    const filterVal = m.rowKeyColumn && m.rowKeyValue !== undefined ? m.rowKeyValue : m.matchedText;
    const targetSchema = m.schema && m.schema !== "main" ? m.schema : undefined;
    const sql = buildFkJumpQuery(targetSchema, m.table, filterCol, filterVal, dialect, 100);
    onJumpToData({
      schema: m.schema,
      table: m.table,
      column: m.column,
      sql,
      label: `${m.table} (${filterCol})`,
    });
    onClose();
  };

  const scopeLabel = (s: DatabaseSearchScope): string => {
    if (s === "objects") return t("searchDb.scopeObjects");
    if (s === "data") return t("searchDb.scopeData");
    return t("searchDb.scopeAll");
  };

  return (
    <ModalShell
      open={open}
      onClose={onClose}
      title={t("searchDb.title")}
      maxWidthClass="max-w-3xl"
      heightClass="max-h-[84vh]"
      ariaLabel={t("searchDb.title")}
    >
      <div className="space-y-3 p-4 text-xs">
        {/* Search Form */}
        <form
          onSubmit={(e) => {
            e.preventDefault();
            void runSearch();
          }}
          className="space-y-2.5"
        >
          <div className="flex items-center gap-2">
            <div className="relative flex-1">
              <IconSearch
                size={14}
                className="pointer-events-none absolute top-1/2 left-2.5 -translate-y-1/2 text-[var(--text-muted)]"
              />
              <input
                ref={inputRef}
                type="text"
                data-testid="database-search-input"
                aria-label={t("searchDb.title")}
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                placeholder={t("searchDb.placeholder")}
                className="w-full rounded-lg border border-[var(--border-strong)] bg-[var(--bg-canvas)] py-1.5 pr-3 pl-8 text-xs text-[var(--text-primary)] placeholder:text-[var(--text-muted)] focus:border-[var(--accent)] focus:outline-none"
              />
            </div>
            <button
              type="submit"
              data-testid="database-search-submit"
              disabled={isSearching || !query.trim()}
              className="rounded-lg bg-[var(--accent-solid)] px-3.5 py-1.5 text-xs font-semibold text-[var(--accent-fg)] transition hover:bg-[var(--accent-solid-hover)] disabled:opacity-45"
            >
              {isSearching ? t("searchDb.searching") : t("searchDb.search")}
            </button>
          </div>

          <div className="flex flex-wrap items-center justify-between gap-2">
            <div
              role="group"
              aria-label="Search scope"
              className="inline-flex rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-0.5"
            >
              {SCOPES.map((s) => (
                <button
                  key={s}
                  type="button"
                  data-testid={`database-search-scope-${s}`}
                  aria-pressed={scope === s}
                  onClick={() => setScope(s)}
                  className={`rounded-md px-2.5 py-1 text-[11px] font-medium transition ${
                    scope === s
                      ? "bg-[var(--accent-soft)] text-[var(--accent)]"
                      : "text-[var(--text-secondary)] hover:text-[var(--text-primary)]"
                  }`}
                >
                  {scopeLabel(s)}
                </button>
              ))}
            </div>

            <label className="inline-flex cursor-pointer items-center gap-1.5 text-[11px] text-[var(--text-secondary)]">
              <input
                type="checkbox"
                data-testid="database-search-case-sensitive"
                checked={caseSensitive}
                onChange={(e) => setCaseSensitive(e.target.checked)}
                className="h-3.5 w-3.5 accent-[var(--accent-solid)]"
              />
              {t("searchDb.caseSensitive")}
            </label>
          </div>
        </form>

        {errorMessage && (
          <div
            role="alert"
            className="rounded-lg border border-[var(--env-prod)]/40 bg-[var(--env-prod-soft)] px-3 py-2 text-[11px] text-[var(--env-prod)]"
          >
            {errorMessage}
          </div>
        )}

        {response && (
          <div className="flex flex-wrap items-center justify-between gap-2 text-[11px] text-[var(--text-muted)]">
            <span>
              {t("searchDb.stats", {
                matches: response.matches.length,
                tables: response.tablesScanned,
                ms: response.elapsedMs,
              })}
            </span>
            {response.truncated && (
              <span className="text-[var(--env-staging)]">{t("searchDb.truncated")}</span>
            )}
          </div>
        )}

        {response && response.warnings.length > 0 && (
          <div className="rounded-lg border border-[var(--env-staging)]/40 bg-[var(--env-staging-soft)]/50 px-3 py-1.5 text-[11px] text-[var(--env-staging)]">
            {response.warnings.map((w, i) => (
              <p key={i}>{w}</p>
            ))}
          </div>
        )}

        {/* Results */}
        {!response ? (
          <div className="rounded-xl border border-dashed border-[var(--border-subtle)] p-8 text-center text-[var(--text-muted)]">
            {!connectionId && !schema ? t("searchDb.notConnected") : t("searchDb.emptyHint")}
          </div>
        ) : response.matches.length === 0 ? (
          <div className="rounded-xl border border-dashed border-[var(--border-subtle)] p-8 text-center text-[var(--text-muted)]">
            {t("searchDb.noResults")}
          </div>
        ) : (
          <div className="max-h-[48vh] space-y-3 overflow-auto pr-0.5">
            {objectMatches.length > 0 && (
              <section aria-label="Object matches">
                <div className="mb-1.5 flex items-center gap-1.5 text-[10px] font-semibold tracking-wide text-[var(--text-muted)] uppercase">
                  <IconDatabase size={11} />
                  <span>{t("searchDb.objectsGroup", { count: objectMatches.length })}</span>
                </div>
                <div className="divide-y divide-[var(--border-subtle)]/70 overflow-hidden rounded-xl border border-[var(--border-subtle)]">
                  {objectMatches.map((m, idx) => (
                    <button
                      key={`obj-${m.schema}-${m.table}-${m.column ?? ""}-${idx}`}
                      type="button"
                      data-testid="database-search-object-match"
                      onClick={() => handleObjectClick(m)}
                      className="flex w-full items-center justify-between gap-3 bg-[var(--bg-canvas)] px-3 py-2 text-left transition hover:bg-[var(--bg-hover)]"
                    >
                      <div className="min-w-0 flex-1">
                        <div className="flex items-center gap-1.5">
                          <span className="rounded bg-[var(--bg-elevated)] px-1.5 py-0.5 font-mono text-[10px] text-[var(--text-secondary)] uppercase">
                            {m.objectType ?? "object"}
                          </span>
                          <span className="truncate font-mono font-semibold text-[var(--text-primary)]">
                            {m.schema}.{m.table}
                            {m.column ? `.${m.column}` : ""}
                          </span>
                        </div>
                        <p className="mt-0.5 truncate font-mono text-[11px] text-[var(--text-muted)]">
                          {m.preview}
                        </p>
                      </div>
                    </button>
                  ))}
                </div>
              </section>
            )}

            {dataMatches.length > 0 && (
              <section aria-label="Data matches">
                <div className="mb-1.5 flex items-center gap-1.5 text-[10px] font-semibold tracking-wide text-[var(--text-muted)] uppercase">
                  <IconTable size={11} />
                  <span>{t("searchDb.dataGroup", { count: dataMatches.length })}</span>
                </div>
                <div className="divide-y divide-[var(--border-subtle)]/70 overflow-hidden rounded-xl border border-[var(--border-subtle)]">
                  {dataMatches.map((m, idx) => (
                    <button
                      key={`data-${m.schema}-${m.table}-${m.column ?? ""}-${m.rowKeyValue ?? idx}-${idx}`}
                      type="button"
                      data-testid="database-search-data-match"
                      onClick={() => handleDataClick(m)}
                      className="flex w-full items-center justify-between gap-3 bg-[var(--bg-canvas)] px-3 py-2 text-left transition hover:bg-[var(--bg-hover)]"
                    >
                      <div className="min-w-0 flex-1">
                        <div className="flex flex-wrap items-center gap-1.5">
                          <span className="font-mono font-semibold text-[var(--accent)]">
                            {m.schema}.{m.table}
                            {m.column ? `.${m.column}` : ""}
                          </span>
                          {m.rowKeyColumn && m.rowKeyValue !== undefined && (
                            <span className="rounded bg-[var(--bg-elevated)] px-1.5 py-0.5 font-mono text-[10px] text-[var(--text-secondary)]">
                              {m.rowKeyColumn}={m.rowKeyValue}
                            </span>
                          )}
                        </div>
                        <p className="mt-0.5 truncate font-mono text-[11px] text-[var(--text-secondary)]">
                          {m.preview}
                        </p>
                      </div>
                    </button>
                  ))}
                </div>
              </section>
            )}
          </div>
        )}
      </div>
    </ModalShell>
  );
}
