import { useEffect, useMemo, useState } from "react";

import { useI18n } from "../../i18n";
import type { ExplainPlanNode, ExplainPlanResult, ExplainWarning } from "../../ipc/tauriClient";
import { getEngineMeta } from "../../utils/engineCatalog";
import {
  IconAlertTriangle,
  IconChevronDown,
  IconChevronRight,
  IconInfo,
} from "../ui/Icons";
import { ModalShell } from "../ui/ModalShell";

export interface ExplainPlanModalProps {
  open: boolean;
  plan: ExplainPlanResult | null;
  onClose: () => void;
  onAnalyzeWithAi?: ((planSummary: string) => void) | undefined;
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

export function ExplainPlanModal({
  open,
  plan,
  onClose,
  onAnalyzeWithAi,
}: ExplainPlanModalProps) {
  const { t } = useI18n();
  const [viewMode, setViewMode] = useState<"tree" | "raw">("tree");

  useEffect(() => {
    if (open) {
      setViewMode("tree");
    }
  }, [open]);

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
          <div className="flex items-center rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-0.5 text-[11px]">
            <button
              type="button"
              onClick={() => setViewMode("tree")}
              className={`rounded-md px-2.5 py-0.5 font-medium transition ${
                viewMode === "tree"
                  ? "bg-[var(--bg-surface)] text-[var(--text-primary)] shadow-2xs"
                  : "text-[var(--text-muted)] hover:text-[var(--text-primary)]"
              }`}
            >
              {t("explain.tree")}
            </button>
            <button
              type="button"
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
