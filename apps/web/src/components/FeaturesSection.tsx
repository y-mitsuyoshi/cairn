import type { ReactNode } from "react";
import type { MessageKey } from "../i18n";
import {
  IconBraces,
  IconCpu,
  IconLayers,
  IconRefresh,
  IconTable,
  IconTerminal,
} from "./Icons";

export interface FeaturesSectionProps {
  readonly t: (key: MessageKey) => string;
}

interface FeatureSpec {
  readonly id: string;
  readonly icon: ReactNode;
  readonly titleKey: MessageKey;
  readonly bodyKey: MessageKey;
}

const FEATURES: readonly FeatureSpec[] = [
  {
    id: "multi-tab",
    icon: <IconLayers size={18} />,
    titleKey: "features.multiTab.title",
    bodyKey: "features.multiTab.body",
  },
  {
    id: "stage-edit",
    icon: <IconTable size={18} />,
    titleKey: "features.stageEdit.title",
    bodyKey: "features.stageEdit.body",
  },
  {
    id: "query-explain",
    icon: <IconTerminal size={18} />,
    titleKey: "features.queryExplain.title",
    bodyKey: "features.queryExplain.body",
  },
  {
    id: "nosql",
    icon: <IconBraces size={18} />,
    titleKey: "features.nosql.title",
    bodyKey: "features.nosql.body",
  },
  {
    id: "updates",
    icon: <IconRefresh size={18} />,
    titleKey: "features.updates.title",
    bodyKey: "features.updates.body",
  },
  {
    id: "native",
    icon: <IconCpu size={18} />,
    titleKey: "features.native.title",
    bodyKey: "features.native.body",
  },
];

export function FeaturesSection({ t }: FeaturesSectionProps) {
  return (
    <section
      id="features"
      className="scroll-mt-16 border-t border-[var(--border-subtle)] py-16 sm:py-20"
    >
      <div className="mx-auto max-w-5xl px-4 sm:px-6">
        <div className="max-w-2xl">
          <p className="font-mono text-xs uppercase tracking-wider text-[var(--text-muted)]">
            {t("features.eyebrow")}
          </p>
          <h2 className="mt-2 text-2xl font-semibold tracking-tight text-[var(--text-primary)] sm:text-3xl">
            {t("features.title")}
          </h2>
          <p className="mt-3 text-sm leading-relaxed text-[var(--text-secondary)] sm:text-base">
            {t("features.subtitle")}
          </p>
        </div>

        <div className="mt-10 grid grid-cols-1 gap-4 md:grid-cols-2 lg:grid-cols-3">
          {FEATURES.map((feature) => (
            <article
              key={feature.id}
              className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-5 transition-colors hover:border-[var(--border-strong)]"
            >
              <div className="inline-flex h-9 w-9 items-center justify-center rounded-md border border-[var(--border-subtle)] bg-[var(--bg-canvas)] text-[var(--accent)]">
                {feature.icon}
              </div>
              <h3 className="mt-4 text-[15px] font-semibold tracking-tight text-[var(--text-primary)]">
                {t(feature.titleKey)}
              </h3>
              <p className="mt-2 text-sm leading-relaxed text-[var(--text-secondary)]">
                {t(feature.bodyKey)}
              </p>
            </article>
          ))}
        </div>
      </div>
    </section>
  );
}
