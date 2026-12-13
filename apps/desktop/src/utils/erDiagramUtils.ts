import type { ColumnMeta, RelationalSchema, TableMeta } from "../ipc/tauriClient";

export type ErLayoutMode = "layered" | "grid";
export type ErDensityMode = "all" | "keys" | "tables";
export type ErCardinality = "1" | "0..1" | "1..N" | "0..N";

export interface ErNode {
  id: string;
  namespace: string;
  qualifiedName: string;
  table: TableMeta;
  x: number;
  y: number;
  width: number;
  height: number;
  layer: number;
  visibleColumns: ColumnMeta[];
  hiddenColumnCount: number;
  fkColumnNames: string[];
}

export interface ErEdge {
  id: string;
  fromId: string;
  toId: string;
  fkName: string;
  fromColumns: string[];
  toColumns: string[];
  label: string;
  kind: "fk" | "interleave";
  /** Cardinality on the child / referencing (`fromId`) end. */
  fromCardinality: ErCardinality;
  /** Cardinality on the parent / referenced (`toId`) end. */
  toCardinality: ErCardinality;
}

export interface ErLayoutResult {
  nodes: ErNode[];
  edges: ErEdge[];
  schemas: string[];
}

export interface ErEdgeGeometry {
  pathD: string;
  startX: number;
  startY: number;
  endX: number;
  endY: number;
  midX: number;
  midY: number;
}

export const ER_CARD_WIDTH = 252;
export const ER_CARD_HEADER_H = 34;
export const ER_CARD_ROW_H = 22;
export const ER_MAX_VISIBLE_COLS = 12;

function sameColumnSet(a: string[], b: string[]): boolean {
  if (a.length === 0 || a.length !== b.length) return false;
  const setA = new Set(a.map((c) => c.toLowerCase()));
  return b.every((c) => setA.has(c.toLowerCase()));
}

/**
 * Infer crow's-foot relationship cardinality on a foreign key from `childTable` -> parent table.
 * - Parent (`toCardinality`): `"1"` when every FK column is NOT NULL, `"0..1"` when any is nullable.
 * - Child (`fromCardinality`): `"1"` when FK equals the entire NOT NULL PK (strict 1:1),
 *   `"0..1"` when FK is uniquely constrained (UNIQUE index or nullable PK), otherwise `"0..N"`.
 */
export function inferFkCardinality(
  childTable: TableMeta,
  fkColumns: string[],
): { fromCardinality: ErCardinality; toCardinality: ErCardinality } {
  if (fkColumns.length === 0) {
    return { fromCardinality: "0..N", toCardinality: "1" };
  }

  const colByLower = new Map<string, ColumnMeta>();
  for (const col of childTable.columns) {
    colByLower.set(col.name.toLowerCase(), col);
  }

  const allNotNull = fkColumns.every((name) => {
    const col = colByLower.get(name.toLowerCase());
    return col ? !col.nullable : false;
  });

  const pkCols = childTable.columns.filter((c) => c.is_primary_key).map((c) => c.name);
  const matchesFullPk = sameColumnSet(pkCols, fkColumns);
  const matchesUniqueIndex = childTable.indexes.some(
    (ix) => ix.unique && sameColumnSet(ix.columns, fkColumns),
  );

  const toCardinality: ErCardinality = allNotNull ? "1" : "0..1";
  let fromCardinality: ErCardinality;
  if (matchesFullPk && allNotNull) {
    fromCardinality = "1";
  } else if (matchesFullPk || matchesUniqueIndex) {
    fromCardinality = "0..1";
  } else {
    fromCardinality = "0..N";
  }

  return { fromCardinality, toCardinality };
}

export function getVisibleColumnsForDensity(
  table: TableMeta,
  density: ErDensityMode,
  fkColumnSet: Set<string>,
): { visible: ColumnMeta[]; hiddenCount: number } {
  if (density === "tables") {
    return { visible: [], hiddenCount: table.columns.length };
  }
  if (density === "keys") {
    const keyCols = table.columns.filter(
      (c) => c.is_primary_key || fkColumnSet.has(c.name.toLowerCase()),
    );
    const sliced = keyCols.slice(0, ER_MAX_VISIBLE_COLS);
    return {
      visible: sliced,
      hiddenCount: Math.max(0, table.columns.length - sliced.length),
    };
  }
  const sliced = table.columns.slice(0, ER_MAX_VISIBLE_COLS);
  return {
    visible: sliced,
    hiddenCount: Math.max(0, table.columns.length - sliced.length),
  };
}

export function computeCardHeight(visibleCount: number, hiddenCount: number, density: ErDensityMode): number {
  if (density === "tables") {
    return ER_CARD_HEADER_H + 6;
  }
  const extraRow = hiddenCount > 0 && density === "all" ? 1 : 0;
  return ER_CARD_HEADER_H + Math.max(1, visibleCount + extraRow) * ER_CARD_ROW_H + 10;
}

/**
 * Compute topological layered (or masonry grid) layout for all tables and FK / Interleave relations.
 * Places referenced parent tables in left columns and child tables in right columns, with a
 * 2-pass barycenter heuristic inside each layer to minimize edge crossings.
 */
export function computeErLayout(
  schema: RelationalSchema | null,
  options: {
    layoutMode?: ErLayoutMode | undefined;
    density?: ErDensityMode | undefined;
    schemaFilter?: string | undefined;
  } = {},
): ErLayoutResult {
  const layoutMode = options.layoutMode ?? "layered";
  const density = options.density ?? "all";
  const schemaFilter = options.schemaFilter?.trim() ?? "";

  if (!schema) {
    return { nodes: [], edges: [], schemas: [] };
  }

  const schemas = schema.namespaces.map((ns) => ns.name).filter((n) => n.length > 0);
  const rawItems: Array<{
    id: string;
    namespace: string;
    qualifiedName: string;
    table: TableMeta;
    fkColNames: string[];
    fkColSet: Set<string>;
  }> = [];

  for (const ns of schema.namespaces) {
    if (schemaFilter && ns.name !== schemaFilter) continue;
    const qualify = ns.name !== "main" && ns.name !== "public" && ns.name !== "";
    for (const table of ns.tables) {
      const qualifiedName = qualify ? `${ns.name}.${table.name}` : table.name;
      const fkColNames = Array.from(
        new Set((table.foreign_keys ?? []).flatMap((fk) => fk.columns)),
      );
      const fkColSet = new Set(fkColNames.map((c) => c.toLowerCase()));
      rawItems.push({
        id: `${ns.name}::${table.name}`,
        namespace: ns.name,
        qualifiedName,
        table,
        fkColNames,
        fkColSet,
      });
    }
  }

  // Lookup maps for cross-schema `public.*`, same-schema, and unqualified references
  const byQualified = new Map<string, string>();
  const byUnqualified = new Map<string, string>();
  for (const item of rawItems) {
    const fullNsName = item.namespace
      ? `${item.namespace}.${item.table.name}`.toLowerCase()
      : item.table.name.toLowerCase();
    byQualified.set(fullNsName, item.id);
    byQualified.set(item.qualifiedName.toLowerCase(), item.id);
    const unq = item.table.name.toLowerCase();
    if (!byUnqualified.has(unq)) {
      byUnqualified.set(unq, item.id);
    }
  }

  const resolveTargetId = (itemNs: string, refTable: string): string | undefined => {
    const lower = refTable.trim().toLowerCase();
    if (!lower) return undefined;
    const directQual = byQualified.get(lower);
    if (directQual) return directQual;
    if (!lower.includes(".") && itemNs) {
      const sameNs = byQualified.get(`${itemNs.toLowerCase()}.${lower}`);
      if (sameNs) return sameNs;
    }
    return byUnqualified.get(lower.includes(".") ? (lower.split(".").pop() ?? lower) : lower);
  };

  const edges: ErEdge[] = [];
  const parentIdsByChild = new Map<string, string[]>();
  const childIdsByParent = new Map<string, string[]>();

  for (const item of rawItems) {
    if (item.table.parent_table) {
      const targetId = resolveTargetId(item.namespace, item.table.parent_table);
      if (targetId && targetId !== item.id) {
        edges.push({
          id: `interleave:${item.id}->${targetId}`,
          fromId: item.id,
          toId: targetId,
          fkName: "INTERLEAVE IN PARENT",
          fromColumns: item.table.columns.filter((c) => c.is_primary_key).map((c) => c.name),
          toColumns: [],
          label: "INTERLEAVE",
          kind: "interleave",
          fromCardinality: "0..N",
          toCardinality: "1",
        });
        const parents = parentIdsByChild.get(item.id) ?? [];
        parents.push(targetId);
        parentIdsByChild.set(item.id, parents);
        const children = childIdsByParent.get(targetId) ?? [];
        children.push(item.id);
        childIdsByParent.set(targetId, children);
      }
    }

    for (const fk of item.table.foreign_keys ?? []) {
      const targetId = resolveTargetId(item.namespace, fk.referenced_table);
      if (!targetId) continue;
      const { fromCardinality, toCardinality } = inferFkCardinality(item.table, fk.columns);
      edges.push({
        id: `fk:${item.id}:${fk.name}->${targetId}`,
        fromId: item.id,
        toId: targetId,
        fkName: fk.name,
        fromColumns: fk.columns,
        toColumns: fk.referenced_columns,
        label: `${fk.columns.join(", ")} → ${fk.referenced_columns.join(", ")}`,
        kind: "fk",
        fromCardinality,
        toCardinality,
      });
      if (targetId !== item.id) {
        const parents = parentIdsByChild.get(item.id) ?? [];
        parents.push(targetId);
        parentIdsByChild.set(item.id, parents);
        const children = childIdsByParent.get(targetId) ?? [];
        children.push(item.id);
        childIdsByParent.set(targetId, children);
      }
    }
  }

  // Topological layer computation (cycle-safe; referenced parents placed in lower layers)
  const layerMemo = new Map<string, number>();
  const computeLayer = (id: string, visiting: Set<string>): number => {
    const cached = layerMemo.get(id);
    if (cached !== undefined) return cached;
    if (visiting.has(id)) return 0;
    visiting.add(id);
    const parents = parentIdsByChild.get(id) ?? [];
    let maxParent = -1;
    for (const p of parents) {
      maxParent = Math.max(maxParent, computeLayer(p, visiting));
    }
    visiting.delete(id);
    const layer = maxParent + 1;
    layerMemo.set(id, layer);
    return layer;
  };

  const buckets = new Map<number, typeof rawItems>();
  for (const item of rawItems) {
    const layer = computeLayer(item.id, new Set());
    const list = buckets.get(layer) ?? [];
    list.push(item);
    buckets.set(layer, list);
  }

  const nodes: ErNode[] = [];
  const useGrid = layoutMode === "grid" || buckets.size <= 1;

  if (useGrid) {
    const colsPerRow = Math.max(1, Math.min(4, Math.ceil(Math.sqrt(rawItems.length))));
    const colY = Array<number>(colsPerRow).fill(24);
    rawItems.forEach((item, idx) => {
      const colIdx = idx % colsPerRow;
      const { visible, hiddenCount } = getVisibleColumnsForDensity(
        item.table,
        density,
        item.fkColSet,
      );
      const height = computeCardHeight(visible.length, hiddenCount, density);
      const y = colY[colIdx] ?? 24;
      nodes.push({
        id: item.id,
        namespace: item.namespace,
        qualifiedName: item.qualifiedName,
        table: item.table,
        x: 24 + colIdx * (ER_CARD_WIDTH + 80),
        y,
        width: ER_CARD_WIDTH,
        height,
        layer: layerMemo.get(item.id) ?? 0,
        visibleColumns: visible,
        hiddenColumnCount: hiddenCount,
        fkColumnNames: item.fkColNames,
      });
      colY[colIdx] = y + height + 36;
    });
    return { nodes, edges, schemas };
  }

  // Layered layout with 2-pass barycenter ordering to minimize edge crossings
  const sortedLayers = Array.from(buckets.keys()).sort((a, b) => a - b);
  const rankInLayer = new Map<string, number>();

  for (const layer of sortedLayers) {
    const bucket = buckets.get(layer) ?? [];
    // Layer 0: sort most-referenced parent tables to top
    if (layer === 0) {
      bucket.sort(
        (a, b) =>
          (childIdsByParent.get(b.id)?.length ?? 0) -
            (childIdsByParent.get(a.id)?.length ?? 0) ||
          a.qualifiedName.localeCompare(b.qualifiedName),
      );
    }
    bucket.forEach((item, idx) => rankInLayer.set(item.id, idx));
  }

  // 2 passes: forward (by parent barycenter) and backward (by child barycenter)
  for (let pass = 0; pass < 2; pass += 1) {
    for (const layer of sortedLayers) {
      if (layer === 0) continue;
      const bucket = buckets.get(layer) ?? [];
      bucket.sort((a, b) => {
        const bary = (id: string) => {
          const parents = parentIdsByChild.get(id) ?? [];
          if (parents.length === 0) return Number.POSITIVE_INFINITY;
          const sum = parents.reduce((acc, pid) => acc + (rankInLayer.get(pid) ?? 0), 0);
          return sum / parents.length;
        };
        const diff = bary(a.id) - bary(b.id);
        return diff !== 0 ? diff : a.qualifiedName.localeCompare(b.qualifiedName);
      });
      bucket.forEach((item, idx) => rankInLayer.set(item.id, idx));
    }
  }

  for (const layer of sortedLayers) {
    const bucket = buckets.get(layer) ?? [];
    let cursorY = 24;
    for (const item of bucket) {
      const { visible, hiddenCount } = getVisibleColumnsForDensity(
        item.table,
        density,
        item.fkColSet,
      );
      const height = computeCardHeight(visible.length, hiddenCount, density);
      nodes.push({
        id: item.id,
        namespace: item.namespace,
        qualifiedName: item.qualifiedName,
        table: item.table,
        x: 24 + layer * (ER_CARD_WIDTH + 116),
        y: cursorY,
        width: ER_CARD_WIDTH,
        height,
        layer,
        visibleColumns: visible,
        hiddenColumnCount: hiddenCount,
        fkColumnNames: item.fkColNames,
      });
      cursorY += height + 40;
    }
  }

  return { nodes, edges, schemas };
}

function resolvePortY(node: ErNode, columnName: string | undefined, density: ErDensityMode): number {
  if (density === "tables" || !columnName) {
    return node.y + ER_CARD_HEADER_H / 2;
  }
  const lower = columnName.toLowerCase();
  const idx = node.visibleColumns.findIndex((c) => c.name.toLowerCase() === lower);
  if (idx === -1) {
    return node.y + ER_CARD_HEADER_H / 2;
  }
  return node.y + ER_CARD_HEADER_H + idx * ER_CARD_ROW_H + ER_CARD_ROW_H / 2 + 2;
}

/** Compute exact column-port cubic Bezier path & label midpoint between two positioned tables. */
export function computeEdgeGeometry(
  edge: ErEdge,
  from: ErNode,
  to: ErNode,
  density: ErDensityMode,
): ErEdgeGeometry {
  const y1 = resolvePortY(from, edge.fromColumns[0], density);
  const y2 = resolvePortY(to, edge.toColumns[0], density);

  if (edge.fromId === edge.toId) {
    const rx = from.x + from.width;
    const loopY1 = Math.max(from.y + 14, y1);
    const loopY2 = Math.min(from.y + from.height - 10, Math.max(loopY1 + 26, y2 === y1 ? loopY1 + 28 : y2));
    const ctrlX = rx + 54;
    const pathD = `M ${rx} ${loopY1} C ${ctrlX} ${loopY1 - 16}, ${ctrlX} ${loopY2 + 16}, ${rx} ${loopY2}`;
    return {
      pathD,
      startX: rx,
      startY: loopY1,
      endX: rx,
      endY: loopY2,
      midX: rx + 42,
      midY: (loopY1 + loopY2) / 2,
    };
  }

  const fromCenter = from.x + from.width / 2;
  const toCenter = to.x + to.width / 2;
  const fromIsRightOfTo = fromCenter >= toCenter;
  const horizontalGap = fromIsRightOfTo
    ? from.x - (to.x + to.width)
    : to.x - (from.x + from.width);

  let startX: number;
  let endX: number;
  let cp1X: number;
  let cp2X: number;

  if (horizontalGap >= 24) {
    startX = fromIsRightOfTo ? from.x : from.x + from.width;
    endX = fromIsRightOfTo ? to.x + to.width : to.x;
    const dx = Math.max(40, Math.abs(endX - startX) * 0.48);
    cp1X = fromIsRightOfTo ? startX - dx : startX + dx;
    cp2X = fromIsRightOfTo ? endX + dx : endX - dx;
  } else {
    // Nodes vertically stacked in the same column: route cleanly along the right flank
    startX = from.x + from.width;
    endX = to.x + to.width;
    const flankX = Math.max(startX, endX) + 52;
    cp1X = flankX;
    cp2X = flankX;
  }

  const pathD = `M ${startX} ${y1} C ${cp1X} ${y1}, ${cp2X} ${y2}, ${endX} ${y2}`;
  // Cubic Bezier midpoint at t = 0.5
  const midX = 0.125 * startX + 0.375 * cp1X + 0.375 * cp2X + 0.125 * endX;
  const midY = 0.125 * y1 + 0.375 * y1 + 0.375 * y2 + 0.125 * y2;

  return { pathD, startX, startY: y1, endX, endY: y2, midX, midY };
}

function escapeXml(value: string): string {
  return value
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&apos;");
}

function svgMarkerIdForCardinality(
  card: ErCardinality,
  pos: "start" | "end",
  kind: "fk" | "interleave",
): string {
  if (kind === "interleave") {
    return pos === "end" ? "cairn-svg-intlv-end" : "cairn-svg-intlv-start";
  }
  const slug = card.replace("..", "-").toLowerCase();
  return `cairn-svg-${slug}-${pos}`;
}

/** Build a standalone, self-contained Warm Cairn SVG document with crow's-foot markers & inline styles. */
export function buildErSvgMarkup(opts: {
  nodes: ErNode[];
  edges: ErEdge[];
  density: ErDensityMode;
  isDark: boolean;
}): { svg: string; width: number; height: number } {
  const { nodes, edges, density, isDark } = opts;
  const nodeMap = new Map<string, ErNode>(nodes.map((n) => [n.id, n]));

  let minX = Number.POSITIVE_INFINITY;
  let minY = Number.POSITIVE_INFINITY;
  let maxX = Number.NEGATIVE_INFINITY;
  let maxY = Number.NEGATIVE_INFINITY;

  for (const n of nodes) {
    minX = Math.min(minX, n.x - 48);
    minY = Math.min(minY, n.y - 48);
    maxX = Math.max(maxX, n.x + n.width + 72);
    maxY = Math.max(maxY, n.y + n.height + 64);
  }
  if (!Number.isFinite(minX)) {
    minX = 0;
    minY = 0;
    maxX = 640;
    maxY = 360;
  }

  const width = Math.max(480, Math.ceil(maxX - minX));
  const height = Math.max(320, Math.ceil(maxY - minY));

  const bg = isDark ? "#151412" : "#F7F4EE";
  const cardBg = isDark ? "#1E1C19" : "#FFFFFF";
  const cardHeaderBg = isDark ? "#272420" : "#EFECE4";
  const border = isDark ? "#4A433B" : "#CFC7B8";
  const subtle = isDark ? "#35302A" : "#E4DFD4";
  const accent = isDark ? "#E27B52" : "#C25934";
  const plum = isDark ? "#C48BB2" : "#7D4B6E";
  const textPrimary = isDark ? "#F2EEE7" : "#1F1C18";
  const textMuted = isDark ? "#A8A095" : "#7D756A";
  const pkColor = isDark ? "#E6B465" : "#A66A15";
  const fkColor = isDark ? "#7DB8C7" : "#2E6D7C";

  const lines: string[] = [
    `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}" viewBox="${minX} ${minY} ${width} ${height}">`,
    `<defs>`,
    // Crow's-foot markers (start = child side, end = parent side)
    `<marker id="cairn-svg-1-end" markerWidth="14" markerHeight="14" refX="12" refY="7" orient="auto"><path d="M 6 2 L 6 12 M 10 2 L 10 12" fill="none" stroke="${accent}" stroke-width="1.6"/></marker>`,
    `<marker id="cairn-svg-0-1-end" markerWidth="18" markerHeight="14" refX="16" refY="7" orient="auto"><circle cx="6" cy="7" r="3" fill="${bg}" stroke="${accent}" stroke-width="1.5"/><path d="M 13 2 L 13 12" fill="none" stroke="${accent}" stroke-width="1.6"/></marker>`,
    `<marker id="cairn-svg-1-start" markerWidth="14" markerHeight="14" refX="2" refY="7" orient="auto"><path d="M 4 2 L 4 12 M 8 2 L 8 12" fill="none" stroke="${accent}" stroke-width="1.6"/></marker>`,
    `<marker id="cairn-svg-0-1-start" markerWidth="18" markerHeight="14" refX="2" refY="7" orient="auto"><path d="M 5 2 L 5 12" fill="none" stroke="${accent}" stroke-width="1.6"/><circle cx="12" cy="7" r="3" fill="${bg}" stroke="${accent}" stroke-width="1.5"/></marker>`,
    `<marker id="cairn-svg-0-n-start" markerWidth="20" markerHeight="16" refX="2" refY="8" orient="auto"><path d="M 2 3 L 10 8 L 2 13 M 2 8 L 10 8" fill="none" stroke="${accent}" stroke-width="1.6"/><circle cx="15" cy="8" r="3" fill="${bg}" stroke="${accent}" stroke-width="1.5"/></marker>`,
    `<marker id="cairn-svg-1-n-start" markerWidth="18" markerHeight="16" refX="2" refY="8" orient="auto"><path d="M 2 3 L 10 8 L 2 13 M 2 8 L 10 8 M 13 3 L 13 13" fill="none" stroke="${accent}" stroke-width="1.6"/></marker>`,
    `<marker id="cairn-svg-intlv-end" markerWidth="10" markerHeight="10" refX="8" refY="5" orient="auto"><path d="M 1 1 L 9 5 L 1 9 z" fill="${plum}"/></marker>`,
    `<marker id="cairn-svg-intlv-start" markerWidth="14" markerHeight="14" refX="2" refY="7" orient="auto"><path d="M 2 3 L 9 7 L 2 11" fill="none" stroke="${plum}" stroke-width="1.6"/></marker>`,
    `</defs>`,
    `<rect x="${minX}" y="${minY}" width="${width}" height="${height}" fill="${bg}"/>`,
  ];

  // Edges first (beneath table cards)
  for (const edge of edges) {
    const from = nodeMap.get(edge.fromId);
    const to = nodeMap.get(edge.toId);
    if (!from || !to) continue;
    const geom = computeEdgeGeometry(edge, from, to, density);
    const stroke = edge.kind === "interleave" ? plum : accent;
    const dash = edge.kind === "interleave" ? ' stroke-dasharray="6 4"' : "";
    const mStart = svgMarkerIdForCardinality(edge.fromCardinality, "start", edge.kind);
    const mEnd = svgMarkerIdForCardinality(edge.toCardinality, "end", edge.kind);
    lines.push(
      `<path d="${geom.pathD}" fill="none" stroke="${stroke}" stroke-width="1.75"${dash} marker-start="url(#${mStart})" marker-end="url(#${mEnd})"/>`,
    );
  }

  // Table cards
  for (const node of nodes) {
    const fkSet = new Set(node.fkColumnNames.map((c) => c.toLowerCase()));
    lines.push(
      `<rect x="${node.x}" y="${node.y}" width="${node.width}" height="${node.height}" rx="8" fill="${cardBg}" stroke="${border}" stroke-width="1.2"/>`,
      `<rect x="${node.x}" y="${node.y}" width="${node.width}" height="${ER_CARD_HEADER_H}" rx="8" fill="${cardHeaderBg}"/>`,
      `<line x1="${node.x}" y1="${node.y + ER_CARD_HEADER_H}" x2="${node.x + node.width}" y2="${node.y + ER_CARD_HEADER_H}" stroke="${subtle}" stroke-width="1"/>`,
      `<text x="${node.x + 10}" y="${node.y + 21}" fill="${accent}" font-family="ui-monospace, SFMono-Regular, Menlo, monospace" font-size="12" font-weight="700">${escapeXml(node.qualifiedName)}</text>`,
    );
    node.visibleColumns.forEach((col, idx) => {
      const y = node.y + ER_CARD_HEADER_H + (idx + 1) * ER_CARD_ROW_H - 5;
      const isPk = col.is_primary_key;
      const isFk = fkSet.has(col.name.toLowerCase());
      const badge = isPk ? "PK" : isFk ? "FK" : "";
      const badgeColor = isPk ? pkColor : fkColor;
      const nameX = badge ? node.x + 34 : node.x + 10;
      if (badge) {
        lines.push(
          `<text x="${node.x + 10}" y="${y}" fill="${badgeColor}" font-family="ui-monospace, SFMono-Regular, Menlo, monospace" font-size="9" font-weight="700">${badge}</text>`,
        );
      }
      lines.push(
        `<text x="${nameX}" y="${y}" fill="${textPrimary}" font-family="ui-monospace, SFMono-Regular, Menlo, monospace" font-size="11">${escapeXml(col.name)}</text>`,
        `<text x="${node.x + node.width - 10}" y="${y}" text-anchor="end" fill="${textMuted}" font-family="ui-monospace, SFMono-Regular, Menlo, monospace" font-size="10">${escapeXml(col.data_type)}</text>`,
      );
    });
    if (density === "all" && node.hiddenColumnCount > 0) {
      const y = node.y + ER_CARD_HEADER_H + (node.visibleColumns.length + 1) * ER_CARD_ROW_H - 5;
      lines.push(
        `<text x="${node.x + 10}" y="${y}" fill="${textMuted}" font-family="ui-monospace, SFMono-Regular, Menlo, monospace" font-size="10" font-style="italic">+${node.hiddenColumnCount} more columns</text>`,
      );
    }
  }

  lines.push("</svg>");
  return { svg: lines.join("\n"), width, height };
}

function sanitizeMermaidId(raw: string): string {
  const cleaned = raw.replace(/[^a-zA-Z0-9_]/g, "_");
  return /^[0-9]/.test(cleaned) ? `t_${cleaned}` : cleaned || "table";
}

function sanitizeMermaidType(raw: string): string {
  return raw.trim().replace(/\s+/g, "_").replace(/[^a-zA-Z0-9_(),-]/g, "") || "text";
}

function mermaidLeftSymbol(parentCard: ErCardinality): string {
  return parentCard === "0..1" ? "|o" : "||";
}

function mermaidRightSymbol(childCard: ErCardinality): string {
  switch (childCard) {
    case "1":
      return "||";
    case "0..1":
      return "o|";
    case "1..N":
      return "|{";
    default:
      return "o{";
  }
}

/** Generate clean Mermaid `erDiagram` syntax matching the rendered ER graph & inferred cardinalities. */
export function buildMermaidErDiagram(nodes: ErNode[], edges: ErEdge[]): string {
  const nodeMap = new Map<string, ErNode>(nodes.map((n) => [n.id, n]));
  const lines: string[] = ["erDiagram"];

  for (const node of nodes) {
    const entity = sanitizeMermaidId(node.qualifiedName);
    const fkSet = new Set(node.fkColumnNames.map((c) => c.toLowerCase()));
    lines.push(`  ${entity} {`);
    for (const col of node.table.columns) {
      const keys: string[] = [];
      if (col.is_primary_key) keys.push("PK");
      if (fkSet.has(col.name.toLowerCase())) keys.push("FK");
      const keySuffix = keys.length > 0 ? ` ${keys.join(",")}` : "";
      lines.push(`    ${sanitizeMermaidType(col.data_type)} ${sanitizeMermaidId(col.name)}${keySuffix}`);
    }
    lines.push("  }");
  }

  for (const edge of edges) {
    const child = nodeMap.get(edge.fromId);
    const parent = nodeMap.get(edge.toId);
    if (!child || !parent) continue;
    const parentEntity = sanitizeMermaidId(parent.qualifiedName);
    const childEntity = sanitizeMermaidId(child.qualifiedName);
    const conn = `${mermaidLeftSymbol(edge.toCardinality)}--${mermaidRightSymbol(edge.fromCardinality)}`;
    const safeLabel = edge.label.replace(/"/g, "'");
    lines.push(`  ${parentEntity} ${conn} ${childEntity} : "${safeLabel}"`);
  }

  return lines.join("\n");
}
