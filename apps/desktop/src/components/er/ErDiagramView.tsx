import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import { useI18n } from "../../i18n";
import type { EngineId, RelationalSchema } from "../../ipc/tauriClient";
import { useToastStore } from "../../store/toastStore";
import {
  ER_CARD_HEADER_H,
  ER_CARD_ROW_H,
  type ErCardinality,
  type ErDensityMode,
  type ErEdge,
  type ErLayoutMode,
  type ErNode,
  buildErSvgMarkup,
  buildMermaidErDiagram,
  computeEdgeGeometry,
  computeErLayout,
} from "../../utils/erDiagramUtils";
import { downloadTextFile } from "../../utils/exportData";
import { type SpannerDialectKind, buildSelectLimitSql } from "../../utils/sqlUtils";
import {
  IconChevronDown,
  IconClose,
  IconCopy,
  IconDownload,
  IconKey,
  IconLink,
  IconPlay,
  IconSearch,
  IconTable,
} from "../ui/Icons";
import { PopoverMenu } from "../ui/PopoverMenu";

export interface ErDiagramViewProps {
  schema: RelationalSchema | null;
  engine: EngineId;
  spannerDialect?: SpannerDialectKind | undefined;
  showTitle?: boolean | undefined;
  onClose?: (() => void) | undefined;
  onOpenTable?: ((namespace: string | null, table: string) => void) | undefined;
  onPreviewTable?: ((qualifiedName: string, previewSql: string) => void) | undefined;
  onInspectDdl?: ((namespace: string, table: string) => void) | undefined;
}

const MIN_ZOOM = 0.25;
const MAX_ZOOM = 2.0;
const MINIMAP_W = 168;
const MINIMAP_H = 112;

function clampZoom(z: number): number {
  return Math.max(MIN_ZOOM, Math.min(MAX_ZOOM, Number(z.toFixed(2))));
}

function markerUrlFor(
  card: ErCardinality,
  pos: "start" | "end",
  kind: "fk" | "interleave",
  highlighted: boolean,
): string {
  if (kind === "interleave") {
    return pos === "end" ? "url(#er-intlv-end)" : "url(#er-intlv-start)";
  }
  const slug = card.replace("..", "-").toLowerCase();
  return `url(#er-cf-${slug}-${pos}${highlighted ? "-hi" : ""})`;
}

export function ErDiagramView({
  schema,
  engine,
  spannerDialect,
  showTitle = true,
  onClose,
  onOpenTable,
  onPreviewTable,
  onInspectDdl,
}: ErDiagramViewProps) {
  const { t } = useI18n();
  const viewportRef = useRef<HTMLDivElement | null>(null);
  const canvasInnerRef = useRef<HTMLDivElement | null>(null);
  const dragCleanupRef = useRef<(() => void) | null>(null);

  const [search, setSearch] = useState("");
  const [schemaFilter, setSchemaFilter] = useState("");
  const [layoutMode, setLayoutMode] = useState<ErLayoutMode>("layered");
  const [density, setDensity] = useState<ErDensityMode>("all");
  const [selectedNodeId, setSelectedNodeId] = useState<string | null>(null);
  const [selectedEdgeId, setSelectedEdgeId] = useState<string | null>(null);
  const [hoveredEdgeId, setHoveredEdgeId] = useState<string | null>(null);
  const [zoom, setZoom] = useState(1);
  const [pan, setPan] = useState({ x: 24, y: 24 });
  const [offsets, setOffsets] = useState<Record<string, { x: number; y: number }>>({});
  const [viewportSize, setViewportSize] = useState({ width: 960, height: 600 });

  useEffect(() => {
    return () => {
      dragCleanupRef.current?.();
      dragCleanupRef.current = null;
    };
  }, []);

  useEffect(() => {
    const el = viewportRef.current;
    if (!el) return;
    const sync = () => {
      setViewportSize({
        width: Math.max(320, el.clientWidth || 960),
        height: Math.max(240, el.clientHeight || 600),
      });
    };
    sync();
    if (typeof ResizeObserver !== "undefined") {
      const ro = new ResizeObserver(sync);
      ro.observe(el);
      return () => ro.disconnect();
    }
    return undefined;
  }, []);

  const baseLayout = useMemo(
    () =>
      computeErLayout(schema, {
        layoutMode,
        density,
        schemaFilter: schemaFilter || undefined,
      }),
    [schema, layoutMode, density, schemaFilter],
  );

  // Reset invalid selections when schema or filter changes
  useEffect(() => {
    if (selectedNodeId && !baseLayout.nodes.some((n) => n.id === selectedNodeId)) {
      setSelectedNodeId(null);
    }
    if (selectedEdgeId && !baseLayout.edges.some((e) => e.id === selectedEdgeId)) {
      setSelectedEdgeId(null);
    }
  }, [baseLayout.nodes, baseLayout.edges, selectedNodeId, selectedEdgeId]);

  const nodes = useMemo<ErNode[]>(() => {
    return baseLayout.nodes.map((n) => {
      const delta = offsets[n.id];
      return delta ? { ...n, x: n.x + delta.x, y: n.y + delta.y } : n;
    });
  }, [baseLayout.nodes, offsets]);

  const nodeMap = useMemo(() => new Map<string, ErNode>(nodes.map((n) => [n.id, n])), [nodes]);

  const edges = baseLayout.edges;

  const edgeGeometries = useMemo(() => {
    const map = new Map<string, ReturnType<typeof computeEdgeGeometry>>();
    for (const edge of edges) {
      const from = nodeMap.get(edge.fromId);
      const to = nodeMap.get(edge.toId);
      if (!from || !to) continue;
      map.set(edge.id, computeEdgeGeometry(edge, from, to, density));
    }
    return map;
  }, [edges, nodeMap, density]);

  // Search filter highlight set
  const q = search.trim().toLowerCase();
  const matchingIds = useMemo(() => {
    if (!q) return null;
    const set = new Set<string>();
    for (const n of nodes) {
      const hitTable = n.qualifiedName.toLowerCase().includes(q);
      const hitCol = n.table.columns.some((c) => c.name.toLowerCase().includes(q));
      if (hitTable || hitCol) set.add(n.id);
    }
    return set;
  }, [nodes, q]);

  // 1-Hop focus neighborhood for selected node or selected edge
  const { focusedNodeIds, focusedEdgeIds } = useMemo(() => {
    if (selectedEdgeId) {
      const edge = edges.find((e) => e.id === selectedEdgeId);
      if (!edge) return { focusedNodeIds: null, focusedEdgeIds: null };
      return {
        focusedNodeIds: new Set([edge.fromId, edge.toId]),
        focusedEdgeIds: new Set([edge.id]),
      };
    }
    if (selectedNodeId) {
      const nSet = new Set<string>([selectedNodeId]);
      const eSet = new Set<string>();
      for (const edge of edges) {
        if (edge.fromId === selectedNodeId || edge.toId === selectedNodeId) {
          eSet.add(edge.id);
          nSet.add(edge.fromId);
          nSet.add(edge.toId);
        }
      }
      return { focusedNodeIds: nSet, focusedEdgeIds: eSet };
    }
    return { focusedNodeIds: null, focusedEdgeIds: null };
  }, [selectedNodeId, selectedEdgeId, edges]);

  const contentBounds = useMemo(() => {
    if (nodes.length === 0) {
      return { minX: 0, minY: 0, maxX: 880, maxY: 560, width: 880, height: 560 };
    }
    let minX = Number.POSITIVE_INFINITY;
    let minY = Number.POSITIVE_INFINITY;
    let maxX = Number.NEGATIVE_INFINITY;
    let maxY = Number.NEGATIVE_INFINITY;
    for (const n of nodes) {
      minX = Math.min(minX, n.x);
      minY = Math.min(minY, n.y);
      maxX = Math.max(maxX, n.x + n.width);
      maxY = Math.max(maxY, n.y + n.height);
    }
    const padMinX = Math.min(0, minX - 40);
    const padMinY = Math.min(0, minY - 40);
    const padMaxX = Math.max(880, maxX + 100);
    const padMaxY = Math.max(560, maxY + 100);
    return {
      minX: padMinX,
      minY: padMinY,
      maxX: padMaxX,
      maxY: padMaxY,
      width: padMaxX - padMinX,
      height: padMaxY - padMinY,
    };
  }, [nodes]);

  const handleFitView = useCallback(() => {
    if (nodes.length === 0) {
      setZoom(1);
      setPan({ x: 24, y: 24 });
      return;
    }
    let minX = Number.POSITIVE_INFINITY;
    let minY = Number.POSITIVE_INFINITY;
    let maxX = Number.NEGATIVE_INFINITY;
    let maxY = Number.NEGATIVE_INFINITY;
    for (const n of nodes) {
      minX = Math.min(minX, n.x);
      minY = Math.min(minY, n.y);
      maxX = Math.max(maxX, n.x + n.width);
      maxY = Math.max(maxY, n.y + n.height);
    }
    const spanW = Math.max(1, maxX - minX + 64);
    const spanH = Math.max(1, maxY - minY + 64);
    const el = viewportRef.current;
    const vw = el?.clientWidth || viewportSize.width;
    const vh = el?.clientHeight || viewportSize.height;
    const nextZoom = clampZoom(Math.min(1.15, vw / spanW, vh / spanH));
    const offsetX = Math.round((vw - (maxX - minX) * nextZoom) / 2 - minX * nextZoom);
    const offsetY = Math.round((vh - (maxY - minY) * nextZoom) / 2 - minY * nextZoom);
    setZoom(nextZoom);
    setPan({ x: offsetX, y: offsetY });
  }, [nodes, viewportSize.height, viewportSize.width]);

  const handleAutoLayout = useCallback(() => {
    setOffsets({});
    setZoom(1);
    setPan({ x: 24, y: 24 });
  }, []);

  const startCardDrag = (nodeId: string, startX: number, startY: number) => {
    dragCleanupRef.current?.();
    const initial = offsets[nodeId] ?? { x: 0, y: 0 };
    const activeZoom = zoom;
    const onMove = (e: MouseEvent) => {
      const dx = (e.clientX - startX) / activeZoom;
      const dy = (e.clientY - startY) / activeZoom;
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

  const handleWheelZoom = (e: React.WheelEvent<HTMLDivElement>) => {
    const el = viewportRef.current;
    if (!el) return;
    e.preventDefault();
    const rect = el.getBoundingClientRect();
    const pointerX = e.clientX - rect.left;
    const pointerY = e.clientY - rect.top;
    const factor = e.deltaY < 0 ? 1.1 : 0.91;
    const nextZoom = clampZoom(zoom * factor);
    if (nextZoom === zoom) return;
    const worldX = (pointerX - pan.x) / zoom;
    const worldY = (pointerY - pan.y) / zoom;
    setZoom(nextZoom);
    setPan({
      x: Math.round(pointerX - worldX * nextZoom),
      y: Math.round(pointerY - worldY * nextZoom),
    });
  };

  const handleExportSvg = () => {
    const isDark =
      typeof document === "undefined" || document.documentElement.classList.contains("dark");
    const { svg } = buildErSvgMarkup({ nodes, edges, density, isDark });
    downloadTextFile(svg, "cairn-er-diagram.svg", "image/svg+xml");
    useToastStore.getState().pushToast(t("er.exportedSvg"), "success", 2200);
  };

  const handleExportPng = () => {
    const isDark =
      typeof document === "undefined" || document.documentElement.classList.contains("dark");
    const { svg, width, height } = buildErSvgMarkup({ nodes, edges, density, isDark });
    if (typeof document === "undefined" || typeof Image === "undefined") {
      return;
    }
    const blob = new Blob([svg], { type: "image/svg+xml;charset=utf-8" });
    const url = URL.createObjectURL(blob);
    const img = new Image();
    img.onload = () => {
      try {
        const scale = 2;
        const canvas = document.createElement("canvas");
        canvas.width = Math.min(8192, width * scale);
        canvas.height = Math.min(8192, height * scale);
        const ctx = canvas.getContext("2d");
        if (!ctx) {
          URL.revokeObjectURL(url);
          return;
        }
        ctx.scale(canvas.width / width, canvas.height / height);
        ctx.drawImage(img, 0, 0, width, height);
        canvas.toBlob((pngBlob) => {
          URL.revokeObjectURL(url);
          // Release up to 8192x8192 RGBA GPU/backing-store memory immediately after encoding
          canvas.width = 0;
          canvas.height = 0;
          if (!pngBlob) return;
          const pngUrl = URL.createObjectURL(pngBlob);
          const anchor = document.createElement("a");
          anchor.href = pngUrl;
          anchor.download = "cairn-er-diagram.png";
          anchor.style.display = "none";
          document.body.appendChild(anchor);
          anchor.click();
          document.body.removeChild(anchor);
          setTimeout(() => URL.revokeObjectURL(pngUrl), 1000);
          useToastStore.getState().pushToast(t("er.exportedPng"), "success", 2200);
        }, "image/png");
      } catch {
        URL.revokeObjectURL(url);
      }
    };
    img.onerror = () => {
      URL.revokeObjectURL(url);
    };
    img.src = url;
  };

  const handleCopyMermaid = () => {
    const mermaid = buildMermaidErDiagram(nodes, edges);
    if (typeof navigator !== "undefined" && navigator.clipboard?.writeText) {
      void navigator.clipboard.writeText(mermaid).catch(() => undefined);
    }
    useToastStore.getState().pushToast(t("er.copiedMermaid"), "info", 2400);
  };

  const selectedNode = selectedNodeId ? nodeMap.get(selectedNodeId) ?? null : null;
  const selectedEdge: ErEdge | null = selectedEdgeId
    ? edges.find((e) => e.id === selectedEdgeId) ?? null
    : null;

  const selectedNodeRelations = useMemo(() => {
    if (!selectedNode) {
      return { outgoing: [] as ErEdge[], incoming: [] as ErEdge[] };
    }
    return {
      outgoing: edges.filter((e) => e.fromId === selectedNode.id),
      incoming: edges.filter((e) => e.toId === selectedNode.id && e.fromId !== selectedNode.id),
    };
  }, [selectedNode, edges]);

  const minimapScale = Math.min(
    (MINIMAP_W - 12) / Math.max(1, contentBounds.width),
    (MINIMAP_H - 12) / Math.max(1, contentBounds.height),
  );

  const panToMinimapPoint = (clientX: number, clientY: number, rect: DOMRect) => {
    const localX = clientX - rect.left - 6;
    const localY = clientY - rect.top - 6;
    const worldX = contentBounds.minX + localX / minimapScale;
    const worldY = contentBounds.minY + localY / minimapScale;
    setPan({
      x: Math.round(viewportSize.width / 2 - worldX * zoom),
      y: Math.round(viewportSize.height / 2 - worldY * zoom),
    });
  };

  const vpWorldX = -pan.x / zoom;
  const vpWorldY = -pan.y / zoom;
  const vpWorldW = viewportSize.width / zoom;
  const vpWorldH = viewportSize.height / zoom;

  const focusTable = (nodeId: string) => {
    setSelectedEdgeId(null);
    setSelectedNodeId(nodeId);
    const target = nodeMap.get(nodeId);
    if (target) {
      setPan({
        x: Math.round(viewportSize.width / 2 - (target.x + target.width / 2) * zoom),
        y: Math.round(viewportSize.height / 2 - (target.y + target.height / 2) * zoom),
      });
    }
  };

  return (
    <div className="flex min-h-0 flex-1 flex-col bg-[var(--bg-canvas)] text-xs text-[var(--text-primary)]">
      {/* Studio Toolbar */}
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--border-subtle)] bg-[var(--bg-elevated)]/65 px-3 py-2">
        <div className="flex flex-wrap items-center gap-2">
          {showTitle ? (
            <h2 className="text-sm font-semibold text-[var(--text-primary)]">
              {t("modal.erDiagram")}
            </h2>
          ) : null}
          <span className="rounded-md bg-[var(--bg-surface)] px-2 py-0.5 font-mono tabular-nums text-[10px] text-[var(--text-secondary)]">
            {nodes.length} tables · {edges.length} relations
          </span>

          <div className="flex w-44 items-center gap-1.5 rounded-lg border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2 py-1 focus-within:border-[var(--accent)]">
            <IconSearch size={12} className="shrink-0 text-[var(--text-muted)]" />
            <input
              type="text"
              aria-label="Filter ER diagram tables"
              value={search}
              onChange={(e) => setSearch(e.target.value)}
              placeholder={t("er.searchPlaceholder")}
              className="min-w-0 flex-1 bg-transparent text-xs text-[var(--text-primary)] placeholder:text-[var(--text-muted)] focus:outline-none"
            />
          </div>

          {baseLayout.schemas.length > 1 ? (
            <select
              aria-label="Filter ER schema"
              value={schemaFilter}
              onChange={(e) => setSchemaFilter(e.target.value)}
              className="rounded-lg border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2 py-1 text-xs text-[var(--text-primary)]"
            >
              <option value="">{t("er.allSchemas")}</option>
              {baseLayout.schemas.map((sName) => (
                <option key={sName} value={sName}>
                  {sName}
                </option>
              ))}
            </select>
          ) : null}

          {/* Display Density Segmented Control */}
          <div
            role="group"
            aria-label="Column display density"
            className="inline-flex rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-0.5 text-[11px]"
          >
            {(
              [
                ["all", t("er.densityAll")],
                ["keys", t("er.densityKeys")],
                ["tables", t("er.densityTables")],
              ] as const
            ).map(([mode, label]) => (
              <button
                key={mode}
                type="button"
                onClick={() => setDensity(mode)}
                className={`rounded-md px-2 py-0.5 transition ${
                  density === mode
                    ? "bg-[var(--accent-soft)] font-medium text-[var(--accent)]"
                    : "text-[var(--text-secondary)] hover:text-[var(--text-primary)]"
                }`}
              >
                {label}
              </button>
            ))}
          </div>

          {/* Layout Toggle + Auto-Layout */}
          <div
            role="group"
            aria-label="ER layout algorithm"
            className="inline-flex rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-0.5 text-[11px]"
          >
            <button
              type="button"
              onClick={() => {
                setLayoutMode("layered");
                setOffsets({});
              }}
              className={`rounded-md px-2 py-0.5 transition ${
                layoutMode === "layered"
                  ? "bg-[var(--accent-soft)] font-medium text-[var(--accent)]"
                  : "text-[var(--text-secondary)] hover:text-[var(--text-primary)]"
              }`}
            >
              {t("er.layoutLayered")}
            </button>
            <button
              type="button"
              onClick={() => {
                setLayoutMode("grid");
                setOffsets({});
              }}
              className={`rounded-md px-2 py-0.5 transition ${
                layoutMode === "grid"
                  ? "bg-[var(--accent-soft)] font-medium text-[var(--accent)]"
                  : "text-[var(--text-secondary)] hover:text-[var(--text-primary)]"
              }`}
            >
              {t("er.layoutGrid")}
            </button>
          </div>
        </div>

        {/* Right Controls: Zoom, Fit, Auto-Layout, Export */}
        <div className="flex flex-wrap items-center gap-1.5">
          <button
            type="button"
            onClick={handleAutoLayout}
            className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 py-1 text-[11px] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
          >
            {t("er.autoLayout")}
          </button>

          <div className="inline-flex items-center rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)]">
            <button
              type="button"
              aria-label="Zoom out"
              onClick={() => setZoom((z) => clampZoom(z - 0.15))}
              className="px-2 py-1 text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
            >
              −
            </button>
            <span className="w-10 text-center font-mono tabular-nums text-[11px] text-[var(--text-secondary)]">
              {Math.round(zoom * 100)}%
            </span>
            <button
              type="button"
              aria-label="Zoom in"
              onClick={() => setZoom((z) => clampZoom(z + 0.15))}
              className="px-2 py-1 text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
            >
              +
            </button>
          </div>

          <button
            type="button"
            onClick={handleFitView}
            className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 py-1 text-[11px] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
          >
            {t("er.fitView")}
          </button>

          <PopoverMenu
            align="right"
            widthClass="w-44"
            trigger={({ toggle }) => (
              <button
                type="button"
                disabled={nodes.length === 0}
                onClick={toggle}
                className="inline-flex items-center gap-1 rounded-lg border border-[var(--accent)]/45 bg-[var(--accent-soft)] px-2.5 py-1 text-[11px] font-medium text-[var(--accent)] hover:opacity-90 disabled:opacity-40"
              >
                <IconDownload size={11} />
                <span>{t("grid.export")}</span>
                <IconChevronDown size={10} />
              </button>
            )}
          >
            {({ close }) => (
              <div className="px-1 text-xs">
                <button
                  type="button"
                  onClick={() => {
                    handleExportSvg();
                    close();
                  }}
                  className="flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-left hover:bg-[var(--bg-hover)]"
                >
                  <IconDownload size={12} className="text-[var(--accent)]" />
                  <span>{t("er.exportSvg")}</span>
                </button>
                <button
                  type="button"
                  onClick={() => {
                    handleExportPng();
                    close();
                  }}
                  className="flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-left hover:bg-[var(--bg-hover)]"
                >
                  <IconDownload size={12} className="text-[var(--text-secondary)]" />
                  <span>{t("er.exportPng")}</span>
                </button>
                <button
                  type="button"
                  onClick={() => {
                    handleCopyMermaid();
                    close();
                  }}
                  className="flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-left hover:bg-[var(--bg-hover)]"
                >
                  <IconCopy size={12} className="text-[var(--text-secondary)]" />
                  <span>{t("er.copyMermaid")}</span>
                </button>
              </div>
            )}
          </PopoverMenu>

          {onClose ? (
            <button
              type="button"
              onClick={onClose}
              className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2.5 py-1 text-[11px] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
            >
              {t("common.close")}
            </button>
          ) : null}
        </div>
      </div>

      {/* Main Split: Interactive Canvas + Compact Relationship Inspector */}
      <div className="flex min-h-0 flex-1 overflow-hidden">
        <div
          ref={viewportRef}
          className="cairn-dot-grid relative min-h-0 flex-1 cursor-grab overflow-hidden active:cursor-grabbing"
          onWheel={handleWheelZoom}
          onMouseDown={(e) => {
            if (e.target === e.currentTarget || e.target === canvasInnerRef.current) {
              startCanvasPan(e.clientX, e.clientY);
            }
          }}
          onClick={(e) => {
            if (e.target === e.currentTarget || e.target === canvasInnerRef.current) {
              setSelectedNodeId(null);
              setSelectedEdgeId(null);
            }
          }}
        >
          {nodes.length === 0 ? (
            <div className="flex h-full items-center justify-center p-8 text-center text-xs text-[var(--text-muted)]">
              {t("er.empty")}
            </div>
          ) : (
            <div
              ref={canvasInnerRef}
              style={{
                width: `${contentBounds.width}px`,
                height: `${contentBounds.height}px`,
                transform: `translate(${pan.x}px, ${pan.y}px) scale(${zoom})`,
                transformOrigin: "0 0",
                position: "relative",
              }}
            >
              {/* Crow's-Foot Relationship SVG Layer (strictly 1 <path> per <g> edge) */}
              <svg
                width={contentBounds.width}
                height={contentBounds.height}
                viewBox={`${contentBounds.minX} ${contentBounds.minY} ${contentBounds.width} ${contentBounds.height}`}
                style={{
                  position: "absolute",
                  left: `${contentBounds.minX}px`,
                  top: `${contentBounds.minY}px`,
                  pointerEvents: "none",
                }}
              >
                <defs>
                  {/* Normal & Highlighted Crow's-Foot End Markers (Parent / Target side) */}
                  <marker
                    id="er-cf-1-end"
                    markerWidth="14"
                    markerHeight="14"
                    refX="12"
                    refY="7"
                    orient="auto"
                  >
                    <path
                      d="M 6 2 L 6 12 M 10 2 L 10 12"
                      fill="none"
                      stroke="var(--text-muted)"
                      strokeWidth="1.5"
                    />
                  </marker>
                  <marker
                    id="er-cf-1-end-hi"
                    markerWidth="14"
                    markerHeight="14"
                    refX="12"
                    refY="7"
                    orient="auto"
                  >
                    <path
                      d="M 6 2 L 6 12 M 10 2 L 10 12"
                      fill="none"
                      stroke="var(--accent)"
                      strokeWidth="1.8"
                    />
                  </marker>
                  <marker
                    id="er-cf-0-1-end"
                    markerWidth="18"
                    markerHeight="14"
                    refX="16"
                    refY="7"
                    orient="auto"
                  >
                    <circle
                      cx="6"
                      cy="7"
                      r="3"
                      fill="var(--bg-canvas)"
                      stroke="var(--text-muted)"
                      strokeWidth="1.5"
                    />
                    <path
                      d="M 13 2 L 13 12"
                      fill="none"
                      stroke="var(--text-muted)"
                      strokeWidth="1.5"
                    />
                  </marker>
                  <marker
                    id="er-cf-0-1-end-hi"
                    markerWidth="18"
                    markerHeight="14"
                    refX="16"
                    refY="7"
                    orient="auto"
                  >
                    <circle
                      cx="6"
                      cy="7"
                      r="3"
                      fill="var(--bg-canvas)"
                      stroke="var(--accent)"
                      strokeWidth="1.8"
                    />
                    <path
                      d="M 13 2 L 13 12"
                      fill="none"
                      stroke="var(--accent)"
                      strokeWidth="1.8"
                    />
                  </marker>

                  {/* Normal & Highlighted Crow's-Foot Start Markers (Child / FK side) */}
                  <marker
                    id="er-cf-1-start"
                    markerWidth="14"
                    markerHeight="14"
                    refX="2"
                    refY="7"
                    orient="auto"
                  >
                    <path
                      d="M 4 2 L 4 12 M 8 2 L 8 12"
                      fill="none"
                      stroke="var(--text-muted)"
                      strokeWidth="1.5"
                    />
                  </marker>
                  <marker
                    id="er-cf-1-start-hi"
                    markerWidth="14"
                    markerHeight="14"
                    refX="2"
                    refY="7"
                    orient="auto"
                  >
                    <path
                      d="M 4 2 L 4 12 M 8 2 L 8 12"
                      fill="none"
                      stroke="var(--accent)"
                      strokeWidth="1.8"
                    />
                  </marker>
                  <marker
                    id="er-cf-0-1-start"
                    markerWidth="18"
                    markerHeight="14"
                    refX="2"
                    refY="7"
                    orient="auto"
                  >
                    <path
                      d="M 5 2 L 5 12"
                      fill="none"
                      stroke="var(--text-muted)"
                      strokeWidth="1.5"
                    />
                    <circle
                      cx="12"
                      cy="7"
                      r="3"
                      fill="var(--bg-canvas)"
                      stroke="var(--text-muted)"
                      strokeWidth="1.5"
                    />
                  </marker>
                  <marker
                    id="er-cf-0-1-start-hi"
                    markerWidth="18"
                    markerHeight="14"
                    refX="2"
                    refY="7"
                    orient="auto"
                  >
                    <path
                      d="M 5 2 L 5 12"
                      fill="none"
                      stroke="var(--accent)"
                      strokeWidth="1.8"
                    />
                    <circle
                      cx="12"
                      cy="7"
                      r="3"
                      fill="var(--bg-canvas)"
                      stroke="var(--accent)"
                      strokeWidth="1.8"
                    />
                  </marker>
                  <marker
                    id="er-cf-0-n-start"
                    markerWidth="20"
                    markerHeight="16"
                    refX="2"
                    refY="8"
                    orient="auto"
                  >
                    <path
                      d="M 2 3 L 10 8 L 2 13 M 2 8 L 10 8"
                      fill="none"
                      stroke="var(--text-muted)"
                      strokeWidth="1.5"
                    />
                    <circle
                      cx="15"
                      cy="8"
                      r="3"
                      fill="var(--bg-canvas)"
                      stroke="var(--text-muted)"
                      strokeWidth="1.5"
                    />
                  </marker>
                  <marker
                    id="er-cf-0-n-start-hi"
                    markerWidth="20"
                    markerHeight="16"
                    refX="2"
                    refY="8"
                    orient="auto"
                  >
                    <path
                      d="M 2 3 L 10 8 L 2 13 M 2 8 L 10 8"
                      fill="none"
                      stroke="var(--accent)"
                      strokeWidth="1.8"
                    />
                    <circle
                      cx="15"
                      cy="8"
                      r="3"
                      fill="var(--bg-canvas)"
                      stroke="var(--accent)"
                      strokeWidth="1.8"
                    />
                  </marker>
                  <marker
                    id="er-cf-1-n-start"
                    markerWidth="18"
                    markerHeight="16"
                    refX="2"
                    refY="8"
                    orient="auto"
                  >
                    <path
                      d="M 2 3 L 10 8 L 2 13 M 2 8 L 10 8 M 13 3 L 13 13"
                      fill="none"
                      stroke="var(--text-muted)"
                      strokeWidth="1.5"
                    />
                  </marker>
                  <marker
                    id="er-cf-1-n-start-hi"
                    markerWidth="18"
                    markerHeight="16"
                    refX="2"
                    refY="8"
                    orient="auto"
                  >
                    <path
                      d="M 2 3 L 10 8 L 2 13 M 2 8 L 10 8 M 13 3 L 13 13"
                      fill="none"
                      stroke="var(--accent)"
                      strokeWidth="1.8"
                    />
                  </marker>
                  <marker
                    id="er-intlv-end"
                    markerWidth="10"
                    markerHeight="10"
                    refX="8"
                    refY="5"
                    orient="auto"
                  >
                    <path d="M 1 1 L 9 5 L 1 9 z" fill="var(--tag-plum)" />
                  </marker>
                  <marker
                    id="er-intlv-start"
                    markerWidth="14"
                    markerHeight="14"
                    refX="2"
                    refY="7"
                    orient="auto"
                  >
                    <path
                      d="M 2 3 L 9 7 L 2 11"
                      fill="none"
                      stroke="var(--tag-plum)"
                      strokeWidth="1.6"
                    />
                  </marker>
                </defs>

                {edges.map((edge) => {
                  const geom = edgeGeometries.get(edge.id);
                  if (!geom) return null;
                  const isHighlighted =
                    hoveredEdgeId === edge.id ||
                    selectedEdgeId === edge.id ||
                    Boolean(focusedEdgeIds?.has(edge.id));
                  const isDimmedByFocus =
                    focusedEdgeIds !== null && !focusedEdgeIds.has(edge.id) && hoveredEdgeId !== edge.id;
                  const isDimmedBySearch =
                    matchingIds !== null &&
                    !matchingIds.has(edge.fromId) &&
                    !matchingIds.has(edge.toId);
                  const dimmed = isDimmedByFocus || isDimmedBySearch;

                  const stroke =
                    edge.kind === "interleave"
                      ? "var(--tag-plum)"
                      : isHighlighted
                        ? "var(--accent)"
                        : "var(--text-muted)";

                  return (
                    <g key={edge.id}>
                      <title>{`${edge.fkName}: ${edge.label} (${edge.toCardinality} : ${edge.fromCardinality})`}</title>
                      <path
                        d={geom.pathD}
                        fill="none"
                        stroke={stroke}
                        strokeWidth={isHighlighted ? 2.25 : 1.6}
                        strokeDasharray={edge.kind === "interleave" ? "6 4" : undefined}
                        markerStart={markerUrlFor(
                          edge.fromCardinality,
                          "start",
                          edge.kind,
                          isHighlighted,
                        )}
                        markerEnd={markerUrlFor(
                          edge.toCardinality,
                          "end",
                          edge.kind,
                          isHighlighted,
                        )}
                        opacity={dimmed ? 0.2 : 0.95}
                        style={{ pointerEvents: "stroke", cursor: "pointer" }}
                        onMouseEnter={() => setHoveredEdgeId(edge.id)}
                        onMouseLeave={() =>
                          setHoveredEdgeId((prev) => (prev === edge.id ? null : prev))
                        }
                        onClick={(e) => {
                          e.stopPropagation();
                          setSelectedNodeId(null);
                          setSelectedEdgeId(edge.id);
                        }}
                      />
                    </g>
                  );
                })}
              </svg>

              {/* Edge Midpoint Relationship Pills (shown on hover or selection) */}
              {edges.map((edge) => {
                const showPill =
                  hoveredEdgeId === edge.id ||
                  selectedEdgeId === edge.id ||
                  Boolean(focusedEdgeIds?.has(edge.id));
                if (!showPill) return null;
                const geom = edgeGeometries.get(edge.id);
                if (!geom) return null;
                return (
                  <button
                    key={`pill-${edge.id}`}
                    type="button"
                    style={{
                      position: "absolute",
                      left: `${geom.midX}px`,
                      top: `${geom.midY}px`,
                      transform: "translate(-50%, -50%)",
                    }}
                    onMouseEnter={() => setHoveredEdgeId(edge.id)}
                    onMouseLeave={() =>
                      setHoveredEdgeId((prev) => (prev === edge.id ? null : prev))
                    }
                    onClick={(e) => {
                      e.stopPropagation();
                      setSelectedNodeId(null);
                      setSelectedEdgeId(edge.id);
                    }}
                    className={`z-10 inline-flex items-center gap-1 rounded-full border px-2 py-0.5 font-mono text-[10px] whitespace-nowrap shadow-xs ${
                      selectedEdgeId === edge.id
                        ? "border-[var(--accent)] bg-[var(--accent-solid)] text-[var(--accent-fg)]"
                        : "border-[var(--accent)]/50 bg-[var(--bg-surface)] text-[var(--text-primary)]"
                    }`}
                  >
                    <span>{edge.label}</span>
                    <span className="opacity-75">
                      ({edge.toCardinality}:{edge.fromCardinality})
                    </span>
                  </button>
                );
              })}

              {/* Draggable Table Cards */}
              {nodes.map((node) => {
                const isSelected = selectedNodeId === node.id;
                const dimmedBySearch = matchingIds !== null && !matchingIds.has(node.id);
                const dimmedByFocus = focusedNodeIds !== null && !focusedNodeIds.has(node.id);
                const dimmed = dimmedBySearch || dimmedByFocus;
                const fkSet = new Set(node.fkColumnNames.map((c) => c.toLowerCase()));

                return (
                  <div
                    key={node.id}
                    data-er-node={node.qualifiedName}
                    style={{
                      position: "absolute",
                      left: `${node.x}px`,
                      top: `${node.y}px`,
                      width: `${node.width}px`,
                      boxShadow: "var(--shadow-popover)",
                    }}
                    onClick={(e) => {
                      e.stopPropagation();
                      setSelectedEdgeId(null);
                      setSelectedNodeId(node.id);
                    }}
                    className={`overflow-hidden rounded-lg border bg-[var(--bg-surface)] font-mono text-[11px] transition-opacity ${
                      isSelected
                        ? "border-[var(--accent)] ring-2 ring-[var(--accent)]/40"
                        : focusedNodeIds?.has(node.id)
                          ? "border-[var(--accent)]/60"
                          : "border-[var(--border-strong)]"
                    } ${dimmed ? "opacity-25" : "opacity-100"}`}
                  >
                    <div
                      style={{ height: `${ER_CARD_HEADER_H}px` }}
                      onMouseDown={(e) => {
                        e.stopPropagation();
                        setSelectedEdgeId(null);
                        setSelectedNodeId(node.id);
                        startCardDrag(node.id, e.clientX, e.clientY);
                      }}
                      className="flex cursor-move items-center justify-between gap-1.5 border-b border-[var(--border-subtle)] bg-[var(--bg-elevated)] px-2.5 font-semibold text-[var(--accent)] select-none"
                    >
                      <span className="flex min-w-0 items-center gap-1.5 truncate">
                        <IconTable size={12} className="shrink-0 opacity-75" />
                        <span className="truncate">{node.qualifiedName}</span>
                      </span>
                      <span className="flex shrink-0 items-center gap-1">
                        {node.table.parent_table ? (
                          <span className="rounded bg-[var(--tag-plum)]/15 px-1 text-[9px] text-[var(--tag-plum)]">
                            INTLV
                          </span>
                        ) : null}
                        {density === "tables" ? (
                          <span className="text-[10px] font-normal tabular-nums text-[var(--text-muted)]">
                            {node.table.columns.length}
                          </span>
                        ) : null}
                      </span>
                    </div>

                    {density !== "tables" ? (
                      <div className="divide-y divide-[var(--border-subtle)]/55 py-0.5">
                        {node.visibleColumns.length === 0 ? (
                          <div className="px-2.5 py-1 text-[10px] italic text-[var(--text-muted)]">
                            No PK/FK columns
                          </div>
                        ) : (
                          node.visibleColumns.map((col) => {
                            const isFk = fkSet.has(col.name.toLowerCase());
                            return (
                              <div
                                key={col.name}
                                style={{ height: `${ER_CARD_ROW_H}px` }}
                                className="flex items-center justify-between gap-2 px-2.5"
                              >
                                <span className="flex min-w-0 items-center gap-1 truncate text-[var(--text-primary)]">
                                  {col.is_primary_key ? (
                                    <span className="inline-flex shrink-0 items-center gap-0.5 rounded bg-[var(--env-staging-soft)] px-1 text-[9px] font-bold text-[var(--env-staging)]">
                                      PK
                                    </span>
                                  ) : null}
                                  {isFk ? (
                                    <span className="shrink-0 rounded bg-[var(--status-info-soft)] px-1 text-[9px] font-bold text-[var(--status-info)]">
                                      FK
                                    </span>
                                  ) : null}
                                  <span className="truncate">{col.name}</span>
                                </span>
                                <span className="shrink-0 text-[10px] text-[var(--text-muted)]">
                                  {col.data_type}
                                </span>
                              </div>
                            );
                          })
                        )}
                        {density === "all" && node.hiddenColumnCount > 0 ? (
                          <div
                            style={{ height: `${ER_CARD_ROW_H}px` }}
                            className="flex items-center px-2.5 text-[10px] italic text-[var(--text-muted)]"
                          >
                            +{node.hiddenColumnCount} more columns…
                          </div>
                        ) : null}
                      </div>
                    ) : null}
                  </div>
                );
              })}
            </div>
          )}

          {/* Subtle Bottom-Left Legend */}
          <div className="pointer-events-none absolute bottom-3 left-3 hidden items-center gap-3 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)]/90 px-2.5 py-1 text-[10px] text-[var(--text-muted)] backdrop-blur-xs sm:flex">
            <span className="inline-flex items-center gap-1.5">
              <span className="inline-block h-0.5 w-3.5 bg-[var(--accent)]" />
              {t("er.legendFk")} (1 / 0..1 / 0..N)
            </span>
            <span className="inline-flex items-center gap-1.5">
              <span className="inline-block h-0.5 w-3.5 border-t-2 border-dashed border-[var(--tag-plum)]" />
              {t("er.legendInterleave")}
            </span>
          </div>

          {/* Interactive Clickable Minimap (bottom-right) */}
          {nodes.length > 0 ? (
            <div
              role="region"
              aria-label="ER diagram minimap"
              style={{ width: `${MINIMAP_W}px`, height: `${MINIMAP_H}px` }}
              onMouseDown={(e) => {
                e.stopPropagation();
                const rect = e.currentTarget.getBoundingClientRect();
                panToMinimapPoint(e.clientX, e.clientY, rect);
                const onMove = (ev: MouseEvent) => {
                  panToMinimapPoint(ev.clientX, ev.clientY, rect);
                };
                const cleanup = () => {
                  window.removeEventListener("mousemove", onMove);
                  window.removeEventListener("mouseup", cleanup);
                  dragCleanupRef.current = null;
                };
                dragCleanupRef.current?.();
                dragCleanupRef.current = cleanup;
                window.addEventListener("mousemove", onMove);
                window.addEventListener("mouseup", cleanup);
              }}
              className="absolute right-3 bottom-3 cursor-crosshair overflow-hidden rounded-lg border border-[var(--border-strong)] bg-[var(--bg-surface)]/92 shadow-sm backdrop-blur-xs"
            >
              <svg width={MINIMAP_W} height={MINIMAP_H} className="block">
                {nodes.map((n) => {
                  const mx = 6 + (n.x - contentBounds.minX) * minimapScale;
                  const my = 6 + (n.y - contentBounds.minY) * minimapScale;
                  const mw = Math.max(4, n.width * minimapScale);
                  const mh = Math.max(3, n.height * minimapScale);
                  const fill =
                    selectedNodeId === n.id
                      ? "var(--accent)"
                      : focusedNodeIds?.has(n.id)
                        ? "var(--status-info)"
                        : "var(--border-strong)";
                  return (
                    <rect
                      key={n.id}
                      x={mx}
                      y={my}
                      width={mw}
                      height={mh}
                      rx="1.5"
                      fill={fill}
                      opacity={focusedNodeIds && !focusedNodeIds.has(n.id) ? 0.35 : 0.9}
                    />
                  );
                })}
                <rect
                  x={6 + (vpWorldX - contentBounds.minX) * minimapScale}
                  y={6 + (vpWorldY - contentBounds.minY) * minimapScale}
                  width={Math.max(10, vpWorldW * minimapScale)}
                  height={Math.max(8, vpWorldH * minimapScale)}
                  fill="var(--accent-soft)"
                  stroke="var(--accent)"
                  strokeWidth="1.2"
                  rx="2"
                />
              </svg>
            </div>
          ) : null}
        </div>

        {/* Compact Side Relationship Inspector */}
        {selectedNode || selectedEdge ? (
          <aside
            aria-label="ER Relationship Inspector"
            className="flex w-72 shrink-0 flex-col border-l border-[var(--border-subtle)] bg-[var(--bg-surface)] text-xs"
          >
            <div className="flex items-center justify-between gap-2 border-b border-[var(--border-subtle)] px-3 py-2">
              <span className="truncate font-mono font-semibold text-[var(--accent)]">
                {selectedNode ? selectedNode.qualifiedName : t("er.relationship")}
              </span>
              <button
                type="button"
                onClick={() => {
                  setSelectedNodeId(null);
                  setSelectedEdgeId(null);
                }}
                title={t("er.clearFocus")}
                aria-label={t("er.clearFocus")}
                className="rounded p-1 text-[var(--text-muted)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
              >
                <IconClose size={12} />
              </button>
            </div>

            <div className="min-h-0 flex-1 space-y-3 overflow-y-auto p-3">
              {selectedNode ? (
                <>
                  <div className="text-[11px] text-[var(--text-muted)]">
                    {selectedNode.namespace || "default"} · {selectedNode.table.columns.length}{" "}
                    columns
                    {selectedNode.table.parent_table
                      ? ` · interleaved in ${selectedNode.table.parent_table}`
                      : ""}
                  </div>

                  {/* Quick Table Actions */}
                  <div className="flex flex-wrap gap-1.5">
                    {onOpenTable ? (
                      <button
                        type="button"
                        onClick={() => {
                          onOpenTable(selectedNode.namespace || null, selectedNode.table.name);
                          onClose?.();
                        }}
                        className="inline-flex items-center gap-1 rounded-lg bg-[var(--accent-solid)] px-2.5 py-1 text-[11px] font-semibold text-[var(--accent-fg)] hover:bg-[var(--accent-solid-hover)]"
                      >
                        <IconTable size={11} />
                        {t("er.openTable")}
                      </button>
                    ) : null}
                    {onPreviewTable ? (
                      <button
                        type="button"
                        onClick={() => {
                          const previewSql = buildSelectLimitSql({
                            engine,
                            tableName: selectedNode.qualifiedName,
                            ...(spannerDialect !== undefined ? { spannerDialect } : {}),
                            limit: 100,
                          });
                          onPreviewTable(selectedNode.qualifiedName, previewSql);
                          onClose?.();
                        }}
                        className={`inline-flex items-center gap-1 rounded-lg px-2.5 py-1 text-[11px] font-medium ${
                          onOpenTable
                            ? "border border-[var(--border-subtle)] bg-[var(--bg-canvas)] text-[var(--text-primary)] hover:bg-[var(--bg-hover)]"
                            : "bg-[var(--accent-solid)] font-semibold text-[var(--accent-fg)] hover:bg-[var(--accent-solid-hover)]"
                        }`}
                      >
                        <IconPlay size={10} />
                        {t("er.previewRows")}
                      </button>
                    ) : null}
                    {onInspectDdl ? (
                      <button
                        type="button"
                        onClick={() => onInspectDdl(selectedNode.namespace, selectedNode.table.name)}
                        className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2.5 py-1 text-[11px] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
                      >
                        {t("er.viewDdl")}
                      </button>
                    ) : null}
                  </div>

                  {/* PK & FK Keys Summary */}
                  <div>
                    <div className="mb-1 text-[10px] font-semibold tracking-wide text-[var(--text-muted)] uppercase">
                      {t("er.densityKeys")}
                    </div>
                    <div className="space-y-1 font-mono text-[11px]">
                      {selectedNode.table.columns
                        .filter(
                          (c) =>
                            c.is_primary_key ||
                            selectedNode.fkColumnNames.some(
                              (fk) => fk.toLowerCase() === c.name.toLowerCase(),
                            ),
                        )
                        .map((c) => (
                          <div
                            key={c.name}
                            className="flex items-center justify-between gap-1 rounded-md border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2 py-1"
                          >
                            <span className="flex min-w-0 items-center gap-1 truncate">
                              {c.is_primary_key ? (
                                <IconKey size={10} className="shrink-0 text-[var(--env-staging)]" />
                              ) : (
                                <IconLink size={10} className="shrink-0 text-[var(--status-info)]" />
                              )}
                              <span className="truncate">{c.name}</span>
                            </span>
                            <span className="shrink-0 text-[10px] text-[var(--text-muted)]">
                              {c.data_type}
                            </span>
                          </div>
                        ))}
                    </div>
                  </div>

                  {/* Outgoing FKs */}
                  <div>
                    <div className="mb-1 text-[10px] font-semibold tracking-wide text-[var(--text-muted)] uppercase">
                      {t("er.outgoing")} ({selectedNodeRelations.outgoing.length})
                    </div>
                    {selectedNodeRelations.outgoing.length === 0 ? (
                      <p className="text-[11px] text-[var(--text-muted)]">{t("er.noRelations")}</p>
                    ) : (
                      <div className="space-y-1">
                        {selectedNodeRelations.outgoing.map((edge) => {
                          const target = nodeMap.get(edge.toId);
                          return (
                            <button
                              key={edge.id}
                              type="button"
                              onClick={() => target && focusTable(target.id)}
                              className="flex w-full flex-col rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2.5 py-1.5 text-left font-mono text-[11px] hover:border-[var(--accent)]"
                            >
                              <div className="flex items-center justify-between gap-1">
                                <span className="truncate font-semibold text-[var(--accent)]">
                                  → {target?.qualifiedName ?? edge.toId}
                                </span>
                                <span className="shrink-0 text-[10px] text-[var(--text-muted)]">
                                  {edge.toCardinality}:{edge.fromCardinality}
                                </span>
                              </div>
                              <span className="truncate text-[10px] text-[var(--text-muted)]">
                                {edge.label}
                              </span>
                            </button>
                          );
                        })}
                      </div>
                    )}
                  </div>

                  {/* Incoming References */}
                  <div>
                    <div className="mb-1 text-[10px] font-semibold tracking-wide text-[var(--text-muted)] uppercase">
                      {t("er.incoming")} ({selectedNodeRelations.incoming.length})
                    </div>
                    {selectedNodeRelations.incoming.length === 0 ? (
                      <p className="text-[11px] text-[var(--text-muted)]">—</p>
                    ) : (
                      <div className="space-y-1">
                        {selectedNodeRelations.incoming.map((edge) => {
                          const source = nodeMap.get(edge.fromId);
                          return (
                            <button
                              key={edge.id}
                              type="button"
                              onClick={() => source && focusTable(source.id)}
                              className="flex w-full flex-col rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2.5 py-1.5 text-left font-mono text-[11px] hover:border-[var(--accent)]"
                            >
                              <div className="flex items-center justify-between gap-1">
                                <span className="truncate font-semibold text-[var(--text-primary)]">
                                  ← {source?.qualifiedName ?? edge.fromId}
                                </span>
                                <span className="shrink-0 text-[10px] text-[var(--text-muted)]">
                                  {edge.toCardinality}:{edge.fromCardinality}
                                </span>
                              </div>
                              <span className="truncate text-[10px] text-[var(--text-muted)]">
                                {edge.label}
                              </span>
                            </button>
                          );
                        })}
                      </div>
                    )}
                  </div>
                </>
              ) : selectedEdge ? (
                <div className="space-y-3">
                  <div className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-2.5 font-mono">
                    <div className="text-[10px] text-[var(--text-muted)]">{selectedEdge.fkName}</div>
                    <div className="mt-1 font-semibold text-[var(--text-primary)]">
                      {selectedEdge.label}
                    </div>
                    <div className="mt-1.5 inline-flex items-center gap-1 rounded bg-[var(--accent-soft)] px-1.5 py-0.5 text-[10px] font-semibold text-[var(--accent)]">
                      {selectedEdge.toCardinality} ↔ {selectedEdge.fromCardinality}
                    </div>
                  </div>

                  <div className="space-y-1.5">
                    {(() => {
                      const fromNode = nodeMap.get(selectedEdge.fromId);
                      const toNode = nodeMap.get(selectedEdge.toId);
                      return (
                        <>
                          {fromNode ? (
                            <button
                              type="button"
                              onClick={() => focusTable(fromNode.id)}
                              className="flex w-full items-center justify-between rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2.5 py-1.5 font-mono text-[11px] hover:border-[var(--accent)]"
                            >
                              <span className="truncate">{fromNode.qualifiedName}</span>
                              <span className="text-[10px] text-[var(--text-muted)]">
                                FK ({selectedEdge.fromCardinality})
                              </span>
                            </button>
                          ) : null}
                          {toNode ? (
                            <button
                              type="button"
                              onClick={() => focusTable(toNode.id)}
                              className="flex w-full items-center justify-between rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2.5 py-1.5 font-mono text-[11px] hover:border-[var(--accent)]"
                            >
                              <span className="truncate">{toNode.qualifiedName}</span>
                              <span className="text-[10px] text-[var(--text-muted)]">
                                PK ({selectedEdge.toCardinality})
                              </span>
                            </button>
                          ) : null}
                        </>
                      );
                    })()}
                  </div>
                </div>
              ) : null}
            </div>
          </aside>
        ) : null}
      </div>
    </div>
  );
}
