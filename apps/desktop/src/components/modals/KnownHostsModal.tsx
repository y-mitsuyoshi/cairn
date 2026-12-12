import { useEffect, useRef, useState } from "react";

import type { KnownHostEntry } from "../../ipc/tauriClient";

export interface KnownHostsModalProps {
  open: boolean;
  hosts: KnownHostEntry[];
  errorMessage?: string | null | undefined;
  onClose: () => void;
  onRefresh: () => void;
  onTrustHost?:
    | ((
        host: string,
        fingerprint: string,
        options?: { port?: number; keyType?: string },
      ) => Promise<boolean> | void)
    | undefined;
  onRemoveHost: (hostPort: string) => void;
}

export function KnownHostsModal({
  open,
  hosts,
  errorMessage = null,
  onClose,
  onRefresh,
  onTrustHost,
  onRemoveHost,
}: KnownHostsModalProps) {
  const [confirmHost, setConfirmHost] = useState<string | null>(null);
  const [hostInput, setHostInput] = useState("");
  const [portInput, setPortInput] = useState("22");
  const [keyTypeInput, setKeyTypeInput] = useState("ssh-ed25519");
  const [fingerprintInput, setFingerprintInput] = useState("");
  const dialogRef = useRef<HTMLDivElement | null>(null);
  const closeBtnRef = useRef<HTMLButtonElement | null>(null);
  const previouslyFocusedRef = useRef<HTMLElement | null>(null);
  const onRefreshRef = useRef(onRefresh);
  onRefreshRef.current = onRefresh;
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;

  useEffect(() => {
    if (!open) {
      setConfirmHost(null);
      if (previouslyFocusedRef.current) {
        previouslyFocusedRef.current.focus();
        previouslyFocusedRef.current = null;
      }
      return;
    }
    previouslyFocusedRef.current =
      document.activeElement instanceof HTMLElement ? document.activeElement : null;
    onRefreshRef.current();
    requestAnimationFrame(() => closeBtnRef.current?.focus());
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        onCloseRef.current();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [open]);

  if (!open) {
    return null;
  }

  const handleTrustSubmit = async () => {
    if (!onTrustHost || !hostInput.trim() || !fingerprintInput.trim()) {
      return;
    }
    const parsedPort = Number.parseInt(portInput.trim(), 10);
    const ok = await onTrustHost(hostInput.trim(), fingerprintInput.trim(), {
      ...(Number.isFinite(parsedPort) && parsedPort > 0 && !hostInput.includes(":")
        ? { port: parsedPort }
        : {}),
      ...(keyTypeInput.trim() ? { keyType: keyTypeInput.trim() } : {}),
    });
    if (ok !== false) {
      setHostInput("");
      setFingerprintInput("");
    }
  };

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label="SSH Known Hosts Manager"
      className="fixed inset-0 z-50 flex items-center justify-center bg-slate-900/40 p-6 backdrop-blur-xs dark:bg-slate-950/75"
      onClick={onClose}
      onKeyDown={(e) => {
        if (e.key === "Tab" && dialogRef.current) {
          const focusables = dialogRef.current.querySelectorAll<HTMLElement>(
            'input, select, button:not([disabled]), [tabindex]:not([tabindex="-1"])',
          );
          if (focusables.length > 0) {
            const first = focusables[0];
            const last = focusables[focusables.length - 1];
            if (e.shiftKey && document.activeElement === first) {
              e.preventDefault();
              last?.focus();
            } else if (!e.shiftKey && document.activeElement === last) {
              e.preventDefault();
              first?.focus();
            }
          }
        }
      }}
    >
      <div
        ref={dialogRef}
        className="flex max-h-[82vh] w-full max-w-xl flex-col overflow-hidden rounded-lg border border-slate-300 bg-white shadow-2xl dark:border-slate-700 dark:bg-slate-900"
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
            ref={closeBtnRef}
            type="button"
            onClick={onClose}
            className="rounded border border-slate-300 bg-white px-2 py-1 text-xs text-slate-700 hover:bg-slate-100 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-300 dark:hover:bg-slate-800"
          >
            Close
          </button>
        </div>

        {errorMessage ? (
          <div
            role="alert"
            className="border-b border-red-500/40 bg-red-50 px-4 py-2 font-mono text-xs text-red-800 dark:bg-red-950/40 dark:text-red-200"
          >
            {errorMessage}
          </div>
        ) : null}

        {/* P1 #6: Wire trust_known_host ("+ Trust Host") */}
        {onTrustHost ? (
          <div className="space-y-2 border-b border-slate-200 bg-slate-50 px-4 py-3 text-xs dark:border-slate-800 dark:bg-slate-950/60">
            <div className="font-semibold text-slate-700 dark:text-slate-300">
              Pin Trusted SSH Host Key
            </div>
            <div className="grid gap-1.5 sm:grid-cols-4">
              <input
                type="text"
                aria-label="Trust SSH host"
                value={hostInput}
                onChange={(e) => setHostInput(e.target.value)}
                placeholder="bastion.example.com"
                className="rounded border border-slate-300 bg-white px-2 py-1 font-mono text-slate-900 sm:col-span-2 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-100"
              />
              <input
                type="text"
                aria-label="Trust SSH port"
                value={portInput}
                onChange={(e) => setPortInput(e.target.value)}
                placeholder="22"
                className="rounded border border-slate-300 bg-white px-2 py-1 font-mono text-slate-900 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-100"
              />
              <input
                type="text"
                aria-label="Trust SSH key type"
                value={keyTypeInput}
                onChange={(e) => setKeyTypeInput(e.target.value)}
                placeholder="ssh-ed25519"
                className="rounded border border-slate-300 bg-white px-2 py-1 font-mono text-slate-900 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-100"
              />
            </div>
            <div className="flex gap-1.5">
              <input
                type="text"
                aria-label="Trust SSH SHA-256 fingerprint"
                value={fingerprintInput}
                onChange={(e) => setFingerprintInput(e.target.value)}
                placeholder="SHA256:..."
                className="min-w-0 flex-1 rounded border border-slate-300 bg-white px-2 py-1 font-mono text-slate-900 dark:border-slate-700 dark:bg-slate-900 dark:text-slate-100"
              />
              <button
                type="button"
                disabled={!hostInput.trim() || !fingerprintInput.trim()}
                onClick={() => void handleTrustSubmit()}
                className="shrink-0 rounded bg-emerald-600 px-3 py-1 font-semibold text-white hover:bg-emerald-500 disabled:opacity-40"
              >
                + Trust Host
              </button>
            </div>
          </div>
        ) : null}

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
                        className="rounded px-1.5 py-1 text-[10px] text-slate-600 hover:bg-slate-200 dark:text-slate-400 dark:hover:bg-slate-800"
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
