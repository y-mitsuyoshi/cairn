import { useState } from "react";
import {
  DATABASE_GROUPS,
  TOTAL_SUPPORTED_DATABASES,
  type DatabaseGroup,
} from "../data/databases";
import type { MessageKey } from "../i18n";

export interface DatabasesSectionProps {
  readonly t: (key: MessageKey) => string;
}

type FilterId = "all" | DatabaseGroup["id"];

export function DatabasesSection({ t }: DatabasesSectionProps) {
  const [filter, setFilter] = useState<FilterId>("all");

  const visibleEngines =
    filter === "all"
      ? DATABASE_GROUPS.flatMap((group) =>
          group.engines.map((engine) => ({
            ...engine,
            groupTitleKey: group.titleKey,
          })),
        )
      : DATABASE_GROUPS.filter((group) => group.id === filter).flatMap((group) =>
          group.engines.map((engine) => ({
            ...engine,
            groupTitleKey: group.titleKey,
          })),
        );

  const filterTabs: readonly { readonly id: FilterId; readonly label: string }[] = [
    { id: "all", label: `${t("databases.filterAll")} (${TOTAL_SUPPORTED_DATABASES})` },
    ...DATABASE_GROUPS.map((group) => ({
      id: group.id,
      label: `${t(group.titleKey)} (${group.engines.length})`,
    })),
  ];

  return (
    <section
      id="databases"
      className="scroll-mt-16 border-t border-[var(--border-subtle)] py-16 sm:py-24"
    >
      <div className="mx-auto max-w-5xl px-4 sm:px-6">
        <div className="flex flex-col justify-between gap-6 md:flex-row md:items-end">
          <div className="max-w-xl">
            <h2 className="text-2xl font-semibold tracking-[-0.025em] text-[var(--text-primary)] sm:text-3xl">
              {t("databases.title")}
            </h2>
            <p className="mt-3 text-sm leading-relaxed text-[var(--text-secondary)] sm:text-[15px]">
              {t("databases.subtitle")}
            </p>
          </div>

          {/* Interactive category filter pills */}
          <div
            role="tablist"
            aria-label={t("databases.title")}
            className="flex flex-wrap gap-1.5"
          >
            {filterTabs.map((tab) => {
              const active = filter === tab.id;
              return (
                <button
                  key={tab.id}
                  type="button"
                  role="tab"
                  aria-selected={active}
                  data-testid={`db-filter-${tab.id}`}
                  onClick={() => setFilter(tab.id)}
                  className={
                    active
                      ? "rounded-lg border border-[var(--border-strong)] bg-[var(--bg-surface)] px-3 py-1.5 text-xs font-medium text-[var(--text-primary)]"
                      : "rounded-lg border border-transparent px-3 py-1.5 text-xs font-medium text-[var(--text-secondary)] transition-colors hover:bg-[var(--bg-elevated)] hover:text-[var(--text-primary)]"
                  }
                >
                  {tab.label}
                </button>
              );
            })}
          </div>
        </div>

        {/* Clean scannable engine grid — no heavy 4-card repetition */}
        <ul className="mt-8 grid grid-cols-1 gap-2.5 sm:grid-cols-2 lg:grid-cols-4">
          {visibleEngines.map((engine) => (
            <li
              key={engine.id}
              className="flex items-center justify-between gap-2 rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-4 py-3 transition-colors hover:border-[var(--border-strong)]"
            >
              <span className="text-sm font-medium text-[var(--text-primary)]">{engine.name}</span>
              <span className="shrink-0 font-mono text-[10.5px] text-[var(--text-muted)]">
                {engine.detail ?? t(engine.groupTitleKey)}
              </span>
            </li>
          ))}
        </ul>

        <div className="mt-5 flex flex-col gap-1 text-xs text-[var(--text-muted)] sm:flex-row sm:flex-wrap sm:gap-x-6">
          <p>{t("databases.note.spanner")}</p>
          <p>{t("databases.note.redis")}</p>
        </div>
      </div>
    </section>
  );
}
