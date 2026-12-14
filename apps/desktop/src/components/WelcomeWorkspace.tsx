import { type FormEvent, useEffect, useMemo, useRef, useState } from "react";

import { useI18n } from "../i18n";
import type { ConnectionConfig, EngineId, SqlitePathHints } from "../ipc/tauriClient";
import { normalizeSqlitePath } from "../store/sessionStore";
import {
  ENGINE_CATALOG,
  type EngineGroupId,
  getColorTagCssVar,
  getEngineMeta,
  parseProfileExtra,
} from "../utils/engineCatalog";
import {
  CairnLogoMark,
  IconCloud,
  IconDatabase,
  IconPlay,
  IconRefresh,
  IconSearch,
  IconSparkles,
  IconStar,
} from "./ui/Icons";
import { Kbd } from "./ui/Kbd";

export interface WelcomeWorkspaceProps {
  profiles: ConnectionConfig[];
  sqlitePathHints: SqlitePathHints | null;
  isConnecting: boolean;
  onLaunchDemo: (reset?: boolean) => void;
  onConnectSqlitePath: (filePath: string) => void;
  onSelectEngine: (engine: EngineId) => void;
  onSelectProfile: (profile: ConnectionConfig, inNewTab?: boolean) => void;
  onDismiss: () => void;
  onOpenPalette: () => void;
  onOpenCloudExplorer?: (() => void) | undefined;
}

const GROUPS: readonly EngineGroupId[] = [
  "relational",
  "analytical",
  "document",
  "key_value",
] as const;

export function WelcomeWorkspace({
  profiles,
  sqlitePathHints,
  isConnecting,
  onLaunchDemo,
  onConnectSqlitePath,
  onSelectEngine,
  onSelectProfile,
  onDismiss,
  onOpenPalette,
  onOpenCloudExplorer,
}: WelcomeWorkspaceProps) {
  const { t } = useI18n();
  const [sqliteInput, setSqliteInput] = useState(sqlitePathHints?.scratchDbPath ?? ":memory:");
  const userEditedPathRef = useRef(false);
  const [engineQuery, setEngineQuery] = useState("");

  useEffect(() => {
    if (!userEditedPathRef.current && sqlitePathHints?.scratchDbPath) {
      setSqliteInput(sqlitePathHints.scratchDbPath);
    }
  }, [sqlitePathHints?.scratchDbPath]);

  const handleOpenSqlite = (e: FormEvent) => {
    e.preventDefault();
    const clean = normalizeSqlitePath(sqliteInput) || ":memory:";
    onConnectSqlitePath(clean);
  };

  const filteredEngines = useMemo(() => {
    const q = engineQuery.trim().toLowerCase();
    if (!q) return ENGINE_CATALOG;
    return ENGINE_CATALOG.filter((eng) => {
      const localizedDesc = t(`engineDesc.${eng.id}`).toLowerCase();
      return (
        eng.label.toLowerCase().includes(q) ||
        eng.shortLabel.toLowerCase().includes(q) ||
        eng.description.toLowerCase().includes(q) ||
        localizedDesc.includes(q)
      );
    });
  }, [engineQuery, t]);

  const groupHeading = (g: EngineGroupId): string => {
    switch (g) {
      case "relational":
        return t("engineGroup.relational");
      case "analytical":
        return t("engineGroup.analytical");
      case "document":
        return t("engineGroup.document");
      case "key_value":
        return t("engineGroup.keyValue");
    }
  };

  return (
    <div className="flex min-h-0 flex-1 overflow-y-auto bg-[var(--bg-canvas)] px-6 py-8">
      <div className="mx-auto flex w-full max-w-4xl flex-col gap-6">
        {/* Hero Header */}
        <div className="flex flex-wrap items-center justify-between gap-4">
          <div className="flex items-start gap-3">
            <div className="flex h-11 w-11 shrink-0 items-center justify-center rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-surface)] shadow-xs">
              <CairnLogoMark size={26} />
            </div>
            <div>
              <h1 className="text-xl font-semibold tracking-tight text-[var(--text-primary)]">
                {t("welcome.headline")}
              </h1>
              <p className="mt-0.5 text-xs text-[var(--text-secondary)]">
                {t("welcome.subtitle")}
              </p>
            </div>
          </div>

          <div className="flex items-center gap-2">
            {onOpenCloudExplorer && (
              <button
                type="button"
                data-testid="welcome-cloud-btn"
                title={t("cloud.explorerTitle")}
                aria-label={t("cloud.explorerTitle")}
                onClick={onOpenCloudExplorer}
                className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2.5 py-1.5 text-xs font-medium text-[var(--text-primary)] hover:bg-[var(--bg-hover)]"
              >
                <IconCloud size={13} className="text-[var(--accent)]" />
                <span>{t("header.cloud")}</span>
              </button>
            )}
            <button
              type="button"
              onClick={onOpenPalette}
              className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2.5 py-1.5 text-xs text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
            >
              <span>{t("welcome.commandPalette")}</span>
              <Kbd shortcut="Mod+K" />
            </button>
            <button
              type="button"
              onClick={onDismiss}
              className="rounded-lg px-2.5 py-1.5 text-xs text-[var(--text-muted)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
            >
              {t("welcome.skipToEditor")}
            </button>
          </div>
        </div>

        {/* Top 2 Action Cards: Interactive Demo DB + Quick SQLite Open */}
        <div className="grid grid-cols-1 gap-4 md:grid-cols-2">
          <section className="flex flex-col justify-between rounded-xl border border-[var(--accent)]/35 bg-[var(--bg-surface)] p-5 shadow-xs">
            <div>
              <div className="inline-flex items-center gap-1.5 rounded-full bg-[var(--accent-soft)] px-2.5 py-0.5 text-[11px] font-medium text-[var(--accent)]">
                <IconSparkles size={12} />
                {t("welcome.demoBadge")}
              </div>
              <h2 className="mt-2.5 text-sm font-semibold text-[var(--text-primary)]">
                {t("welcome.demoTitle")}
              </h2>
              <p className="mt-1 text-xs leading-relaxed text-[var(--text-secondary)]">
                {t("welcome.demoDesc")}
              </p>
            </div>
            <div className="mt-4 flex flex-wrap items-center gap-2">
              <button
                type="button"
                disabled={isConnecting}
                onClick={() => onLaunchDemo(false)}
                className="inline-flex items-center gap-1.5 rounded-lg bg-[var(--accent-solid)] px-3.5 py-2 text-xs font-semibold text-[var(--accent-fg)] transition hover:bg-[var(--accent-solid-hover)] disabled:opacity-50"
              >
                <IconPlay size={12} />
                {t("welcome.launchDemo")}
              </button>
              <button
                type="button"
                disabled={isConnecting}
                onClick={() => onLaunchDemo(true)}
                className="inline-flex items-center gap-1 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-2.5 py-2 text-xs text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
              >
                <IconRefresh size={12} />
                {t("welcome.resetDemo")}
              </button>
            </div>
          </section>

          <section className="flex flex-col justify-between rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-5 shadow-xs">
            <div>
              <div className="inline-flex items-center gap-1.5 text-xs font-semibold text-[var(--text-primary)]">
                <IconDatabase size={14} className="text-[var(--accent)]" />
                {t("welcome.sqliteQuickTitle")}
              </div>
              <p className="mt-1 text-xs text-[var(--text-secondary)]">
                {t("welcome.sqliteQuickHint")}
              </p>
            </div>
            <form onSubmit={handleOpenSqlite} className="mt-4 flex flex-col gap-2">
              <div className="flex gap-2">
                <input
                  type="text"
                  aria-label="Welcome SQLite path"
                  value={sqliteInput}
                  onChange={(e) => {
                    userEditedPathRef.current = true;
                    setSqliteInput(e.target.value);
                  }}
                  placeholder=":memory: or C:\data\app.sqlite"
                  className="min-w-0 flex-1 rounded-lg border border-[var(--border-strong)] bg-[var(--bg-canvas)] px-2.5 py-1.5 font-mono text-xs text-[var(--text-primary)] placeholder:text-[var(--text-muted)]"
                />
                <button
                  type="submit"
                  disabled={isConnecting}
                  className="shrink-0 rounded-lg border border-[var(--border-strong)] bg-[var(--bg-elevated)] px-3 py-1.5 text-xs font-medium text-[var(--text-primary)] hover:bg-[var(--bg-hover)]"
                >
                  {t("welcome.openSqlite")}
                </button>
              </div>
              <div className="flex flex-wrap gap-1.5 text-[11px]">
                <button
                  type="button"
                  onClick={() => setSqliteInput(":memory:")}
                  className="rounded-md bg-[var(--bg-elevated)] px-2 py-0.5 font-mono text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
                >
                  :memory:
                </button>
                {sqlitePathHints?.scratchDbPath && (
                  <button
                    type="button"
                    onClick={() => setSqliteInput(sqlitePathHints.scratchDbPath)}
                    className="truncate rounded-md bg-[var(--bg-elevated)] px-2 py-0.5 font-mono text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
                  >
                    scratch.sqlite
                  </button>
                )}
              </div>
            </form>
          </section>
        </div>

        {/* Saved Connections Strip */}
        {profiles.length > 0 && (
          <section className="space-y-2.5">
            <h2 className="text-xs font-semibold tracking-wide text-[var(--text-secondary)] uppercase">
              {t("welcome.savedTitle")}
            </h2>
            <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2 lg:grid-cols-3">
              {profiles.slice(0, 6).map((p) => {
                const extra = parseProfileExtra(p.extra_options_json);
                const meta = getEngineMeta(p.engine);
                return (
                  <div
                    key={p.profile_id}
                    className="relative flex items-center justify-between gap-2 overflow-hidden rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-surface)] py-2.5 pr-2.5 pl-3.5 transition hover:border-[var(--border-strong)]"
                  >
                    <span
                      className="absolute inset-y-0 left-0 w-1"
                      style={{ backgroundColor: getColorTagCssVar(extra.colorTag) }}
                    />
                    <button
                      type="button"
                      onClick={() => onSelectProfile(p, false)}
                      className="min-w-0 flex-1 text-left"
                    >
                      <div className="flex items-center gap-1.5">
                        <span className="truncate text-xs font-medium text-[var(--text-primary)]">
                          {p.name}
                        </span>
                        {extra.favorite && (
                          <IconStar size={11} filled={true} className="text-[var(--env-staging)]" />
                        )}
                      </div>
                      <div className="mt-0.5 text-[10px] text-[var(--text-muted)]">
                        {meta.shortLabel} · {p.environment}
                      </div>
                    </button>
                    <button
                      type="button"
                      onClick={() => onSelectProfile(p, true)}
                      className="shrink-0 rounded-md bg-[var(--accent-soft)] px-2 py-1 text-[10px] font-medium text-[var(--accent)] hover:opacity-90"
                    >
                      +Tab
                    </button>
                  </div>
                );
              })}
            </div>
          </section>
        )}

        {/* 20-Engine Calm 4-Group Picker */}
        <section className="space-y-3">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <h2 className="text-xs font-semibold tracking-wide text-[var(--text-secondary)] uppercase">
              {t("welcome.enginesTitle")}
            </h2>
            <div className="flex w-56 items-center gap-1.5 rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2.5 py-1 focus-within:border-[var(--accent)]">
              <IconSearch size={12} className="shrink-0 text-[var(--text-muted)]" />
              <input
                type="text"
                value={engineQuery}
                onChange={(e) => setEngineQuery(e.target.value)}
                placeholder={t("welcome.searchEngines")}
                aria-label="Filter database engines"
                className="min-w-0 flex-1 bg-transparent text-xs text-[var(--text-primary)] placeholder:text-[var(--text-muted)] focus:outline-none"
              />
            </div>
          </div>

          <div className="space-y-4">
            {GROUPS.map((grp) => {
              const items = filteredEngines.filter((e) => e.group === grp);
              if (items.length === 0) return null;
              return (
                <div key={grp} className="space-y-1.5">
                  <div className="text-[11px] font-medium text-[var(--text-muted)]">
                    {groupHeading(grp)}
                  </div>
                  <div className="grid grid-cols-2 gap-2 sm:grid-cols-3 md:grid-cols-4">
                    {items.map((eng) => (
                      <button
                        key={eng.id}
                        type="button"
                        onClick={() => onSelectEngine(eng.id)}
                        className="flex flex-col items-start rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-3 py-2.5 text-left transition hover:border-[var(--accent)]/50 hover:bg-[var(--bg-hover)]/50"
                      >
                        <span className="text-xs font-semibold text-[var(--text-primary)]">
                          {eng.label}
                        </span>
                        <span className="mt-0.5 line-clamp-1 text-[10px] text-[var(--text-muted)]">
                          {t(`engineDesc.${eng.id}`)}
                        </span>
                      </button>
                    ))}
                  </div>
                </div>
              );
            })}
          </div>
        </section>
      </div>
    </div>
  );
}
