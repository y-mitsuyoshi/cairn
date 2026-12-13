import { DATABASE_GROUPS, TOTAL_SUPPORTED_DATABASES } from "../data/databases";
import type { MessageKey } from "../i18n";

export interface DatabasesSectionProps {
  readonly t: (key: MessageKey) => string;
}

export function DatabasesSection({ t }: DatabasesSectionProps) {
  return (
    <section
      id="databases"
      className="scroll-mt-16 border-t border-[var(--border-subtle)] py-16 sm:py-20"
    >
      <div className="mx-auto max-w-5xl px-4 sm:px-6">
        <div className="max-w-2xl">
          <p className="font-mono text-xs uppercase tracking-wider tabular-nums text-[var(--text-muted)]">
            {t("databases.eyebrow")} · {TOTAL_SUPPORTED_DATABASES}
          </p>
          <h2 className="mt-2 text-2xl font-semibold tracking-tight text-[var(--text-primary)] sm:text-3xl">
            {t("databases.title")}
          </h2>
          <p className="mt-3 text-sm leading-relaxed text-[var(--text-secondary)] sm:text-base">
            {t("databases.subtitle")}
          </p>
        </div>

        <div className="mt-10 grid grid-cols-1 gap-4 sm:grid-cols-2 lg:grid-cols-4">
          {DATABASE_GROUPS.map((group) => (
            <div
              key={group.id}
              className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-5"
            >
              <div className="flex items-baseline justify-between border-b border-[var(--border-subtle)] pb-2.5">
                <h3 className="text-xs font-semibold uppercase tracking-wider text-[var(--text-secondary)]">
                  {t(group.titleKey)}
                </h3>
                <span className="font-mono text-xs tabular-nums text-[var(--text-muted)]">
                  {group.engines.length}
                </span>
              </div>

              <ul className="mt-3 space-y-2 text-sm text-[var(--text-primary)]">
                {group.engines.map((engine) => (
                  <li key={engine.id} className="flex items-baseline justify-between gap-2">
                    <span>{engine.name}</span>
                    {engine.detail ? (
                      <span className="shrink-0 rounded border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-1.5 py-0.5 font-mono text-[10px] text-[var(--text-muted)]">
                        {engine.detail}
                      </span>
                    ) : null}
                  </li>
                ))}
              </ul>
            </div>
          ))}
        </div>

        <div className="mt-5 flex flex-col gap-1.5 text-xs text-[var(--text-muted)] sm:flex-row sm:flex-wrap sm:gap-x-6">
          <p>{t("databases.note.spanner")}</p>
          <p>{t("databases.note.redis")}</p>
        </div>
      </div>
    </section>
  );
}
