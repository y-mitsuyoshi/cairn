import { useEffect, useRef, useState } from "react";

import { useI18n } from "../../i18n";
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
  const { t } = useI18n();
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
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/50 p-6 backdrop-blur-[2px]"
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
        style={{ boxShadow: "var(--shadow-modal)" }}
        className="flex max-h-[82vh] w-full max-w-xl flex-col overflow-hidden rounded-xl border border-[var(--border-strong)] bg-[var(--bg-surface)] text-[var(--text-primary)]"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex items-center justify-between border-b border-[var(--border-subtle)] bg-[var(--bg-elevated)]/60 px-4 py-3">
          <div>
            <h3 className="text-sm font-semibold text-[var(--text-primary)]">
              {t("modal.knownHosts")} ({hosts.length})
            </h3>
            <p className="text-xs text-[var(--text-secondary)]">
              Trusted SSH host fingerprints.
            </p>
          </div>
          <button
            ref={closeBtnRef}
            type="button"
            onClick={onClose}
            className="rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 py-1 text-xs text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
          >
            {t("common.close")}
          </button>
        </div>

        {errorMessage ? (
          <div
            role="alert"
            className="border-b border-[var(--env-prod)]/40 bg-[var(--env-prod-soft)] px-4 py-2 font-mono text-xs text-[var(--env-prod)]"
          >
            {errorMessage}
          </div>
        ) : null}

        {/* P1 #6: Wire trust_known_host ("+ Trust Host") */}
        {onTrustHost ? (
          <div className="space-y-2 border-b border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-4 py-3 text-xs">
            <div className="font-semibold text-[var(--text-secondary)]">
              Pin Trusted SSH Host Key
            </div>
            <div className="grid gap-1.5 sm:grid-cols-4">
              <input
                type="text"
                aria-label="Trust SSH host"
                value={hostInput}
                onChange={(e) => setHostInput(e.target.value)}
                placeholder="bastion.example.com"
                className="rounded-md border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2 py-1 font-mono text-[var(--text-primary)] placeholder:text-[var(--text-muted)] sm:col-span-2"
              />
              <input
                type="text"
                aria-label="Trust SSH port"
                value={portInput}
                onChange={(e) => setPortInput(e.target.value)}
                placeholder="22"
                className="rounded-md border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2 py-1 font-mono text-[var(--text-primary)] placeholder:text-[var(--text-muted)]"
              />
              <input
                type="text"
                aria-label="Trust SSH key type"
                value={keyTypeInput}
                onChange={(e) => setKeyTypeInput(e.target.value)}
                placeholder="ssh-ed25519"
                className="rounded-md border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2 py-1 font-mono text-[var(--text-primary)] placeholder:text-[var(--text-muted)]"
              />
            </div>
            <div className="flex gap-1.5">
              <input
                type="text"
                aria-label="Trust SSH SHA-256 fingerprint"
                value={fingerprintInput}
                onChange={(e) => setFingerprintInput(e.target.value)}
                placeholder="SHA256:..."
                className="min-w-0 flex-1 rounded-md border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2 py-1 font-mono text-[var(--text-primary)] placeholder:text-[var(--text-muted)]"
              />
              <button
                type="button"
                disabled={!hostInput.trim() || !fingerprintInput.trim()}
                onClick={() => void handleTrustSubmit()}
                className="shrink-0 rounded-lg bg-[var(--accent-solid)] px-3 py-1 font-semibold text-[var(--accent-fg)] hover:bg-[var(--accent-solid-hover)] disabled:opacity-40"
              >
                + Trust Host
              </button>
            </div>
          </div>
        ) : null}

        <div className="min-h-40 flex-1 overflow-auto p-4 text-xs">
          {hosts.length === 0 ? (
            <p className="py-6 text-center text-[var(--text-muted)]">
              No pinned SSH host keys stored.
            </p>
          ) : (
            <ul className="space-y-2">
              {hosts.map((h) => (
                <li
                  key={h.host_port}
                  className="flex items-center justify-between gap-2 rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-2.5"
                >
                  <div className="min-w-0">
                    <div className="font-mono font-semibold text-[var(--text-primary)]">
                      {h.host_port}{" "}
                      <span className="font-normal text-[var(--text-muted)]">({h.key_type})</span>
                    </div>
                    <div className="truncate font-mono text-[11px] text-[var(--accent)]">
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
                        className="rounded-md bg-[var(--env-prod)] px-2 py-1 text-[10px] font-semibold text-white hover:opacity-90"
                      >
                        {t("conn.confirmDelete")}
                      </button>
                      <button
                        type="button"
                        onClick={() => setConfirmHost(null)}
                        className="rounded px-1.5 py-1 text-[10px] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]"
                      >
                        {t("conn.cancel")}
                      </button>
                    </div>
                  ) : (
                    <button
                      type="button"
                      onClick={() => setConfirmHost(h.host_port)}
                      className="shrink-0 rounded-md border border-[var(--env-prod)]/40 bg-[var(--env-prod-soft)] px-2 py-1 text-[10px] text-[var(--env-prod)] hover:opacity-90"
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
