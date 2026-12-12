import { useEffect, useMemo, useRef, useState } from "react";

import type { EngineId, RelationalSchema, TableMeta } from "../../ipc/tauriClient";
import { downloadTextFile, quoteQualifiedTableName } from "../../utils/exportData";
import type { SpannerDialectKind } from "../../utils/sqlUtils";

export interface ErDiagramModalProps {
  open: boolean;
  schema: RelationalSchema | null;
  engine: EngineId;
  spannerDialect?: SpannerDialectKind | undefined;
  onClose: () => void;
  onPreviewTable?: ((qualifiedName: string, previewSql: string) => void) | undefined;
  onInspectDdl?: ((namespace: string, table: string) => void) | undefined;
}

interface PositionedTable {
  id: string;
  namespace: string;
  qualifiedName: string;
  table: TableMeta;
  x: number;
  y: number;
  width: number;
  height: number;
}

interface DiagramEdge {
  id: string;
  fromId: string;
  toId: string;
  label: string;
  kind: "fk" | "interleave";
}

const CARD_WIDTH = 240;
const CARD_HEADER_H = 34;
const CARD_ROW_H = 22;
const MAX_VISIBLE_COLS = 10;

function computeTableHeight(table: TableMeta): number {
  const rows = Math.min(table.columns.length, MAX_VISIBLE_COLS);
  const extra = table.columns.length > MAX_VISIBLE_COLS ? 1 : 0;
  return CARD_HEADER_H + Math.max(1, rows + extra) * CARD_ROW_H + 10;
}

function escapeXml(value: string): string {
  return value
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&apos;");
}

export function ErDiagramModal({
  open,
  schema,
  engine,
  spannerDialect,
  onClose,
  onPreviewTable,
  onInspectDdl,
}: ErDiagramModalProps) {
  const dialogRef = useRef<HTMLDivElement | null>(null);
  const canvasInnerRef = useRef<HTMLDivElement | null>(null);
  const dragCleanupRef = useRef<(() => void) | null>(null);
  const previouslyFocusedRef = useRef<HTMLElement | null>(null);
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;

  const [search, setSearch] = useState("");
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [zoom, setZoom] = useState(1);
  const [pan, setPan] = useState({ x: 24, y: 24 });
  const [offsets, setOffsets] = useState<Record<string, { x: number; y: number }>>({});

  useEffect(() => {
    return () => {
      dragCleanupRef.current?.();
      dragCleanupRef.current = null;
    };
  }, []);

  useEffect(() => {
    if (!open) {
      if (previouslyFocusedRef.current) {
        previouslyFocusedRef.current.focus();
        previouslyFocusedRef.current = null;
      }
      return;
    }
    previouslyFocusedRef.current =
      document.activeElement instanceof HTMLElement ? document.activeElement : null;
    setSearch("");
    setSelectedId(null);
    setZoom(1);
    setPan({ x: 24, y: 24 });
    setOffsets({});
    const onWinKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        onCloseRef.current();
      }
    };
    window.addEventListener("keydown", onWinKey);
    return () => window.removeEventListener("keydown", onWinKey);
  }, [open]);

  const baseLayout = useMemo(() => {
    const items: Array<{
      id: string;
      namespace: string;
      qualifiedName: string;
      table: TableMeta;
    }> = [];
    if (schema) {
      for (const ns of schema.namespaces) {
        const qualify = ns.name !== "main" && ns.name !== "public" && ns.name !== "";
        for (const table of ns.tables) {
          const qualifiedName = qualify ? `${ns.name}.${table.name}` : table.name;
          items.push({
            id: `${ns.name}::${table.name}`,
            namespace: ns.name,
            qualifiedName,
            table,
          });
        }
      }
    }

    // Index BOTH namespace.table (including public.* / main.*) and unqualified table name
    const byQualified = new Map<string, string>();
    const byUnqualified = new Map<string, string>();
    for (const item of items) {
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

    const resolveTargetTableId = (itemNamespace: string, refTable: string): string | undefined => {
      const lower = refTable.trim().toLowerCase();
      if (!lower) return undefined;
      // 1) Exact match against fully qualified (e.g. "public.users" or "analytics.events")
      const directQual = byQualified.get(lower);
      if (directQual) return directQual;
      // 2) Same-schema preference when refTable is unqualified
      if (!lower.includes(".") && itemNamespace) {
        const sameNs = byQualified.get(`${itemNamespace.toLowerCase()}.${lower}`);
        if (sameNs) return sameNs;
      }
      // 3) Fallback unqualified lookup
      return byUnqualified.get(lower.includes(".") ? (lower.split(".").pop() ?? lower) : lower);
    };

    // Build edges + dependency depths for topological auto-layout (including self-loops!)
    const edges: DiagramEdge[] = [];
    const incomingParents = new Map<string, string[]>();

    for (const item of items) {
      if (item.table.parent_table) {
        const targetId = resolveTargetTableId(item.namespace, item.table.parent_table);
        if (targetId && targetId !== item.id) {
          edges.push({
            id: `interleave:${item.id}->${targetId}`,
            fromId: item.id,
            toId: targetId,
            label: "INTERLEAVE",
            kind: "interleave",
          });
          const list = incomingParents.get(item.id) ?? [];
          list.push(targetId);
          incomingParents.set(item.id, list);
        }
      }
      for (const fk of item.table.foreign_keys ?? []) {
        const targetId = resolveTargetTableId(item.namespace, fk.referenced_table);
        if (targetId) {
          edges.push({
            id: `fk:${item.id}:${fk.name}->${targetId}`,
            fromId: item.id,
            toId: targetId,
            label: `${fk.columns.join(",")} → ${fk.referenced_columns.join(",")}`,
            kind: "fk",
          });
          if (targetId !== item.id) {
            const list = incomingParents.get(item.id) ?? [];
            list.push(targetId);
            incomingParents.set(item.id, list);
          }
        }
      }
    }

    // Compute topological column layer (referenced tables in earlier columns)
    const layerMemo = new Map<string, number>();
    const computeLayer = (id: string, visiting: Set<string>): number => {
      const cached = layerMemo.get(id);
      if (cached !== undefined) return cached;
      if (visiting.has(id)) return 0;
      visiting.add(id);
      const parents = incomingParents.get(id) ?? [];
      let maxParent = -1;
      for (const p of parents) {
        maxParent = Math.max(maxParent, computeLayer(p, visiting));
      }
      visiting.delete(id);
      const layer = maxParent + 1;
      layerMemo.set(id, layer);
      return layer;
    };

    const columnsByLayer = new Map<number, typeof items>();
    for (const item of items) {
      const layer = computeLayer(item.id, new Set());
      const bucket = columnsByLayer.get(layer) ?? [];
      bucket.push(item);
      columnsByLayer.set(layer, bucket);
    }

    // If all tables sit in layer 0 (no FKs), arrange in a neat multi-column grid
    const nodes: PositionedTable[] = [];
    if (columnsByLayer.size <= 1) {
      const colsPerRow = Math.max(1, Math.min(4, Math.ceil(Math.sqrt(items.length))));
      const colHeights = Array<number>(colsPerRow).fill(20);
      items.forEach((item, idx) => {
        const colIdx = idx % colsPerRow;
        const height = computeTableHeight(item.table);
        const y = colHeights[colIdx] ?? 20;
        nodes.push({
          ...item,
          x: 20 + colIdx * (CARD_WIDTH + 64),
          y,
          width: CARD_WIDTH,
          height,
        });
        colHeights[colIdx] = y + height + 36;
      });
    } else {
      const sortedLayers = Array.from(columnsByLayer.keys()).sort((a, b) => a - b);
      for (const layer of sortedLayers) {
        const bucket = columnsByLayer.get(layer) ?? [];
        let cursorY = 20;
        for (const item of bucket) {
          const height = computeTableHeight(item.table);
          nodes.push({
            ...item,
            x: 20 + layer * (CARD_WIDTH + 96),
            y: cursorY,
            width: CARD_WIDTH,
            height,
          });
          cursorY += height + 36;
        }
      }
    }

    return { nodes, edges };
  }, [schema]);

  const nodes = useMemo(() => {
    return baseLayout.nodes.map((n) => {
      const delta = offsets[n.id];
      return delta ? { ...n, x: n.x + delta.x, y: n.y + delta.y } : n;
    });
  }, [baseLayout.nodes, offsets]);

  const nodeMap = useMemo(() => {
    const m = new Map<string, PositionedTable>();
    for (const n of nodes) {
      m.set(n.id, n);
    }
    return m;
  }, [nodes]);

  const q = search.trim().toLowerCase();
  const matchingIds = useMemo(() => {
    if (!q) return null;
    const set = new Set<string>();
    for (const n of nodes) {
      const hitsTable = n.qualifiedName.toLowerCase().includes(q);
      const hitsCol = n.table.columns.some((c) => c.name.toLowerCase().includes(q));
      if (hitsTable || hitsCol) {
        set.add(n.id);
      }
    }
    return set;
  }, [nodes, q]);

  const canvasBounds = useMemo(() => {
    let maxX = 860;
    let maxY = 560;
    for (const n of nodes) {
      maxX = Math.max(maxX, n.x + n.width + 80);
      maxY = Math.max(maxY, n.y + n.height + 80);
    }
    return { width: maxX, height: maxY };
  }, [nodes]);

  if (!open) {
    return null;
  }

  const selectedNode = selectedId ? nodeMap.get(selectedId) ?? null : null;

  const startCardDrag = (nodeId: string, startX: number, startY: number) => {
    dragCleanupRef.current?.();
    const initial = offsets[nodeId] ?? { x: 0, y: 0 };
    const onMove = (e: MouseEvent) => {
      const dx = (e.clientX - startX) / zoom;
      const dy = (e.clientY - startY) / zoom;
      setOffsets((prev) => ({
        ...prev,
        [nodeId]: { x: initial.x + dx, y: initial.y + dy },
      }));
    };
    const cleanup = () => {
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", cleanup);
      dragCleanupRef.current = null;
    };
    dragCleanupRef.current = cleanup;
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", cleanup);
  };

  const startCanvasPan = (startX: number, startY: number) => {
    dragCleanupRef.current?.();
    const initial = pan;
    const onMove = (e: MouseEvent) => {
      setPan({
        x: initial.x + (e.clientX - startX),
        y: initial.y + (e.clientY - startY),
      });
    };
    const cleanup = () => {
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", cleanup);
      dragCleanupRef.current = null;
    };
    dragCleanupRef.current = cleanup;
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", cleanup);
  };

  const handleExportSvg = () => {
    let minX = 0;
    let minY = 0;
    let maxX = canvasBounds.width;
    let maxY = canvasBounds.height;
    for (const n of nodes) {
      minX = Math.min(minX, n.x - 40);
      minY = Math.min(minY, n.y - 40);
      maxX = Math.max(maxX, n.x + n.width + 60);
      maxY = Math.max(maxY, n.y + n.height + 60);
    }
    const vbWidth = Math.max(400, maxX - minX);
    const vbHeight = Math.max(300, maxY - minY);
    const isDark =
      typeof document === "undefined" || document.documentElement.classList.contains("dark");
    const svgBg = isDark ? "#151412" : "#F7F4EE";
    const cardFill = isDark ? "#1E1C19" : "#FFFFFF";
    const cardStroke = isDark ? "#4A433B" : "#CFC7B8";
    const titleColor = isDark ? "#E27B52" : "#C25934";
    const textColor = isDark ? "#F2EEE7" : "#1F1C18";
    const fkStroke = isDark ? "#E27B52" : "#C25934";
    const intlvStroke = isDark ? "#C48BB2" : "#7D4B6E";
    const svgLines: string[] = [
      `<svg xmlns="http://www.w3.org/2000/svg" width="${vbWidth}" height="${vbHeight}" viewBox="${minX} ${minY} ${vbWidth} ${vbHeight}">`,
      `<rect x="${minX}" y="${minY}" width="${vbWidth}" height="${vbHeight}" fill="${svgBg}"/>`,
    ];
    for (const edge of baseLayout.edges) {
      const from = nodeMap.get(edge.fromId);
      const to = nodeMap.get(edge.toId);
      if (!from || !to) continue;
      const stroke = edge.kind === "interleave" ? intlvStroke : fkStroke;
      const dash = edge.kind === "interleave" ? ' stroke-dasharray="6 4"' : "";
      if (edge.fromId === edge.toId) {
        const rx = from.x + from.width;
        const ry1 = from.y + 12;
        const ry2 = from.y + 44;
        svgLines.push(
          `<path d="M ${rx} ${ry1} C ${rx + 42} ${ry1 - 14}, ${rx + 42} ${ry2 + 14}, ${rx} ${ry2}" fill="none" stroke="${stroke}" stroke-width="2"${dash}/>`,
        );
      } else {
        const fromLeft = from.x >= to.x + to.width;
        const x1 = fromLeft ? from.x : from.x + from.width;
        const y1 = from.y + CARD_HEADER_H / 2;
        const x2 = fromLeft ? to.x + to.width : to.x;
        const y2 = to.y + CARD_HEADER_H / 2;
        const cx = (x1 + x2) / 2;
        svgLines.push(
          `<path d="M ${x1} ${y1} C ${cx} ${y1}, ${cx} ${y2}, ${x2} ${y2}" fill="none" stroke="${stroke}" stroke-width="2"${dash}/>`,
        );
      }
    }
    for (const node of nodes) {
      svgLines.push(
        `<rect x="${node.x}" y="${node.y}" width="${node.width}" height="${node.height}" rx="8" fill="${cardFill}" stroke="${cardStroke}"/>`,
        `<text x="${node.x + 10}" y="${node.y + 22}" fill="${titleColor}" font-family="monospace" font-size="12" font-weight="bold">${escapeXml(node.qualifiedName)}</text>`,
      );
      node.table.columns.slice(0, MAX_VISIBLE_COLS).forEach((col, idx) => {
        const y = node.y + CARD_HEADER_H + (idx + 1) * CARD_ROW_H - 6;
        const prefix = col.is_primary_key ? "PK " : "";
        svgLines.push(
          `<text x="${node.x + 10}" y="${y}" fill="${textColor}" font-family="monospace" font-size="11">${escapeXml(`${prefix}${col.name}: ${col.data_type}`)}</text>`,
        );
      });
    }
    svgLines.push("</svg>");
    downloadTextFile(svgLines.join("\n"), "cairn-er-diagram.svg", "image/svg+xml");
  };

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label="Schema ER Diagram"
      className="fixed inset-0 z-50 flex items-center justify-center bg-slate-900/40 p-4 backdrop-blur-xs dark:bg-slate-950/75"
      onClick={onClose}
      onKeyDown={(e) => {
        if (e.key === "Escape") {
          e.preventDefault();
          onClose();
        } else if (e.key === "Tab" && dialogRef.current) {
          const focusables = dialogRef.current.querySelectorAll<HTMLElement>(
            'input:not([disabled]), button:not([disabled]), [tabindex]:not([tabindex="-1"])',
          );
          if (focusables.length > 0) {
            const first = focusables[0];
            const last = focusables[focusables.length - 1];
            if (e.shiftKey && document.activeElement === first) {
              e.preventDefault();
              last?.focus();
            } else if (!e.shiftKey && document.activeElement === last) {
              e.preventDefault();
              first?.focus();
            }
          }
        }
      }}
    >
      <div
        ref={dialogRef}
        className="flex h-[88vh] w-full max-w-6xl flex-col overflow-hidden rounded-lg border border-slate-300 bg-white shadow-2xl dark:border-slate-700 dark:bg-slate-900"
        onClick={(e) => e.stopPropagation()}
      >
        {/* Header Toolbar */}
        <div className="flex flex-wrap items-center justify-between gap-2 border-b border-slate-200 px-4 py-2.5 text-xs dark:border-slate-800">
          <div className="flex flex-wrap items-center gap-2">
            <h2 className="text-sm font-semibold text-slate-900 dark:text-slate-100">
              ER Schema Diagram
            </h2>
            <span className="rounded bg-slate-200 px-1.5 py-0.5 font-mono text-[10px] text-slate-700 dark:bg-slate-800 dark:text-slate-300">
              {nodes.length} tables · {baseLayout.edges.length} relations
            </span>
            <input
              type="text"
              aria-label="Filter ER diagram tables"
              value={search}
              onChange={(e) => setSearch(e.target.value)}
              placeholder="Search table or column..."
              className="w-48 rounded border border-slate-300 bg-white px-2 py-1 text-xs text-slate-900 placeholder:text-slate-400 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-100"
            />
          </div>

          <div className="flex flex-wrap items-center gap-1.5">
            <span className="hidden items-center gap-2 pr-2 text-[10px] text-slate-500 sm:flex">
              <span className="flex items-center gap-1">
                <span className="inline-block h-0.5 w-3 bg-emerald-500" /> Foreign Key
              </span>
              <span className="flex items-center gap-1">
                <span className="inline-block h-0.5 w-3 border-t-2 border-dashed border-violet-500" />{" "}
                Interleaved Parent
              </span>
            </span>
            <button
              type="button"
              aria-label="Zoom out"
              onClick={() => setZoom((z) => Math.max(0.4, Number((z - 0.15).toFixed(2))))}
              className="rounded border border-slate-300 px-2 py-1 text-slate-700 hover:bg-slate-100 dark:border-slate-700 dark:text-slate-300 dark:hover:bg-slate-800"
            >
              −
            </button>
            <span className="w-10 text-center font-mono text-[11px] text-slate-600 dark:text-slate-400">
              {Math.round(zoom * 100)}%
            </span>
            <button
              type="button"
              aria-label="Zoom in"
              onClick={() => setZoom((z) => Math.min(2, Number((z + 0.15).toFixed(2))))}
              className="rounded border border-slate-300 px-2 py-1 text-slate-700 hover:bg-slate-100 dark:border-slate-700 dark:text-slate-300 dark:hover:bg-slate-800"
            >
              +
            </button>
            <button
              type="button"
              onClick={() => {
                setZoom(1);
                setPan({ x: 24, y: 24 });
                setOffsets({});
              }}
              className="rounded border border-slate-300 px-2 py-1 text-slate-700 hover:bg-slate-100 dark:border-slate-700 dark:text-slate-300 dark:hover:bg-slate-800"
            >
              Fit View
            </button>
            <button
              type="button"
              disabled={nodes.length === 0}
              onClick={handleExportSvg}
              className="rounded border border-emerald-600/50 bg-emerald-50 px-2 py-1 font-medium text-emerald-800 hover:bg-emerald-100 disabled:opacity-40 dark:bg-emerald-950/60 dark:text-emerald-200"
            >
              Export SVG
            </button>
            <button
              type="button"
              onClick={onClose}
              className="rounded border border-slate-300 px-2 py-1 text-slate-700 hover:bg-slate-100 dark:border-slate-700 dark:text-slate-300 dark:hover:bg-slate-800"
            >
              Close
            </button>
          </div>
        </div>

        {/* Selected Table Action Bar */}
        {selectedNode ? (
          <div className="flex flex-wrap items-center justify-between gap-2 border-b border-emerald-500/30 bg-emerald-50/70 px-4 py-1.5 text-xs dark:bg-emerald-950/30">
            <span className="font-mono font-semibold text-emerald-800 dark:text-emerald-200">
              {selectedNode.qualifiedName} ({selectedNode.table.columns.length} columns
              {selectedNode.table.parent_table
                ? ` · interleaved in ${selectedNode.table.parent_table}`
                : ""}
              )
            </span>
            <div className="flex items-center gap-1.5">
              {onPreviewTable ? (
                <button
                  type="button"
                  onClick={() => {
                    const quoted = quoteQualifiedTableName(
                      selectedNode.qualifiedName,
                      engine,
                      spannerDialect,
                    );
                    onPreviewTable(
                      selectedNode.qualifiedName,
                      `SELECT * FROM ${quoted} LIMIT 100;`,
                    );
                    onClose();
                  }}
                  className="rounded bg-emerald-600 px-2.5 py-0.5 text-[11px] font-semibold text-white hover:bg-emerald-500"
                >
                  Preview Rows
                </button>
              ) : null}
              {onInspectDdl ? (
                <button
                  type="button"
                  onClick={() => {
                    onInspectDdl(selectedNode.namespace, selectedNode.table.name);
                  }}
                  className="rounded border border-slate-300 bg-white px-2.5 py-0.5 text-[11px] text-slate-700 hover:bg-slate-100 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-200"
                >
                  View DDL
                </button>
              ) : null}
            </div>
          </div>
        ) : null}

        {/* Interactive Canvas */}
        <div
          className="cairn-dot-grid relative min-h-0 flex-1 cursor-grab overflow-auto active:cursor-grabbing"
          onMouseDown={(e) => {
            if (e.target === e.currentTarget || e.target === canvasInnerRef.current) {
              startCanvasPan(e.clientX, e.clientY);
            }
          }}
        >
          {nodes.length === 0 ? (
            <div className="flex h-full items-center justify-center text-sm text-slate-500">
              Connect to a relational database and refresh schema to render the ER diagram.
            </div>
          ) : (
            <div
              ref={canvasInnerRef}
              style={{
                width: `${canvasBounds.width}px`,
                height: `${canvasBounds.height}px`,
                transform: `translate(${pan.x}px, ${pan.y}px) scale(${zoom})`,
                transformOrigin: "0 0",
                position: "relative",
              }}
            >
              {/* SVG Relationship Edges */}
              <svg
                width={canvasBounds.width}
                height={canvasBounds.height}
                className="pointer-events-none absolute inset-0"
              >
                <defs>
                  <marker
                    id="cairn-fk-arrow"
                    markerWidth="8"
                    markerHeight="8"
                    refX="6"
                    refY="4"
                    orient="auto"
                  >
                    <path d="M 0 0 L 8 4 L 0 8 z" fill="#10b981" />
                  </marker>
                  <marker
                    id="cairn-interleave-arrow"
                    markerWidth="8"
                    markerHeight="8"
                    refX="6"
                    refY="4"
                    orient="auto"
                  >
                    <path d="M 0 0 L 8 4 L 0 8 z" fill="#8b5cf6" />
                  </marker>
                </defs>
                {baseLayout.edges.map((edge) => {
                  const from = nodeMap.get(edge.fromId);
                  const to = nodeMap.get(edge.toId);
                  if (!from || !to) return null;
                  const highlighted =
                    selectedId === edge.fromId || selectedId === edge.toId;
                  const dimmedEdge =
                    matchingIds &&
                    !matchingIds.has(edge.fromId) &&
                    !matchingIds.has(edge.toId);
                  let pathD: string;
                  if (edge.fromId === edge.toId) {
                    const rx = from.x + from.width;
                    const ry1 = from.y + 12;
                    const ry2 = from.y + 44;
                    pathD = `M ${rx} ${ry1} C ${rx + 44} ${ry1 - 16}, ${rx + 44} ${ry2 + 16}, ${rx} ${ry2}`;
                  } else {
                    const fromLeft = from.x >= to.x + to.width;
                    const x1 = fromLeft ? from.x : from.x + from.width;
                    const y1 = from.y + CARD_HEADER_H / 2;
                    const x2 = fromLeft ? to.x + to.width : to.x;
                    const y2 = to.y + CARD_HEADER_H / 2;
                    const cx = (x1 + x2) / 2;
                    pathD = `M ${x1} ${y1} C ${cx} ${y1}, ${cx} ${y2}, ${x2} ${y2}`;
                  }
                  return (
                    <g key={edge.id}>
                      <path
                        d={pathD}
                        fill="none"
                        stroke={edge.kind === "interleave" ? "#8b5cf6" : "#10b981"}
                        strokeWidth={highlighted ? 2.5 : 1.75}
                        strokeDasharray={edge.kind === "interleave" ? "6 4" : undefined}
                        markerEnd={
                          edge.kind === "interleave"
                            ? "url(#cairn-interleave-arrow)"
                            : "url(#cairn-fk-arrow)"
                        }
                        opacity={dimmedEdge ? 0.25 : 0.9}
                      />
                    </g>
                  );
                })}
              </svg>

              {/* Draggable Table Cards */}
              {nodes.map((node) => {
                const dimmed = matchingIds !== null && !matchingIds.has(node.id);
                const isSelected = selectedId === node.id;
                const fkCols = new Set(
                  (node.table.foreign_keys ?? []).flatMap((fk) => fk.columns),
                );
                return (
                  <div
                    key={node.id}
                    style={{
                      position: "absolute",
                      left: `${node.x}px`,
                      top: `${node.y}px`,
                      width: `${node.width}px`,
                    }}
                    onClick={(e) => {
                      e.stopPropagation();
                      setSelectedId(node.id);
                    }}
                    className={`overflow-hidden rounded-md border bg-white font-mono text-[11px] shadow-md transition-opacity dark:bg-slate-900 ${
                      isSelected
                        ? "border-emerald-500 ring-2 ring-emerald-500/40"
                        : "border-slate-300 dark:border-slate-700"
                    } ${dimmed ? "opacity-30" : "opacity-100"}`}
                  >
                    <div
                      onMouseDown={(e) => {
                        e.stopPropagation();
                        setSelectedId(node.id);
                        startCardDrag(node.id, e.clientX, e.clientY);
                      }}
                      className="flex cursor-move items-center justify-between border-b border-slate-200 bg-slate-100 px-2.5 py-1.5 font-semibold text-emerald-700 select-none dark:border-slate-800 dark:bg-slate-800/80 dark:text-emerald-300"
                    >
                      <span className="truncate">{node.qualifiedName}</span>
                      {node.table.parent_table ? (
                        <span className="ml-1 shrink-0 rounded bg-violet-500/20 px-1 text-[9px] text-violet-700 dark:text-violet-300">
                          INTLV
                        </span>
                      ) : null}
                    </div>
                    <div className="divide-y divide-slate-100 py-0.5 dark:divide-slate-800/80">
                      {node.table.columns.slice(0, MAX_VISIBLE_COLS).map((col) => (
                        <div
                          key={col.name}
                          className="flex items-center justify-between gap-2 px-2.5 py-0.5"
                        >
                          <span className="flex min-w-0 items-center gap-1 truncate text-slate-800 dark:text-slate-200">
                            {col.is_primary_key ? (
                              <span className="rounded bg-amber-500/20 px-1 text-[9px] font-bold text-amber-700 dark:text-amber-300">
                                PK
                              </span>
                            ) : fkCols.has(col.name) ? (
                              <span className="rounded bg-sky-500/20 px-1 text-[9px] font-bold text-sky-700 dark:text-sky-300">
                                FK
                              </span>
                            ) : null}
                            <span className="truncate">{col.name}</span>
                          </span>
                          <span className="shrink-0 text-[10px] text-slate-500">
                            {col.data_type}
                          </span>
                        </div>
                      ))}
                      {node.table.columns.length > MAX_VISIBLE_COLS ? (
                        <div className="px-2.5 py-0.5 text-[10px] italic text-slate-500">
                          +{node.table.columns.length - MAX_VISIBLE_COLS} more columns...
                        </div>
                      ) : null}
                    </div>
                  </div>
                );
              })}
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
