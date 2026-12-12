import { describe, expect, it } from "vitest";

import { filterPaletteCommands, type PaletteCommand } from "../palette/CommandPalette";
import {
  computeBoundedPageWindow,
  flattenDocuments,
  parseNdjsonSlice,
} from "../../utils/documentUtils";

describe("Large-scale virtual paging, 100k document flattening, and Command Palette", () => {
  it("computes bounded viewport windows cleanly for 1,000,000-row result sets", () => {
    const start = computeBoundedPageWindow(1_000_000, 0, 200);
    expect(start).toEqual({ offset: 0, count: 200, totalPages: 5000, currentPage: 1 });

    const mid = computeBoundedPageWindow(1_000_000, 750_000, 200);
    expect(mid).toEqual({ offset: 750_000, count: 200, totalPages: 5000, currentPage: 3751 });

    const tail = computeBoundedPageWindow(1_000_000, 999_950, 200);
    expect(tail).toEqual({ offset: 999_950, count: 50, totalPages: 5000, currentPage: 5000 });

    // Oversized page requests are clamped to 2,000 rows to preserve bounded WebView memory
    const clamped = computeBoundedPageWindow(1_000_000, 0, 500_000);
    expect(clamped.count).toBe(2_000);
  });

  it("parses and flattens Extended JSON NDJSON viewport slices for 100,000-document collections losslessly", () => {
    // Simulate a 200-document viewport slice out of a 100,000-document NDJSON spill
    const lines: string[] = [];
    for (let i = 0; i < 200; i += 1) {
      lines.push(
        JSON.stringify({
          _id: { $oid: `65f1a2b3c4d5e6f70819${String(i).padStart(4, "0")}` },
          big: { $numberLong: "9007199254740993" },
          amount: { $numberDecimal: "12345.67890123456789" },
          profile: { city: `City-${i}` },
        }),
      );
    }

    const t0 = performance.now();
    const docs = parseNdjsonSlice(lines.join("\n"));
    const flat = flattenDocuments(docs);
    const elapsedMs = performance.now() - t0;

    expect(docs).toHaveLength(200);
    expect(flat.columns).toEqual(["_id", "big", "amount", "profile.city"]);
    expect(flat.rows[0]).toEqual([
      'ObjectId("65f1a2b3c4d5e6f708190000")',
      "9007199254740993",
      "12345.67890123456789",
      "City-0",
    ]);
    expect(elapsedMs).toBeLessThan(200);
  });

  it("filters Cmd/Ctrl+K command palette items by multi-token query", () => {
    const cmds: PaletteCommand[] = [
      { id: "1", category: "Query", label: "Execute Active SQL Statement", action: () => undefined },
      { id: "2", category: "Safety", label: "Enable True Read-Only Mode", action: () => undefined },
      { id: "3", category: "Paradigm", label: "Switch to Document (MongoDB)", action: () => undefined },
    ];

    expect(filterPaletteCommands(cmds, "read safety")).toHaveLength(1);
    expect(filterPaletteCommands(cmds, "mongodb")[0]?.id).toBe("3");
    expect(filterPaletteCommands(cmds, "")).toHaveLength(3);
  });
});
