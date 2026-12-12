import { useEffect, useState } from "react";

import type { KnownHostEntry } from "../../ipc/tauriClient";

export interface KnownHostsModalProps {
  open: boolean;
  hosts: KnownHostEntry[];
  onClose: () => void;
  onRefresh: () => void;
  onRemoveHost: (hostPort: string) => void;
}

export function KnownHostsModal({
  open,
  hosts,
  onClose,
  onRefresh,
  onRemoveHost,
}: KnownHostsModalProps) {
  const [confirmHost, setConfirmHost] = useState<string | null>(null);

  useEffect(() => {
    if (!open) {
      setConfirmHost(null);
      return;
    }
    onRefresh();
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        onClose();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open]);

  if (!open) {
    return null;
  }

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label="SSH Known Hosts Manager"
      className="fixed inset-0 z-50 flex items-center justify-center bg-slate-950/75 p-6 backdrop-blur-xs"
      onClick={onClose}
    >
      <div
        className="flex max-h-[80vh] w-full max-w-xl flex-col overflow-hidden rounded-lg border border-slate-300 bg-white shadow-2xl dark:border-slate-700 dark:bg-slate-900"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex items-center justify-between border-b border-slate-200 px-4 py-3 dark:border-slate-800">
          <div>
            <h3 className="text-sm font-semibold text-slate-900 dark:text-slate-100">
              SSH Known Hosts ({hosts.length})
            </h3>
            <p className="text-xs text-slate-500 dark:text-slate-400">
              Pinned bastion SHA-256 host keys verified on every russh tunnel handshake.
            </p>
          </div>
          <button
            type="button"
            onClick={onClose}
            className="rounded border border-slate-300 px-2 py-1 text-xs text-slate-700 hover:bg-slate-100 dark:border-slate-700 dark:text-slate-300 dark:hover:bg-slate-800"
          >
            Close
          </button>
        </div>

        <div className="min-h-40 flex-1 overflow-auto p-4 text-xs">
          {hosts.length === 0 ? (
            <p className="py-6 text-center text-slate-500">No pinned SSH host keys stored.</p>
          ) : (
            <ul className="space-y-2">
              {hosts.map((h) => (
                <li
                  key={h.host_port}
                  className="flex items-center justify-between gap-2 rounded border border-slate-200 bg-slate-50 p-2.5 dark:border-slate-800 dark:bg-slate-950/80"
                >
                  <div className="min-w-0">
                    <div className="font-mono font-semibold text-slate-900 dark:text-slate-100">
                      {h.host_port}{" "}
                      <span className="font-normal text-slate-500">({h.key_type})</span>
                    </div>
                    <div className="truncate font-mono text-[11px] text-emerald-700 dark:text-emerald-300">
                      {h.sha256_fingerprint}
                    </div>
                  </div>
                  {confirmHost === h.host_port ? (
                    <div className="flex shrink-0 items-center gap-1">
                      <button
                        type="button"
                        onClick={() => {
                          setConfirmHost(null);
                          onRemoveHost(h.host_port);
                        }}
                        className="rounded bg-red-600 px-2 py-1 text-[10px] font-semibold text-white hover:bg-red-500"
                      >
                        Confirm
                      </button>
                      <button
                        type="button"
                        onClick={() => setConfirmHost(null)}
                        className="rounded px-1.5 py-1 text-[10px] text-slate-500 hover:bg-slate-200 dark:hover:bg-slate-800"
                      >
                        Cancel
                      </button>
                    </div>
                  ) : (
                    <button
                      type="button"
                      onClick={() => setConfirmHost(h.host_port)}
                      className="shrink-0 rounded border border-red-500/40 px-2 py-1 text-[10px] text-red-600 hover:bg-red-50 dark:text-red-300 dark:hover:bg-red-950/40"
                    >
                      Remove
                    </button>
                  )}
                </li>
              ))}
            </ul>
          )}
        </div>
      </div>
    </div>
  );
}
