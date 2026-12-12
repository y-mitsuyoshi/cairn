import { useState } from "react";

import type { ConnectionConfig, EngineId, SqlitePathHints } from "../ipc/tauriClient";
import { normalizeSqlitePath } from "../store/sessionStore";

export interface WelcomeWorkspaceProps {
  profiles: ConnectionConfig[];
  sqlitePathHints: SqlitePathHints | null;
  isConnecting: boolean;
  onLaunchDemo: () => void;
  onConnectSqlitePath: (path: string) => void;
  onSelectEngine: (engine: EngineId) => void;
  onSelectProfile: (profile: ConnectionConfig) => void;
  onDismiss: () => void;
  onOpenPalette: () => void;
}

const ENGINE_GROUPS: ReadonlyArray<{
  group: string;
  engines: ReadonlyArray<{ id: EngineId; name: string; desc: string }>;
}> = [
  {
    group: "Relational SQL",
    engines: [
      { id: "sqlite", name: "SQLite", desc: "Local file or :memory:" },
      { id: "postgres", name: "PostgreSQL", desc: "TLS / SSH + binary wire" },
      { id: "mysql", name: "MySQL", desc: "TLS / SSH + EXPLAIN JSON" },
      { id: "maria_db", name: "MariaDB", desc: "ANALYZE & strict DDL" },
      { id: "ti_db", name: "TiDB", desc: "Distributed SQL cluster" },
      { id: "cloud_spanner", name: "Cloud Spanner", desc: "GoogleSQL / PG sidecar" },
    ],
  },
  {
    group: "Document",
    engines: [{ id: "mongo_db", name: "MongoDB", desc: "Extended JSON & pipelines" }],
  },
  {
    group: "Key-Value",
    engines: [
      { id: "redis", name: "Redis", desc: "Cursor SCAN & Cluster" },
      { id: "valkey", name: "Valkey", desc: "Open-source Redis fork" },
    ],
  },
];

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
}: WelcomeWorkspaceProps) {
  const [sqlitePathDraft, setSqlitePathDraft] = useState("");
  const isWindowsHost =
    typeof navigator !== "undefined" && /win/i.test(navigator.platform || navigator.userAgent);

  const handleOpenSqlite = (e: React.FormEvent) => {
    e.preventDefault();
    const cleaned = normalizeSqlitePath(sqlitePathDraft) || ":memory:";
    setSqlitePathDraft(cleaned);
    onConnectSqlitePath(cleaned);
  };

  return (
    <div className="flex min-h-0 flex-1 overflow-auto bg-slate-50/70 p-6 dark:bg-slate-950">
      <div className="mx-auto flex w-full max-w-4xl flex-col gap-5">
        {/* Hero Card */}
        <section className="rounded-xl border border-slate-200 bg-white p-6 shadow-sm dark:border-slate-800 dark:bg-slate-900/90">
          <div className="flex flex-wrap items-start justify-between gap-4">
            <div className="space-y-1.5">
              <div className="flex items-center gap-2">
                <span className="font-mono text-lg font-bold tracking-tight text-emerald-700 dark:text-emerald-400">
                  cairn
                </span>
                <span className="rounded-full border border-emerald-500/40 bg-emerald-500/10 px-2 py-0.5 font-mono text-[10px] font-semibold text-emerald-700 dark:text-emerald-300">
                  Apache-2.0 · Zero Telemetry · Pure Rust TLS
                </span>
              </div>
              <h1 className="text-base font-semibold text-slate-900 dark:text-slate-100">
                Multi-Paradigm Database Client for SQL, Document, and Key-Value Engines
              </h1>
              <p className="max-w-2xl text-xs text-slate-600 dark:text-slate-400">
                Explore Apache Arrow 60fps virtual scrolling, ER diagrams, visual EXPLAIN plans,
                column statistics, and transactional SQL diff staging immediately — 100% offline.
              </p>
            </div>
          </div>

          <div className="mt-4 flex flex-wrap items-center gap-2.5">
            <button
              type="button"
              disabled={isConnecting}
              onClick={onLaunchDemo}
              className="rounded-md bg-emerald-600 px-4 py-2 text-xs font-semibold text-white shadow-xs hover:bg-emerald-500 disabled:opacity-50"
            >
              {isConnecting
                ? "Launching Demo Database..."
                : "Launch Interactive Demo Database (SQLite)"}
            </button>
            <button
              type="button"
              disabled={isConnecting}
              onClick={() => onConnectSqlitePath(":memory:")}
              className="rounded-md border border-slate-300 bg-white px-3.5 py-2 text-xs font-medium text-slate-800 hover:bg-slate-100 disabled:opacity-50 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-200 dark:hover:bg-slate-800"
            >
              Blank In-Memory SQLite
            </button>
            <button
              type="button"
              onClick={onDismiss}
              className="rounded-md border border-transparent px-3 py-2 text-xs font-medium text-slate-600 hover:bg-slate-200/70 hover:text-slate-900 dark:text-slate-400 dark:hover:bg-slate-800 dark:hover:text-slate-100"
            >
              Open Blank SQL Editor
            </button>
          </div>

          {/* SQLite Quick Open Bar */}
          <form
            onSubmit={handleOpenSqlite}
            className="mt-4 flex flex-wrap items-center gap-2 rounded-lg border border-slate-200 bg-slate-50 p-2.5 text-xs dark:border-slate-800 dark:bg-slate-950/70"
          >
            <span className="font-mono text-[11px] font-semibold text-slate-600 dark:text-slate-400">
              SQLite Quick Open:
            </span>
            <input
              type="text"
              aria-label="Welcome SQLite path"
              value={sqlitePathDraft}
              onChange={(e) => setSqlitePathDraft(e.target.value)}
              onBlur={() => {
                const cleaned = normalizeSqlitePath(sqlitePathDraft);
                if (cleaned !== sqlitePathDraft) {
                  setSqlitePathDraft(cleaned);
                }
              }}
              placeholder={
                isWindowsHost
                  ? 'C:\\data\\app.db or :memory: (quotes auto-stripped)'
                  : '/path/to/database.db or :memory:'
              }
              className="min-w-52 flex-1 rounded border border-slate-300 bg-white px-2.5 py-1 font-mono text-xs text-slate-900 placeholder:text-slate-400 focus:border-emerald-500 focus:outline-none dark:border-slate-700 dark:bg-slate-900 dark:text-slate-100"
            />
            <button
              type="button"
              onClick={() => setSqlitePathDraft(":memory:")}
              className="rounded border border-slate-300 bg-white px-2 py-1 font-mono text-[10px] text-slate-700 hover:bg-slate-200 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-300 dark:hover:bg-slate-800"
            >
              :memory:
            </button>
            <button
              type="button"
              onClick={() =>
                setSqlitePathDraft(sqlitePathHints?.scratchDbPath ?? "./cairn-scratch.sqlite")
              }
              className="rounded border border-slate-300 bg-white px-2 py-1 font-mono text-[10px] text-slate-700 hover:bg-slate-200 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-300 dark:hover:bg-slate-800"
            >
              Local Scratch DB
            </button>
            <button
              type="submit"
              disabled={isConnecting}
              className="rounded bg-slate-900 px-3 py-1 font-semibold text-white hover:bg-slate-700 disabled:opacity-50 dark:bg-emerald-700 dark:hover:bg-emerald-600"
            >
              Open SQLite
            </button>
          </form>
        </section>

        {/* Saved Profiles Quick-Launch Strip */}
        {profiles.length > 0 ? (
          <section className="rounded-xl border border-slate-200 bg-white p-4 shadow-sm dark:border-slate-800 dark:bg-slate-900/80">
            <h2 className="mb-2 text-xs font-semibold uppercase tracking-wider text-slate-500 dark:text-slate-400">
              Saved Connection Profiles ({profiles.length})
            </h2>
            <div className="grid gap-2 sm:grid-cols-2 md:grid-cols-3">
              {profiles.slice(0, 6).map((prof) => (
                <button
                  key={prof.profile_id}
                  type="button"
                  onClick={() => onSelectProfile(prof)}
                  className="flex flex-col items-start gap-1 rounded-lg border border-slate-200 bg-slate-50 p-2.5 text-left transition-colors hover:border-emerald-500/60 hover:bg-emerald-50/40 dark:border-slate-800 dark:bg-slate-950/60 dark:hover:border-emerald-500/50 dark:hover:bg-slate-800/80"
                >
                  <span className="w-full truncate text-xs font-semibold text-slate-900 dark:text-slate-100">
                    {prof.name}
                  </span>
                  <div className="flex flex-wrap items-center gap-1 font-mono text-[10px]">
                    <span className="rounded bg-slate-200 px-1.5 py-0.5 uppercase text-slate-700 dark:bg-slate-800 dark:text-slate-300">
                      {prof.engine}
                    </span>
                    <span
                      className={`rounded px-1.5 py-0.5 uppercase ${
                        prof.environment === "production"
                          ? "bg-red-500/20 text-red-700 dark:text-red-300"
                          : prof.environment === "staging"
                            ? "bg-amber-500/20 text-amber-700 dark:text-amber-300"
                            : "bg-emerald-500/15 text-emerald-700 dark:text-emerald-300"
                      }`}
                    >
                      {prof.environment}
                    </span>
                    {prof.read_only ? (
                      <span className="rounded bg-sky-500/15 px-1 py-0.5 text-sky-700 dark:text-sky-300">
                        RO
                      </span>
                    ) : null}
                  </div>
                </button>
              ))}
            </div>
          </section>
        ) : null}

        {/* Quick Engine Cards (All 9 Engines Grouped by Paradigm) */}
        <section className="rounded-xl border border-slate-200 bg-white p-4 shadow-sm dark:border-slate-800 dark:bg-slate-900/80">
          <h2 className="mb-3 text-xs font-semibold uppercase tracking-wider text-slate-500 dark:text-slate-400">
            Connect to a Database Engine
          </h2>
          <div className="space-y-3">
            {ENGINE_GROUPS.map((grp) => (
              <div key={grp.group}>
                <div className="mb-1.5 text-[11px] font-semibold text-slate-600 dark:text-slate-400">
                  {grp.group}
                </div>
                <div className="grid gap-2 sm:grid-cols-2 md:grid-cols-3">
                  {grp.engines.map((eng) => (
                    <button
                      key={eng.id}
                      type="button"
                      onClick={() => onSelectEngine(eng.id)}
                      className="flex flex-col items-start rounded-lg border border-slate-200 bg-slate-50 px-3 py-2 text-left transition-colors hover:border-emerald-500/60 hover:bg-emerald-50/40 dark:border-slate-800 dark:bg-slate-950/60 dark:hover:border-emerald-500/50 dark:hover:bg-slate-800/80"
                    >
                      <span className="text-xs font-semibold text-slate-900 dark:text-slate-100">
                        {eng.name}
                      </span>
                      <span className="text-[11px] text-slate-500 dark:text-slate-400">
                        {eng.desc}
                      </span>
                    </button>
                  ))}
                </div>
              </div>
            ))}
          </div>
        </section>

        {/* Feature & Shortcut Discovery Strip */}
        <section className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-slate-200 bg-white px-4 py-3 text-[11px] text-slate-600 shadow-sm dark:border-slate-800 dark:bg-slate-900/80 dark:text-slate-400">
          <div className="flex flex-wrap items-center gap-2">
            <button
              type="button"
              onClick={onOpenPalette}
              className="rounded border border-slate-300 bg-slate-100 px-2 py-0.5 font-mono text-slate-800 hover:bg-slate-200 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-200 dark:hover:bg-slate-800"
            >
              Cmd/Ctrl + K · Command Palette
            </button>
            <span className="rounded bg-slate-100 px-2 py-0.5 font-mono dark:bg-slate-800">
              ER Diagram
            </span>
            <span className="rounded bg-slate-100 px-2 py-0.5 font-mono dark:bg-slate-800">
              Visual EXPLAIN
            </span>
            <span className="rounded bg-slate-100 px-2 py-0.5 font-mono dark:bg-slate-800">
              Σ Column Stats
            </span>
            <span className="rounded bg-slate-100 px-2 py-0.5 font-mono dark:bg-slate-800">
              Staged Diff Edit
            </span>
            <span className="rounded bg-slate-100 px-2 py-0.5 font-mono dark:bg-slate-800">
              Cmd/Ctrl + S · Saved Queries
            </span>
          </div>
          <span className="font-mono text-[10px] text-emerald-700 dark:text-emerald-400">
            100% Offline &amp; Air-Gapped Ready
          </span>
        </section>
      </div>
    </div>
  );
}
