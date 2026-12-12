import { memo, useMemo, useState } from "react";

import type { EngineId, RelationalSchema, TableMeta } from "../ipc/tauriClient";
import { useToastStore } from "../store/toastStore";
import { quoteQualifiedTableName } from "../utils/exportData";
import type { SpannerDialectKind } from "../utils/sqlUtils";

export interface SchemaExplorerProps {
  connected: boolean;
  engine: EngineId;
  spannerDialect?: SpannerDialectKind | undefined;
  schema: RelationalSchema | null;
  isRefreshing?: boolean | undefined;
  widthPx?: number | undefined;
  collapsed?: boolean | undefined;
  onToggleCollapse?: (() => void) | undefined;
  onRefresh: (forceInvalidate: boolean) => void;
  onPreviewTable: (qualifiedName: string, previewSql: string) => void;
  onInspectDdl?: ((namespace: string, table: string) => void) | undefined;
  onOpenErDiagram?: (() => void) | undefined;
  onOpenImport?: ((namespace: string, table: string) => void) | undefined;
  onLaunchDemo?: (() => void) | undefined;
}

export const SchemaExplorer = memo(function SchemaExplorer({
  connected,
  engine,
  spannerDialect,
  schema,
  isRefreshing = false,
  widthPx = 248,
  collapsed = false,
  onToggleCollapse,
  onRefresh,
  onPreviewTable,
  onInspectDdl,
  onOpenErDiagram,
  onOpenImport,
  onLaunchDemo,
}: SchemaExplorerProps) {
  const [search, setSearch] = useState("");
  const [collapsedNs, setCollapsedNs] = useState<Record<string, boolean>>({});
  const [expandedTables, setExpandedTables] = useState<Record<string, boolean>>({});

  const filteredNamespaces = useMemo(() => {
    if (!schema) return [];
    const q = search.trim().toLowerCase();
    if (!q) return schema.namespaces;
    return schema.namespaces
      .map((ns) => ({
        ...ns,
        tables: ns.tables.filter(
          (t) =>
            t.name.toLowerCase().includes(q) ||
            ns.name.toLowerCase().includes(q) ||
            t.columns.some((c) => c.name.toLowerCase().includes(q)),
        ),
      }))
      .filter((ns) => ns.tables.length > 0);
  }, [schema, search]);

  if (collapsed) {
    return (
      <aside className="flex w-9 shrink-0 flex-col items-center border-r border-slate-200 bg-slate-50 py-2 text-xs dark:border-slate-800 dark:bg-slate-900/50">
        <button
          type="button"
          aria-label="Expand schema sidebar"
          title="Expand Schema Explorer"
          onClick={onToggleCollapse}
          className="rounded border border-slate-300 bg-white px-1.5 py-1 text-[11px] text-slate-700 hover:bg-slate-200 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-300 dark:hover:bg-slate-800"
        >
          ▸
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

  const buildQualified = (nsName: string, tableName: string): string => {
    const qualify = nsName !== "main" && nsName !== "public" && nsName !== "";
    return qualify ? `${nsName}.${tableName}` : tableName;
  };

  const renderTable = (nsName: string, t: TableMeta) => {
    const key = `${nsName}.${t.name}`;
    const isExpanded = Boolean(expandedTables[key]) || Boolean(search.trim());
    const qualified = buildQualified(nsName, t.name);
    const quoted = quoteQualifiedTableName(qualified, engine, spannerDialect);
    const previewSql = `SELECT * FROM ${quoted} LIMIT 100;`;
    const isView = t.kind.toLowerCase().includes("view");
    const foreignKeys = t.foreign_keys ?? [];

    return (
      <li
        key={key}
        className="rounded border border-transparent hover:border-slate-200 dark:hover:border-slate-800"
      >
        <div className="group flex items-center justify-between gap-1 px-1 py-0.5">
          <button
            type="button"
            onClick={() => setExpandedTables((prev) => ({ ...prev, [key]: !prev[key] }))}
            onDoubleClick={() => onPreviewTable(qualified, previewSql)}
            className="flex min-w-0 flex-1 items-center gap-1 text-left font-mono text-slate-800 hover:text-emerald-600 dark:text-slate-200 dark:hover:text-emerald-300"
            title={`${qualified} (${t.kind}) — double-click to preview`}
          >
            <span className="text-[10px] text-slate-400">{isExpanded ? "▾" : "▸"}</span>
            <span className="truncate">{t.name}</span>
            {isView ? (
              <span className="shrink-0 rounded bg-sky-500/15 px-1 text-[9px] font-semibold uppercase text-sky-700 dark:text-sky-300">
                VIEW
              </span>
            ) : null}
          </button>
          <div className="flex shrink-0 items-center gap-0.5 opacity-80 group-hover:opacity-100">
            <button
              type="button"
              aria-label={`Preview ${t.name}`}
              title="Preview top 100 rows"
              onClick={() => onPreviewTable(qualified, previewSql)}
              className="rounded px-1 py-0.5 text-[10px] text-emerald-700 hover:bg-emerald-500/15 dark:text-emerald-300"
            >
              ▶
            </button>
            {onInspectDdl ? (
              <button
                type="button"
                aria-label={`DDL for ${t.name}`}
                title="View table DDL"
                onClick={() => onInspectDdl(nsName, t.name)}
                className="rounded px-1 py-0.5 text-[10px] text-slate-600 hover:bg-slate-200 dark:text-slate-400 dark:hover:bg-slate-800"
              >
                DDL
              </button>
            ) : null}
            {onOpenImport && !isView ? (
              <button
                type="button"
                aria-label={`Import into ${t.name}`}
                title="Import CSV/JSON into table"
                onClick={() => onOpenImport(nsName, t.name)}
                className="rounded px-1 py-0.5 text-[10px] text-slate-600 hover:bg-slate-200 dark:text-slate-400 dark:hover:bg-slate-800"
              >
                ⤒
              </button>
            ) : null}
            <button
              type="button"
              aria-label={`Copy ${t.name}`}
              title="Copy identifier"
              onClick={() => copyName(qualified)}
              className="rounded px-1 py-0.5 text-[10px] text-slate-600 hover:bg-slate-200 dark:text-slate-400 dark:hover:bg-slate-800"
            >
              ⧉
            </button>
          </div>
        </div>

        {t.parent_table ? (
          <div className="pl-5 text-[10px] text-violet-600 dark:text-violet-300">
            ↳ interleaved in <span className="font-mono">{t.parent_table}</span>
          </div>
        ) : null}

        {isExpanded ? (
          <div className="space-y-1 pb-1 pl-4 text-[11px]">
            <ul className="space-y-0.5 text-slate-600 dark:text-slate-400">
              {t.columns.map((c) => (
                <li key={c.name} className="flex items-center justify-between gap-1 truncate pr-1">
                  <span className="flex min-w-0 items-center gap-1 truncate font-mono">
                    {c.is_primary_key ? (
                      <span className="shrink-0 rounded bg-amber-500/20 px-1 text-[9px] font-bold text-amber-700 dark:text-amber-300">
                        PK
                      </span>
                    ) : null}
                    <span className="truncate text-slate-700 dark:text-slate-300">{c.name}</span>
                  </span>
                  <span className="shrink-0 font-mono text-[10px] text-slate-500">
                    {c.data_type}
                    {!c.nullable ? " NN" : ""}
                  </span>
                </li>
              ))}
            </ul>

            {foreignKeys.length > 0 ? (
              <div className="border-t border-slate-200 pt-1 dark:border-slate-800/80">
                <div className="text-[9px] font-semibold uppercase tracking-wide text-slate-500">
                  Foreign Keys
                </div>
                <ul className="space-y-0.5 font-mono text-[10px] text-sky-700 dark:text-sky-300">
                  {foreignKeys.map((fk) => (
                    <li
                      key={fk.name}
                      className="truncate"
                      title={`${fk.name}: (${fk.columns.join(", ")}) -> ${fk.referenced_table}(${fk.referenced_columns.join(", ")})`}
                    >
                      FK ({fk.columns.join(",")}) → {fk.referenced_table}
                    </li>
                  ))}
                </ul>
              </div>
            ) : null}

            {t.indexes.length > 0 ? (
              <div className="border-t border-slate-200 pt-1 dark:border-slate-800/80">
                <div className="text-[9px] font-semibold uppercase tracking-wide text-slate-500">
                  Indexes
                </div>
                <ul className="space-y-0.5 font-mono text-[10px] text-slate-500 dark:text-slate-400">
                  {t.indexes.map((ix) => (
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
      className="flex shrink-0 flex-col border-r border-slate-200 bg-slate-50 text-xs dark:border-slate-800 dark:bg-slate-900/50"
    >
      <div className="flex items-center justify-between gap-1 border-b border-slate-200 px-2.5 py-2 dark:border-slate-800">
        <h2 className="truncate font-semibold uppercase tracking-wider text-slate-600 dark:text-slate-400">
          Schema Explorer
        </h2>
        <div className="flex shrink-0 items-center gap-1">
          {onOpenErDiagram && connected ? (
            <button
              type="button"
              aria-label="Open ER Diagram"
              title="Visual ER Diagram"
              onClick={onOpenErDiagram}
              className="rounded border border-emerald-600/40 bg-emerald-50 px-1.5 py-0.5 text-[10px] font-medium text-emerald-700 hover:bg-emerald-100 dark:bg-emerald-950/50 dark:text-emerald-300 dark:hover:bg-emerald-900/60"
            >
              ER
            </button>
          ) : null}
          <button
            type="button"
            aria-label="Refresh schema"
            disabled={!connected || isRefreshing}
            onClick={() => onRefresh(true)}
            className="rounded border border-slate-300 bg-white px-1.5 py-0.5 text-[10px] text-slate-700 hover:bg-slate-200 disabled:opacity-40 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-300 dark:hover:bg-slate-800"
          >
            {isRefreshing ? "..." : "Refresh"}
          </button>
          {onToggleCollapse ? (
            <button
              type="button"
              aria-label="Collapse schema sidebar"
              title="Collapse sidebar"
              onClick={onToggleCollapse}
              className="rounded border border-slate-300 bg-white px-1 py-0.5 text-[10px] text-slate-600 hover:bg-slate-200 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-400 dark:hover:bg-slate-800"
            >
              ◂
            </button>
          ) : null}
        </div>
      </div>

      {connected ? (
        <div className="border-b border-slate-200 px-2.5 py-1.5 dark:border-slate-800">
          <input
            type="text"
            aria-label="Filter schema"
            value={search}
            onChange={(e) => setSearch(e.target.value)}
            placeholder="Filter tables or columns..."
            className="w-full rounded border border-slate-300 bg-white px-2 py-1 text-[11px] text-slate-900 placeholder:text-slate-400 focus:border-emerald-500 focus:outline-none dark:border-slate-700 dark:bg-slate-950 dark:text-slate-100 dark:placeholder:text-slate-500"
          />
        </div>
      ) : null}

      <div className="min-h-0 flex-1 overflow-auto p-2.5">
        {!connected ? (
          <div className="space-y-2">
            <p className="text-slate-500">Not connected.</p>
            {onLaunchDemo ? (
              <button
                type="button"
                onClick={onLaunchDemo}
                className="w-full rounded border border-emerald-600/50 bg-emerald-50 px-2.5 py-1.5 text-center text-[11px] font-semibold text-emerald-800 hover:bg-emerald-100 dark:bg-emerald-950/60 dark:text-emerald-200 dark:hover:bg-emerald-900/60"
              >
                Try Demo DB (SQLite)
              </button>
            ) : null}
          </div>
        ) : !schema || filteredNamespaces.every((ns) => ns.tables.length === 0) ? (
          <p className="text-slate-500">
            {search.trim() ? "No matching schema objects." : "No tables in schema."}
          </p>
        ) : (
          filteredNamespaces.map((ns) => {
            const isCollapsed = Boolean(collapsedNs[ns.name]);
            return (
              <div key={ns.name} className="mb-2.5">
                <button
                  type="button"
                  onClick={() =>
                    setCollapsedNs((prev) => ({ ...prev, [ns.name]: !prev[ns.name] }))
                  }
                  className="mb-1 flex w-full items-center justify-between font-mono font-semibold text-emerald-700 hover:text-emerald-600 dark:text-emerald-400"
                >
                  <span className="truncate">
                    {isCollapsed ? "▸ " : "▾ "}
                    {ns.name}
                  </span>
                  <span className="rounded bg-slate-200 px-1 text-[10px] font-normal text-slate-600 dark:bg-slate-800 dark:text-slate-400">
                    {ns.tables.length}
                  </span>
                </button>
                {!isCollapsed ? (
                  <ul className="space-y-0.5 pl-1">
                    {ns.tables.map((t) => renderTable(ns.name, t))}
                  </ul>
                ) : null}
              </div>
            );
          })
        )}
      </div>
    </aside>
  );
});
