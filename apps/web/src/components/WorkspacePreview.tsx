import { useState } from "react";
import type { MessageKey } from "../i18n";

export interface WorkspacePreviewProps {
  readonly t: (key: MessageKey) => string;
}

type PreviewTab = "sql" | "er" | "nosql";

interface PreviewRow {
  readonly id: string;
  readonly email: string;
  readonly total: string;
  readonly status: string;
}

const PREVIEW_ROWS: readonly PreviewRow[] = [
  { id: "ord_94812", email: "m.tanaka@northwind.jp", total: "18,400", status: "settled" },
  { id: "ord_94811", email: "e.martinez@atelier.es", total: "6,200", status: "settled" },
  { id: "ord_94810", email: "h.chen@harbor.io", total: "42,900", status: "pending" },
  { id: "ord_94809", email: "a.lindqvist@kestrel.se", total: "9,500", status: "settled" },
];

const SCHEMA_TABLES = ["orders", "customers", "order_items", "products"] as const;

export function WorkspacePreview({ t }: WorkspacePreviewProps) {
  const [activeTab, setActiveTab] = useState<PreviewTab>("sql");

  const modeTabs: readonly { readonly id: PreviewTab; readonly labelKey: MessageKey }[] = [
    { id: "sql", labelKey: "preview.tabSql" },
    { id: "er", labelKey: "preview.tabEr" },
    { id: "nosql", labelKey: "preview.tabNosql" },
  ];

  return (
    <div className="mt-12 rounded-2xl border border-[var(--border-subtle)] bg-[var(--bg-elevated)]/55 p-2 sm:mt-14 sm:p-3">
      <div
        aria-label="cairn desktop workspace preview"
        className="overflow-hidden rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-surface)]"
        style={{ boxShadow: "var(--shadow-window)" }}
      >
        {/* Desktop window title / multi-connection tab bar */}
        <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--border-subtle)] bg-[var(--bg-elevated)] px-3.5 py-2.5 text-xs">
          <div className="flex min-w-0 items-center gap-3">
            {/* Subtle monochrome window dots */}
            <div className="hidden items-center gap-1.5 sm:flex" aria-hidden="true">
              <span className="h-2.5 w-2.5 rounded-full bg-[var(--border-strong)]" />
              <span className="h-2.5 w-2.5 rounded-full bg-[var(--border-strong)]" />
              <span className="h-2.5 w-2.5 rounded-full bg-[var(--border-strong)]" />
            </div>

            <div className="flex min-w-0 items-center gap-1">
              <div className="flex items-center gap-1.5 rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2.5 py-1 font-mono text-[11px] font-medium text-[var(--text-primary)]">
                <span
                  className="h-1.5 w-1.5 rounded-full"
                  style={{ backgroundColor: "var(--env-prod)" }}
                />
                <span>prod-orders</span>
              </div>
              <div className="hidden items-center gap-1.5 rounded-md px-2.5 py-1 font-mono text-[11px] text-[var(--text-muted)] md:flex">
                <span
                  className="h-1.5 w-1.5 rounded-full"
                  style={{ backgroundColor: "var(--tag-sage)" }}
                />
                <span>analytics-eu</span>
              </div>
              <div className="hidden items-center gap-1.5 rounded-md px-2.5 py-1 font-mono text-[11px] text-[var(--text-muted)] lg:flex">
                <span
                  className="h-1.5 w-1.5 rounded-full"
                  style={{ backgroundColor: "var(--tag-ocean)" }}
                />
                <span>sessions-kv</span>
              </div>
            </div>
          </div>

          {/* Interactive mode switch + Prod/RO badges */}
          <div className="flex flex-wrap items-center gap-2">
            <div
              role="tablist"
              aria-label="Preview modes"
              className="inline-flex rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-0.5"
            >
              {modeTabs.map((tab) => {
                const selected = activeTab === tab.id;
                return (
                  <button
                    key={tab.id}
                    type="button"
                    role="tab"
                    aria-selected={selected}
                    data-testid={`preview-tab-${tab.id}`}
                    onClick={() => setActiveTab(tab.id)}
                    className={
                      selected
                        ? "rounded-md bg-[var(--bg-surface)] px-2.5 py-1 text-[11px] font-medium text-[var(--text-primary)] shadow-xs transition-colors"
                        : "rounded-md px-2.5 py-1 text-[11px] font-medium text-[var(--text-muted)] transition-colors hover:text-[var(--text-primary)]"
                    }
                  >
                    {t(tab.labelKey)}
                  </button>
                );
              })}
            </div>

            <div className="hidden items-center gap-1 sm:flex">
              <span
                className="rounded px-1.5 py-0.5 font-mono text-[10px] font-semibold tracking-wide"
                style={{
                  backgroundColor: "var(--env-prod-soft)",
                  color: "var(--env-prod)",
                }}
              >
                {t("preview.badgeProd")}
              </span>
              <span className="rounded border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-1.5 py-0.5 font-mono text-[10px] text-[var(--text-secondary)]">
                {t("preview.badgeReadOnly")}
              </span>
            </div>
          </div>
        </div>

        {/* Tab 1: SQL Editor + Arrow Grid + Visual EXPLAIN */}
        {activeTab === "sql" && (
          <div className="grid grid-cols-1 sm:grid-cols-[164px_minmax(0,1fr)]">
            <aside className="hidden border-r border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-3 sm:block">
              <div className="mb-2 font-mono text-[11px] font-medium text-[var(--text-muted)]">
                {t("preview.schemaTitle")}
              </div>
              <ul className="space-y-0.5 font-mono text-xs">
                {SCHEMA_TABLES.map((table, idx) => (
                  <li
                    key={table}
                    className={
                      idx === 0
                        ? "rounded-md bg-[var(--accent-soft)] px-2 py-1 font-medium text-[var(--text-primary)]"
                        : "rounded-md px-2 py-1 text-[var(--text-secondary)]"
                    }
                  >
                    {table}
                  </li>
                ))}
              </ul>
            </aside>

            <div className="min-w-0 divide-y divide-[var(--border-subtle)]">
              <div className="overflow-x-auto bg-[var(--bg-editor)] px-4 py-3.5 font-mono text-xs leading-relaxed text-[var(--text-primary)]">
                <pre className="m-0 whitespace-pre">
                  <code>
                    <span className="font-semibold text-[var(--accent)]">SELECT</span> o.id,
                    c.email, o.total_cents, o.status{"\n"}
                    <span className="font-semibold text-[var(--accent)]">FROM</span> orders o{"\n"}
                    <span className="font-semibold text-[var(--accent)]">JOIN</span> customers c{" "}
                    <span className="font-semibold text-[var(--accent)]">ON</span> c.id =
                    o.customer_id{"\n"}
                    <span className="font-semibold text-[var(--accent)]">WHERE</span> o.created_at
                    &gt;={" "}
                    <span className="rounded bg-[var(--accent-soft)] px-1 text-[var(--accent)]">
                      :since
                    </span>{" "}
                    <span className="font-semibold text-[var(--accent)]">ORDER BY</span>{" "}
                    o.created_at <span className="font-semibold text-[var(--accent)]">DESC</span>{" "}
                    <span className="font-semibold text-[var(--accent)]">LIMIT</span> 500;
                  </code>
                </pre>
              </div>

              <div className="grid grid-cols-1 divide-y divide-[var(--border-subtle)] lg:grid-cols-[minmax(0,1fr)_232px] lg:divide-x lg:divide-y-0">
                <div className="overflow-x-auto">
                  <table className="w-full border-collapse text-left font-mono text-xs tabular-nums">
                    <thead>
                      <tr className="border-b border-[var(--border-subtle)] bg-[var(--bg-elevated)]/70 text-[11px] text-[var(--text-secondary)]">
                        <th className="px-3.5 py-2 font-medium">id</th>
                        <th className="px-3.5 py-2 font-medium">email</th>
                        <th className="px-3.5 py-2 text-right font-medium">total_cents</th>
                        <th className="px-3.5 py-2 font-medium">status</th>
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
                          <td className="whitespace-nowrap px-3.5 py-2 text-[var(--text-primary)]">
                            {row.id}
                          </td>
                          <td className="whitespace-nowrap px-3.5 py-2 text-[var(--text-secondary)]">
                            {row.email}
                          </td>
                          <td className="whitespace-nowrap px-3.5 py-2 text-right text-[var(--text-primary)]">
                            {row.total}
                          </td>
                          <td className="whitespace-nowrap px-3.5 py-2">
                            <span
                              className="inline-block rounded px-1.5 py-0.5 text-[10px] font-medium"
                              style={
                                row.status === "pending"
                                  ? {
                                      backgroundColor: "var(--env-staging-soft)",
                                      color: "var(--env-staging)",
                                    }
                                  : {
                                      backgroundColor: "var(--env-dev-soft)",
                                      color: "var(--env-dev)",
                                    }
                              }
                            >
                              {row.status}
                            </span>
                          </td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>

                <div className="bg-[var(--bg-canvas)] p-3.5 text-xs">
                  <div className="mb-2 text-[11px] font-medium text-[var(--text-secondary)]">
                    {t("preview.explainTitle")}
                  </div>
                  <div className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-3">
                    <div className="font-mono text-[11px] font-medium text-[var(--text-primary)]">
                      Limit (500)
                    </div>
                    <div className="mt-2 ml-1.5 border-l border-[var(--border-strong)] pl-2.5">
                      <div className="font-mono text-[11px] text-[var(--text-primary)]">
                        Nested Loop Join
                      </div>
                      <div className="mt-1 font-mono text-[10px] font-medium text-[var(--accent)]">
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
        )}

        {/* Tab 2: Interactive Graphical ER Diagram preview */}
        {activeTab === "er" && (
          <div className="cairn-dot-canvas p-4 sm:p-6">
            <div className="overflow-x-auto">
              <svg
                viewBox="0 0 760 228"
                role="img"
                aria-label="ER Diagram preview showing customers, orders, order_items, and products"
                className="mx-auto h-auto w-full min-w-[600px] max-w-[760px]"
              >
                {/* Crow's-foot FK paths */}
                <path
                  d="M 180 68 C 216 68, 216 68, 252 68"
                  fill="none"
                  stroke="var(--accent)"
                  strokeWidth="1.6"
                />
                <path d="M 186 62 L 186 74" stroke="var(--accent)" strokeWidth="1.6" />
                <path
                  d="M 252 68 L 242 62 M 252 68 L 242 74"
                  stroke="var(--accent)"
                  strokeWidth="1.6"
                />

                <path
                  d="M 420 68 C 460 68, 460 68, 500 68"
                  fill="none"
                  stroke="var(--accent)"
                  strokeWidth="1.6"
                />
                <path d="M 426 62 L 426 74" stroke="var(--accent)" strokeWidth="1.6" />
                <path
                  d="M 500 68 L 490 62 M 500 68 L 490 74"
                  stroke="var(--accent)"
                  strokeWidth="1.6"
                />

                <path
                  d="M 584 154 C 584 178, 584 178, 584 196"
                  fill="none"
                  stroke="var(--tag-ocean)"
                  strokeWidth="1.6"
                  strokeDasharray="4 3"
                />

                {/* Table 1: customers */}
                <g transform="translate(12, 22)">
                  <rect
                    width="168"
                    height="120"
                    rx="8"
                    fill="var(--bg-surface)"
                    stroke="var(--border-strong)"
                    strokeWidth="1"
                  />
                  <rect
                    width="168"
                    height="28"
                    rx="8"
                    fill="var(--bg-elevated)"
                  />
                  <text
                    x="12"
                    y="18"
                    fill="var(--text-primary)"
                    fontSize="11"
                    fontFamily="var(--font-mono)"
                    fontWeight="600"
                  >
                    customers
                  </text>
                  <text
                    x="12"
                    y="48"
                    fill="var(--accent)"
                    fontSize="10"
                    fontFamily="var(--font-mono)"
                  >
                    PK id · uuid
                  </text>
                  <text
                    x="12"
                    y="68"
                    fill="var(--text-secondary)"
                    fontSize="10"
                    fontFamily="var(--font-mono)"
                  >
                    email · text
                  </text>
                  <text
                    x="12"
                    y="88"
                    fill="var(--text-secondary)"
                    fontSize="10"
                    fontFamily="var(--font-mono)"
                  >
                    region · varchar
                  </text>
                  <text
                    x="12"
                    y="108"
                    fill="var(--text-muted)"
                    fontSize="10"
                    fontFamily="var(--font-mono)"
                  >
                    created_at · timestamptz
                  </text>
                </g>

                {/* Table 2: orders */}
                <g transform="translate(252, 22)">
                  <rect
                    width="168"
                    height="136"
                    rx="8"
                    fill="var(--bg-surface)"
                    stroke="var(--accent)"
                    strokeWidth="1.4"
                  />
                  <rect
                    width="168"
                    height="28"
                    rx="8"
                    fill="var(--accent-soft)"
                  />
                  <text
                    x="12"
                    y="18"
                    fill="var(--text-primary)"
                    fontSize="11"
                    fontFamily="var(--font-mono)"
                    fontWeight="600"
                  >
                    orders
                  </text>
                  <text
                    x="12"
                    y="48"
                    fill="var(--accent)"
                    fontSize="10"
                    fontFamily="var(--font-mono)"
                  >
                    PK id · bigint
                  </text>
                  <text
                    x="12"
                    y="68"
                    fill="var(--tag-ocean)"
                    fontSize="10"
                    fontFamily="var(--font-mono)"
                  >
                    FK customer_id · uuid
                  </text>
                  <text
                    x="12"
                    y="88"
                    fill="var(--text-secondary)"
                    fontSize="10"
                    fontFamily="var(--font-mono)"
                  >
                    total_cents · bigint
                  </text>
                  <text
                    x="12"
                    y="108"
                    fill="var(--text-secondary)"
                    fontSize="10"
                    fontFamily="var(--font-mono)"
                  >
                    status · text
                  </text>
                  <text
                    x="12"
                    y="126"
                    fill="var(--text-muted)"
                    fontSize="10"
                    fontFamily="var(--font-mono)"
                  >
                    created_at · timestamptz
                  </text>
                </g>

                {/* Table 3: order_items */}
                <g transform="translate(500, 22)">
                  <rect
                    width="168"
                    height="132"
                    rx="8"
                    fill="var(--bg-surface)"
                    stroke="var(--border-strong)"
                    strokeWidth="1"
                  />
                  <rect
                    width="168"
                    height="28"
                    rx="8"
                    fill="var(--bg-elevated)"
                  />
                  <text
                    x="12"
                    y="18"
                    fill="var(--text-primary)"
                    fontSize="11"
                    fontFamily="var(--font-mono)"
                    fontWeight="600"
                  >
                    order_items
                  </text>
                  <text
                    x="12"
                    y="48"
                    fill="var(--accent)"
                    fontSize="10"
                    fontFamily="var(--font-mono)"
                  >
                    PK id · bigint
                  </text>
                  <text
                    x="12"
                    y="68"
                    fill="var(--tag-ocean)"
                    fontSize="10"
                    fontFamily="var(--font-mono)"
                  >
                    FK order_id · bigint
                  </text>
                  <text
                    x="12"
                    y="88"
                    fill="var(--tag-ocean)"
                    fontSize="10"
                    fontFamily="var(--font-mono)"
                  >
                    FK product_id · uuid
                  </text>
                  <text
                    x="12"
                    y="108"
                    fill="var(--text-secondary)"
                    fontSize="10"
                    fontFamily="var(--font-mono)"
                  >
                    qty · int
                  </text>
                </g>

                {/* Cardinality labels */}
                <text
                  x="204"
                  y="56"
                  fill="var(--text-muted)"
                  fontSize="9.5"
                  fontFamily="var(--font-mono)"
                >
                  1 : N
                </text>
                <text
                  x="450"
                  y="56"
                  fill="var(--text-muted)"
                  fontSize="9.5"
                  fontFamily="var(--font-mono)"
                >
                  1 : N
                </text>

                {/* Bottom summary pill */}
                <text
                  x="12"
                  y="214"
                  fill="var(--text-secondary)"
                  fontSize="10.5"
                  fontFamily="var(--font-mono)"
                >
                  {t("preview.erSummary")}
                </text>
              </svg>
            </div>
          </div>
        )}

        {/* Tab 3: NoSQL (MongoDB Extended JSON + Redis SCAN tree) */}
        {activeTab === "nosql" && (
          <div className="grid grid-cols-1 divide-y divide-[var(--border-subtle)] md:grid-cols-2 md:divide-x md:divide-y-0">
            <div className="bg-[var(--bg-editor)] p-4 font-mono text-xs leading-relaxed">
              <div className="mb-2.5 flex items-center justify-between text-[11px] text-[var(--text-muted)]">
                <span>MongoDB · billing.invoices</span>
                <span className="rounded border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-1.5 py-0.5 text-[10px] text-[var(--text-secondary)]">
                  Extended JSON
                </span>
              </div>
              <pre className="m-0 overflow-x-auto text-[var(--text-primary)]">
                <code>{`{
  "_id": { "$oid": "675b91a2c8e0f1001a4b2109" },
  "account": "northwind-jp",
  "amount": { "$numberDecimal": "18400.00" },
  "tags": ["enterprise", "tokyo"],
  "paid": true
}`}</code>
              </pre>
            </div>

            <div className="bg-[var(--bg-canvas)] p-4 font-mono text-xs">
              <div className="mb-2.5 flex items-center justify-between text-[11px] text-[var(--text-muted)]">
                <span>Redis / Valkey · db0</span>
                <span className="rounded bg-[var(--env-dev-soft)] px-1.5 py-0.5 text-[10px] text-[var(--env-dev)]">
                  SCAN
                </span>
              </div>
              <ul className="space-y-1.5 text-[11px]">
                <li className="flex items-center justify-between rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2.5 py-1.5">
                  <span className="text-[var(--text-primary)]">session:usr_4192</span>
                  <span className="text-[var(--text-muted)]">Hash · TTL 1,420s</span>
                </li>
                <li className="flex items-center justify-between rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2.5 py-1.5">
                  <span className="text-[var(--text-primary)]">rate:api:198.51.100.8</span>
                  <span className="text-[var(--text-muted)]">String · TTL 48s</span>
                </li>
                <li className="flex items-center justify-between rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2.5 py-1.5">
                  <span className="text-[var(--text-primary)]">jobs:export:queue</span>
                  <span className="text-[var(--text-muted)]">Stream · 14 entries</span>
                </li>
              </ul>
              <p className="mt-3 text-[10px] text-[var(--text-muted)]">
                {t("preview.nosqlScanNote")}
              </p>
            </div>
          </div>
        )}

        {/* Quiet status footer */}
        <div className="flex flex-wrap items-center justify-between gap-2 border-t border-[var(--border-subtle)] bg-[var(--bg-elevated)]/80 px-3.5 py-1.5 font-mono text-[11px] tabular-nums text-[var(--text-secondary)]">
          <span>{t("preview.statusRows")}</span>
          <span>{t("preview.statusEngine")}</span>
        </div>
      </div>
    </div>
  );
}
