import { create } from "zustand";

import type { EngineId } from "../ipc/tauriClient";
import { isTransactionalSqlEngine } from "../utils/engineCatalog";
import {
  formatSqlLiteral,
  quoteQualifiedTableName,
  quoteSqlIdentifier,
} from "../utils/exportData";
import type { SpannerDialectKind } from "../utils/sqlUtils";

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

  /** Switch active table target; clears pending edits when switching to a different table (P0 safety). */
  setTableName(name: string): void;
  /** Explicit user override inside StagingDiffModal preserving current pending edits. */
  renameTargetTable(name: string): void;
  stageCellEdit(edit: StagedCellUpdate): void;
  revertCellEdit(rowKey: string, column: string): void;
  stageRowInsert(values: Record<string, string | null>): void;
  /** Sequel Ace Duplicate Row: stage a new insert row prefilled from an existing row, clearing PK columns. */
  duplicateRowAsInsert(rowValues: Record<string, string | null>, pkColumns?: string[]): void;
  updateRowInsertCell(tempId: string, column: string, value: string | null): void;
  removeRowInsert(tempId: string): void;
  toggleRowDelete(del: StagedRowDelete): void;
  clearAll(): void;
  pendingCount(): number;
  buildTransactionSql(engine: EngineId, spannerDialect?: SpannerDialectKind): string;
  exportSnapshot(): StagingSnapshot;
  loadSnapshot(snapshot: StagingSnapshot): void;
}

function formatWherePredicate(
  pkColumn: string,
  pkValue: string,
  pkValues: Record<string, string | null> | undefined,
  engine: EngineId,
  spannerDialect?: SpannerDialectKind,
): string {
  const entries = pkValues ? Object.entries(pkValues) : [];
  if (entries.length > 0) {
    return entries
      .map(([col, val]) => {
        const colIdent = quoteSqlIdentifier(col, engine, spannerDialect);
        if (val === null) {
          return `${colIdent} IS NULL`;
        }
        return `${colIdent} = ${formatSqlLiteral(val, engine, spannerDialect)}`;
      })
      .join(" AND ");
  }
  const pkIdent = quoteSqlIdentifier(pkColumn, engine, spannerDialect);
  return `${pkIdent} = ${formatSqlLiteral(pkValue, engine, spannerDialect)}`;
}

/** Pure SQL Diff transaction generator for staged edits, inserts, and deletes. */
export function generateStagedTransactionSql(
  tableName: string,
  engine: EngineId,
  updates: StagedCellUpdate[],
  inserts: StagedRowInsert[],
  deletes: StagedRowDelete[],
  spannerDialect?: SpannerDialectKind,
): string {
  if (updates.length === 0 && inserts.length === 0 && deletes.length === 0) {
    return "";
  }

  const tableIdent = quoteQualifiedTableName(tableName, engine, spannerDialect);
  const wrapTx = isTransactionalSqlEngine(engine);
  const stmts: string[] = wrapTx ? ["BEGIN;"] : [];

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
          `${quoteSqlIdentifier(e.column, engine, spannerDialect)} = ${formatSqlLiteral(e.nextValue, engine, spannerDialect)}`,
      )
      .join(", ");
    const whereClause = formatWherePredicate(
      first.pkColumn,
      first.pkValue,
      first.pkValues,
      engine,
      spannerDialect,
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
      .map(([, v]) => formatSqlLiteral(v, engine, spannerDialect))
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

    setTableName(tableName) {
      const normalized = tableName.trim() || "untitled_table";
      set((state) => {
        if (state.tableName === normalized) {
          return state;
        }
        // P0 safety (#133): switching target table MUST clear pending staged edits from the prior table.
        return {
          tableName: normalized,
          updates: {},
          inserts: [],
          deletes: {},
        };
      });
    },

    renameTargetTable(tableName) {
      set({ tableName: tableName.trim() || "untitled_table" });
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

    buildTransactionSql(engine, spannerDialect) {
      const { tableName, updates, inserts, deletes } = get();
      return generateStagedTransactionSql(
        tableName,
        engine,
        Object.values(updates),
        inserts,
        Object.values(deletes),
        spannerDialect,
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
