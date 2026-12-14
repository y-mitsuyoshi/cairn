import { memo, useMemo, useState } from "react";

import { useI18n } from "../i18n";
import type {
  DbObjectSummary,
  DbObjectsResponse,
  EngineId,
  RelationalSchema,
  TableMeta,
} from "../ipc/tauriClient";
import { useToastStore } from "../store/toastStore";
import { buildSelectLimitSql, type SpannerDialectKind } from "../utils/sqlUtils";
import {
  IconChevronDown,
  IconChevronRight,
  IconColumns,
  IconCopy,
  IconKey,
  IconLink,
  IconPlay,
  IconPlus,
  IconRefresh,
  IconSearch,
  IconTable,
  IconUpload,
  IconView,
} from "./ui/Icons";

export interface SchemaExplorerProps {
  connected: boolean;
  engine: EngineId;
  spannerDialect?: SpannerDialectKind | undefined;
  schema: RelationalSchema | null;
  activeTableName?: string | null | undefined;
  readOnly?: boolean | undefined;
  isRefreshing?: boolean | undefined;
  widthPx?: number | undefined;
  collapsed?: boolean | undefined;
  onToggleCollapse?: (() => void) | undefined;
  onRefresh: (forceInvalidate: boolean) => void;
  onPreviewTable: (qualifiedName: string, previewSql: string) => void;
  onInspectStructure?: ((namespace: string, table: string) => void) | undefined;
  onInspectDdl?: ((namespace: string, table: string) => void) | undefined;
  onOpenErDiagram?: (() => void) | undefined;
  onCreateTable?: (() => void) | undefined;
  onOpenImport?: ((namespace: string, table: string) => void) | undefined;
  onLaunchDemo?: (() => void) | undefined;
  dbObjects?: DbObjectsResponse | null | undefined;
  isLoadingDbObjects?: boolean | undefined;
  onLoadDbObjects?: (() => void) | undefined;
  onOpenObjectDdl?: ((obj: DbObjectSummary) => void) | undefined;
}

export const SchemaExplorer = memo(function SchemaExplorer({
  connected,
  engine,
  spannerDialect,
  schema,
  activeTableName,
  readOnly = false,
  isRefreshing = false,
  widthPx = 252,
  collapsed = false,
  onToggleCollapse,
  onRefresh,
  onPreviewTable,
  onInspectStructure,
  onInspectDdl,
  onOpenErDiagram,
  onCreateTable,
  onOpenImport,
  onLaunchDemo,
  dbObjects,
  isLoadingDbObjects = false,
  onLoadDbObjects,
  onOpenObjectDdl,
}: SchemaExplorerProps) {
  const { t } = useI18n();
  const [search, setSearch] = useState("");
  const [collapsedNs, setCollapsedNs] = useState<Record<string, boolean>>({});
  const [expandedTables, setExpandedTables] = useState<Record<string, boolean>>({});
  const [expandedObjectGroups, setExpandedObjectGroups] = useState<Record<string, boolean>>({});

  const filteredNamespaces = useMemo(() => {
    if (!schema) return [];
    const q = search.trim().toLowerCase();
    if (!q) return schema.namespaces;
    return schema.namespaces
      .map((ns) => ({
        ...ns,
        tables: ns.tables.filter(
          (tbl) =>
            tbl.name.toLowerCase().includes(q) ||
            ns.name.toLowerCase().includes(q) ||
            tbl.columns.some((c) => c.name.toLowerCase().includes(q)),
        ),
      }))
      .filter((ns) => ns.tables.length > 0);
  }, [schema, search]);

  const objectGroups = useMemo(() => {
    const q = search.trim().toLowerCase();
    const filterList = (items: ReadonlyArray<DbObjectSummary> | undefined): DbObjectSummary[] => {
      if (!items) return [];
      if (!q) return [...items];
      return items.filter(
        (item) =>
          item.name.toLowerCase().includes(q) ||
          item.schema.toLowerCase().includes(q) ||
          (item.tableName ?? "").toLowerCase().includes(q) ||
          (item.language ?? "").toLowerCase().includes(q),
      );
    };
    return [
      { key: "views", label: t("schema.views"), items: filterList(dbObjects?.views) },
      { key: "routines", label: t("schema.routines"), items: filterList(dbObjects?.routines) },
      { key: "triggers", label: t("schema.triggers"), items: filterList(dbObjects?.triggers) },
      { key: "sequences", label: t("schema.sequences"), items: filterList(dbObjects?.sequences) },
    ] as const;
  }, [dbObjects, search, t]);

  if (collapsed) {
    return (
      <aside className="flex w-9 shrink-0 flex-col items-center border-r border-[var(--border-subtle)] bg-[var(--bg-surface)] py-2 text-xs">
        <button
          type="button"
          aria-label="Expand schema sidebar"
          title="Expand Schema Explorer"
          onClick={onToggleCollapse}
          className="flex h-7 w-7 items-center justify-center rounded-md border border-[var(--border-subtle)] bg-[var(--bg-canvas)] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
        >
          <IconChevronRight size={13} />
        </button>
      </aside>
    );
  }

  const copyName = (name: string) => {
    if (typeof navigator !== "undefined" && navigator.clipboard?.writeText) {
      void navigator.clipboard.writeText(name).catch(() => undefined);
    }
    useToastStore.getState().pushToast(`Copied "${name}"`, "info", 2000);
  };

  const formatObjectDdl = (obj: DbObjectSummary): string => {
    if (obj.definition?.trim()) {
      return obj.definition.trim();
    }
    const qual =
      obj.schema && obj.schema !== "main" && obj.schema !== "public"
        ? `${obj.schema}.${obj.name}`
        : obj.name;
    return `-- ${obj.kind.toUpperCase()} ${qual}\n-- Definition not returned by server metadata.`;
  };

  const copyObjectDdl = (obj: DbObjectSummary) => {
    const ddl = formatObjectDdl(obj);
    if (typeof navigator !== "undefined" && navigator.clipboard?.writeText) {
      void navigator.clipboard.writeText(ddl).catch(() => undefined);
    }
    useToastStore.getState().pushToast(`Copied DDL for "${obj.name}"`, "info", 2000);
  };

  const toggleObjectGroup = (groupKey: string) => {
    setExpandedObjectGroups((prev) => {
      const nextOpen = !prev[groupKey];
      if (nextOpen && !dbObjects && !isLoadingDbObjects) {
        onLoadDbObjects?.();
      }
      return { ...prev, [groupKey]: nextOpen };
    });
  };

  const buildQualified = (nsName: string, tableName: string): string => {
    const qualify = nsName !== "main" && nsName !== "public" && nsName !== "";
    return qualify ? `${nsName}.${tableName}` : tableName;
  };

  const renderTable = (nsName: string, tbl: TableMeta) => {
    const key = `${nsName}.${tbl.name}`;
    const isExpanded = Boolean(expandedTables[key]) || Boolean(search.trim());
    const qualified = buildQualified(nsName, tbl.name);
    const previewSql = buildSelectLimitSql({
      engine,
      tableName: qualified,
      spannerDialect,
      limit: 100,
    });
    const isView = tbl.kind.toLowerCase().includes("view");
    const foreignKeys = tbl.foreign_keys ?? [];
    const isActive =
      activeTableName?.toLowerCase() === tbl.name.toLowerCase() ||
      activeTableName?.toLowerCase() === qualified.toLowerCase();

    return (
      <li
        key={key}
        className={`rounded-lg border transition ${
          isActive
            ? "border-[var(--accent)]/40 bg-[var(--accent-soft)]/50"
            : "border-transparent hover:border-[var(--border-subtle)] hover:bg-[var(--bg-hover)]/50"
        }`}
      >
        <div className="group flex items-center justify-between gap-1 px-1.5 py-1">
          <button
            type="button"
            onClick={() => setExpandedTables((prev) => ({ ...prev, [key]: !prev[key] }))}
            onDoubleClick={() => onPreviewTable(qualified, previewSql)}
            className="flex min-w-0 flex-1 items-center gap-1.5 text-left font-mono text-[12px] text-[var(--text-primary)] hover:text-[var(--accent)]"
            title={`${qualified} (${tbl.kind}) — double-click to preview`}
          >
            <span className="shrink-0 text-[var(--text-muted)]">
              {isExpanded ? <IconChevronDown size={11} /> : <IconChevronRight size={11} />}
            </span>
            <span className="shrink-0 text-[var(--text-muted)]">
              {isView ? <IconView size={12} /> : <IconTable size={12} />}
            </span>
            <span className="truncate">{tbl.name}</span>
            {isView ? (
              <span className="shrink-0 rounded bg-[var(--status-info-soft)] px-1 text-[9px] font-semibold uppercase text-[var(--status-info)]">
                VIEW
              </span>
            ) : null}
          </button>

          <div className="flex shrink-0 items-center gap-0.5 opacity-80 transition group-hover:opacity-100">
            <button
              type="button"
              aria-label={`Preview ${tbl.name}`}
              title={t("schema.preview")}
              onClick={() => onPreviewTable(qualified, previewSql)}
              className="rounded p-1 text-[var(--accent)] hover:bg-[var(--accent-soft)]"
            >
              <IconPlay size={11} />
            </button>
            {onInspectStructure ? (
              <button
                type="button"
                aria-label={`Structure for ${tbl.name}`}
                title={t("schema.structure")}
                onClick={() => onInspectStructure(nsName, tbl.name)}
                className="rounded p-1 text-[var(--text-muted)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
              >
                <IconColumns size={11} />
              </button>
            ) : null}
            {onInspectDdl ? (
              <button
                type="button"
                aria-label={`DDL for ${tbl.name}`}
                title={t("schema.ddl")}
                onClick={() => onInspectDdl(nsName, tbl.name)}
                className="rounded px-1 py-0.5 text-[10px] font-medium text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
              >
                DDL
              </button>
            ) : null}
            {onOpenImport && !isView ? (
              <button
                type="button"
                aria-label={`Import into ${tbl.name}`}
                title={t("schema.import")}
                onClick={() => onOpenImport(nsName, tbl.name)}
                className="rounded p-1 text-[var(--text-muted)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
              >
                <IconUpload size={11} />
              </button>
            ) : null}
            <button
              type="button"
              aria-label={`Copy ${tbl.name}`}
              title={t("schema.copyName")}
              onClick={() => copyName(qualified)}
              className="rounded p-1 text-[var(--text-muted)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
            >
              <IconCopy size={11} />
            </button>
          </div>
        </div>

        {tbl.parent_table ? (
          <div className="pl-6 pb-0.5 text-[10px] text-[var(--tag-plum)]">
            ↳ interleaved in <span className="font-mono">{tbl.parent_table}</span>
          </div>
        ) : null}

        {isExpanded ? (
          <div className="space-y-1.5 pb-1.5 pl-5 pr-1.5 text-[11px]">
            <ul className="space-y-0.5 text-[var(--text-secondary)]">
              {tbl.columns.map((c) => (
                <li key={c.name} className="flex items-center justify-between gap-1 truncate">
                  <span className="flex min-w-0 items-center gap-1 truncate font-mono">
                    {c.is_primary_key ? (
                      <span
                        title="Primary Key"
                        className="inline-flex shrink-0 items-center gap-0.5 rounded bg-[var(--env-staging-soft)] px-1 text-[9px] font-semibold text-[var(--env-staging)]"
                      >
                        <IconKey size={9} />
                        PK
                      </span>
                    ) : null}
                    <span className="truncate text-[var(--text-primary)]">{c.name}</span>
                  </span>
                  <span className="shrink-0 font-mono text-[10px] text-[var(--text-muted)]">
                    {c.data_type}
                    {!c.nullable ? " NN" : ""}
                  </span>
                </li>
              ))}
            </ul>

            {foreignKeys.length > 0 ? (
              <div className="border-t border-[var(--border-subtle)] pt-1">
                <div className="flex items-center gap-1 text-[9px] font-semibold uppercase tracking-wide text-[var(--text-muted)]">
                  <IconLink size={10} />
                  {t("schema.foreignKeys")}
                </div>
                <ul className="mt-0.5 space-y-0.5 font-mono text-[10px] text-[var(--status-info)]">
                  {foreignKeys.map((fk) => (
                    <li
                      key={fk.name}
                      className="truncate"
                      title={`${fk.name}: (${fk.columns.join(", ")}) -> ${fk.referenced_table}(${fk.referenced_columns.join(", ")})`}
                    >
                      ({fk.columns.join(",")}) → {fk.referenced_table}
                    </li>
                  ))}
                </ul>
              </div>
            ) : null}

            {tbl.indexes.length > 0 ? (
              <div className="border-t border-[var(--border-subtle)] pt-1">
                <div className="text-[9px] font-semibold uppercase tracking-wide text-[var(--text-muted)]">
                  {t("schema.indexes")}
                </div>
                <ul className="mt-0.5 space-y-0.5 font-mono text-[10px] text-[var(--text-muted)]">
                  {tbl.indexes.map((ix) => (
                    <li
                      key={ix.name}
                      className="truncate"
                      title={`${ix.name} (${ix.columns.join(", ")})`}
                    >
                      {ix.unique ? "UQ " : ""}
                      {ix.name} ({ix.columns.join(", ")})
                    </li>
                  ))}
                </ul>
              </div>
            ) : null}
          </div>
        ) : null}
      </li>
    );
  };

  return (
    <aside
      style={{ width: `${widthPx}px` }}
      className="flex shrink-0 flex-col border-r border-[var(--border-subtle)] bg-[var(--bg-surface)] text-xs"
    >
      <div className="flex items-center justify-between gap-1 border-b border-[var(--border-subtle)] px-2.5 py-2">
        <h2 className="truncate text-[11px] font-semibold tracking-wider text-[var(--text-secondary)] uppercase">
          {t("schema.title")}
        </h2>
        <div className="flex shrink-0 items-center gap-1">
          {onCreateTable && connected && !readOnly ? (
            <button
              type="button"
              aria-label="Create table"
              title={t("tools.createTable")}
              onClick={onCreateTable}
              className="inline-flex items-center gap-0.5 rounded-md border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-1.5 py-0.5 text-[10px] font-medium text-[var(--text-primary)] hover:bg-[var(--bg-hover)]"
            >
              <IconPlus size={10} />
              <span>Table</span>
            </button>
          ) : null}
          {onOpenErDiagram && connected ? (
            <button
              type="button"
              aria-label="Open ER Diagram"
              title={t("tools.erDiagram")}
              onClick={onOpenErDiagram}
              className="rounded-md border border-[var(--accent)]/40 bg-[var(--accent-soft)] px-1.5 py-0.5 text-[10px] font-medium text-[var(--accent)] hover:opacity-90"
            >
              ER
            </button>
          ) : null}
          <button
            type="button"
            aria-label="Refresh schema"
            title={t("schema.refresh")}
            disabled={!connected || isRefreshing}
            onClick={() => {
              onRefresh(true);
              if (dbObjects) {
                onLoadDbObjects?.();
              }
            }}
            className="flex h-6 w-6 items-center justify-center rounded-md border border-[var(--border-subtle)] bg-[var(--bg-canvas)] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)] disabled:opacity-40"
          >
            <IconRefresh size={11} className={isRefreshing ? "animate-spin" : ""} />
          </button>
          {onToggleCollapse ? (
            <button
              type="button"
              aria-label="Collapse schema sidebar"
              title="Collapse sidebar"
              onClick={onToggleCollapse}
              className="flex h-6 w-6 items-center justify-center rounded-md border border-[var(--border-subtle)] bg-[var(--bg-canvas)] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
            >
              <IconChevronRight size={11} className="rotate-180" />
            </button>
          ) : null}
        </div>
      </div>

      {connected ? (
        <div className="border-b border-[var(--border-subtle)] px-2.5 py-2">
          <div className="flex items-center gap-1.5 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2 py-1 focus-within:border-[var(--accent)]">
            <IconSearch size={12} className="shrink-0 text-[var(--text-muted)]" />
            <input
              type="text"
              aria-label="Filter schema"
              value={search}
              onChange={(e) => setSearch(e.target.value)}
              placeholder={t("schema.filter")}
              className="min-w-0 flex-1 bg-transparent text-[11px] text-[var(--text-primary)] placeholder:text-[var(--text-muted)] focus:outline-none"
            />
          </div>
        </div>
      ) : null}

      <div className="min-h-0 flex-1 overflow-auto p-2.5">
        {!connected ? (
          <div className="space-y-3 rounded-xl border border-dashed border-[var(--border-subtle)] bg-[var(--bg-canvas)]/60 p-3 text-center">
            <p className="text-[11px] leading-relaxed text-[var(--text-muted)]">
              {t("schema.empty")}
            </p>
            {onLaunchDemo ? (
              <button
                type="button"
                onClick={onLaunchDemo}
                className="w-full rounded-lg bg-[var(--accent-solid)] px-2.5 py-1.5 text-[11px] font-semibold text-[var(--accent-fg)] transition hover:bg-[var(--accent-solid-hover)]"
              >
                {t("schema.tryDemo")}
              </button>
            ) : null}
          </div>
        ) : !schema || filteredNamespaces.every((ns) => ns.tables.length === 0) ? (
          <p className="py-4 text-center text-[11px] text-[var(--text-muted)]">
            {search.trim() ? "No matching schema objects." : "No tables in schema."}
          </p>
        ) : (
          filteredNamespaces.map((ns) => {
            const isCollapsed = Boolean(collapsedNs[ns.name]);
            return (
              <div key={ns.name} className="mb-3">
                <button
                  type="button"
                  onClick={() =>
                    setCollapsedNs((prev) => ({ ...prev, [ns.name]: !prev[ns.name] }))
                  }
                  className="mb-1 flex w-full items-center justify-between rounded-md px-1 py-0.5 font-mono text-[11px] font-semibold text-[var(--accent)] hover:bg-[var(--bg-hover)]"
                >
                  <span className="flex min-w-0 items-center gap-1 truncate">
                    {isCollapsed ? <IconChevronRight size={11} /> : <IconChevronDown size={11} />}
                    <span className="truncate">{ns.name}</span>
                  </span>
                  <span className="tabular-nums rounded-full bg-[var(--bg-elevated)] px-1.5 py-0.2 text-[10px] font-normal text-[var(--text-secondary)]">
                    {ns.tables.length}
                  </span>
                </button>
                {!isCollapsed ? (
                  <ul className="space-y-0.5 pl-0.5">
                    {ns.tables.map((tbl) => renderTable(ns.name, tbl))}
                  </ul>
                ) : null}
              </div>
            );
          })
        )}

        {connected ? (
          <div
            data-testid="schema-db-objects"
            className="mt-2 space-y-1 border-t border-[var(--border-subtle)] pt-2"
          >
            {objectGroups.map((group) => {
              const isOpen =
                Boolean(expandedObjectGroups[group.key]) ||
                (Boolean(search.trim()) && group.items.length > 0);
              return (
                <div key={group.key} data-testid={`schema-objects-${group.key}`}>
                  <button
                    type="button"
                    data-testid={`schema-objects-toggle-${group.key}`}
                    onClick={() => toggleObjectGroup(group.key)}
                    className="flex w-full items-center justify-between rounded-md px-1 py-1 text-[11px] font-medium text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
                  >
                    <span className="flex min-w-0 items-center gap-1 truncate">
                      {isOpen ? <IconChevronDown size={11} /> : <IconChevronRight size={11} />}
                      <span className="truncate">{group.label}</span>
                    </span>
                    <span className="tabular-nums rounded-full bg-[var(--bg-elevated)] px-1.5 py-0.2 text-[10px] text-[var(--text-muted)]">
                      {dbObjects ? group.items.length : "—"}
                    </span>
                  </button>

                  {isOpen ? (
                    <div className="mt-0.5 pl-3">
                      {isLoadingDbObjects && !dbObjects ? (
                        <div className="px-1.5 py-1 text-[10px] text-[var(--text-muted)]">
                          {t("common.loading")}
                        </div>
                      ) : group.items.length === 0 ? (
                        <div className="px-1.5 py-1 text-[10px] text-[var(--text-muted)]">
                          {t("schema.noObjects")}
                        </div>
                      ) : (
                        <ul className="space-y-0.5">
                          {group.items.map((obj) => {
                            const objKey = `${obj.kind}:${obj.schema}:${obj.name}`;
                            const qualified =
                              obj.schema && obj.schema !== "main" && obj.schema !== "public"
                                ? `${obj.schema}.${obj.name}`
                                : obj.name;
                            return (
                              <li
                                key={objKey}
                                className="group flex items-center justify-between gap-1 rounded-md px-1.5 py-1 hover:bg-[var(--bg-hover)]/60"
                              >
                                <button
                                  type="button"
                                  data-testid={`schema-object-item-${group.key}-${obj.name}`}
                                  onClick={() => {
                                    if (onOpenObjectDdl) {
                                      onOpenObjectDdl(obj);
                                    } else {
                                      copyObjectDdl(obj);
                                    }
                                  }}
                                  title={`${qualified}${obj.tableName ? ` on ${obj.tableName}` : ""} — ${t("schema.openDdlInTab")}`}
                                  className="flex min-w-0 flex-1 items-center gap-1.5 text-left font-mono text-[11px] text-[var(--text-primary)] hover:text-[var(--accent)]"
                                >
                                  <span className="truncate">{obj.name}</span>
                                  {obj.tableName ? (
                                    <span className="shrink-0 truncate text-[9px] text-[var(--text-muted)]">
                                      ({obj.tableName})
                                    </span>
                                  ) : obj.language ? (
                                    <span className="shrink-0 rounded bg-[var(--bg-elevated)] px-1 text-[9px] uppercase text-[var(--text-muted)]">
                                      {obj.language}
                                    </span>
                                  ) : null}
                                </button>
                                <button
                                  type="button"
                                  aria-label={`Copy DDL for ${obj.name}`}
                                  title={t("schema.copyDdl")}
                                  onClick={() => copyObjectDdl(obj)}
                                  className="shrink-0 rounded p-1 text-[var(--text-muted)] opacity-75 transition hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)] group-hover:opacity-100"
                                >
                                  <IconCopy size={10} />
                                </button>
                              </li>
                            );
                          })}
                        </ul>
                      )}
                    </div>
                  ) : null}
                </div>
              );
            })}
          </div>
        ) : null}
      </div>
    </aside>
  );
});
