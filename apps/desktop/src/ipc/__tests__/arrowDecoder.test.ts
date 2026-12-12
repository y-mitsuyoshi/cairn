import { Binary, Table, Utf8, makeVector, tableToIPC, vectorFromArray } from "apache-arrow";
import { describe, expect, it } from "vitest";

import { decodeArrowIpcBytes, formatArrowCell } from "../client";

describe("decodeArrowIpcBytes", () => {
  it("decodes Arrow IPC stream bytes preserving exact 64-bit BigInt, Binary hex, Float64, Utf8, and NULL", () => {
    const idVec = makeVector(new BigInt64Array([1n, 9007199254740993n, -9007199254740995n]));
    const scoreVec = makeVector(new Float64Array([1.5, 2.25, 0.0]));
    const labelVec = vectorFromArray(["alpha", null, "<script>alert(1)</script>"], new Utf8());
    const blobVec = vectorFromArray(
      [new Uint8Array([0xde, 0xad, 0xbe, 0xef]), null, new Uint8Array([0x00, 0xff])],
      new Binary(),
    );

    const table = new Table({
      big_id: idVec,
      score: scoreVec,
      label: labelVec,
      payload: blobVec,
    });
    const ipcBytes = tableToIPC(table, "stream");

    const decoded = decodeArrowIpcBytes(ipcBytes);
    expect(decoded.rowCount).toBe(3);
    expect(decoded.columns.map((c) => c.name)).toEqual(["big_id", "score", "label", "payload"]);

    expect(decoded.rows[0]).toEqual(["1", "1.5", "alpha", "0xdeadbeef"]);
    expect(decoded.rows[1]).toEqual(["9007199254740993", "2.25", null, null]);
    expect(decoded.rows[2]).toEqual([
      "-9007199254740995",
      "0",
      "<script>alert(1)</script>",
      "0x00ff",
    ]);
  });

  it("handles empty IPC byte arrays cleanly", () => {
    const decoded = decodeArrowIpcBytes(new Uint8Array());
    expect(decoded).toEqual({ columns: [], rows: [], rowCount: 0 });
  });

  it("formats null and undefined as null", () => {
    expect(formatArrowCell(null)).toBeNull();
    expect(formatArrowCell(undefined)).toBeNull();
    expect(formatArrowCell(9007199254740999n)).toBe("9007199254740999");
  });
});
