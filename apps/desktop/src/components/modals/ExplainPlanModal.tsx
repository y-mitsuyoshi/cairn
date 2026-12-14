import { useEffect, useMemo, useState } from "react";

import { useI18n } from "../../i18n";
import type { ExplainPlanNode, ExplainPlanResult, ExplainWarning } from "../../ipc/tauriClient";
import { getEngineMeta } from "../../utils/engineCatalog";
import {
  IconAlertTriangle,
  IconChevronDown,
  IconChevronRight,
  IconInfo,
  IconSparkles,
} from "../ui/Icons";
import { ModalShell } from "../ui/ModalShell";

export interface ExplainPlanModalProps {
  open: boolean;
  plan: ExplainPlanResult | null;
  onClose: () => void;
  onAnalyzeWithAi?: ((planSummary: string) => void) | undefined;
  onOpenIndexAdvisor?: ((planSummary: string) => void) | undefined;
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

function warningKey(w: ExplainWarning): string {
  return `${w.code.toLowerCase()}::${w.message.trim().toLowerCase()}`;
}

function dedupeWarnings(warnings: ExplainWarning[]): ExplainWarning[] {
  const seen = new Set<string>();
  const out: ExplainWarning[] = [];
  for (const w of warnings) {
    const k = warningKey(w);
    if (seen.has(k)) continue;
    seen.add(k);
    out.push(w);
  }
  return out;
}

function collectNodeWarningKeys(nodes: ExplainPlanNode[], acc: Set<string>): number {
  let count = 0;
  for (const node of nodes) {
    for (const w of dedupeWarnings(node.warnings)) {
      const k = warningKey(w);
      if (!acc.has(k)) {
        acc.add(k);
        count += 1;
      }
    }
    count += collectNodeWarningKeys(node.children, acc);
  }
  return count;
}

function WarningLine({ warning }: { warning: ExplainWarning }) {
  const isCritical = warning.severity === "critical";
  const isInfo = warning.severity === "info";
  const tone = isCritical
    ? "text-[var(--env-prod)]"
    : isInfo
      ? "text-[var(--status-info)]"
      : "text-[var(--env-staging)]";

  return (
    <li className={`flex items-start gap-1.5 text-[11px] leading-snug ${tone}`}>
      {isInfo ? (
        <IconInfo size={12} className="mt-0.5 shrink-0" />
      ) : (
        <IconAlertTriangle size={12} className="mt-0.5 shrink-0" />
      )}
      <span className="min-w-0 break-words">{warning.message}</span>
    </li>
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
  const nodeWarnings = useMemo(() => dedupeWarnings(node.warnings), [node.warnings]);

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

  const scanSeverity = seqScan ? "full-scan" : tempOrSort ? "temp-sort" : "normal";

  return (
    <div className={depth > 0 ? "mt-2" : "first:mt-0 mt-2"}>
      <div
        data-scan-severity={scanSeverity}
        className={`rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-3 py-2.5 text-xs ${
          seqScan
            ? "border-l-[3px] border-l-[var(--env-prod)]"
            : tempOrSort
              ? "border-l-[3px] border-l-[var(--env-staging)]"
              : ""
        }`}
      >
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex flex-wrap items-center gap-1.5">
            {hasChildren ? (
              <button
                type="button"
                aria-label={expanded ? "Collapse plan node" : "Expand plan node"}
                onClick={() => setExpanded((prev) => !prev)}
                className="inline-flex h-5 w-5 items-center justify-center rounded text-[var(--text-muted)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
              >
                {expanded ? <IconChevronDown size={12} /> : <IconChevronRight size={12} />}
              </button>
            ) : null}

            <span className="font-mono text-[12px] font-semibold text-[var(--text-primary)]">
              {node.nodeType}
            </span>

            {node.relation ? (
              <span className="rounded-md bg-[var(--bg-elevated)] px-1.5 py-0.5 font-mono text-[11px] text-[var(--text-secondary)]">
                {node.relation}
              </span>
            ) : null}

            {node.indexName ? (
              <span className="rounded-md bg-[var(--status-info-soft)] px-1.5 py-0.5 font-mono text-[11px] text-[var(--status-info)]">
                {node.indexName}
              </span>
            ) : null}

            {rowDrift ? (
              <span className="rounded-md bg-[var(--env-staging-soft)] px-1.5 py-0.5 text-[10px] font-medium text-[var(--env-staging)]">
                Row Estimate Drift
              </span>
            ) : null}
          </div>

          <div className="flex flex-wrap items-center gap-2.5 font-mono text-[11px] tabular-nums text-[var(--text-muted)]">
            {node.totalCost !== null && node.totalCost !== undefined ? (
              <span>Cost {node.totalCost.toFixed(2)}</span>
            ) : null}
            {node.planRows !== null && node.planRows !== undefined ? (
              <span>Est. {node.planRows.toLocaleString()} rows</span>
            ) : null}
            {node.actualRows !== null && node.actualRows !== undefined ? (
              <span className="font-medium text-[var(--env-dev)]">
                Actual {node.actualRows.toLocaleString()} rows
              </span>
            ) : null}
            {node.actualTimeMs !== null && node.actualTimeMs !== undefined ? (
              <span className="font-medium text-[var(--text-primary)]">
                {node.actualTimeMs.toFixed(2)} ms
              </span>
            ) : null}
            {node.loops !== null && node.loops !== undefined && node.loops > 1 ? (
              <span>×{node.loops}</span>
            ) : null}
            {node.buffersSharedHit !== null && node.buffersSharedHit !== undefined ? (
              <span>Hit {node.buffersSharedHit.toLocaleString()}</span>
            ) : null}
            {node.buffersSharedRead !== null && node.buffersSharedRead !== undefined ? (
              <span>Read {node.buffersSharedRead.toLocaleString()}</span>
            ) : null}
          </div>
        </div>

        {costPct !== null ? (
          <div className="mt-2 flex items-center gap-2">
            <div className="h-1 flex-1 overflow-hidden rounded-full bg-[var(--bg-elevated)]">
              <div
                style={{ width: `${costPct}%` }}
                className={`h-full rounded-full ${
                  seqScan
                    ? "bg-[var(--env-prod)]"
                    : costPct >= 60
                      ? "bg-[var(--env-staging)]"
                      : "bg-[var(--accent)]"
                }`}
              />
            </div>
            <span className="font-mono text-[10px] tabular-nums text-[var(--text-muted)]">
              {costPct}%
            </span>
          </div>
        ) : null}

        {node.filter ? (
          <div className="mt-1.5 font-mono text-[11px] text-[var(--text-secondary)]">
            <span className="text-[var(--text-muted)]">Filter: </span>
            {node.filter}
          </div>
        ) : null}

        {nodeWarnings.length > 0 ? (
          <ul className="mt-2 space-y-1 border-t border-[var(--border-subtle)]/70 pt-1.5">
            {nodeWarnings.map((w, idx) => (
              <WarningLine key={`${w.code}-${idx}`} warning={w} />
            ))}
          </ul>
        ) : null}
      </div>

      {hasChildren && expanded ? (
        <div className="ml-3.5 border-l border-[var(--border-subtle)] pl-3">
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

interface FlattenedPlanRow {
  step: number;
  depth: number;
  node: ExplainPlanNode;
  target: string;
  cost: number | null;
  rows: number | null;
  actualRows: number | null;
  timeMs: number | null;
  detail: string;
  warnings: ExplainWarning[];
}

function flattenPlanNodes(nodes: ExplainPlanNode[]): FlattenedPlanRow[] {
  const out: FlattenedPlanRow[] = [];
  const walk = (list: ExplainPlanNode[], depth: number) => {
    for (const node of list) {
      const targetParts = [node.relation, node.indexName ? `[${node.indexName}]` : null].filter(
        Boolean,
      );
      const detailParts: string[] = [];
      if (node.filter) detailParts.push(`Filter: ${node.filter}`);
      if (node.actualTimeMs !== null && node.actualTimeMs !== undefined) {
        detailParts.push(`${node.actualTimeMs.toFixed(2)} ms`);
      }
      if (node.loops !== null && node.loops !== undefined && node.loops > 1) {
        detailParts.push(`×${node.loops}`);
      }
      if (node.buffersSharedHit !== null && node.buffersSharedHit !== undefined) {
        detailParts.push(`Hit ${node.buffersSharedHit.toLocaleString()}`);
      }
      if (node.buffersSharedRead !== null && node.buffersSharedRead !== undefined) {
        detailParts.push(`Read ${node.buffersSharedRead.toLocaleString()}`);
      }
      out.push({
        step: out.length + 1,
        depth,
        node,
        target: targetParts.join(" "),
        cost: node.totalCost ?? null,
        rows: node.planRows ?? null,
        actualRows: node.actualRows ?? null,
        timeMs: node.actualTimeMs ?? null,
        detail: detailParts.join(" · "),
        warnings: dedupeWarnings(node.warnings),
      });
      walk(node.children, depth + 1);
    }
  };
  walk(nodes, 0);
  return out;
}

export function ExplainPlanModal({
  open,
  plan,
  onClose,
  onAnalyzeWithAi,
  onOpenIndexAdvisor,
}: ExplainPlanModalProps) {
  const { t } = useI18n();
  const [viewMode, setViewMode] = useState<"diagram" | "table" | "raw">("diagram");
  const [sortBy, setSortBy] = useState<"step" | "cost" | "rows">("step");
  const [sortDir, setSortDir] = useState<"asc" | "desc">("asc");

  useEffect(() => {
    if (open) {
      setViewMode("diagram");
      setSortBy("step");
      setSortDir("asc");
    }
  }, [open]);

  const flatRows = useMemo(
    () => (plan ? flattenPlanNodes(plan.rootNodes) : []),
    [plan],
  );

  const sortedRows = useMemo(() => {
    const copy = [...flatRows];
    copy.sort((a, b) => {
      let cmp = 0;
      if (sortBy === "cost") {
        cmp = (a.cost ?? -1) - (b.cost ?? -1);
      } else if (sortBy === "rows") {
        cmp = (a.actualRows ?? a.rows ?? -1) - (b.actualRows ?? b.rows ?? -1);
      } else {
        cmp = a.step - b.step;
      }
      return sortDir === "asc" ? cmp : -cmp;
    });
    return copy;
  }, [flatRows, sortBy, sortDir]);

  const toggleSort = (col: "step" | "cost" | "rows") => {
    if (sortBy === col) {
      setSortDir((prev) => (prev === "asc" ? "desc" : "asc"));
    } else {
      setSortBy(col);
      setSortDir(col === "step" ? "asc" : "desc");
    }
  };

  const { rootCost, unmatchedPlanWarnings, totalIssueCount } = useMemo(() => {
    if (!plan) {
      return {
        rootCost: 0,
        unmatchedPlanWarnings: [] as ExplainWarning[],
        totalIssueCount: 0,
      };
    }
    const cost = plan.rootNodes.reduce((acc, n) => acc + (n.totalCost ?? 0), 0);
    const nodeKeys = new Set<string>();
    const nodeCount = collectNodeWarningKeys(plan.rootNodes, nodeKeys);
    // Render each warning strictly ONCE: omit plan-level duplicates already shown on a node.
    const unmatched = dedupeWarnings(plan.warnings).filter(
      (w) => (w.nodeId === null || w.nodeId === undefined) && !nodeKeys.has(warningKey(w)),
    );
    return {
      rootCost: cost,
      unmatchedPlanWarnings: unmatched,
      totalIssueCount: nodeCount + unmatched.length,
    };
  }, [plan]);

  if (!open || !plan) {
    return null;
  }

  const engineLabel = getEngineMeta(plan.engine).label;
  const hasMetrics =
    (plan.planningTimeMs !== null && plan.planningTimeMs !== undefined) ||
    (plan.executionTimeMs !== null && plan.executionTimeMs !== undefined) ||
    rootCost > 0 ||
    totalIssueCount > 0;

  return (
    <ModalShell
      open={open}
      onClose={onClose}
      title={t("explain.title")}
      maxWidthClass="max-w-3xl"
      heightClass="max-h-[84vh]"
      ariaLabel={t("explain.title")}
      headerRight={
        <div className="flex items-center gap-2">
          <span className="rounded-md bg-[var(--bg-elevated)] px-2 py-0.5 text-[11px] font-medium text-[var(--text-secondary)]">
            {engineLabel}
          </span>
          {plan.analyzed ? (
            <span className="rounded-md bg-[var(--env-dev-soft)] px-2 py-0.5 font-mono text-[10px] font-semibold text-[var(--env-dev)]">
              ANALYZE
            </span>
          ) : null}
          {onOpenIndexAdvisor ? (
            <button
              type="button"
              data-testid="explain-index-advisor-btn"
              onClick={() => {
                const lines: string[] = [
                  `Engine: ${engineLabel} (${plan.analyzed ? "EXPLAIN ANALYZE" : "EXPLAIN"})`,
                ];
                if (plan.planningTimeMs !== null && plan.planningTimeMs !== undefined) {
                  lines.push(`Planning Time: ${plan.planningTimeMs.toFixed(2)} ms`);
                }
                if (plan.executionTimeMs !== null && plan.executionTimeMs !== undefined) {
                  lines.push(`Execution Time: ${plan.executionTimeMs.toFixed(2)} ms`);
                }
                if (plan.warnings.length > 0) {
                  lines.push(
                    `Warnings: ${plan.warnings.map((w) => `[${w.severity}] ${w.message}`).join("; ")}`,
                  );
                }
                if (plan.rawPlan) {
                  lines.push("", plan.rawPlan.slice(0, 8000));
                }
                onOpenIndexAdvisor(lines.join("\n"));
              }}
              className="inline-flex items-center gap-1 rounded-lg border border-[var(--accent)]/40 bg-[var(--accent-soft)] px-2.5 py-1 text-[11px] font-medium text-[var(--accent)] hover:opacity-90"
            >
              <IconSparkles size={11} />
              {t("ai.indexAdvisor")}
            </button>
          ) : null}
          {onAnalyzeWithAi ? (
            <button
              type="button"
              onClick={() => {
                const lines: string[] = [
                  `Engine: ${engineLabel} (${plan.analyzed ? "EXPLAIN ANALYZE" : "EXPLAIN"})`,
                ];
                if (plan.planningTimeMs !== null && plan.planningTimeMs !== undefined) {
                  lines.push(`Planning Time: ${plan.planningTimeMs.toFixed(2)} ms`);
                }
                if (plan.executionTimeMs !== null && plan.executionTimeMs !== undefined) {
                  lines.push(`Execution Time: ${plan.executionTimeMs.toFixed(2)} ms`);
                }
                if (plan.warnings.length > 0) {
                  lines.push(
                    `Warnings: ${plan.warnings.map((w) => `[${w.severity}] ${w.message}`).join("; ")}`,
                  );
                }
                if (plan.rawPlan) {
                  lines.push("", plan.rawPlan.slice(0, 8000));
                }
                onAnalyzeWithAi(lines.join("\n"));
              }}
              className="rounded-lg border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2.5 py-1 text-[11px] font-medium text-[var(--text-primary)] hover:bg-[var(--bg-hover)]"
            >
              {t("ai.analyzeWithAi")}
            </button>
          ) : null}
          <div
            role="tablist"
            aria-label="Explain view modes"
            className="flex items-center rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-0.5 text-[11px]"
          >
            <button
              type="button"
              role="tab"
              aria-selected={viewMode === "diagram"}
              onClick={() => setViewMode("diagram")}
              className={`rounded-md px-2.5 py-0.5 font-medium transition ${
                viewMode === "diagram"
                  ? "bg-[var(--bg-surface)] text-[var(--text-primary)] shadow-2xs"
                  : "text-[var(--text-muted)] hover:text-[var(--text-primary)]"
              }`}
            >
              {t("explain.diagram")}
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={viewMode === "table"}
              onClick={() => setViewMode("table")}
              className={`rounded-md px-2.5 py-0.5 font-medium transition ${
                viewMode === "table"
                  ? "bg-[var(--bg-surface)] text-[var(--text-primary)] shadow-2xs"
                  : "text-[var(--text-muted)] hover:text-[var(--text-primary)]"
              }`}
            >
              {t("explain.table")}
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={viewMode === "raw"}
              onClick={() => setViewMode("raw")}
              className={`rounded-md px-2.5 py-0.5 font-medium transition ${
                viewMode === "raw"
                  ? "bg-[var(--bg-surface)] text-[var(--text-primary)] shadow-2xs"
                  : "text-[var(--text-muted)] hover:text-[var(--text-primary)]"
              }`}
            >
              {t("explain.raw")}
            </button>
          </div>
        </div>
      }
    >
      <div className="flex min-h-0 flex-1 flex-col bg-[var(--bg-canvas)]">
        {hasMetrics ? (
          <div className="flex flex-wrap items-center gap-4 border-b border-[var(--border-subtle)] bg-[var(--bg-elevated)]/55 px-5 py-2 font-mono text-[11px] tabular-nums text-[var(--text-secondary)]">
            {plan.planningTimeMs !== null && plan.planningTimeMs !== undefined ? (
              <span>
                {t("explain.planning")}: {plan.planningTimeMs.toFixed(2)} ms
              </span>
            ) : null}
            {plan.executionTimeMs !== null && plan.executionTimeMs !== undefined ? (
              <span className="font-semibold text-[var(--env-dev)]">
                {t("explain.execution")}: {plan.executionTimeMs.toFixed(2)} ms
              </span>
            ) : null}
            {rootCost > 0 ? (
              <span>
                {t("explain.totalCost")}: {rootCost.toFixed(2)}
              </span>
            ) : null}
            {totalIssueCount > 0 ? (
              <span className="inline-flex items-center gap-1 rounded-md bg-[var(--env-staging-soft)] px-2 py-0.5 font-sans text-[11px] font-medium text-[var(--env-staging)]">
                <IconAlertTriangle size={12} />
                {t("explain.issuesCount", { count: totalIssueCount })}
              </span>
            ) : null}
          </div>
        ) : null}

        {unmatchedPlanWarnings.length > 0 ? (
          <ul className="space-y-1 border-b border-[var(--border-subtle)] bg-[var(--env-staging-soft)]/60 px-5 py-2.5">
            {unmatchedPlanWarnings.map((w, idx) => (
              <WarningLine key={`plan-${w.code}-${idx}`} warning={w} />
            ))}
          </ul>
        ) : null}

        <div className="min-h-0 flex-1 overflow-auto p-5">
          {viewMode === "raw" ? (
            <pre className="whitespace-pre-wrap rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-3.5 font-mono text-xs text-[var(--text-primary)]">
              {plan.rawPlan}
            </pre>
          ) : viewMode === "table" ? (
            <div
              data-testid="explain-table-view"
              className="overflow-auto rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-surface)]"
            >
              <table className="w-full border-collapse text-left text-xs">
                <thead className="sticky top-0 border-b border-[var(--border-subtle)] bg-[var(--bg-elevated)] text-[11px] text-[var(--text-secondary)]">
                  <tr>
                    <th className="px-3 py-2 font-semibold">
                      <button
                        type="button"
                        onClick={() => toggleSort("step")}
                        className="inline-flex items-center gap-1 hover:text-[var(--text-primary)]"
                      >
                        {t("explain.colStep")}
                        {sortBy === "step" ? (sortDir === "asc" ? " ↑" : " ↓") : ""}
                      </button>
                    </th>
                    <th className="px-3 py-2 font-semibold">{t("explain.colOperation")}</th>
                    <th className="px-3 py-2 font-semibold">{t("explain.colTarget")}</th>
                    <th className="px-3 py-2 font-semibold">
                      <button
                        type="button"
                        onClick={() => toggleSort("cost")}
                        className="inline-flex items-center gap-1 hover:text-[var(--text-primary)]"
                      >
                        {t("explain.colCost")}
                        {sortBy === "cost" ? (sortDir === "asc" ? " ↑" : " ↓") : ""}
                      </button>
                    </th>
                    <th className="px-3 py-2 font-semibold">
                      <button
                        type="button"
                        onClick={() => toggleSort("rows")}
                        className="inline-flex items-center gap-1 hover:text-[var(--text-primary)]"
                      >
                        {t("explain.colRows")}
                        {sortBy === "rows" ? (sortDir === "asc" ? " ↑" : " ↓") : ""}
                      </button>
                    </th>
                    <th className="px-3 py-2 font-semibold">{t("explain.colDetail")}</th>
                    <th className="px-3 py-2 font-semibold">{t("explain.colWarnings")}</th>
                  </tr>
                </thead>
                <tbody className="divide-y divide-[var(--border-subtle)]/70 font-mono text-[11px]">
                  {sortedRows.map((row) => {
                    const seq = isSeqScanNode(row.node.nodeType);
                    const temp = isTempOrSortNode(row.node.nodeType);
                    return (
                      <tr
                        key={row.node.id}
                        className={
                          seq
                            ? "bg-[var(--env-prod-soft)]/30"
                            : temp
                              ? "bg-[var(--env-staging-soft)]/30"
                              : "hover:bg-[var(--bg-hover)]/60"
                        }
                      >
                        <td className="px-3 py-2 tabular-nums text-[var(--text-muted)]">
                          {row.step}
                        </td>
                        <td className="px-3 py-2 font-semibold text-[var(--text-primary)]">
                          <span style={{ paddingLeft: `${row.depth * 12}px` }}>
                            {row.node.nodeType}
                          </span>
                        </td>
                        <td className="px-3 py-2 text-[var(--text-secondary)]">
                          {row.target || "—"}
                        </td>
                        <td className="px-3 py-2 tabular-nums text-[var(--text-secondary)]">
                          {row.cost !== null ? row.cost.toFixed(2) : "—"}
                        </td>
                        <td className="px-3 py-2 tabular-nums text-[var(--text-secondary)]">
                          {row.actualRows !== null
                            ? `${row.actualRows.toLocaleString()}${row.rows !== null ? ` / ${row.rows.toLocaleString()}` : ""}`
                            : row.rows !== null
                              ? row.rows.toLocaleString()
                              : "—"}
                        </td>
                        <td className="max-w-[220px] truncate px-3 py-2 text-[var(--text-muted)]">
                          {row.detail || "—"}
                        </td>
                        <td className="px-3 py-2 font-sans text-[11px]">
                          {row.warnings.length > 0 ? (
                            <span className="text-[var(--env-staging)]">
                              {row.warnings.map((w) => w.message).join("; ")}
                            </span>
                          ) : (
                            <span className="text-[var(--text-muted)]">—</span>
                          )}
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            </div>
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
    </ModalShell>
  );
}
