import type { EnvironmentTag } from "../ipc/client";
import { useSessionStore } from "../store/sessionStore";

const ENV_BADGE_STYLES: Record<EnvironmentTag, string> = {
  development: "bg-emerald-500/15 text-emerald-300 border-emerald-500/40",
  staging: "bg-amber-500/15 text-amber-300 border-amber-500/40",
  production: "bg-red-500/20 text-red-200 border-red-500/60",
};

export function ConnectionBar() {
  const filePath = useSessionStore((s) => s.filePath);
  const environment = useSessionStore((s) => s.environment);
  const readOnly = useSessionStore((s) => s.readOnly);
  const connection = useSessionStore((s) => s.connection);
  const isConnecting = useSessionStore((s) => s.isConnecting);
  const setFilePath = useSessionStore((s) => s.setFilePath);
  const setEnvironment = useSessionStore((s) => s.setEnvironment);
  const setReadOnly = useSessionStore((s) => s.setReadOnly);
  const connect = useSessionStore((s) => s.connect);
  const disconnect = useSessionStore((s) => s.disconnect);

  const activeEnv = connection?.environment ?? environment;
  const isProd = activeEnv === "production";

  return (
    <header
      className={`flex flex-wrap items-center gap-3 border-b px-4 py-2.5 text-sm ${
        isProd
          ? "border-red-500/60 bg-red-950/30"
          : "border-slate-800 bg-slate-900/90"
      }`}
    >
      <div className="flex items-center gap-2 font-semibold tracking-tight text-slate-100">
        <span className="inline-block h-2.5 w-2.5 rounded-full bg-emerald-400" />
        <span>cairn</span>
      </div>

      <span
        className={`rounded border px-2 py-0.5 text-xs font-semibold uppercase tracking-wide ${ENV_BADGE_STYLES[activeEnv]}`}
      >
        {activeEnv}
      </span>

      <input
        type="text"
        aria-label="SQLite path"
        value={filePath}
        onChange={(e) => setFilePath(e.target.value)}
        placeholder=":memory: or /path/to/database.db"
        className="min-w-64 flex-1 rounded border border-slate-700 bg-slate-950 px-2.5 py-1 font-mono text-xs text-slate-100 placeholder:text-slate-500 focus:border-emerald-500 focus:outline-none"
      />

      <select
        aria-label="Environment tag"
        value={environment}
        onChange={(e) => setEnvironment(e.target.value as EnvironmentTag)}
        className="rounded border border-slate-700 bg-slate-950 px-2 py-1 text-xs text-slate-200 focus:border-emerald-500 focus:outline-none"
      >
        <option value="development">Development</option>
        <option value="staging">Staging</option>
        <option value="production">Production</option>
      </select>

      <label className="flex cursor-pointer items-center gap-1.5 text-xs text-slate-300">
        <input
          type="checkbox"
          checked={readOnly}
          onChange={(e) => setReadOnly(e.target.checked)}
          className="h-3.5 w-3.5 rounded border-slate-600 bg-slate-950 accent-emerald-500"
        />
        <span>Read-Only</span>
      </label>

      {connection ? (
        <button
          type="button"
          onClick={() => void disconnect()}
          className="rounded border border-slate-600 bg-slate-800 px-3 py-1 text-xs font-medium text-slate-100 hover:bg-slate-700"
        >
          Disconnect
        </button>
      ) : (
        <button
          type="button"
          disabled={isConnecting}
          onClick={() => void connect()}
          className="rounded bg-emerald-600 px-3 py-1 text-xs font-medium text-white hover:bg-emerald-500 disabled:opacity-50"
        >
          {isConnecting ? "Connecting..." : "Connect SQLite"}
        </button>
      )}

      {connection?.health.server_version ? (
        <span className="ml-auto font-mono text-xs text-slate-400">
          {connection.health.server_version} ({connection.readOnly ? "RO" : "RW"})
        </span>
      ) : null}
    </header>
  );
}
