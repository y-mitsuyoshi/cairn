import { create } from "zustand";

import type { DecodedArrowColumn, EngineId, RelationalSchema } from "../ipc/tauriClient";
import { getBeginTransactionSql } from "../utils/engineCatalog";
import {
  formatSqlLiteral,
  quoteQualifiedTableName,
  quoteSqlIdentifier,
} from "../utils/exportData";
import { type SpannerDialectKind, findTableMeta } from "../utils/sqlUtils";

export interface StagedTransactionSqlOptions {
  /** When true, tab is already inside an active manual transaction — NEVER emit nested BEGIN/COMMIT. */
  inManualTx?: boolean | undefined;
  /** Optional column-name -> SQL/Arrow data type map for type-aware numeric/boolean literal formatting. */
  columnTypes?: Readonly<Record<string, string>> | undefined;
}

export interface StagedCellUpdate {
  rowKey: string;
  pkColumn: string;
  pkValue: string;
  /** Optional composite primary key map; takes precedence over single pkColumn/pkValue when populated. */
  pkValues?: Record<string, string | null>;
  column: string;
  originalValue: string | null;
  nextValue: string | null;
}

export interface StagedRowInsert {
  tempId: string;
  values: Record<string, string | null>;
}

export interface StagedRowDelete {
  rowKey: string;
  pkColumn: string;
  pkValue: string;
  /** Optional composite primary key map; takes precedence over single pkColumn/pkValue when populated. */
  pkValues?: Record<string, string | null>;
}

export interface StagingSnapshot {
  tableName: string;
  updates: Record<string, StagedCellUpdate>;
  inserts: StagedRowInsert[];
  deletes: Record<string, StagedRowDelete>;
}

export interface StagingState {
  tableName: string;
  updates: Record<string, StagedCellUpdate>;
  inserts: StagedRowInsert[];
  deletes: Record<string, StagedRowDelete>;

  /** Switch active table target; clears pending edits when switching to a different table unless `preserveEdits` is true. */
  setTableName(name: string, options?: { preserveEdits?: boolean }): void;
  /** Explicit user override preserving current pending edits (never clears staged changes). */
  renameTargetTable(name: string): void;
  stageCellEdit(edit: StagedCellUpdate): void;
  revertCellEdit(rowKey: string, column: string): void;
  stageRowInsert(values: Record<string, string | null>): void;
  /** Duplicate Row: stage a new insert row prefilled from an existing row, clearing PK columns. */
  duplicateRowAsInsert(rowValues: Record<string, string | null>, pkColumns?: string[]): void;
  updateRowInsertCell(tempId: string, column: string, value: string | null): void;
  removeRowInsert(tempId: string): void;
  toggleRowDelete(del: StagedRowDelete): void;
  clearAll(): void;
  pendingCount(): number;
  buildTransactionSql(
    engine: EngineId,
    spannerDialect?: SpannerDialectKind,
    options?: StagedTransactionSqlOptions,
  ): string;
  exportSnapshot(): StagingSnapshot;
  loadSnapshot(snapshot: StagingSnapshot): void;
}

/**
 * Build a column-name -> SQL/Arrow data type map from schema metadata and current Arrow columns
 * so staged DML formats numeric and boolean literals with type awareness.
 */
export function resolveTableColumnTypes(
  tableName: string,
  schema?: RelationalSchema | null,
  pageColumns?: readonly DecodedArrowColumn[] | null,
): Record<string, string> {
  const map: Record<string, string> = {};
  if (pageColumns) {
    for (const col of pageColumns) {
      if (col.name && col.typeLabel) {
        map[col.name.toLowerCase()] = col.typeLabel;
      }
    }
  }
  const found = findTableMeta(schema ?? null, tableName);
  if (found) {
    for (const col of found.table.columns) {
      if (col.name && col.data_type) {
        map[col.name.toLowerCase()] = col.data_type;
      }
    }
  }
  return map;
}

function lookupColumnType(
  columnTypes: Readonly<Record<string, string>> | undefined,
  column: string,
): string | undefined {
  if (!columnTypes) return undefined;
  const direct = columnTypes[column];
  if (direct !== undefined) return direct;
  const lower = column.toLowerCase();
  if (columnTypes[lower] !== undefined) return columnTypes[lower];
  for (const [key, val] of Object.entries(columnTypes)) {
    if (key.toLowerCase() === lower) {
      return val;
    }
  }
  return undefined;
}

function formatWherePredicate(
  pkColumn: string,
  pkValue: string,
  pkValues: Record<string, string | null> | undefined,
  engine: EngineId,
  spannerDialect?: SpannerDialectKind,
  columnTypes?: Readonly<Record<string, string>>,
): string {
  const entries = pkValues ? Object.entries(pkValues) : [];
  if (entries.length > 0) {
    return entries
      .map(([col, val]) => {
        const colIdent = quoteSqlIdentifier(col, engine, spannerDialect);
        if (val === null) {
          return `${colIdent} IS NULL`;
        }
        return `${colIdent} = ${formatSqlLiteral(
          val,
          engine,
          spannerDialect,
          lookupColumnType(columnTypes, col),
        )}`;
      })
      .join(" AND ");
  }
  const pkIdent = quoteSqlIdentifier(pkColumn, engine, spannerDialect);
  return `${pkIdent} = ${formatSqlLiteral(
    pkValue,
    engine,
    spannerDialect,
    lookupColumnType(columnTypes, pkColumn),
  )}`;
}

/** Pure SQL Diff transaction generator for staged edits, inserts, and deletes. */
export function generateStagedTransactionSql(
  tableName: string,
  engine: EngineId,
  updates: StagedCellUpdate[],
  inserts: StagedRowInsert[],
  deletes: StagedRowDelete[],
  spannerDialect?: SpannerDialectKind,
  options?: StagedTransactionSqlOptions,
): string {
  if (updates.length === 0 && inserts.length === 0 && deletes.length === 0) {
    return "";
  }

  const tableIdent = quoteQualifiedTableName(tableName, engine, spannerDialect);
  const beginSql = options?.inManualTx ? null : getBeginTransactionSql(engine);
  const wrapTx = beginSql !== null;
  const columnTypes = options?.columnTypes;
  const stmts: string[] = beginSql ? [beginSql] : [];

  // Group cell updates by rowKey so each modified row produces one atomic UPDATE statement.
  const byRow = new Map<string, StagedCellUpdate[]>();
  for (const upd of updates) {
    const existing = byRow.get(upd.rowKey) ?? [];
    existing.push(upd);
    byRow.set(upd.rowKey, existing);
  }

  for (const [rowKey, rowEdits] of byRow.entries()) {
    // Skip updates for rows already marked for deletion.
    if (deletes.some((d) => d.rowKey === rowKey)) {
      continue;
    }
    const first = rowEdits[0];
    if (!first) {
      continue;
    }
    const assignments = rowEdits
      .map(
        (e) =>
          `${quoteSqlIdentifier(e.column, engine, spannerDialect)} = ${formatSqlLiteral(
            e.nextValue,
            engine,
            spannerDialect,
            lookupColumnType(columnTypes, e.column),
          )}`,
      )
      .join(", ");
    const whereClause = formatWherePredicate(
      first.pkColumn,
      first.pkValue,
      first.pkValues,
      engine,
      spannerDialect,
      columnTypes,
    );
    stmts.push(`UPDATE ${tableIdent} SET ${assignments} WHERE ${whereClause};`);
  }

  for (const ins of inserts) {
    const entries = Object.entries(ins.values);
    if (entries.length === 0) {
      continue;
    }
    const cols = entries.map(([k]) => quoteSqlIdentifier(k, engine, spannerDialect)).join(", ");
    const vals = entries
      .map(([k, v]) =>
        formatSqlLiteral(v, engine, spannerDialect, lookupColumnType(columnTypes, k)),
      )
      .join(", ");
    stmts.push(`INSERT INTO ${tableIdent} (${cols}) VALUES (${vals});`);
  }

  for (const del of deletes) {
    const whereClause = formatWherePredicate(
      del.pkColumn,
      del.pkValue,
      del.pkValues,
      engine,
      spannerDialect,
      columnTypes,
    );
    stmts.push(`DELETE FROM ${tableIdent} WHERE ${whereClause};`);
  }

  if (wrapTx) {
    stmts.push("COMMIT;");
  }
  return stmts.join("\n");
}

export function createEmptyStagingSnapshot(tableName = "untitled_table"): StagingSnapshot {
  return {
    tableName,
    updates: {},
    inserts: [],
    deletes: {},
  };
}

export function createStagingStore() {
  return create<StagingState>((set, get) => ({
    tableName: "untitled_table",
    updates: {},
    inserts: [],
    deletes: {},

    setTableName(tableName, options) {
      const normalized = tableName.trim() || "untitled_table";
      set((state) => {
        if (state.tableName === normalized) {
          return state;
        }
        if (options?.preserveEdits) {
          return { tableName: normalized };
        }
        // P0 safety (#133): switching target table clears pending staged edits from the prior table.
        return {
          tableName: normalized,
          updates: {},
          inserts: [],
          deletes: {},
        };
      });
    },

    renameTargetTable(tableName) {
      const trimmed = tableName.trim();
      if (!trimmed) {
        return;
      }
      set((state) => (state.tableName === trimmed ? state : { tableName: trimmed }));
    },

    stageCellEdit(edit) {
      const cellKey = `${edit.rowKey}::${edit.column}`;
      set((state) => {
        const next = { ...state.updates };
        if (edit.nextValue === edit.originalValue) {
          delete next[cellKey];
        } else {
          // Anchor pkValues to original pre-edit row key if an earlier edit on this row already recorded it.
          const existingRowEdit = Object.values(state.updates).find(
            (u) => u.rowKey === edit.rowKey,
          );
          const anchored: StagedCellUpdate = existingRowEdit
            ? {
                ...edit,
                pkColumn: existingRowEdit.pkColumn,
                pkValue: existingRowEdit.pkValue,
                ...(existingRowEdit.pkValues ? { pkValues: existingRowEdit.pkValues } : {}),
              }
            : edit;
          next[cellKey] = anchored;
        }
        return { updates: next };
      });
    },

    revertCellEdit(rowKey, column) {
      const cellKey = `${rowKey}::${column}`;
      set((state) => {
        if (!(cellKey in state.updates)) {
          return state;
        }
        const next = { ...state.updates };
        delete next[cellKey];
        return { updates: next };
      });
    },

    stageRowInsert(values) {
      const tempId = `ins-${Date.now()}-${Math.random().toString(16).slice(2)}`;
      set((state) => ({
        inserts: [...state.inserts, { tempId, values: { ...values } }],
      }));
    },

    duplicateRowAsInsert(rowValues, pkColumns = []) {
      const pkSet = new Set(pkColumns.map((c) => c.toLowerCase()));
      const cloned: Record<string, string | null> = {};
      for (const [col, val] of Object.entries(rowValues)) {
        cloned[col] = pkSet.has(col.toLowerCase()) ? null : val;
      }
      get().stageRowInsert(cloned);
    },

    updateRowInsertCell(tempId, column, value) {
      set((state) => ({
        inserts: state.inserts.map((ins) =>
          ins.tempId === tempId
            ? { ...ins, values: { ...ins.values, [column]: value } }
            : ins,
        ),
      }));
    },

    removeRowInsert(tempId) {
      set((state) => ({
        inserts: state.inserts.filter((ins) => ins.tempId !== tempId),
      }));
    },

    toggleRowDelete(del) {
      set((state) => {
        const next = { ...state.deletes };
        if (next[del.rowKey]) {
          delete next[del.rowKey];
        } else {
          next[del.rowKey] = del;
        }
        return { deletes: next };
      });
    },

    clearAll() {
      set({ updates: {}, inserts: [], deletes: {} });
    },

    pendingCount() {
      const { updates, inserts, deletes } = get();
      return Object.keys(updates).length + inserts.length + Object.keys(deletes).length;
    },

    buildTransactionSql(engine, spannerDialect, options) {
      const { tableName, updates, inserts, deletes } = get();
      return generateStagedTransactionSql(
        tableName,
        engine,
        Object.values(updates),
        inserts,
        Object.values(deletes),
        spannerDialect,
        options,
      );
    },

    exportSnapshot() {
      const { tableName, updates, inserts, deletes } = get();
      return {
        tableName,
        updates: { ...updates },
        inserts: inserts.map((i) => ({ tempId: i.tempId, values: { ...i.values } })),
        deletes: { ...deletes },
      };
    },

    loadSnapshot(snapshot) {
      set({
        tableName: snapshot.tableName,
        updates: { ...snapshot.updates },
        inserts: snapshot.inserts.map((i) => ({ tempId: i.tempId, values: { ...i.values } })),
        deletes: { ...snapshot.deletes },
      });
    },
  }));
}

export const useStagingStore = createStagingStore();
