import { useMemo } from "react";

import { useI18n } from "../../i18n";
import type { RelationalSchema, TableMeta } from "../../ipc/tauriClient";
import { IconColumns, IconLink } from "../ui/Icons";

export interface TableRelationsViewProps {
  namespace: string | null;
  table: TableMeta | null;
  schema: RelationalSchema | null;
  onJumpToTable: (namespace: string | null, tableName: string) => void;
  onOpenErDiagram: () => void;
}

function splitSchemaQualified(
  refName: string,
  fallbackNs: string | null,
): [string | null, string] {
  const dotIdx = refName.indexOf(".");
  if (dotIdx > 0 && dotIdx < refName.length - 1) {
    return [refName.slice(0, dotIdx), refName.slice(dotIdx + 1)];
  }
  return [fallbackNs, refName];
}

export function TableRelationsView({
  namespace,
  table,
  schema,
  onJumpToTable,
  onOpenErDiagram,
}: TableRelationsViewProps) {
  const { t } = useI18n();

  const { incomingFks, childInterleaved } = useMemo(() => {
    if (!table || !schema) {
      return {
        incomingFks: [] as Array<{
          fromNs: string;
          fromTable: string;
          fkName: string;
          columns: string[];
          referencedColumns: string[];
        }>,
        childInterleaved: [] as Array<{ ns: string; tableName: string }>,
      };
    }

    const targetBare = table.name.toLowerCase();
    const targetNsLow = namespace ? namespace.toLowerCase() : null;
    const targetQual = targetNsLow ? `${targetNsLow}.${targetBare}` : targetBare;
    const incoming: Array<{
      fromNs: string;
      fromTable: string;
      fkName: string;
      columns: string[];
      referencedColumns: string[];
    }> = [];
    const children: Array<{ ns: string; tableName: string }> = [];

    for (const ns of schema.namespaces) {
      const nsLow = ns.name.toLowerCase();
      for (const candidate of ns.tables) {
        for (const fk of candidate.foreign_keys ?? []) {
          const refLow = fk.referenced_table.toLowerCase();
          const hasSchemaPrefix = refLow.includes(".");
          const matchesTarget = hasSchemaPrefix
            ? targetNsLow !== null
              ? refLow === targetQual
              : refLow.endsWith(`.${targetBare}`)
            : refLow === targetBare && (targetNsLow === null || nsLow === targetNsLow);
          if (matchesTarget) {
            incoming.push({
              fromNs: ns.name,
              fromTable: candidate.name,
              fkName: fk.name,
              columns: fk.columns,
              referencedColumns: fk.referenced_columns,
            });
          }
        }
        if (candidate.parent_table) {
          const parentLow = candidate.parent_table.toLowerCase();
          const parentMatches = parentLow.includes(".")
            ? targetNsLow !== null
              ? parentLow === targetQual
              : parentLow.endsWith(`.${targetBare}`)
            : parentLow === targetBare && (targetNsLow === null || nsLow === targetNsLow);
          if (parentMatches) {
            children.push({ ns: ns.name, tableName: candidate.name });
          }
        }
      }
    }
    return { incomingFks: incoming, childInterleaved: children };
  }, [table, namespace, schema]);

  if (!table) {
    return (
      <div className="flex flex-1 items-center justify-center p-8 text-xs text-[var(--text-muted)]">
        Select a table from the Schema sidebar to explore its foreign keys and relationships.
      </div>
    );
  }

  const outgoing = table.foreign_keys ?? [];

  return (
    <div className="flex min-h-0 flex-1 flex-col gap-5 overflow-y-auto bg-[var(--bg-canvas)] p-5 text-xs">
      <div className="flex items-center justify-between">
        <div>
          <h2 className="text-sm font-semibold text-[var(--text-primary)]">
            {t("table.relationsTitle")} — <span className="font-mono">{table.name}</span>
          </h2>
          <p className="text-[11px] text-[var(--text-muted)]">
            {outgoing.length} outgoing · {incomingFks.length} incoming
          </p>
        </div>
        <button
          type="button"
          onClick={onOpenErDiagram}
          className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--accent)]/40 bg-[var(--accent-soft)] px-3 py-1.5 text-xs font-semibold text-[var(--accent)] hover:opacity-90"
        >
          <IconColumns size={13} />
          {t("table.openErDiagram")}
        </button>
      </div>

      {/* Outgoing Foreign Keys */}
      <section className="rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-surface)]">
        <div className="border-b border-[var(--border-subtle)] px-4 py-2.5 text-xs font-semibold text-[var(--text-primary)]">
          {t("table.outgoingFks")} ({outgoing.length})
        </div>
        {outgoing.length === 0 ? (
          <div className="p-4 text-[11px] text-[var(--text-muted)]">No outgoing foreign keys.</div>
        ) : (
          <div className="divide-y divide-[var(--border-subtle)]/70">
            {outgoing.map((fk) => (
              <div
                key={fk.name}
                className="flex flex-wrap items-center justify-between gap-2 px-4 py-2.5 font-mono text-xs"
              >
                <div className="flex items-center gap-2">
                  <IconLink size={13} className="text-[var(--status-info)]" />
                  <span className="font-semibold text-[var(--text-primary)]">
                    ({fk.columns.join(", ")})
                  </span>
                  <span className="text-[var(--text-muted)]">→</span>
                  <button
                    type="button"
                    onClick={() => {
                      const [refNs, refTbl] = splitSchemaQualified(fk.referenced_table, namespace);
                      onJumpToTable(refNs, refTbl);
                    }}
                    className="font-semibold text-[var(--accent)] hover:underline"
                  >
                    {fk.referenced_table}({fk.referenced_columns.join(", ")})
                  </button>
                </div>
                <span className="text-[10px] text-[var(--text-muted)]">{fk.name}</span>
              </div>
            ))}
          </div>
        )}
      </section>

      {/* Incoming References */}
      <section className="rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-surface)]">
        <div className="border-b border-[var(--border-subtle)] px-4 py-2.5 text-xs font-semibold text-[var(--text-primary)]">
          {t("table.incomingFks")} ({incomingFks.length})
        </div>
        {incomingFks.length === 0 ? (
          <div className="p-4 text-[11px] text-[var(--text-muted)]">
            No other tables reference this table.
          </div>
        ) : (
          <div className="divide-y divide-[var(--border-subtle)]/70">
            {incomingFks.map((ref) => (
              <div
                key={`${ref.fromNs}.${ref.fromTable}.${ref.fkName}`}
                className="flex flex-wrap items-center justify-between gap-2 px-4 py-2.5 font-mono text-xs"
              >
                <div className="flex items-center gap-2">
                  <button
                    type="button"
                    onClick={() => onJumpToTable(ref.fromNs, ref.fromTable)}
                    className="font-semibold text-[var(--accent)] hover:underline"
                  >
                    {ref.fromTable}({ref.columns.join(", ")})
                  </button>
                  <span className="text-[var(--text-muted)]">→</span>
                  <span className="text-[var(--text-primary)]">
                    {table.name}({ref.referencedColumns.join(", ")})
                  </span>
                </div>
                <span className="text-[10px] text-[var(--text-muted)]">{ref.fkName}</span>
              </div>
            ))}
          </div>
        )}
      </section>

      {/* Spanner Interleaved Hierarchy */}
      {(table.parent_table || childInterleaved.length > 0) && (
        <section className="rounded-xl border border-[var(--tag-plum)]/40 bg-[var(--bg-surface)] p-4">
          <div className="text-xs font-semibold text-[var(--tag-plum)]">
            {t("table.interleaved")}
          </div>
          {table.parent_table && (
            <div className="mt-2 font-mono text-xs">
              Parent Table:{" "}
              <button
                type="button"
                onClick={() => {
                  const [parentNs, parentTbl] = splitSchemaQualified(table.parent_table!, namespace);
                  onJumpToTable(parentNs, parentTbl);
                }}
                className="font-semibold text-[var(--accent)] hover:underline"
              >
                {table.parent_table}
              </button>
            </div>
          )}
          {childInterleaved.length > 0 && (
            <div className="mt-2 flex flex-wrap items-center gap-2 font-mono text-xs">
              <span className="text-[var(--text-muted)]">Interleaved Children:</span>
              {childInterleaved.map((c) => (
                <button
                  key={`${c.ns}.${c.tableName}`}
                  type="button"
                  onClick={() => onJumpToTable(c.ns, c.tableName)}
                  className="rounded-md bg-[var(--bg-elevated)] px-2 py-0.5 font-semibold text-[var(--accent)] hover:bg-[var(--bg-hover)]"
                >
                  {c.tableName}
                </button>
              ))}
            </div>
          )}
        </section>
      )}
    </div>
  );
}
