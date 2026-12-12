import { useEffect, useRef, useState } from "react";

import type { ExplainPlanNode, ExplainPlanResult } from "../../ipc/tauriClient";

export interface ExplainPlanModalProps {
  open: boolean;
  plan: ExplainPlanResult | null;
  onClose: () => void;
}

function isSeqScanNode(nodeType: string): boolean {
  const lower = nodeType.toLowerCase();
  return (
    lower.includes("seq scan") ||
    lower.includes("full table scan") ||
    lower.includes("scan table") ||
    lower === "all"
  );
}

function isTempOrSortNode(nodeType: string): boolean {
  const lower = nodeType.toLowerCase();
  return (
    lower.includes("filesort") ||
    lower.includes("temporary") ||
    lower.includes("temp b-tree")
  );
}

function PlanTreeNode({
  node,
  rootTotalCost,
  depth,
}: {
  node: ExplainPlanNode;
  rootTotalCost: number;
  depth: number;
}) {
  const [expanded, setExpanded] = useState(true);
  const hasChildren = node.children.length > 0;
  const seqScan = isSeqScanNode(node.nodeType);
  const tempOrSort = isTempOrSortNode(node.nodeType);

  const costPct =
    rootTotalCost > 0 && node.totalCost !== null && node.totalCost !== undefined
      ? Math.min(100, Math.max(2, Math.round((node.totalCost / rootTotalCost) * 100)))
      : null;

  const rowDrift =
    node.planRows !== null &&
    node.planRows !== undefined &&
    node.actualRows !== null &&
    node.actualRows !== undefined &&
    Math.max(node.planRows, 1) > 0 &&
    (node.actualRows / Math.max(node.planRows, 1) >= 5 ||
      node.planRows / Math.max(node.actualRows, 1) >= 5);

  return (
    <div style={{ marginLeft: depth > 0 ? "18px" : "0px" }} className="mt-2">
      <div
        className={`rounded-md border p-2.5 text-xs ${
          seqScan
            ? "border-red-500/50 bg-red-50/70 dark:bg-red-950/25"
            : tempOrSort
              ? "border-amber-500/50 bg-amber-50/70 dark:bg-amber-950/25"
              : "border-slate-200 bg-slate-50 dark:border-slate-800 dark:bg-slate-950/70"
        }`}
      >
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex flex-wrap items-center gap-1.5 font-mono">
            {hasChildren ? (
              <button
                type="button"
                aria-label={expanded ? "Collapse plan node" : "Expand plan node"}
                onClick={() => setExpanded((prev) => !prev)}
                className="rounded px-1 text-[10px] text-slate-600 hover:bg-slate-200 dark:text-slate-400 dark:hover:bg-slate-800"
              >
                {expanded ? "▾" : "▸"}
              </button>
            ) : (
              <span className="px-1 text-[10px] text-slate-400">•</span>
            )}
            <span className="font-semibold text-slate-900 dark:text-slate-100">
              {node.nodeType}
            </span>
            {node.relation ? (
              <span className="rounded bg-emerald-500/15 px-1.5 py-0.5 text-[10px] text-emerald-800 dark:text-emerald-300">
                on {node.relation}
              </span>
            ) : null}
            {node.indexName ? (
              <span className="rounded bg-sky-500/15 px-1.5 py-0.5 text-[10px] text-sky-700 dark:text-sky-300">
                idx: {node.indexName}
              </span>
            ) : null}
            {seqScan ? (
              <span className="rounded bg-red-600 px-1.5 py-0.5 text-[9px] font-bold uppercase text-white">
                Full / Seq Scan
              </span>
            ) : null}
            {tempOrSort ? (
              <span className="rounded bg-amber-600 px-1.5 py-0.5 text-[9px] font-bold uppercase text-white">
                Sort / Temp
              </span>
            ) : null}
            {rowDrift ? (
              <span className="rounded bg-amber-500/20 px-1.5 py-0.5 text-[9px] font-semibold text-amber-800 dark:text-amber-200">
                Row Estimate Drift
              </span>
            ) : null}
          </div>

          <div className="flex flex-wrap items-center gap-2 font-mono text-[11px] text-slate-600 dark:text-slate-400">
            {node.totalCost !== null && node.totalCost !== undefined ? (
              <span>cost={node.totalCost.toFixed(2)}</span>
            ) : null}
            {node.planRows !== null && node.planRows !== undefined ? (
              <span>est_rows={node.planRows.toLocaleString()}</span>
            ) : null}
            {node.actualRows !== null && node.actualRows !== undefined ? (
              <span className="font-semibold text-emerald-700 dark:text-emerald-300">
                actual_rows={node.actualRows.toLocaleString()}
              </span>
            ) : null}
            {node.actualTimeMs !== null && node.actualTimeMs !== undefined ? (
              <span className="font-semibold text-sky-700 dark:text-sky-300">
                {node.actualTimeMs.toFixed(2)} ms
              </span>
            ) : null}
            {node.loops !== null && node.loops !== undefined && node.loops > 1 ? (
              <span>loops={node.loops}</span>
            ) : null}
            {node.buffersSharedHit !== null && node.buffersSharedHit !== undefined ? (
              <span>buf_hit={node.buffersSharedHit.toLocaleString()}</span>
            ) : null}
            {node.buffersSharedRead !== null && node.buffersSharedRead !== undefined ? (
              <span>buf_read={node.buffersSharedRead.toLocaleString()}</span>
            ) : null}
          </div>
        </div>

        {costPct !== null ? (
          <div className="mt-1.5 flex items-center gap-2">
            <div className="h-1.5 flex-1 overflow-hidden rounded bg-slate-200 dark:bg-slate-800">
              <div
                style={{ width: `${costPct}%` }}
                className={`h-full ${
                  seqScan ? "bg-red-500" : costPct >= 60 ? "bg-amber-500" : "bg-emerald-500"
                }`}
              />
            </div>
            <span className="font-mono text-[10px] text-slate-500">{costPct}% cost</span>
          </div>
        ) : null}

        {node.filter ? (
          <div className="mt-1 font-mono text-[11px] text-slate-600 dark:text-slate-400">
            Filter: <span className="text-slate-900 dark:text-slate-200">{node.filter}</span>
          </div>
        ) : null}

        {node.warnings.length > 0 ? (
          <ul className="mt-1.5 space-y-0.5">
            {node.warnings.map((w, idx) => (
              <li
                key={idx}
                className={`font-mono text-[11px] ${
                  w.severity === "critical"
                    ? "text-red-700 dark:text-red-300"
                    : "text-amber-700 dark:text-amber-300"
                }`}
              >
                [{w.severity.toUpperCase()}] {w.message}
              </li>
            ))}
          </ul>
        ) : null}
      </div>

      {hasChildren && expanded ? (
        <div className="border-l border-slate-300 pl-2 dark:border-slate-700">
          {node.children.map((child) => (
            <PlanTreeNode
              key={child.id}
              node={child}
              rootTotalCost={rootTotalCost}
              depth={depth + 1}
            />
          ))}
        </div>
      ) : null}
    </div>
  );
}

export function ExplainPlanModal({ open, plan, onClose }: ExplainPlanModalProps) {
  const dialogRef = useRef<HTMLDivElement | null>(null);
  const previouslyFocusedRef = useRef<HTMLElement | null>(null);
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;
  const [viewMode, setViewMode] = useState<"tree" | "raw">("tree");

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
    setViewMode("tree");
    const onWinKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        onCloseRef.current();
      }
    };
    window.addEventListener("keydown", onWinKey);
    return () => window.removeEventListener("keydown", onWinKey);
  }, [open]);

  if (!open || !plan) {
    return null;
  }

  const rootCost = plan.rootNodes.reduce((acc, n) => acc + (n.totalCost ?? 0), 0);

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label="Visual Query Execution Plan"
      className="fixed inset-0 z-50 flex items-center justify-center bg-slate-900/40 p-6 backdrop-blur-xs dark:bg-slate-950/75"
      onClick={onClose}
      onKeyDown={(e) => {
        if (e.key === "Escape") {
          e.preventDefault();
          onClose();
        } else if (e.key === "Tab" && dialogRef.current) {
          const focusables = dialogRef.current.querySelectorAll<HTMLElement>(
            'button:not([disabled]), [tabindex]:not([tabindex="-1"])',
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
        className="flex max-h-[85vh] w-full max-w-4xl flex-col overflow-hidden rounded-lg border border-slate-300 bg-white shadow-2xl dark:border-slate-700 dark:bg-slate-900"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex flex-wrap items-center justify-between gap-2 border-b border-slate-200 px-4 py-3 dark:border-slate-800">
          <div className="flex flex-wrap items-center gap-2">
            <h2 className="text-sm font-semibold text-slate-900 dark:text-slate-100">
              Visual EXPLAIN Plan
            </h2>
            <span className="rounded bg-slate-200 px-1.5 py-0.5 font-mono text-[10px] uppercase text-slate-700 dark:bg-slate-800 dark:text-slate-300">
              {plan.engine}
            </span>
            {plan.analyzed ? (
              <span className="rounded bg-emerald-500/20 px-1.5 py-0.5 font-mono text-[10px] font-semibold text-emerald-700 dark:text-emerald-300">
                ANALYZE
              </span>
            ) : null}
          </div>

          <div className="flex items-center gap-2">
            <div className="flex items-center gap-0.5 rounded border border-slate-300 bg-slate-100 p-0.5 text-xs dark:border-slate-700 dark:bg-slate-950">
              <button
                type="button"
                onClick={() => setViewMode("tree")}
                className={`rounded px-2 py-0.5 ${
                  viewMode === "tree"
                    ? "bg-emerald-600 text-white"
                    : "text-slate-600 dark:text-slate-400"
                }`}
              >
                Visual Tree
              </button>
              <button
                type="button"
                onClick={() => setViewMode("raw")}
                className={`rounded px-2 py-0.5 ${
                  viewMode === "raw"
                    ? "bg-emerald-600 text-white"
                    : "text-slate-600 dark:text-slate-400"
                }`}
              >
                Raw Plan
              </button>
            </div>
            <button
              type="button"
              onClick={onClose}
              className="rounded border border-slate-300 px-2 py-1 text-xs text-slate-700 hover:bg-slate-100 dark:border-slate-700 dark:text-slate-300 dark:hover:bg-slate-800"
            >
              Close
            </button>
          </div>
        </div>

        {/* Metrics Summary Bar */}
        <div className="flex flex-wrap items-center gap-4 border-b border-slate-200 bg-slate-50 px-4 py-2 font-mono text-xs text-slate-700 dark:border-slate-800 dark:bg-slate-950/60 dark:text-slate-300">
          {plan.planningTimeMs !== null && plan.planningTimeMs !== undefined ? (
            <span>Planning: {plan.planningTimeMs.toFixed(2)} ms</span>
          ) : null}
          {plan.executionTimeMs !== null && plan.executionTimeMs !== undefined ? (
            <span className="font-semibold text-emerald-700 dark:text-emerald-300">
              Execution: {plan.executionTimeMs.toFixed(2)} ms
            </span>
          ) : null}
          {rootCost > 0 ? <span>Total Cost: {rootCost.toFixed(2)}</span> : null}
          <span>Warnings: {plan.warnings.length}</span>
        </div>

        {plan.warnings.length > 0 ? (
          <div className="border-b border-amber-500/40 bg-amber-50 px-4 py-2 text-xs text-amber-900 dark:bg-amber-950/35 dark:text-amber-200">
            {plan.warnings.map((w, idx) => (
              <div key={idx} className="font-mono">
                [{w.severity.toUpperCase()}] {w.message}
              </div>
            ))}
          </div>
        ) : null}

        <div className="min-h-0 flex-1 overflow-auto p-4">
          {viewMode === "raw" ? (
            <pre className="whitespace-pre-wrap rounded border border-slate-200 bg-slate-100 p-3 font-mono text-xs text-slate-900 dark:border-slate-800 dark:bg-slate-950 dark:text-emerald-300">
              {plan.rawPlan}
            </pre>
          ) : (
            plan.rootNodes.map((rootNode) => (
              <PlanTreeNode
                key={rootNode.id}
                node={rootNode}
                rootTotalCost={rootCost}
                depth={0}
              />
            ))
          )}
        </div>
      </div>
    </div>
  );
}
