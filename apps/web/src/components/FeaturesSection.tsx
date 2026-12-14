import type { MessageKey } from "../i18n";

export interface FeaturesSectionProps {
  readonly t: (key: MessageKey) => string;
}

export function FeaturesSection({ t }: FeaturesSectionProps) {
  return (
    <section
      id="features"
      className="scroll-mt-16 border-t border-[var(--border-subtle)] py-16 sm:py-24"
    >
      <div className="mx-auto max-w-5xl px-4 sm:px-6">
        <div className="max-w-xl">
          <h2 className="text-2xl font-semibold tracking-[-0.025em] text-[var(--text-primary)] sm:text-3xl">
            {t("features.title")}
          </h2>
          <p className="mt-3 text-sm leading-relaxed text-[var(--text-secondary)] sm:text-[15px]">
            {t("features.subtitle")}
          </p>
        </div>

        {/* Asymmetric 3-card visual Bento (2 half-width + 1 full-width) */}
        <div className="mt-10 grid grid-cols-1 gap-5 lg:grid-cols-2">
          {/* Card 1: Staged SQL Diff Preview */}
          <article className="flex flex-col justify-between overflow-hidden rounded-2xl border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-6">
            <div>
              <span className="inline-block rounded-md bg-[var(--accent-soft)] px-2 py-0.5 font-mono text-[11px] font-medium text-[var(--accent)]">
                {t("features.stageEdit.badge")}
              </span>
              <h3 className="mt-3.5 text-lg font-semibold tracking-tight text-[var(--text-primary)]">
                {t("features.stageEdit.title")}
              </h3>
              <p className="mt-2 text-sm leading-relaxed text-[var(--text-secondary)]">
                {t("features.stageEdit.body")}
              </p>
            </div>

            <div className="mt-6 overflow-hidden rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)] font-mono text-xs leading-relaxed">
              <div className="border-b border-[var(--border-subtle)] bg-[var(--bg-elevated)]/70 px-3 py-1.5 text-[11px] text-[var(--text-muted)]">
                Staged SQL · 1 transaction
              </div>
              <div className="space-y-0.5 p-3 text-[11.5px]">
                <div className="text-[var(--text-muted)]">BEGIN;</div>
                <div
                  className="rounded px-1.5 py-0.5"
                  style={{ backgroundColor: "var(--env-prod-soft)", color: "var(--env-prod)" }}
                >
                  - status = &apos;pending&apos;
                </div>
                <div
                  className="rounded px-1.5 py-0.5"
                  style={{ backgroundColor: "var(--env-dev-soft)", color: "var(--env-dev)" }}
                >
                  + UPDATE &quot;orders&quot; SET &quot;status&quot; = &apos;settled&apos; WHERE
                  &quot;id&quot; = 94810;
                </div>
                <div className="text-[var(--text-muted)]">COMMIT;</div>
              </div>
            </div>
          </article>

          {/* Card 2: Interactive ER Diagram + Visual EXPLAIN */}
          <article className="flex flex-col justify-between overflow-hidden rounded-2xl border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-6">
            <div>
              <span className="inline-block rounded-md bg-[var(--status-info-soft)] px-2 py-0.5 font-mono text-[11px] font-medium text-[var(--status-info)]">
                {t("features.queryExplain.badge")}
              </span>
              <h3 className="mt-3.5 text-lg font-semibold tracking-tight text-[var(--text-primary)]">
                {t("features.queryExplain.title")}
              </h3>
              <p className="mt-2 text-sm leading-relaxed text-[var(--text-secondary)]">
                {t("features.queryExplain.body")}
              </p>
            </div>

            <div className="mt-6 rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-3.5 font-mono text-[11.5px]">
              <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-3 py-2">
                <span className="text-[var(--text-primary)]">orders.customer_id</span>
                <span className="text-[var(--accent)]">── 1 : N ──&gt;</span>
                <span className="text-[var(--text-primary)]">customers.id</span>
              </div>
              <div className="mt-2.5 flex flex-wrap items-center justify-between gap-2 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-3 py-2">
                <span className="text-[var(--text-secondary)]">Index Scan · orders_created_at</span>
                <span
                  className="rounded px-1.5 py-0.5 text-[10px] font-medium"
                  style={{ backgroundColor: "var(--env-dev-soft)", color: "var(--env-dev)" }}
                >
                  4.2 ms
                </span>
              </div>
            </div>
          </article>

          {/* Card 3: Cloud Native IAM & Cloud Explorer (full-width span for balanced Bento) */}
          <article
            data-testid="feature-cloud-iam"
            className="grid grid-cols-1 items-center gap-6 overflow-hidden rounded-2xl border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-6 lg:col-span-2 lg:grid-cols-12"
          >
            <div className="lg:col-span-6">
              <span className="inline-block rounded-md bg-[var(--accent-soft)] px-2 py-0.5 font-mono text-[11px] font-medium text-[var(--accent)]">
                {t("features.cloudIam.badge")}
              </span>
              <h3 className="mt-3.5 text-lg font-semibold tracking-tight text-[var(--text-primary)]">
                {t("features.cloudIam.title")}
              </h3>
              <p className="mt-2 text-sm leading-relaxed text-[var(--text-secondary)]">
                {t("features.cloudIam.body")}
              </p>
            </div>

            <div className="overflow-hidden rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)] font-mono text-[11.5px] lg:col-span-6">
              <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--border-subtle)] bg-[var(--bg-elevated)]/70 px-3 py-1.5 text-[11px] text-[var(--text-muted)]">
                <span>Cloud Explorer · 1-click connect</span>
                <span>Air-Gapped: blocked</span>
              </div>
              <div className="space-y-2 p-3">
                <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-3 py-2">
                  <span className="min-w-0 truncate text-[var(--text-primary)]">
                    AWS · prod-orders-aurora
                  </span>
                  <span
                    className="shrink-0 rounded px-1.5 py-0.5 text-[10px] font-medium"
                    style={{
                      backgroundColor: "var(--env-staging-soft)",
                      color: "var(--env-staging)",
                    }}
                  >
                    RDS IAM · SSO
                  </span>
                </div>
                <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-3 py-2">
                  <span className="min-w-0 truncate text-[var(--text-primary)]">
                    GCP · analytics-pg-primary
                  </span>
                  <span
                    className="shrink-0 rounded px-1.5 py-0.5 text-[10px] font-medium"
                    style={{
                      backgroundColor: "var(--status-info-soft)",
                      color: "var(--status-info)",
                    }}
                  >
                    Cloud SQL · ADC
                  </span>
                </div>
                <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-3 py-2">
                  <span className="min-w-0 truncate text-[var(--text-primary)]">
                    Azure · billing-cosmos
                  </span>
                  <span
                    className="shrink-0 rounded px-1.5 py-0.5 text-[10px] font-medium"
                    style={{ backgroundColor: "var(--accent-soft)", color: "var(--accent)" }}
                  >
                    Entra ID · OAuth2
                  </span>
                </div>
              </div>
            </div>
          </article>
        </div>

        {/* 6 open typographic items (3x2) — balanced two-column rhythm, zero orphan cards */}
        <div
          data-testid="features-secondary-grid"
          className="mt-10 grid grid-cols-1 gap-x-10 gap-y-8 border-t border-[var(--border-subtle)] pt-8 md:grid-cols-2"
        >
          <div data-testid="feature-grid-insights">
            <h3 className="text-[15px] font-semibold tracking-tight text-[var(--text-primary)]">
              {t("features.gridInsights.title")}
            </h3>
            <p className="mt-2 text-sm leading-relaxed text-[var(--text-secondary)]">
              {t("features.gridInsights.body")}
            </p>
          </div>

          <div data-testid="feature-schema-sql">
            <h3 className="text-[15px] font-semibold tracking-tight text-[var(--text-primary)]">
              {t("features.schemaSql.title")}
            </h3>
            <p className="mt-2 text-sm leading-relaxed text-[var(--text-secondary)]">
              {t("features.schemaSql.body")}
            </p>
          </div>

          <div data-testid="feature-console-workflow">
            <h3 className="text-[15px] font-semibold tracking-tight text-[var(--text-primary)]">
              {t("features.multiTab.title")}
            </h3>
            <p className="mt-2 text-sm leading-relaxed text-[var(--text-secondary)]">
              {t("features.multiTab.body")}
            </p>
          </div>

          <div>
            <h3 className="text-[15px] font-semibold tracking-tight text-[var(--text-primary)]">
              {t("features.nosql.title")}
            </h3>
            <p className="mt-2 text-sm leading-relaxed text-[var(--text-secondary)]">
              {t("features.nosql.body")}
            </p>
          </div>

          <div data-testid="feature-ai-byok">
            <h3 className="text-[15px] font-semibold tracking-tight text-[var(--text-primary)]">
              {t("features.aiByok.title")}
            </h3>
            <p className="mt-2 text-sm leading-relaxed text-[var(--text-secondary)]">
              {t("features.aiByok.body")}
            </p>
          </div>

          <div>
            <h3 className="text-[15px] font-semibold tracking-tight text-[var(--text-primary)]">
              {t("features.updates.title")}
            </h3>
            <p className="mt-2 text-sm leading-relaxed text-[var(--text-secondary)]">
              {t("features.updates.body")}
            </p>
          </div>
        </div>
      </div>
    </section>
  );
}
