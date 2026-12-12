import type { DecodedArrowPage, EngineId } from "../ipc/client";

export type ExportFormat = "csv" | "json" | "ndjson" | "sql";

/** Quote a SQL identifier safely according to target database engine dialect. */
export function quoteSqlIdentifier(ident: string, engine: EngineId): string {
  if (engine === "mysql" || engine === "maria_db" || engine === "ti_db") {
    return `\`${ident.replace(/`/g, "``")}\``;
  }
  return `"${ident.replace(/"/g, '""')}"`;
}

/** Escape a cell value as a safe SQL literal (or `NULL`). */
export function formatSqlLiteral(value: string | null): string {
  if (value === null) {
    return "NULL";
  }
  return `'${value.replace(/'/g, "''")}'`;
}

function escapeCsvCell(value: string | null): string {
  if (value === null) {
    return "";
  }
  if (value.includes(",") || value.includes('"') || value.includes("\n") || value.includes("\r")) {
    return `"${value.replace(/"/g, '""')}"`;
  }
  return value;
}

/** Export decoded Arrow result page to CSV (RFC 4180), JSON, NDJSON, or SQL INSERT script. */
export function exportArrowPage(
  page: DecodedArrowPage,
  format: ExportFormat,
  options?: { tableName?: string; engine?: EngineId },
): string {
  const cols = page.columns.map((c) => c.name);

  if (format === "csv") {
    const lines: string[] = [cols.map(escapeCsvCell).join(",")];
    for (const row of page.rows) {
      lines.push(cols.map((_, idx) => escapeCsvCell(row[idx] ?? null)).join(","));
    }
    return lines.join("\n");
  }

  if (format === "json") {
    const records = page.rows.map((row) => {
      const obj: Record<string, string | null> = {};
      cols.forEach((col, idx) => {
        obj[col] = row[idx] ?? null;
      });
      return obj;
    });
    return JSON.stringify(records, null, 2);
  }

  if (format === "ndjson") {
    return page.rows
      .map((row) => {
        const obj: Record<string, string | null> = {};
        cols.forEach((col, idx) => {
          obj[col] = row[idx] ?? null;
        });
        return JSON.stringify(obj);
      })
      .join("\n");
  }

  const engine = options?.engine ?? "sqlite";
  const tableIdent = quoteSqlIdentifier(options?.tableName ?? "exported_table", engine);
  const colIdents = cols.map((c) => quoteSqlIdentifier(c, engine)).join(", ");
  return page.rows
    .map((row) => {
      const vals = cols.map((_, idx) => formatSqlLiteral(row[idx] ?? null)).join(", ");
      return `INSERT INTO ${tableIdent} (${colIdents}) VALUES (${vals});`;
    })
    .join("\n");
}
