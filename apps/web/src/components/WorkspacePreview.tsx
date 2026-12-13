import type { MessageKey } from "../i18n";

export interface WorkspacePreviewProps {
  readonly t: (key: MessageKey) => string;
}

interface PreviewRow {
  readonly id: string;
  readonly email: string;
  readonly total: string;
  readonly status: string;
}

const PREVIEW_ROWS: readonly PreviewRow[] = [
  { id: "ord_94812", email: "m.tanaka@northwind.jp", total: "18400", status: "settled" },
  { id: "ord_94811", email: "e.martinez@atelier.es", total: "6200", status: "settled" },
  { id: "ord_94810", email: "h.chen@harbor.io", total: "42900", status: "pending" },
  { id: "ord_94809", email: "a.lindqvist@kestrel.se", total: "9500", status: "settled" },
];

const SCHEMA_TABLES = ["orders", "customers", "order_items", "payments"] as const;

export function WorkspacePreview({ t }: WorkspacePreviewProps) {
  return (
    <div
      aria-label="cairn desktop workspace preview"
      className="mt-10 overflow-hidden rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)]"
    >
      {/* Multi-database tab bar */}
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--border-subtle)] bg-[var(--bg-elevated)] px-3 py-2 text-xs">
        <div className="flex min-w-0 flex-wrap items-center gap-1.5">
          <div className="flex items-center gap-2 rounded border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2.5 py-1 font-mono text-[11px] font-medium text-[var(--text-primary)]">
            <span
              className="h-2 w-2 rounded-full"
              style={{ backgroundColor: "var(--env-prod)" }}
            />
            <span>prod-orders</span>
          </div>
          <div className="hidden items-center gap-2 rounded px-2.5 py-1 font-mono text-[11px] text-[var(--text-secondary)] sm:flex">
            <span
              className="h-2 w-2 rounded-full"
              style={{ backgroundColor: "var(--tag-sage)" }}
            />
            <span>analytics-eu</span>
          </div>
          <div className="hidden items-center gap-2 rounded px-2.5 py-1 font-mono text-[11px] text-[var(--text-secondary)] md:flex">
            <span
              className="h-2 w-2 rounded-full"
              style={{ backgroundColor: "var(--tag-ocean)" }}
            />
            <span>sessions-kv</span>
          </div>
        </div>

        <div className="flex shrink-0 items-center gap-1.5">
          <span
            className="rounded px-1.5 py-0.5 font-mono text-[10px] font-semibold tracking-wide"
            style={{
              backgroundColor: "var(--env-prod-soft)",
              color: "var(--env-prod)",
            }}
          >
            {t("preview.badgeProd")}
          </span>
          <span className="rounded border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-1.5 py-0.5 font-mono text-[10px] font-medium text-[var(--text-secondary)]">
            {t("preview.badgeReadOnly")}
          </span>
        </div>
      </div>

      {/* Main split: slim schema tree + SQL editor + Arrow grid / Visual EXPLAIN */}
      <div className="grid grid-cols-1 sm:grid-cols-[168px_minmax(0,1fr)]">
        {/* Schema sidebar */}
        <aside className="hidden border-r border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-3 sm:block">
          <div className="mb-2 font-mono text-[11px] font-semibold text-[var(--text-muted)]">
            {t("preview.schemaTitle")}
          </div>
          <ul className="space-y-1 font-mono text-xs">
            {SCHEMA_TABLES.map((table, idx) => (
              <li
                key={table}
                className={
                  idx === 0
                    ? "rounded bg-[var(--accent-soft)] px-2 py-1 font-medium text-[var(--text-primary)]"
                    : "rounded px-2 py-1 text-[var(--text-secondary)]"
                }
              >
                {table}
              </li>
            ))}
          </ul>
        </aside>

        {/* Editor + results column */}
        <div className="min-w-0 divide-y divide-[var(--border-subtle)]">
          {/* SQL Editor surface */}
          <div className="bg-[var(--bg-editor)] px-4 py-3 font-mono text-xs leading-relaxed text-[var(--text-primary)] overflow-x-auto">
            <pre className="m-0 whitespace-pre">
              <code>
                <span className="font-semibold text-[var(--accent)]">SELECT</span> o.id, c.email,
                o.total_cents, o.status{"\n"}
                <span className="font-semibold text-[var(--accent)]">FROM</span> orders o{"\n"}
                <span className="font-semibold text-[var(--accent)]">JOIN</span> customers c{" "}
                <span className="font-semibold text-[var(--accent)]">ON</span> c.id = o.customer_id
                {"\n"}
                <span className="font-semibold text-[var(--accent)]">WHERE</span> o.created_at &gt;={" "}
                <span className="rounded bg-[var(--accent-soft)] px-1 text-[var(--accent)]">
                  :since
                </span>
                {"\n"}
                <span className="font-semibold text-[var(--accent)]">ORDER BY</span> o.created_at{" "}
                <span className="font-semibold text-[var(--accent)]">DESC LIMIT</span> 500;
              </code>
            </pre>
          </div>

          {/* Arrow grid + compact Visual EXPLAIN */}
          <div className="grid grid-cols-1 divide-y divide-[var(--border-subtle)] lg:grid-cols-[minmax(0,1fr)_236px] lg:divide-x lg:divide-y-0">
            <div className="overflow-x-auto">
              <table className="w-full border-collapse text-left font-mono text-xs tabular-nums">
                <thead>
                  <tr className="border-b border-[var(--border-subtle)] bg-[var(--bg-elevated)] text-[11px] text-[var(--text-secondary)]">
                    <th className="px-3 py-1.5 font-medium">id</th>
                    <th className="px-3 py-1.5 font-medium">email</th>
                    <th className="px-3 py-1.5 text-right font-medium">total_cents</th>
                    <th className="px-3 py-1.5 font-medium">status</th>
                  </tr>
                </thead>
                <tbody>
                  {PREVIEW_ROWS.map((row, idx) => (
                    <tr
                      key={row.id}
                      className={
                        idx % 2 === 1
                          ? "border-b border-[var(--border-subtle)] bg-[var(--bg-zebra)] last:border-b-0"
                          : "border-b border-[var(--border-subtle)] bg-[var(--bg-surface)] last:border-b-0"
                      }
                    >
                      <td className="whitespace-nowrap px-3 py-1.5 text-[var(--text-primary)]">
                        {row.id}
                      </td>
                      <td className="whitespace-nowrap px-3 py-1.5 text-[var(--text-secondary)]">
                        {row.email}
                      </td>
                      <td className="whitespace-nowrap px-3 py-1.5 text-right text-[var(--text-primary)]">
                        {row.total}
                      </td>
                      <td className="whitespace-nowrap px-3 py-1.5">
                        <span className="inline-block rounded border border-[var(--border-subtle)] bg-[var(--bg-elevated)] px-1.5 py-0.5 text-[10px] text-[var(--text-secondary)]">
                          {row.status}
                        </span>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>

            {/* Visual EXPLAIN summary card */}
            <div className="bg-[var(--bg-canvas)] p-3 text-xs">
              <div className="mb-2 text-[11px] font-semibold text-[var(--text-secondary)]">
                {t("preview.explainTitle")}
              </div>
              <div className="rounded border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-2.5">
                <div className="font-mono text-[11px] font-medium text-[var(--text-primary)]">
                  Limit (500)
                </div>
                <div className="my-1.5 ml-2 border-l border-[var(--border-strong)] pl-2.5">
                  <div className="font-mono text-[11px] text-[var(--text-primary)]">
                    Nested Loop Join
                  </div>
                  <div className="mt-1 font-mono text-[10px] text-[var(--accent)]">
                    {t("preview.explainNode")}
                  </div>
                  <div className="mt-1 font-mono text-[10px] tabular-nums text-[var(--text-muted)]">
                    {t("preview.explainMeta")}
                  </div>
                </div>
              </div>
            </div>
          </div>
        </div>
      </div>

      {/* Status bar */}
      <div className="flex flex-wrap items-center justify-between gap-2 border-t border-[var(--border-subtle)] bg-[var(--bg-elevated)] px-3 py-1.5 font-mono text-[11px] tabular-nums text-[var(--text-secondary)]">
        <span>{t("preview.statusRows")}</span>
        <span>{t("preview.statusEngine")}</span>
      </div>
    </div>
  );
}
