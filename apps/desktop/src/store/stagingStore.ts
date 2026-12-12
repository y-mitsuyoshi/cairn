import { create } from "zustand";

import type { EngineId } from "../ipc/client";
import { formatSqlLiteral, quoteSqlIdentifier } from "../utils/exportData";

export interface StagedCellUpdate {
  rowKey: string;
  pkColumn: string;
  pkValue: string;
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
}

export interface StagingState {
  tableName: string;
  updates: Record<string, StagedCellUpdate>;
  inserts: StagedRowInsert[];
  deletes: Record<string, StagedRowDelete>;

  setTableName(name: string): void;
  stageCellEdit(edit: StagedCellUpdate): void;
  stageRowInsert(values: Record<string, string | null>): void;
  toggleRowDelete(del: StagedRowDelete): void;
  clearAll(): void;
  pendingCount(): number;
  buildTransactionSql(engine: EngineId): string;
}

/** Pure SQL Diff transaction generator for staged edits, inserts, and deletes. */
export function generateStagedTransactionSql(
  tableName: string,
  engine: EngineId,
  updates: StagedCellUpdate[],
  inserts: StagedRowInsert[],
  deletes: StagedRowDelete[],
): string {
  if (updates.length === 0 && inserts.length === 0 && deletes.length === 0) {
    return "";
  }

  const tableIdent = quoteSqlIdentifier(tableName, engine);
  const stmts: string[] = ["BEGIN;"];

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
      .map((e) => `${quoteSqlIdentifier(e.column, engine)} = ${formatSqlLiteral(e.nextValue)}`)
      .join(", ");
    const pkIdent = quoteSqlIdentifier(first.pkColumn, engine);
    stmts.push(
      `UPDATE ${tableIdent} SET ${assignments} WHERE ${pkIdent} = ${formatSqlLiteral(first.pkValue)};`,
    );
  }

  for (const ins of inserts) {
    const entries = Object.entries(ins.values);
    if (entries.length === 0) {
      continue;
    }
    const cols = entries.map(([k]) => quoteSqlIdentifier(k, engine)).join(", ");
    const vals = entries.map(([, v]) => formatSqlLiteral(v)).join(", ");
    stmts.push(`INSERT INTO ${tableIdent} (${cols}) VALUES (${vals});`);
  }

  for (const del of deletes) {
    const pkIdent = quoteSqlIdentifier(del.pkColumn, engine);
    stmts.push(`DELETE FROM ${tableIdent} WHERE ${pkIdent} = ${formatSqlLiteral(del.pkValue)};`);
  }

  stmts.push("COMMIT;");
  return stmts.join("\n");
}

export function createStagingStore() {
  return create<StagingState>((set, get) => ({
    tableName: "untitled_table",
    updates: {},
    inserts: [],
    deletes: {},

    setTableName(tableName) {
      set({ tableName });
    },

    stageCellEdit(edit) {
      const cellKey = `${edit.rowKey}::${edit.column}`;
      set((state) => {
        const next = { ...state.updates };
        if (edit.nextValue === edit.originalValue) {
          delete next[cellKey];
        } else {
          next[cellKey] = edit;
        }
        return { updates: next };
      });
    },

    stageRowInsert(values) {
      const tempId = `ins-${Date.now()}-${Math.random().toString(16).slice(2)}`;
      set((state) => ({
        inserts: [...state.inserts, { tempId, values }],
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

    buildTransactionSql(engine) {
      const { tableName, updates, inserts, deletes } = get();
      return generateStagedTransactionSql(
        tableName,
        engine,
        Object.values(updates),
        inserts,
        Object.values(deletes),
      );
    },
  }));
}

export const useStagingStore = createStagingStore();
