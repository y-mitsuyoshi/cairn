import { useEffect, useMemo, useRef, useState } from "react";

import {
  type ChartPoint,
  formatAggregateNumber,
  inferDefaultChartAxes,
  prepareChartSeries,
} from "../../utils/gridAnalytics";
import { IconDownload } from "../ui/Icons";

export type ChartMode = "bar" | "line" | "pie";

export interface ResultChartColumn {
  name: string;
  typeLabel?: string | undefined;
}

export interface ResultChartViewProps {
  columns: ReadonlyArray<string | ResultChartColumn>;
  rows: readonly (readonly unknown[])[];
  title?: string | undefined;
  initialMode?: ChartMode | undefined;
  onExportSvg?: ((svgMarkup: string, filename: string) => void) | undefined;
}

const PIE_PALETTE_VARS = [
  "var(--accent, #0b7a58)",
  "var(--tag-ocean, #2f6f8f)",
  "var(--tag-sage, #2f7d57)",
  "var(--tag-ochre, #b7791f)",
  "var(--tag-plum, #7d4b6e)",
  "var(--tag-teal, #2a7a76)",
  "var(--tag-crimson, #c53b3b)",
  "var(--tag-stone, #665f56)",
] as const;

const MAX_POINT_OPTIONS = [15, 30, 60, 120] as const;

const CHART_W = 720;
const CHART_H = 340;
const PAD_LEFT = 68;
const PAD_RIGHT = 24;
const PAD_TOP = 24;
const PAD_BOTTOM = 58;

function formatCompactTick(val: number): string {
  const abs = Math.abs(val);
  if (abs >= 1_000_000_000) return `${(val / 1_000_000_000).toFixed(1)}B`;
  if (abs >= 1_000_000) return `${(val / 1_000_000).toFixed(1)}M`;
  if (abs >= 10_000) return `${(val / 1_000).toFixed(1)}k`;
  if (Number.isInteger(val)) return String(val);
  return Number(val.toFixed(2)).toString();
}

function resolveExportSvgMarkup(svgEl: SVGSVGElement): string {
  const clone = svgEl.cloneNode(true) as SVGSVGElement;
  clone.setAttribute("xmlns", "http://www.w3.org/2000/svg");

  // Strip any interactive/script elements or event attributes for 100% CSP-safe export
  const forbidden = clone.querySelectorAll("script, foreignObject, iframe, object, embed");
  forbidden.forEach((node) => node.remove());

  const computedRoot =
    typeof window !== "undefined" && typeof document !== "undefined"
      ? window.getComputedStyle(document.documentElement)
      : null;

  const resolveVarString = (raw: string): string =>
    raw.replace(/var\((--[a-zA-Z0-9_-]+)(?:,\s*([^)]+))?\)/g, (_m, varName: string, fallback?: string) => {
      const resolved = computedRoot?.getPropertyValue(varName).trim();
      if (resolved) return resolved;
      if (fallback) return fallback.trim();
      return "#665f56";
    });

  const walk = (el: Element) => {
    for (const attr of Array.from(el.attributes)) {
      if (attr.name.toLowerCase().startsWith("on")) {
        el.removeAttribute(attr.name);
        continue;
      }
      if (attr.value.includes("var(--")) {
        el.setAttribute(attr.name, resolveVarString(attr.value));
      }
    }
    for (const child of Array.from(el.children)) {
      walk(child);
    }
  };
  walk(clone);

  const serializer = new XMLSerializer();
  return `<?xml version="1.0" encoding="UTF-8"?>\n${serializer.serializeToString(clone)}`;
}

function triggerSvgBlobDownload(svgMarkup: string, filename: string): void {
  if (typeof window === "undefined" || typeof document === "undefined") return;
  const blob = new Blob([svgMarkup], { type: "image/svg+xml;charset=utf-8" });
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = filename;
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => {
    URL.revokeObjectURL(url);
  }, 1000);
}

interface HoverState {
  point: ChartPoint;
  index: number;
  pct: number | null;
}

function computePieSlices(points: readonly ChartPoint[]) {
  const positivePoints = points.filter((p) => p.value > 0);
  const total = positivePoints.reduce((acc, p) => acc + p.value, 0);
  if (total <= 0) {
    return { slices: [], total: 0, skippedNonPositive: points.length };
  }

  let angle = -Math.PI / 2;
  const slices = positivePoints.map((point, idx) => {
    const fraction = point.value / total;
    const sweep = fraction * Math.PI * 2;
    const startAngle = angle;
    const endAngle = angle + sweep;
    angle = endAngle;
    return {
      point,
      index: idx,
      fraction,
      pct: fraction * 100,
      startAngle,
      endAngle,
      color: PIE_PALETTE_VARS[idx % PIE_PALETTE_VARS.length] ?? PIE_PALETTE_VARS[0],
    };
  });

  return {
    slices,
    total,
    skippedNonPositive: points.length - positivePoints.length,
  };
}

function describeArcPath(
  cx: number,
  cy: number,
  rOuter: number,
  rInner: number,
  startAngle: number,
  endAngle: number,
): string {
  const x1 = cx + rOuter * Math.cos(startAngle);
  const y1 = cy + rOuter * Math.sin(startAngle);
  const x2 = cx + rOuter * Math.cos(endAngle);
  const y2 = cy + rOuter * Math.sin(endAngle);
  const x3 = cx + rInner * Math.cos(endAngle);
  const y3 = cy + rInner * Math.sin(endAngle);
  const x4 = cx + rInner * Math.cos(startAngle);
  const y4 = cy + rInner * Math.sin(startAngle);
  const largeArc = endAngle - startAngle > Math.PI ? 1 : 0;

  return [
    `M ${x1.toFixed(2)} ${y1.toFixed(2)}`,
    `A ${rOuter} ${rOuter} 0 ${largeArc} 1 ${x2.toFixed(2)} ${y2.toFixed(2)}`,
    `L ${x3.toFixed(2)} ${y3.toFixed(2)}`,
    `A ${rInner} ${rInner} 0 ${largeArc} 0 ${x4.toFixed(2)} ${y4.toFixed(2)}`,
    "Z",
  ].join(" ");
}

export function ResultChartView({
  columns,
  rows,
  title,
  initialMode = "bar",
  onExportSvg,
}: ResultChartViewProps) {
  const svgRef = useRef<SVGSVGElement | null>(null);
  const columnNames = useMemo(
    () => columns.map((c) => (typeof c === "string" ? c : c.name)),
    [columns],
  );
  const colSignature = useMemo(() => columnNames.join("|"), [columnNames]);

  const inferred = useMemo(
    () => inferDefaultChartAxes(columnNames, rows),
    [columnNames, rows],
  );

  const [mode, setMode] = useState<ChartMode>(initialMode);
  const [xColIdx, setXColIdx] = useState<number>(inferred.xColIndex);
  const [yColIdx, setYColIdx] = useState<number | null>(inferred.yColIndex);
  const [maxPoints, setMaxPoints] = useState<number>(60);
  const [hovered, setHovered] = useState<HoverState | null>(null);

  useEffect(() => {
    setXColIdx(inferred.xColIndex);
    setYColIdx(inferred.yColIndex);
    setHovered(null);
  }, [colSignature, inferred.xColIndex, inferred.yColIndex]);

  const effectiveYColIdx =
    yColIdx !== null && yColIdx >= 0 && yColIdx < columnNames.length
      ? yColIdx
      : inferred.yColIndex;

  const series = useMemo(() => {
    if (effectiveYColIdx === null) return null;
    return prepareChartSeries(columnNames, rows, xColIdx, effectiveYColIdx, maxPoints);
  }, [columnNames, rows, xColIdx, effectiveYColIdx, maxPoints]);

  const handleExport = () => {
    const svgEl = svgRef.current;
    if (!svgEl) return;
    const safeName = (title?.trim() || series?.yColumn || "cairn-chart")
      .replace(/[^a-zA-Z0-9_-]+/g, "-")
      .replace(/^-+|-+$/g, "")
      .toLowerCase();
    const filename = `${safeName || "cairn-chart"}-${mode}.svg`;
    const markup = resolveExportSvgMarkup(svgEl);
    if (onExportSvg) {
      onExportSvg(markup, filename);
      return;
    }
    triggerSvgBlobDownload(markup, filename);
  };

  const hasNumericColumns = inferred.numericColIndices.length > 0;
  const points = series?.points ?? [];
  const pieData = useMemo(
    () => (mode === "pie" ? computePieSlices(points) : null),
    [mode, points],
  );

  // Y scale for Bar & Line charts
  const plotW = CHART_W - PAD_LEFT - PAD_RIGHT;
  const plotH = CHART_H - PAD_TOP - PAD_BOTTOM;

  const yDomain = useMemo(() => {
    if (!series || series.points.length === 0) {
      return { min: 0, max: 1, ticks: [0, 0.5, 1] };
    }
    let lo = Math.min(0, series.minValue);
    let hi = Math.max(0, series.maxValue);
    if (lo === hi) {
      hi = lo === 0 ? 1 : lo + Math.abs(lo) * 0.2;
    } else {
      const span = hi - lo;
      hi += span * 0.08;
      if (lo < 0) lo -= span * 0.08;
    }
    const tickCount = 5;
    const ticks: number[] = [];
    for (let i = 0; i < tickCount; i += 1) {
      ticks.push(lo + ((hi - lo) * i) / (tickCount - 1));
    }
    return { min: lo, max: hi, ticks };
  }, [series]);

  const valueToY = (v: number): number => {
    const span = yDomain.max - yDomain.min || 1;
    return PAD_TOP + plotH - ((v - yDomain.min) / span) * plotH;
  };
  const zeroY = valueToY(0);

  return (
    <div
      data-testid="result-chart-view"
      className="flex min-h-0 flex-1 flex-col bg-[var(--bg-surface)] text-xs text-[var(--text-primary)]"
    >
      {/* Calm Chart Controls Toolbar */}
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--border-subtle)] bg-[var(--bg-elevated)]/40 px-3 py-1.5">
        <div className="flex flex-wrap items-center gap-2">
          {/* Segmented Mode Selector: Bar | Line | Pie */}
          <div
            role="group"
            aria-label="Chart type"
            className="inline-flex rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-0.5 text-[11px]"
          >
            {(
              [
                ["bar", "Bar"],
                ["line", "Line"],
                ["pie", "Pie"],
              ] as const
            ).map(([m, label]) => (
              <button
                key={m}
                type="button"
                data-testid={`chart-mode-${m}`}
                aria-pressed={mode === m}
                onClick={() => {
                  setMode(m);
                  setHovered(null);
                }}
                className={`rounded-md px-2.5 py-0.5 font-medium transition ${
                  mode === m
                    ? "bg-[var(--accent-soft)] text-[var(--accent)]"
                    : "text-[var(--text-secondary)] hover:text-[var(--text-primary)]"
                }`}
              >
                {label}
              </button>
            ))}
          </div>

          {columnNames.length > 0 && (
            <>
              <label className="inline-flex items-center gap-1 text-[11px] text-[var(--text-secondary)]">
                <span>X</span>
                <select
                  aria-label="Chart X axis"
                  value={xColIdx}
                  onChange={(e) => {
                    setXColIdx(Number(e.target.value));
                    setHovered(null);
                  }}
                  className="max-w-[140px] rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-1.5 py-0.5 font-mono text-[11px] text-[var(--text-primary)] focus:border-[var(--accent)] focus:outline-none"
                >
                  {columnNames.map((name, idx) => (
                    <option key={`${name}-${idx}`} value={idx}>
                      {name}
                    </option>
                  ))}
                </select>
              </label>

              <label className="inline-flex items-center gap-1 text-[11px] text-[var(--text-secondary)]">
                <span>Y</span>
                <select
                  aria-label="Chart Y axis"
                  value={effectiveYColIdx ?? ""}
                  disabled={!hasNumericColumns}
                  onChange={(e) => {
                    const next = Number(e.target.value);
                    setYColIdx(Number.isFinite(next) ? next : null);
                    setHovered(null);
                  }}
                  className="max-w-[140px] rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-1.5 py-0.5 font-mono text-[11px] text-[var(--text-primary)] focus:border-[var(--accent)] focus:outline-none disabled:opacity-50"
                >
                  {inferred.numericColIndices.length === 0 ? (
                    <option value="">No numeric column</option>
                  ) : (
                    columnNames.map((name, idx) => (
                      <option key={`${name}-${idx}`} value={idx}>
                        {name}
                        {inferred.numericColIndices.includes(idx) ? "" : " (text)"}
                      </option>
                    ))
                  )}
                </select>
              </label>

              <label className="inline-flex items-center gap-1 text-[11px] text-[var(--text-secondary)]">
                <span>Points</span>
                <select
                  aria-label="Chart max points"
                  value={maxPoints}
                  onChange={(e) => setMaxPoints(Number(e.target.value))}
                  className="rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-1.5 py-0.5 font-mono text-[11px] tabular-nums text-[var(--text-primary)] focus:border-[var(--accent)] focus:outline-none"
                >
                  {MAX_POINT_OPTIONS.map((opt) => (
                    <option key={opt} value={opt}>
                      {opt}
                    </option>
                  ))}
                </select>
              </label>
            </>
          )}
        </div>

        <div className="flex items-center gap-2">
          {series?.truncated ? (
            <span className="text-[10px] text-[var(--text-muted)]">
              Showing first {points.length} of {series.totalInputRows.toLocaleString()} rows
            </span>
          ) : null}
          <button
            type="button"
            data-testid="chart-export-svg"
            disabled={points.length === 0}
            onClick={handleExport}
            className="inline-flex items-center gap-1 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 py-0.5 text-[11px] font-medium text-[var(--text-primary)] transition hover:bg-[var(--bg-hover)] disabled:opacity-40"
          >
            <IconDownload size={11} />
            <span>Export SVG</span>
          </button>
        </div>
      </div>

      {/* Chart Canvas Area */}
      {!hasNumericColumns || !series || points.length === 0 ? (
        <div
          data-testid="chart-empty-state"
          className="flex flex-1 flex-col items-center justify-center gap-1.5 p-8 text-center"
        >
          <p className="text-xs font-medium text-[var(--text-primary)]">
            No numeric data available to chart
          </p>
          <p className="max-w-sm text-[11px] text-[var(--text-muted)]">
            {rows.length === 0
              ? "Run a query that returns rows with at least one numeric column."
              : "Select a column containing numeric values on the Y axis to visualize this result set."}
          </p>
        </div>
      ) : (
        <div className="relative flex min-h-0 flex-1 flex-col items-center justify-center overflow-auto p-4">
          {/* Clean Hover Tooltip Pill */}
          {hovered ? (
            <div
              data-testid="chart-tooltip"
              role="status"
              className="pointer-events-none absolute top-3 right-4 z-10 rounded-lg border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2.5 py-1.5 font-mono text-[11px] shadow-md"
            >
              <div className="max-w-[240px] truncate font-sans font-semibold text-[var(--text-primary)]">
                {hovered.point.rawLabel}
              </div>
              <div className="flex items-center gap-2 tabular-nums text-[var(--accent)]">
                <span>
                  {series.yColumn}: {formatAggregateNumber(hovered.point.value)}
                </span>
                {hovered.pct !== null ? (
                  <span className="text-[var(--text-muted)]">
                    ({hovered.pct.toFixed(1)}%)
                  </span>
                ) : null}
              </div>
            </div>
          ) : null}

          {/* Accessible Screen-Reader Summary of Chart Series */}
          <div className="sr-only" data-testid="chart-a11y-summary" role="region" aria-label="Chart data summary">
            <p>
              {`${mode} chart of ${series.yColumn} by ${series.xColumn}, showing ${points.length} data points. Min ${formatAggregateNumber(series.minValue)}, max ${formatAggregateNumber(series.maxValue)}, total ${formatAggregateNumber(series.sumValue)}.`}
            </p>
            <ul>
              {points.slice(0, 20).map((pt, idx) => (
                <li key={idx}>
                  {pt.rawLabel}: {formatAggregateNumber(pt.value)}
                </li>
              ))}
            </ul>
          </div>

          {mode === "pie" ? (
            pieData && pieData.slices.length > 0 ? (
              <div className="flex w-full max-w-4xl flex-col items-center justify-center gap-4 md:flex-row">
                <svg
                  ref={svgRef}
                  role="img"
                  aria-label={`${series.yColumn} by ${series.xColumn} pie chart`}
                  viewBox="0 0 360 320"
                  className="h-[300px] w-full max-w-[360px] shrink-0 select-none"
                >
                  <title>{`${series.yColumn} by ${series.xColumn} pie chart`}</title>
                  <desc>{`${pieData.slices.length} slices totaling ${formatAggregateNumber(pieData.total)}`}</desc>
                  <rect width="360" height="320" fill="var(--bg-surface, #ffffff)" rx="8" />
                  {pieData.slices.length === 1 ? (
                    (() => {
                      const only = pieData.slices[0]!;
                      return (
                        <g
                          tabIndex={0}
                          role="button"
                          aria-label={`${only.point.rawLabel}: ${formatAggregateNumber(only.point.value)} (100%)`}
                          onMouseEnter={() =>
                            setHovered({ point: only.point, index: 0, pct: 100 })
                          }
                          onMouseLeave={() => setHovered(null)}
                          onFocus={() =>
                            setHovered({ point: only.point, index: 0, pct: 100 })
                          }
                          onBlur={() => setHovered(null)}
                          onKeyDown={(e) => {
                            if (e.key === "Escape") setHovered(null);
                          }}
                          className="cursor-pointer outline-none"
                        >
                          <circle cx="180" cy="160" r="118" fill={only.color} />
                          <circle cx="180" cy="160" r="56" fill="var(--bg-surface, #ffffff)" />
                        </g>
                      );
                    })()
                  ) : (
                    pieData.slices.map((slice) => {
                      const isActive = hovered?.index === slice.index;
                      const d = describeArcPath(
                        180,
                        160,
                        isActive ? 124 : 118,
                        56,
                        slice.startAngle,
                        slice.endAngle,
                      );
                      return (
                        <path
                          key={slice.index}
                          tabIndex={0}
                          role="button"
                          aria-label={`${slice.point.rawLabel}: ${formatAggregateNumber(slice.point.value)} (${slice.pct.toFixed(1)}%)`}
                          d={d}
                          fill={slice.color}
                          stroke="var(--bg-surface, #ffffff)"
                          strokeWidth="1.5"
                          className="cursor-pointer outline-none transition-opacity"
                          opacity={hovered && !isActive ? 0.65 : 1}
                          onMouseEnter={() =>
                            setHovered({
                              point: slice.point,
                              index: slice.index,
                              pct: slice.pct,
                            })
                          }
                          onMouseLeave={() => setHovered(null)}
                          onFocus={() =>
                            setHovered({
                              point: slice.point,
                              index: slice.index,
                              pct: slice.pct,
                            })
                          }
                          onBlur={() => setHovered(null)}
                          onKeyDown={(e) => {
                            if (e.key === "Escape") setHovered(null);
                          }}
                        />
                      );
                    })
                  )}
                  <text
                    x="180"
                    y="156"
                    textAnchor="middle"
                    fill="var(--text-muted, #7d756a)"
                    fontSize="10"
                  >
                    Total
                  </text>
                  <text
                    x="180"
                    y="174"
                    textAnchor="middle"
                    fill="var(--text-primary, #111820)"
                    fontSize="13"
                    fontWeight="600"
                  >
                    {formatCompactTick(pieData.total)}
                  </text>
                </svg>

                {/* Legend */}
                <div className="max-h-[280px] w-full max-w-xs space-y-1 overflow-y-auto pr-1 text-[11px]">
                  {pieData.skippedNonPositive > 0 ? (
                    <div className="mb-1.5 rounded border border-[var(--border-subtle)] bg-[var(--bg-elevated)]/60 px-2 py-1 text-[10px] text-[var(--text-muted)]">
                      {pieData.skippedNonPositive} zero/negative value(s) omitted from Pie view.
                    </div>
                  ) : null}
                  {pieData.slices.map((slice) => (
                    <div
                      key={slice.index}
                      onMouseEnter={() =>
                        setHovered({
                          point: slice.point,
                          index: slice.index,
                          pct: slice.pct,
                        })
                      }
                      onMouseLeave={() => setHovered(null)}
                      className={`flex cursor-pointer items-center justify-between gap-2 rounded-md px-2 py-1 transition ${
                        hovered?.index === slice.index
                          ? "bg-[var(--bg-hover)]"
                          : "hover:bg-[var(--bg-elevated)]/60"
                      }`}
                    >
                      <div className="flex min-w-0 items-center gap-2">
                        <span
                          className="h-2.5 w-2.5 shrink-0 rounded-sm"
                          style={{ backgroundColor: slice.color }}
                        />
                        <span className="truncate text-[var(--text-primary)]" title={slice.point.rawLabel}>
                          {slice.point.label}
                        </span>
                      </div>
                      <span className="shrink-0 font-mono text-[10px] tabular-nums text-[var(--text-secondary)]">
                        {formatAggregateNumber(slice.point.value)} · {slice.pct.toFixed(1)}%
                      </span>
                    </div>
                  ))}
                </div>
              </div>
            ) : (
              <div
                data-testid="chart-empty-state"
                className="text-center text-xs text-[var(--text-muted)]"
              >
                Pie chart requires positive values. Switch to Bar or Line to inspect zero/negative values.
              </div>
            )
          ) : (
            <svg
              ref={svgRef}
              role="img"
              aria-label={`${series.yColumn} by ${series.xColumn} ${mode} chart`}
              viewBox={`0 0 ${CHART_W} ${CHART_H}`}
              className="h-full max-h-[380px] w-full max-w-[820px] select-none"
            >
              <title>{`${series.yColumn} by ${series.xColumn} ${mode} chart`}</title>
              <desc>{`${points.length} data points ranging from ${formatAggregateNumber(series.minValue)} to ${formatAggregateNumber(series.maxValue)}`}</desc>
              <rect width={CHART_W} height={CHART_H} fill="var(--bg-surface, #ffffff)" rx="8" />

              {/* Horizontal Gridlines + Y-axis labels */}
              {yDomain.ticks.map((tickVal, idx) => {
                const y = valueToY(tickVal);
                return (
                  <g key={idx}>
                    <line
                      x1={PAD_LEFT}
                      y1={y}
                      x2={CHART_W - PAD_RIGHT}
                      y2={y}
                      stroke="var(--border-subtle, #e4dfd4)"
                      strokeWidth="1"
                      strokeDasharray={tickVal === 0 ? undefined : "3 3"}
                    />
                    <text
                      x={PAD_LEFT - 8}
                      y={y + 3.5}
                      textAnchor="end"
                      fill="var(--text-muted, #7d756a)"
                      fontSize="10"
                      fontFamily="ui-monospace, monospace"
                    >
                      {formatCompactTick(tickVal)}
                    </text>
                  </g>
                );
              })}

              {/* Axes */}
              <line
                x1={PAD_LEFT}
                y1={PAD_TOP}
                x2={PAD_LEFT}
                y2={PAD_TOP + plotH}
                stroke="var(--border-strong, #cfc7b8)"
                strokeWidth="1"
              />
              <line
                x1={PAD_LEFT}
                y1={zeroY}
                x2={CHART_W - PAD_RIGHT}
                y2={zeroY}
                stroke="var(--border-strong, #cfc7b8)"
                strokeWidth="1"
              />

              {mode === "bar" ? (
                (() => {
                  const slotW = plotW / Math.max(1, points.length);
                  const barW = Math.max(4, Math.min(44, slotW * 0.68));
                  const labelStep = Math.max(1, Math.ceil(points.length / 10));

                  return points.map((pt, idx) => {
                    const cx = PAD_LEFT + slotW * idx + slotW / 2;
                    const x = cx - barW / 2;
                    const yVal = valueToY(pt.value);
                    const yTop = Math.min(yVal, zeroY);
                    const h = Math.max(2, Math.abs(zeroY - yVal));
                    const isActive = hovered?.index === idx;
                    const pct =
                      series.sumValue > 0 && pt.value >= 0
                        ? (pt.value / series.sumValue) * 100
                        : null;

                    return (
                      <g
                        key={idx}
                        tabIndex={0}
                        role="button"
                        aria-label={`${pt.rawLabel}: ${formatAggregateNumber(pt.value)}`}
                        className="cursor-pointer outline-none"
                        onMouseEnter={() => setHovered({ point: pt, index: idx, pct })}
                        onMouseLeave={() => setHovered(null)}
                        onFocus={() => setHovered({ point: pt, index: idx, pct })}
                        onBlur={() => setHovered(null)}
                        onKeyDown={(e) => {
                          if (e.key === "Escape") setHovered(null);
                        }}
                      >
                        <rect
                          x={x}
                          y={yTop}
                          width={barW}
                          height={h}
                          rx="3"
                          fill="var(--accent, #0b7a58)"
                          opacity={hovered && !isActive ? 0.55 : isActive ? 1 : 0.88}
                        />
                        {idx % labelStep === 0 ? (
                          <text
                            x={cx}
                            y={PAD_TOP + plotH + 16}
                            textAnchor="middle"
                            fill="var(--text-secondary, #665f56)"
                            fontSize="10"
                          >
                            {pt.label.length > 12 ? `${pt.label.slice(0, 11)}…` : pt.label}
                          </text>
                        ) : null}
                      </g>
                    );
                  });
                })()
              ) : (
                (() => {
                  const stepX =
                    points.length > 1 ? plotW / (points.length - 1) : 0;
                  const coords = points.map((pt, idx) => ({
                    pt,
                    idx,
                    x: points.length === 1 ? PAD_LEFT + plotW / 2 : PAD_LEFT + idx * stepX,
                    y: valueToY(pt.value),
                  }));
                  const polylinePts = coords
                    .map((c) => `${c.x.toFixed(1)},${c.y.toFixed(1)}`)
                    .join(" ");
                  const first = coords[0];
                  const last = coords[coords.length - 1];
                  const areaPath =
                    first && last
                      ? `M ${first.x.toFixed(1)} ${zeroY.toFixed(1)} ` +
                        coords.map((c) => `L ${c.x.toFixed(1)} ${c.y.toFixed(1)}`).join(" ") +
                        ` L ${last.x.toFixed(1)} ${zeroY.toFixed(1)} Z`
                      : "";
                  const labelStep = Math.max(1, Math.ceil(points.length / 10));

                  return (
                    <>
                      {coords.length > 1 ? (
                        <path
                          d={areaPath}
                          fill="var(--accent, #0b7a58)"
                          fillOpacity="0.14"
                        />
                      ) : null}
                      {coords.length > 1 ? (
                        <polyline
                          fill="none"
                          stroke="var(--accent, #0b7a58)"
                          strokeWidth="2.2"
                          strokeLinejoin="round"
                          strokeLinecap="round"
                          points={polylinePts}
                        />
                      ) : null}
                      {coords.map((c) => {
                        const isActive = hovered?.index === c.idx;
                        const pct =
                          series.sumValue > 0 && c.pt.value >= 0
                            ? (c.pt.value / series.sumValue) * 100
                            : null;
                        return (
                          <g
                            key={c.idx}
                            tabIndex={0}
                            role="button"
                            aria-label={`${c.pt.rawLabel}: ${formatAggregateNumber(c.pt.value)}`}
                            className="cursor-pointer outline-none"
                            onMouseEnter={() =>
                              setHovered({ point: c.pt, index: c.idx, pct })
                            }
                            onMouseLeave={() => setHovered(null)}
                            onFocus={() =>
                              setHovered({ point: c.pt, index: c.idx, pct })
                            }
                            onBlur={() => setHovered(null)}
                            onKeyDown={(e) => {
                              if (e.key === "Escape") setHovered(null);
                            }}
                          >
                            <circle
                              cx={c.x}
                              cy={c.y}
                              r={isActive ? 6 : 3.5}
                              fill="var(--accent, #0b7a58)"
                              stroke="var(--bg-surface, #ffffff)"
                              strokeWidth="1.5"
                            />
                            {c.idx % labelStep === 0 ? (
                              <text
                                x={c.x}
                                y={PAD_TOP + plotH + 16}
                                textAnchor="middle"
                                fill="var(--text-secondary, #665f56)"
                                fontSize="10"
                              >
                                {c.pt.label.length > 12
                                  ? `${c.pt.label.slice(0, 11)}…`
                                  : c.pt.label}
                              </text>
                            ) : null}
                          </g>
                        );
                      })}
                    </>
                  );
                })()
              )}

              {/* Axis captions */}
              <text
                x={PAD_LEFT + plotW / 2}
                y={CHART_H - 10}
                textAnchor="middle"
                fill="var(--text-muted, #7d756a)"
                fontSize="11"
                fontWeight="500"
              >
                {series.xColumn}
              </text>
            </svg>
          )}
        </div>
      )}
    </div>
  );
}
