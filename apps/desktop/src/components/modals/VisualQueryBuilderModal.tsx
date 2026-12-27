import { useEffect, useMemo, useState } from "react";

import { translate, useI18nStore } from "../../i18n";
import type { RelationalSchema } from "../../ipc/tauriClient";
import { useToastStore } from "../../store/toastStore";
import { writeTextToClipboard } from "../../utils/clipboard";
import {
  type AggregateFn,
  type FilterCombinator,
  type FilterOperator,
  type JoinType,
  type VisualQueryColumn,
  type VisualQueryFilter,
  type VisualQueryGroup,
  type VisualQueryJoin,
  type VisualQueryOrder,
  buildVisualQuerySql,
  getTableColumnsFromSchema,
  inferForeignKeyJoins,
  listSchemaTables,
} from "../../utils/queryBuilder";
import { IconCheck, IconCopy, IconLink, IconPlay, IconPlus, IconTrash } from "../ui/Icons";
import { ModalShell } from "../ui/ModalShell";

export interface VisualQueryBuilderLabels {
  title?: string | undefined;
  subtitle?: string | undefined;
  baseTable?: string | undefined;
  joins?: string | undefined;
  suggestedFkJoins?: string | undefined;
  addJoin?: string | undefined;
  columns?: string | undefined;
  selectAll?: string | undefined;
  clearAll?: string | undefined;
  filters?: string | undefined;
  addFilter?: string | undefined;
  groupBy?: string | undefined;
  orderBy?: string | undefined;
  addSort?: string | undefined;
  limit?: string | undefined;
  distinct?: string | undefined;
  sqlPreview?: string | undefined;
  insertIntoEditor?: string | undefined;
  runQuery?: string | undefined;
  copySql?: string | undefined;
  copied?: string | undefined;
  close?: string | undefined;
  noSchema?: string | undefined;
}

export interface VisualQueryBuilderModalProps {
  open: boolean;
  schema: RelationalSchema | null | undefined;
  dialect?: string | undefined;
  initialTable?: string | undefined;
  initialSchema?: string | undefined;
  labels?: VisualQueryBuilderLabels | undefined;
  onClose: () => void;
  onInsertSql: (sql: string) => void;
  onRunSql?: ((sql: string) => void) | undefined;
}

const JOIN_TYPES: ReadonlyArray<JoinType> = ["INNER", "LEFT", "RIGHT", "FULL"];
const AGGREGATES: ReadonlyArray<{ value: AggregateFn; label: string }> = [
  { value: "", label: "—" },
  { value: "COUNT", label: "COUNT" },
  { value: "SUM", label: "SUM" },
  { value: "AVG", label: "AVG" },
  { value: "MIN", label: "MIN" },
  { value: "MAX", label: "MAX" },
];
const OPERATORS: ReadonlyArray<FilterOperator> = [
  "=",
  "!=",
  ">",
  ">=",
  "<",
  "<=",
  "LIKE",
  "IN",
  "IS NULL",
  "IS NOT NULL",
];

let uidCounter = 0;
function nextUid(prefix: string): string {
  uidCounter += 1;
  return `${prefix}-${uidCounter}`;
}

export function VisualQueryBuilderModal({
  open,
  schema,
  dialect = "postgres",
  initialTable = "",
  initialSchema = "",
  labels,
  onClose,
  onInsertSql,
  onRunSql,
}: VisualQueryBuilderModalProps) {
  const tables = useMemo(() => listSchemaTables(schema), [schema]);

  const [baseTableKey, setBaseTableKey] = useState<string>("");
  const [distinct, setDistinct] = useState(false);
  const [limitInput, setLimitInput] = useState<string>("100");
  const [joins, setJoins] = useState<VisualQueryJoin[]>([]);
  const [columns, setColumns] = useState<VisualQueryColumn[]>([]);
  const [filters, setFilters] = useState<VisualQueryFilter[]>([]);
  const [filterCombinator, setFilterCombinator] = useState<FilterCombinator>("AND");
  const [groupBy, setGroupBy] = useState<VisualQueryGroup[]>([]);
  const [orderBy, setOrderBy] = useState<VisualQueryOrder[]>([]);
  const [copied, setCopied] = useState(false);

  const selectedBaseEntry = useMemo(() => {
    if (!baseTableKey) return tables[0] ?? null;
    return (
      tables.find((t) => `${t.schema}.${t.table.name}` === baseTableKey) ??
      tables.find((t) => t.table.name === baseTableKey) ??
      tables[0] ??
      null
    );
  }, [tables, baseTableKey]);

  // Initialize state when opened or initial table changes
  useEffect(() => {
    if (!open) return;
    setCopied(false);
    const preferred =
      tables.find(
        (t) =>
          initialTable &&
          t.table.name.toLowerCase() === initialTable.toLowerCase() &&
          (!initialSchema || t.schema.toLowerCase() === initialSchema.toLowerCase()),
      ) ?? tables[0];

    if (preferred) {
      setBaseTableKey(`${preferred.schema}.${preferred.table.name}`);
      setColumns(
        preferred.table.columns.map((c) => ({
          id: `${preferred.table.name}.${c.name}`,
          table: preferred.table.name,
          column: c.name,
          aggregate: "",
          alias: "",
          selected: true,
        })),
      );
    } else {
      setBaseTableKey("");
      setColumns([]);
    }
    setJoins([]);
    setFilters([]);
    setGroupBy([]);
    setOrderBy([]);
    setDistinct(false);
    setLimitInput("100");
  }, [open, initialTable, initialSchema, tables]);

  const handleBaseTableChange = (nextKey: string) => {
    setBaseTableKey(nextKey);
    const entry = tables.find((t) => `${t.schema}.${t.table.name}` === nextKey);
    setJoins([]);
    setFilters([]);
    setGroupBy([]);
    setOrderBy([]);
    if (entry) {
      setColumns(
        entry.table.columns.map((c) => ({
          id: `${entry.table.name}.${c.name}`,
          table: entry.table.name,
          column: c.name,
          aggregate: "",
          alias: "",
          selected: true,
        })),
      );
    } else {
      setColumns([]);
    }
  };

  const fkSuggestions = useMemo(() => {
    if (!selectedBaseEntry) return [];
    const all = inferForeignKeyJoins(
      schema,
      selectedBaseEntry.table.name,
      selectedBaseEntry.schema,
    );
    const activeTargets = new Set(joins.map((j) => j.table.toLowerCase()));
    return all.filter((s) => !activeTargets.has(s.targetTable.toLowerCase()));
  }, [schema, selectedBaseEntry, joins]);

  const availableColumns = useMemo(() => {
    const out: Array<{ table: string; column: string; dataType: string }> = [];
    if (selectedBaseEntry) {
      for (const c of selectedBaseEntry.table.columns) {
        out.push({ table: selectedBaseEntry.table.name, column: c.name, dataType: c.data_type });
      }
    }
    for (const j of joins) {
      const cols = getTableColumnsFromSchema(schema, j.table, j.schema);
      for (const c of cols) {
        out.push({ table: j.table, column: c.name, dataType: c.data_type });
      }
    }
    return out;
  }, [schema, selectedBaseEntry, joins]);

  const addJoinAndColumns = (join: VisualQueryJoin) => {
    setJoins((prev) => [...prev, join]);
    const joinedCols = getTableColumnsFromSchema(schema, join.table, join.schema);
    if (joinedCols.length > 0) {
      setColumns((prev) => {
        const existing = new Set(prev.map((c) => `${c.table}.${c.column}`));
        const additions: VisualQueryColumn[] = joinedCols
          .filter((c) => !existing.has(`${join.table}.${c.name}`))
          .map((c) => ({
            id: `${join.table}.${c.name}`,
            table: join.table,
            column: c.name,
            aggregate: "",
            alias: "",
            selected: false,
          }));
        return [...prev, ...additions];
      });
    }
  };

  const removeJoin = (joinId: string) => {
    const target = joins.find((j) => j.id === joinId);
    setJoins((prev) => prev.filter((j) => j.id !== joinId));
    if (target) {
      setColumns((prev) => prev.filter((c) => c.table !== target.table));
      setFilters((prev) => prev.filter((f) => f.table !== target.table));
      setGroupBy((prev) => prev.filter((g) => g.table !== target.table));
      setOrderBy((prev) => prev.filter((o) => o.table !== target.table));
    }
  };

  const addManualJoin = () => {
    if (!selectedBaseEntry) return;
    const candidate = tables.find(
      (t) =>
        t.table.name !== selectedBaseEntry.table.name &&
        !joins.some((j) => j.table === t.table.name),
    );
    if (!candidate) return;
    const baseCol = selectedBaseEntry.table.columns[0]?.name ?? "id";
    const rightCol = candidate.table.columns[0]?.name ?? "id";
    addJoinAndColumns({
      id: nextUid("join"),
      joinType: "LEFT",
      schema:
        candidate.schema && candidate.schema !== "main" && candidate.schema !== "public"
          ? candidate.schema
          : undefined,
      table: candidate.table.name,
      leftTable: selectedBaseEntry.table.name,
      leftColumn: baseCol,
      rightColumn: rightCol,
    });
  };

  const addFilterRow = () => {
    const first = availableColumns[0];
    if (!first) return;
    setFilters((prev) => [
      ...prev,
      {
        id: nextUid("flt"),
        table: first.table,
        column: first.column,
        operator: "=",
        value: "",
        dataType: first.dataType,
      },
    ]);
  };

  const addOrderRow = () => {
    const first = availableColumns[0];
    if (!first) return;
    setOrderBy((prev) => [
      ...prev,
      {
        id: nextUid("ord"),
        table: first.table,
        column: first.column,
        direction: "ASC",
      },
    ]);
  };

  const toggleGroupByColumn = (table: string, column: string) => {
    setGroupBy((prev) => {
      const exists = prev.some((g) => g.table === table && g.column === column);
      if (exists) {
        return prev.filter((g) => !(g.table === table && g.column === column));
      }
      return [...prev, { table, column }];
    });
  };

  const parsedLimit = useMemo(() => {
    const trimmed = limitInput.trim();
    if (!trimmed) return null;
    const n = Number.parseInt(trimmed, 10);
    return Number.isFinite(n) && n > 0 ? n : null;
  }, [limitInput]);

  const generatedSql = useMemo(() => {
    if (!selectedBaseEntry) return "";
    const omitNs =
      !selectedBaseEntry.schema ||
      selectedBaseEntry.schema === "main" ||
      selectedBaseEntry.schema === "public";
    return buildVisualQuerySql(
      {
        baseSchema: omitNs ? undefined : selectedBaseEntry.schema,
        baseTable: selectedBaseEntry.table.name,
        distinct,
        joins,
        columns,
        filters,
        filterCombinator,
        groupBy,
        orderBy,
        limit: parsedLimit,
      },
      dialect,
    );
  }, [
    selectedBaseEntry,
    distinct,
    joins,
    columns,
    filters,
    filterCombinator,
    groupBy,
    orderBy,
    parsedLimit,
    dialect,
  ]);

  const handleCopySql = async () => {
    if (!generatedSql) return;
    const ok = await writeTextToClipboard(generatedSql);
    if (!ok) {
      useToastStore
        .getState()
        .pushToast(translate(useI18nStore.getState().locale, "common.copyFailed"), "error", 3000);
      return;
    }
    setCopied(true);
    window.setTimeout(() => setCopied(false), 1600);
  };

  return (
    <ModalShell
      open={open}
      onClose={onClose}
      title={labels?.title ?? "Visual Query Builder"}
      subtitle={labels?.subtitle ?? `Compose SQL visually (${dialect})`}
      maxWidthClass="max-w-5xl"
      heightClass="max-h-[88vh]"
      footer={
        <div className="flex w-full items-center justify-between gap-2 text-xs">
          <button
            type="button"
            onClick={onClose}
            className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-3 py-1.5 text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
          >
            {labels?.close ?? "Close"}
          </button>
          <div className="flex items-center gap-2">
            <button
              type="button"
              disabled={!generatedSql}
              onClick={() => void handleCopySql()}
              className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-3 py-1.5 text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)] disabled:opacity-40"
            >
              {copied ? <IconCheck size={13} /> : <IconCopy size={13} />}
              <span>{copied ? (labels?.copied ?? "Copied") : (labels?.copySql ?? "Copy SQL")}</span>
            </button>
            <button
              type="button"
              data-testid="vqb-insert-btn"
              disabled={!generatedSql}
              onClick={() => {
                if (!generatedSql) return;
                onInsertSql(generatedSql);
                onClose();
              }}
              className="rounded-lg border border-[var(--accent-solid)]/40 bg-[var(--accent-soft)] px-3.5 py-1.5 font-medium text-[var(--accent)] hover:opacity-90 disabled:opacity-40"
            >
              {labels?.insertIntoEditor ?? "Insert into Editor"}
            </button>
            {onRunSql ? (
              <button
                type="button"
                data-testid="vqb-run-btn"
                disabled={!generatedSql}
                onClick={() => {
                  if (!generatedSql) return;
                  onRunSql(generatedSql);
                  onClose();
                }}
                className="inline-flex items-center gap-1.5 rounded-lg bg-[var(--accent-solid)] px-3.5 py-1.5 font-semibold text-[var(--accent-fg)] hover:bg-[var(--accent-solid-hover)] disabled:opacity-40"
              >
                <IconPlay size={12} />
                <span>{labels?.runQuery ?? "Run Query"}</span>
              </button>
            ) : null}
          </div>
        </div>
      }
    >
      {tables.length === 0 ? (
        <div className="p-8 text-center text-xs text-[var(--text-muted)]">
          {labels?.noSchema ?? "Connect to a SQL database with introspected tables to build a query."}
        </div>
      ) : (
        <div className="grid min-h-[480px] divide-y divide-[var(--border-subtle)] lg:grid-cols-12 lg:divide-x lg:divide-y-0">
          {/* Left Pane: Visual controls */}
          <div className="space-y-4 overflow-auto p-4 text-xs lg:col-span-7">
            {/* Primary Table + Distinct + Limit */}
            <div className="grid gap-3 sm:grid-cols-12">
              <label className="space-y-1 sm:col-span-6">
                <span className="font-medium text-[var(--text-secondary)]">
                  {labels?.baseTable ?? "Primary Table"}
                </span>
                <select
                  aria-label="Primary table"
                  value={selectedBaseEntry ? `${selectedBaseEntry.schema}.${selectedBaseEntry.table.name}` : ""}
                  onChange={(e) => handleBaseTableChange(e.target.value)}
                  className="w-full rounded-lg border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-2.5 py-1.5 font-mono text-[var(--text-primary)]"
                >
                  {tables.map((t) => (
                    <option key={`${t.schema}.${t.table.name}`} value={`${t.schema}.${t.table.name}`}>
                      {t.qualifiedName}
                    </option>
                  ))}
                </select>
              </label>

              <label className="space-y-1 sm:col-span-3">
                <span className="font-medium text-[var(--text-secondary)]">
                  {labels?.limit ?? "Limit"}
                </span>
                <input
                  type="number"
                  aria-label="Row limit"
                  min={1}
                  max={100000}
                  value={limitInput}
                  onChange={(e) => setLimitInput(e.target.value)}
                  placeholder="100"
                  className="w-full rounded-lg border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-2.5 py-1.5 font-mono tabular-nums text-[var(--text-primary)]"
                />
              </label>

              <label className="flex cursor-pointer items-end gap-2 pb-1.5 sm:col-span-3">
                <input
                  type="checkbox"
                  checked={distinct}
                  onChange={(e) => setDistinct(e.target.checked)}
                  className="h-3.5 w-3.5 accent-[var(--accent-solid)]"
                />
                <span className="font-medium text-[var(--text-primary)]">
                  {labels?.distinct ?? "DISTINCT"}
                </span>
              </label>
            </div>

            {/* Joins & FK Auto-Join Chips */}
            <div className="space-y-2 rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)]/70 p-3">
              <div className="flex items-center justify-between gap-2">
                <span className="font-semibold text-[var(--text-primary)]">
                  {labels?.joins ?? "Joins"}
                </span>
                <button
                  type="button"
                  disabled={tables.length <= 1 + joins.length}
                  onClick={addManualJoin}
                  className="inline-flex items-center gap-1 rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 py-0.5 text-[11px] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)] disabled:opacity-40"
                >
                  <IconPlus size={12} />
                  <span>{labels?.addJoin ?? "Add Join"}</span>
                </button>
              </div>

              {fkSuggestions.length > 0 ? (
                <div className="space-y-1">
                  <div className="text-[11px] text-[var(--text-muted)]">
                    {labels?.suggestedFkJoins ?? "Suggested FK Joins:"}
                  </div>
                  <div className="flex flex-wrap gap-1.5">
                    {fkSuggestions.map((s) => (
                      <button
                        key={s.id}
                        type="button"
                        data-testid={`vqb-fk-chip-${s.targetTable}`}
                        onClick={() =>
                          addJoinAndColumns({
                            id: nextUid("join"),
                            joinType: s.joinType,
                            schema:
                              s.targetSchema &&
                              s.targetSchema !== "main" &&
                              s.targetSchema !== "public"
                                ? s.targetSchema
                                : undefined,
                            table: s.targetTable,
                            leftTable: s.leftTable,
                            leftColumn: s.leftColumn,
                            rightColumn: s.rightColumn,
                          })
                        }
                        className="inline-flex items-center gap-1 rounded-full border border-[var(--accent)]/35 bg-[var(--accent-soft)] px-2.5 py-0.5 font-mono text-[11px] text-[var(--accent)] hover:opacity-90"
                      >
                        <IconLink size={11} />
                        <span>+ {s.joinType} {s.label}</span>
                      </button>
                    ))}
                  </div>
                </div>
              ) : null}

              {joins.length > 0 ? (
                <div className="space-y-1.5">
                  {joins.map((j) => {
                    const rightCols = getTableColumnsFromSchema(schema, j.table, j.schema);
                    return (
                      <div
                        key={j.id}
                        className="flex flex-wrap items-center gap-1.5 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 py-1.5 font-mono text-[11px]"
                      >
                        <select
                          aria-label={`Join type for ${j.table}`}
                          value={j.joinType}
                          onChange={(e) =>
                            setJoins((prev) =>
                              prev.map((item) =>
                                item.id === j.id
                                  ? { ...item, joinType: e.target.value as JoinType }
                                  : item,
                              ),
                            )
                          }
                          className="rounded border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-1.5 py-0.5 text-[var(--text-primary)]"
                        >
                          {JOIN_TYPES.map((jt) => (
                            <option key={jt} value={jt}>
                              {jt}
                            </option>
                          ))}
                        </select>
                        <span className="font-semibold text-[var(--text-primary)]">{j.table}</span>
                        <span className="text-[var(--text-muted)]">ON</span>
                        <span className="text-[var(--text-secondary)]">
                          {j.leftTable}.{j.leftColumn}
                        </span>
                        <span className="text-[var(--text-muted)]">=</span>
                        <select
                          aria-label={`Right join column for ${j.table}`}
                          value={j.rightColumn}
                          onChange={(e) =>
                            setJoins((prev) =>
                              prev.map((item) =>
                                item.id === j.id
                                  ? { ...item, rightColumn: e.target.value }
                                  : item,
                              ),
                            )
                          }
                          className="rounded border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-1.5 py-0.5 text-[var(--text-primary)]"
                        >
                          {rightCols.map((c) => (
                            <option key={c.name} value={c.name}>
                              {j.table}.{c.name}
                            </option>
                          ))}
                        </select>
                        <button
                          type="button"
                          aria-label={`Remove join ${j.table}`}
                          onClick={() => removeJoin(j.id)}
                          className="ml-auto rounded p-1 text-[var(--text-muted)] hover:bg-[var(--bg-hover)] hover:text-[var(--env-prod)]"
                        >
                          <IconTrash size={12} />
                        </button>
                      </div>
                    );
                  })}
                </div>
              ) : null}
            </div>

            {/* Columns & Aggregates */}
            <div className="space-y-2 rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)]/70 p-3">
              <div className="flex items-center justify-between gap-2">
                <span className="font-semibold text-[var(--text-primary)]">
                  {labels?.columns ?? "Columns"} ({columns.filter((c) => c.selected !== false).length}/{columns.length})
                </span>
                <div className="flex items-center gap-1.5 text-[11px]">
                  <button
                    type="button"
                    onClick={() =>
                      setColumns((prev) => prev.map((c) => ({ ...c, selected: true })))
                    }
                    className="rounded border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 py-0.5 text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]"
                  >
                    {labels?.selectAll ?? "All"}
                  </button>
                  <button
                    type="button"
                    onClick={() =>
                      setColumns((prev) => prev.map((c) => ({ ...c, selected: false })))
                    }
                    className="rounded border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 py-0.5 text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]"
                  >
                    {labels?.clearAll ?? "None"}
                  </button>
                </div>
              </div>

              <div className="max-h-44 space-y-1 overflow-auto pr-1">
                {columns.map((col) => (
                  <div
                    key={col.id}
                    className="flex items-center gap-2 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 py-1"
                  >
                    <input
                      type="checkbox"
                      aria-label={`Select column ${col.table}.${col.column}`}
                      checked={col.selected !== false}
                      onChange={(e) =>
                        setColumns((prev) =>
                          prev.map((item) =>
                            item.id === col.id ? { ...item, selected: e.target.checked } : item,
                          ),
                        )
                      }
                      className="h-3.5 w-3.5 accent-[var(--accent-solid)]"
                    />
                    <span className="min-w-0 flex-1 truncate font-mono text-[11px] text-[var(--text-primary)]">
                      {joins.length > 0 ? `${col.table}.${col.column}` : col.column}
                    </span>
                    <select
                      aria-label={`Aggregate for ${col.column}`}
                      value={col.aggregate ?? ""}
                      onChange={(e) =>
                        setColumns((prev) =>
                          prev.map((item) =>
                            item.id === col.id
                              ? { ...item, aggregate: e.target.value as AggregateFn }
                              : item,
                          ),
                        )
                      }
                      className="rounded border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-1.5 py-0.5 font-mono text-[11px] text-[var(--text-primary)]"
                    >
                      {AGGREGATES.map((a) => (
                        <option key={a.value} value={a.value}>
                          {a.label}
                        </option>
                      ))}
                    </select>
                    <input
                      type="text"
                      aria-label={`Alias for ${col.column}`}
                      value={col.alias ?? ""}
                      onChange={(e) =>
                        setColumns((prev) =>
                          prev.map((item) =>
                            item.id === col.id ? { ...item, alias: e.target.value } : item,
                          ),
                        )
                      }
                      placeholder="alias"
                      className="w-24 rounded border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-1.5 py-0.5 font-mono text-[11px] text-[var(--text-primary)] placeholder:text-[var(--text-muted)]"
                    />
                  </div>
                ))}
              </div>
            </div>

            {/* Filters (WHERE) */}
            <div className="space-y-2 rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)]/70 p-3">
              <div className="flex items-center justify-between gap-2">
                <div className="flex items-center gap-2">
                  <span className="font-semibold text-[var(--text-primary)]">
                    {labels?.filters ?? "Filters (WHERE)"}
                  </span>
                  {filters.length > 1 ? (
                    <div className="inline-flex rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-0.5 text-[10px]">
                      {(["AND", "OR"] as const).map((comb) => (
                        <button
                          key={comb}
                          type="button"
                          onClick={() => setFilterCombinator(comb)}
                          className={
                            filterCombinator === comb
                              ? "rounded bg-[var(--accent-solid)] px-1.5 py-0.5 font-semibold text-[var(--accent-fg)]"
                              : "px-1.5 py-0.5 text-[var(--text-secondary)]"
                          }
                        >
                          {comb}
                        </button>
                      ))}
                    </div>
                  ) : null}
                </div>
                <button
                  type="button"
                  onClick={addFilterRow}
                  className="inline-flex items-center gap-1 rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 py-0.5 text-[11px] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
                >
                  <IconPlus size={12} />
                  <span>{labels?.addFilter ?? "Add Filter"}</span>
                </button>
              </div>

              {filters.map((flt) => {
                const needsValue = flt.operator !== "IS NULL" && flt.operator !== "IS NOT NULL";
                return (
                  <div
                    key={flt.id}
                    className="flex flex-wrap items-center gap-1.5 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-1.5 font-mono text-[11px]"
                  >
                    <select
                      aria-label="Filter column"
                      value={`${flt.table ?? ""}.${flt.column}`}
                      onChange={(e) => {
                        const hit = availableColumns.find(
                          (c) => `${c.table}.${c.column}` === e.target.value,
                        );
                        if (!hit) return;
                        setFilters((prev) =>
                          prev.map((item) =>
                            item.id === flt.id
                              ? {
                                  ...item,
                                  table: hit.table,
                                  column: hit.column,
                                  dataType: hit.dataType,
                                }
                              : item,
                          ),
                        );
                      }}
                      className="rounded border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-1.5 py-1 text-[var(--text-primary)]"
                    >
                      {availableColumns.map((c) => (
                        <option key={`${c.table}.${c.column}`} value={`${c.table}.${c.column}`}>
                          {joins.length > 0 ? `${c.table}.${c.column}` : c.column}
                        </option>
                      ))}
                    </select>

                    <select
                      aria-label="Filter operator"
                      value={flt.operator}
                      onChange={(e) =>
                        setFilters((prev) =>
                          prev.map((item) =>
                            item.id === flt.id
                              ? { ...item, operator: e.target.value as FilterOperator }
                              : item,
                          ),
                        )
                      }
                      className="rounded border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-1.5 py-1 text-[var(--text-primary)]"
                    >
                      {OPERATORS.map((op) => (
                        <option key={op} value={op}>
                          {op}
                        </option>
                      ))}
                    </select>

                    {needsValue ? (
                      <input
                        type="text"
                        aria-label="Filter value"
                        value={flt.value}
                        onChange={(e) =>
                          setFilters((prev) =>
                            prev.map((item) =>
                              item.id === flt.id ? { ...item, value: e.target.value } : item,
                            ),
                          )
                        }
                        placeholder={flt.operator === "IN" ? "a, b, c" : "value"}
                        className="min-w-28 flex-1 rounded border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-2 py-1 text-[var(--text-primary)] placeholder:text-[var(--text-muted)]"
                      />
                    ) : null}

                    <button
                      type="button"
                      aria-label="Remove filter"
                      onClick={() => setFilters((prev) => prev.filter((item) => item.id !== flt.id))}
                      className="rounded p-1 text-[var(--text-muted)] hover:bg-[var(--bg-hover)] hover:text-[var(--env-prod)]"
                    >
                      <IconTrash size={12} />
                    </button>
                  </div>
                );
              })}
            </div>

            {/* Group By + Order By */}
            <div className="grid gap-3 sm:grid-cols-2">
              <div className="space-y-1.5 rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)]/70 p-3">
                <div className="font-semibold text-[var(--text-primary)]">
                  {labels?.groupBy ?? "Group By"}
                </div>
                <div className="flex flex-wrap gap-1">
                  {availableColumns.slice(0, 12).map((c) => {
                    const active = groupBy.some(
                      (g) => g.table === c.table && g.column === c.column,
                    );
                    return (
                      <button
                        key={`${c.table}.${c.column}`}
                        type="button"
                        onClick={() => toggleGroupByColumn(c.table, c.column)}
                        className={
                          active
                            ? "rounded-full border border-[var(--accent)] bg-[var(--accent-soft)] px-2 py-0.5 font-mono text-[10px] font-medium text-[var(--accent)]"
                            : "rounded-full border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 py-0.5 font-mono text-[10px] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]"
                        }
                      >
                        {joins.length > 0 ? `${c.table}.${c.column}` : c.column}
                      </button>
                    );
                  })}
                </div>
              </div>

              <div className="space-y-1.5 rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)]/70 p-3">
                <div className="flex items-center justify-between gap-2">
                  <span className="font-semibold text-[var(--text-primary)]">
                    {labels?.orderBy ?? "Sort (ORDER BY)"}
                  </span>
                  <button
                    type="button"
                    onClick={addOrderRow}
                    className="inline-flex items-center gap-1 rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 py-0.5 text-[11px] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]"
                  >
                    <IconPlus size={11} />
                    <span>{labels?.addSort ?? "Add Sort"}</span>
                  </button>
                </div>
                {orderBy.map((ord) => (
                  <div
                    key={ord.id}
                    className="flex items-center gap-1.5 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-1 font-mono text-[11px]"
                  >
                    <select
                      aria-label="Sort column"
                      value={`${ord.table ?? ""}.${ord.column}`}
                      onChange={(e) => {
                        const hit = availableColumns.find(
                          (c) => `${c.table}.${c.column}` === e.target.value,
                        );
                        if (!hit) return;
                        setOrderBy((prev) =>
                          prev.map((item) =>
                            item.id === ord.id
                              ? { ...item, table: hit.table, column: hit.column }
                              : item,
                          ),
                        );
                      }}
                      className="min-w-0 flex-1 rounded border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-1.5 py-0.5 text-[var(--text-primary)]"
                    >
                      {availableColumns.map((c) => (
                        <option key={`${c.table}.${c.column}`} value={`${c.table}.${c.column}`}>
                          {joins.length > 0 ? `${c.table}.${c.column}` : c.column}
                        </option>
                      ))}
                    </select>
                    <select
                      aria-label="Sort direction"
                      value={ord.direction}
                      onChange={(e) =>
                        setOrderBy((prev) =>
                          prev.map((item) =>
                            item.id === ord.id
                              ? { ...item, direction: e.target.value as "ASC" | "DESC" }
                              : item,
                          ),
                        )
                      }
                      className="rounded border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-1.5 py-0.5 text-[var(--text-primary)]"
                    >
                      <option value="ASC">ASC</option>
                      <option value="DESC">DESC</option>
                    </select>
                    <button
                      type="button"
                      aria-label="Remove sort"
                      onClick={() => setOrderBy((prev) => prev.filter((item) => item.id !== ord.id))}
                      className="rounded p-1 text-[var(--text-muted)] hover:text-[var(--env-prod)]"
                    >
                      <IconTrash size={11} />
                    </button>
                  </div>
                ))}
              </div>
            </div>
          </div>

          {/* Right Pane: Live SQL Preview */}
          <div className="flex flex-col bg-[var(--bg-canvas)]/50 p-4 lg:col-span-5">
            <div className="mb-2 flex items-center justify-between gap-2 text-xs">
              <span className="font-semibold text-[var(--text-primary)]">
                {labels?.sqlPreview ?? "Live SQL Preview"}
              </span>
              <span className="rounded bg-[var(--bg-elevated)] px-1.5 py-0.5 font-mono text-[10px] uppercase text-[var(--text-secondary)]">
                {dialect}
              </span>
            </div>
            <pre
              data-testid="vqb-sql-preview"
              className="min-h-[300px] flex-1 overflow-auto rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-editor)] p-3 font-mono text-xs leading-relaxed text-[var(--text-primary)] whitespace-pre-wrap"
            >
              {generatedSql || "-- Select a table to preview SQL"}
            </pre>
          </div>
        </div>
      )}
    </ModalShell>
  );
}
