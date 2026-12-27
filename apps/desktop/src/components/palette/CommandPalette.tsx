import { useEffect, useId, useMemo, useRef, useState } from "react";

import { useI18n } from "../../i18n";
import { IconSearch } from "../ui/Icons";
import { Kbd } from "../ui/Kbd";
import { isTopEscapeLayer, popEscapeLayer, pushEscapeLayer } from "../ui/ModalShell";

export type PaletteScope = "all" | "tables" | "columns" | "queries" | "connections" | "actions";

export interface PaletteCommand {
  id: string;
  label: string;
  category: string;
  scope?: Exclude<PaletteScope, "all"> | undefined;
  detail?: string | undefined;
  shortcut?: string | undefined;
  action: () => void;
  /** Optional Shift+Enter secondary action (e.g. insert table/column name directly into SQL editor). */
  secondaryAction?: (() => void) | undefined;
}

const MAX_RENDERED_RESULTS = 50;

function inferScope(cmd: PaletteCommand): Exclude<PaletteScope, "all"> {
  if (cmd.scope) return cmd.scope;
  const cat = cmd.category.toLowerCase();
  if (cat.includes("column")) return "columns";
  if (cat.includes("table") || cat.includes("schema")) return "tables";
  if (cat.includes("saved") || cat.includes("query") || cat.includes("history")) return "queries";
  if (cat.includes("profile") || cat.includes("connect")) return "connections";
  return "actions";
}

/** Deterministic case-insensitive multi-token filter for Search Everywhere / Cmd+K palette. */
export function filterPaletteCommands(
  commands: PaletteCommand[],
  query: string,
  scope: PaletteScope = "all",
): PaletteCommand[] {
  const scoped =
    scope === "all" ? commands : commands.filter((cmd) => inferScope(cmd) === scope);
  const q = query.trim().toLowerCase();
  if (!q) {
    return scoped;
  }
  const tokens = q.split(/\s+/);
  return scoped.filter((cmd) => {
    const haystack = `${cmd.category} ${cmd.label} ${cmd.detail ?? ""}`.toLowerCase();
    return tokens.every((tok) => haystack.includes(tok));
  });
}

interface CommandPaletteProps {
  open: boolean;
  onClose: () => void;
  commands: PaletteCommand[];
}

export function CommandPalette({ open, onClose, commands }: CommandPaletteProps) {
  const { t } = useI18n();
  const listboxId = useId();
  const [query, setQuery] = useState("");
  const [scope, setScope] = useState<PaletteScope>("all");
  const [selectedIndex, setSelectedIndex] = useState(0);
  const inputRef = useRef<HTMLInputElement | null>(null);
  const dialogRef = useRef<HTMLDivElement | null>(null);
  const itemRefs = useRef<Array<HTMLButtonElement | null>>([]);
  const previouslyFocusedRef = useRef<HTMLElement | null>(null);
  const layerIdRef = useRef<symbol>(Symbol("command-palette"));
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;

  const filteredAll = useMemo(
    () => filterPaletteCommands(commands, query, scope),
    [commands, query, scope],
  );
  const filtered = useMemo(() => filteredAll.slice(0, MAX_RENDERED_RESULTS), [filteredAll]);

  const availableScopes = useMemo(() => {
    const present = new Set<PaletteScope>(["all"]);
    for (const c of commands) {
      present.add(inferScope(c));
    }
    return present;
  }, [commands]);

  const clampedIndex =
    filtered.length === 0 ? 0 : Math.min(selectedIndex, filtered.length - 1);

  useEffect(() => {
    if (!open) {
      return;
    }
    const prev =
      document.activeElement instanceof HTMLElement ? document.activeElement : null;
    previouslyFocusedRef.current = prev;
    setQuery("");
    setScope("all");
    setSelectedIndex(0);
    requestAnimationFrame(() => inputRef.current?.focus());

    const layerId = layerIdRef.current;
    pushEscapeLayer(layerId);
    const onWinKey = (e: KeyboardEvent) => {
      if (e.key === "Escape" && isTopEscapeLayer(layerId)) {
        e.preventDefault();
        e.stopPropagation();
        onCloseRef.current();
      }
    };
    window.addEventListener("keydown", onWinKey);
    return () => {
      window.removeEventListener("keydown", onWinKey);
      popEscapeLayer(layerId);
      if (prev && prev.isConnected) {
        prev.focus();
      }
      previouslyFocusedRef.current = null;
    };
  }, [open]);

  useEffect(() => {
    if (!open) return;
    const activeBtn = itemRefs.current[clampedIndex];
    if (activeBtn && typeof activeBtn.scrollIntoView === "function") {
      activeBtn.scrollIntoView({ block: "nearest" });
    }
  }, [open, clampedIndex]);

  if (!open) {
    return null;
  }

  const runSelected = (idx: number, useSecondary = false) => {
    const cmd = filtered[idx];
    if (!cmd) return;
    onClose();
    if (useSecondary && cmd.secondaryAction) {
      cmd.secondaryAction();
    } else {
      cmd.action();
    }
  };

  const scopePills: Array<{ id: PaletteScope; label: string }> = [
    { id: "all", label: t("palette.scopeAll") },
    { id: "tables", label: t("palette.scopeTables") },
    { id: "columns", label: t("palette.scopeColumns") },
    { id: "queries", label: t("palette.scopeQueries") },
    { id: "connections", label: t("palette.scopeConnections") },
    { id: "actions", label: t("palette.scopeActions") },
  ];

  const activeOptionId = filtered[clampedIndex]
    ? `${listboxId}-opt-${clampedIndex}`
    : undefined;

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label={t("welcome.commandPalette")}
      className="fixed inset-0 z-50 flex items-start justify-center bg-black/50 pt-16 backdrop-blur-[2px]"
      onClick={onClose}
      onKeyDown={(e) => {
        if (e.key === "Escape") {
          if (isTopEscapeLayer(layerIdRef.current)) {
            e.preventDefault();
            e.stopPropagation();
            onClose();
          }
        } else if (e.key === "Tab" && dialogRef.current) {
          const focusables = dialogRef.current.querySelectorAll<HTMLElement>(
            'input, button:not([disabled]), [tabindex]:not([tabindex="-1"])',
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
        className="w-full max-w-2xl overflow-hidden rounded-xl border border-[var(--border-strong)] bg-[var(--bg-surface)] text-[var(--text-primary)]"
        style={{ boxShadow: "var(--shadow-modal)" }}
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex items-center gap-2 border-b border-[var(--border-subtle)] px-3.5 py-3">
          <IconSearch size={15} className="shrink-0 text-[var(--text-muted)]" />
          <input
            ref={inputRef}
            type="text"
            role="combobox"
            aria-expanded="true"
            aria-controls={listboxId}
            aria-autocomplete="list"
            aria-activedescendant={activeOptionId}
            aria-label={t("palette.searchLabel")}
            value={query}
            onChange={(e) => {
              setQuery(e.target.value);
              setSelectedIndex(0);
            }}
            onKeyDown={(e) => {
              if (e.key === "Escape") {
                if (isTopEscapeLayer(layerIdRef.current)) {
                  e.preventDefault();
                  e.stopPropagation();
                  onClose();
                }
              } else if (e.key === "ArrowDown") {
                e.preventDefault();
                setSelectedIndex((prev) =>
                  Math.min(prev + 1, Math.max(0, filtered.length - 1)),
                );
              } else if (e.key === "ArrowUp") {
                e.preventDefault();
                setSelectedIndex((prev) => Math.max(prev - 1, 0));
              } else if (e.key === "Enter") {
                e.preventDefault();
                runSelected(clampedIndex, e.shiftKey);
              }
            }}
            placeholder={t("palette.placeholder")}
            className="w-full bg-transparent text-sm text-[var(--text-primary)] placeholder:text-[var(--text-muted)] focus:outline-none"
          />
          <Kbd shortcut="Esc" />
        </div>

        {/* Search Everywhere Scope Pills */}
        {availableScopes.size > 2 && (
          <div className="flex flex-wrap items-center gap-1 border-b border-[var(--border-subtle)] bg-[var(--bg-elevated)]/50 px-3 py-1.5 text-[11px]">
            {scopePills
              .filter((p) => availableScopes.has(p.id))
              .map((p) => (
                <button
                  key={p.id}
                  type="button"
                  onClick={() => {
                    setScope(p.id);
                    setSelectedIndex(0);
                  }}
                  className={`rounded-md px-2 py-0.5 transition ${
                    scope === p.id
                      ? "bg-[var(--accent-soft)] font-semibold text-[var(--accent)]"
                      : "text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]"
                  }`}
                >
                  {p.label}
                </button>
              ))}
            <span className="ml-auto hidden text-[10px] text-[var(--text-muted)] sm:inline">
              {t("palette.shiftEnterHint")}
            </span>
          </div>
        )}

        <ul
          id={listboxId}
          role="listbox"
          aria-label={t("palette.matchingCommands")}
          className="max-h-96 overflow-auto py-1.5 text-xs"
        >
          {filtered.length === 0 ? (
            <li className="px-4 py-8 text-center text-[var(--text-muted)]">
              {t("palette.noMatches")}
            </li>
          ) : (
            filtered.map((cmd, idx) => (
              <li
                key={cmd.id}
                id={`${listboxId}-opt-${idx}`}
                role="option"
                aria-selected={idx === clampedIndex}
              >
                <button
                  ref={(el) => {
                    itemRefs.current[idx] = el;
                  }}
                  type="button"
                  onMouseEnter={() => setSelectedIndex(idx)}
                  onClick={(e) => runSelected(idx, e.shiftKey)}
                  className={`flex w-full items-center justify-between gap-3 px-4 py-2 text-left transition ${
                    idx === clampedIndex
                      ? "bg-[var(--accent-soft)] text-[var(--text-primary)]"
                      : "text-[var(--text-primary)] hover:bg-[var(--bg-hover)]/70"
                  }`}
                >
                  <div className="flex min-w-0 items-center gap-2">
                    <span className="shrink-0 rounded bg-[var(--bg-elevated)] px-1.5 py-0.5 font-mono text-[10px] text-[var(--text-secondary)]">
                      {cmd.category}
                    </span>
                    <span className="truncate font-medium">{cmd.label}</span>
                    {cmd.detail && (
                      <span className="truncate font-mono text-[10px] text-[var(--text-muted)]">
                        {cmd.detail}
                      </span>
                    )}
                  </div>
                  {cmd.shortcut ? <Kbd shortcut={cmd.shortcut} /> : null}
                </button>
              </li>
            ))
          )}
        </ul>

        {filteredAll.length > MAX_RENDERED_RESULTS && (
          <div className="border-t border-[var(--border-subtle)] bg-[var(--bg-elevated)]/40 px-4 py-1 text-right text-[10px] text-[var(--text-muted)]">
            {t("palette.showingTopMatches", {
              shown: MAX_RENDERED_RESULTS,
              total: filteredAll.length,
            })}
          </div>
        )}
      </div>
    </div>
  );
}
