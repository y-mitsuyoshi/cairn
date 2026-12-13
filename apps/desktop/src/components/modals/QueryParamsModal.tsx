import { useEffect, useMemo, useRef, useState } from "react";

import { useI18n } from "../../i18n";
import type { EngineId, ParamBindValue, QueryParamSpec } from "../../ipc/tauriClient";
import { type SpannerDialectKind, previewBindSqlParams } from "../../utils/sqlUtils";

export interface QueryParamsModalProps {
  open: boolean;
  sql: string;
  specs: QueryParamSpec[];
  engine: EngineId;
  spannerDialect?: SpannerDialectKind | undefined;
  initialValues?: Record<string, ParamBindValue> | undefined;
  onClose: () => void;
  onExecute: (params: Record<string, ParamBindValue>) => void;
}

type ParamTypeChoice = ParamBindValue["kind"];

interface DraftEntry {
  type: ParamTypeChoice;
  rawText: string;
  boolVal: boolean;
}

const SAFE_IDENTIFIER_RE = /^[A-Za-z_][A-Za-z0-9_]*(\.[A-Za-z_][A-Za-z0-9_]*)*$/;

function draftToBindValue(draft: DraftEntry): { value?: ParamBindValue; error?: string } {
  switch (draft.type) {
    case "null":
      return { value: { kind: "null" } };
    case "bool":
      return { value: { kind: "bool", value: draft.boolVal } };
    case "int": {
      const trimmed = draft.rawText.trim();
      if (!/^-?\d+$/.test(trimmed)) {
        return { error: "Must be a valid integer" };
      }
      const parsed = Number.parseInt(trimmed, 10);
      if (!Number.isSafeInteger(parsed)) {
        return { error: "Integer out of safe range" };
      }
      return { value: { kind: "int", value: parsed } };
    }
    case "float": {
      const trimmed = draft.rawText.trim();
      const parsed = Number(trimmed);
      if (trimmed === "" || !Number.isFinite(parsed)) {
        return { error: "Must be a finite decimal number" };
      }
      return { value: { kind: "float", value: parsed } };
    }
    case "identifier": {
      const trimmed = draft.rawText.trim();
      if (!trimmed) {
        return { error: "Identifier cannot be empty" };
      }
      if (trimmed.length > 128 || !SAFE_IDENTIFIER_RE.test(trimmed)) {
        return {
          error: "Identifier must contain only letters, digits, underscores, and dots (max 128 chars)",
        };
      }
      return { value: { kind: "identifier", value: trimmed } };
    }
    default:
      return { value: { kind: "string", value: draft.rawText } };
  }
}

function initialDraftFor(existing?: ParamBindValue): DraftEntry {
  if (!existing) {
    return { type: "string", rawText: "", boolVal: false };
  }
  switch (existing.kind) {
    case "null":
      return { type: "null", rawText: "", boolVal: false };
    case "bool":
      return { type: "bool", rawText: String(existing.value), boolVal: existing.value };
    case "int":
    case "float":
      return { type: existing.kind, rawText: String(existing.value), boolVal: false };
    case "identifier":
    case "string":
      return { type: existing.kind, rawText: existing.value, boolVal: false };
  }
}

export function QueryParamsModal({
  open,
  sql,
  specs,
  engine,
  spannerDialect,
  initialValues,
  onClose,
  onExecute,
}: QueryParamsModalProps) {
  const { t } = useI18n();
  const dialogRef = useRef<HTMLDivElement | null>(null);
  const previouslyFocusedRef = useRef<HTMLElement | null>(null);
  const initialValuesRef = useRef(initialValues);
  initialValuesRef.current = initialValues;
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;
  const [drafts, setDrafts] = useState<Record<string, DraftEntry>>({});

  const specsSignature = useMemo(
    () => specs.map((s) => `${s.name}:${s.style}`).join("|"),
    [specs],
  );

  useEffect(() => {
    if (!open) {
      if (previouslyFocusedRef.current) {
        previouslyFocusedRef.current.focus();
        previouslyFocusedRef.current = null;
      }
      return;
    }
    previouslyFocusedRef.current =
      document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const next: Record<string, DraftEntry> = {};
    for (const spec of specs) {
      next[spec.name] = initialDraftFor(initialValuesRef.current?.[spec.name]);
    }
    setDrafts(next);
    const onWinKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        onCloseRef.current();
      }
    };
    window.addEventListener("keydown", onWinKey);
    return () => window.removeEventListener("keydown", onWinKey);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, specsSignature]);

  const { boundValues, errors } = useMemo(() => {
    const values: Record<string, ParamBindValue> = {};
    const errs: Record<string, string> = {};
    for (const spec of specs) {
      const draft = drafts[spec.name] ?? { type: "string", rawText: "", boolVal: false };
      const res = draftToBindValue(draft);
      if (res.error) {
        errs[spec.name] = res.error;
      } else if (res.value) {
        values[spec.name] = res.value;
      }
    }
    return { boundValues: values, errors: errs };
  }, [specs, drafts]);

  const previewSql = useMemo(
    () => previewBindSqlParams(sql, boundValues, engine, spannerDialect),
    [sql, boundValues, engine, spannerDialect],
  );

  if (!open) {
    return null;
  }

  const hasErrors = Object.keys(errors).length > 0;

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label="Bind SQL Query Parameters"
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/50 p-6 backdrop-blur-[2px]"
      onClick={onClose}
      onKeyDown={(e) => {
        if (e.key === "Escape") {
          e.preventDefault();
          onClose();
        } else if (e.key === "Tab" && dialogRef.current) {
          const focusables = dialogRef.current.querySelectorAll<HTMLElement>(
            'input:not([disabled]), select:not([disabled]), button:not([disabled])',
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
        className="flex max-h-[85vh] w-full max-w-2xl flex-col overflow-hidden rounded-xl border border-[var(--border-strong)] bg-[var(--bg-surface)] text-[var(--text-primary)]"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex items-center justify-between border-b border-[var(--border-subtle)] bg-[var(--bg-elevated)]/60 px-4 py-3">
          <h2 className="text-sm font-semibold text-[var(--text-primary)]">
            {t("modal.queryParams")} ({specs.length})
          </h2>
          <button
            type="button"
            onClick={onClose}
            className="rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 py-0.5 text-xs text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
          >
            {t("common.close")}
          </button>
        </div>

        <form
          onSubmit={(e) => {
            e.preventDefault();
            if (!hasErrors) {
              onExecute(boundValues);
            }
          }}
          className="flex min-h-0 flex-1 flex-col"
        >
          <div className="min-h-0 flex-1 space-y-3 overflow-auto p-4 text-xs">
            {specs.map((spec) => {
              const draft = drafts[spec.name] ?? { type: "string", rawText: "", boolVal: false };
              const err = errors[spec.name];
              return (
                <div
                  key={spec.name}
                  className="rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-2.5"
                >
                  <div className="mb-1.5 flex items-center justify-between">
                    <span className="font-mono font-semibold text-[var(--accent)]">
                      {spec.style === "mustache" ? `{{${spec.name}}}` : `:${spec.name}`}
                    </span>
                    <span className="text-[10px] text-[var(--text-muted)]">
                      {spec.occurrences} {spec.occurrences === 1 ? "occurrence" : "occurrences"}
                    </span>
                  </div>
                  <div className="flex flex-wrap items-center gap-2">
                    <select
                      aria-label={`Type for ${spec.name}`}
                      value={draft.type}
                      onChange={(e) =>
                        setDrafts((prev) => ({
                          ...prev,
                          [spec.name]: {
                            ...draft,
                            type: e.target.value as ParamTypeChoice,
                          },
                        }))
                      }
                      className="rounded-md border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2 py-1 font-mono text-[var(--text-primary)]"
                    >
                      <option value="string">string</option>
                      <option value="int">int</option>
                      <option value="float">float</option>
                      <option value="bool">bool</option>
                      <option value="identifier">identifier</option>
                      <option value="null">NULL</option>
                    </select>

                    {draft.type === "bool" ? (
                      <label className="flex cursor-pointer items-center gap-1.5 text-[var(--text-primary)]">
                        <input
                          type="checkbox"
                          aria-label={`Value for ${spec.name}`}
                          checked={draft.boolVal}
                          onChange={(e) =>
                            setDrafts((prev) => ({
                              ...prev,
                              [spec.name]: { ...draft, boolVal: e.target.checked },
                            }))
                          }
                          className="h-3.5 w-3.5 accent-[var(--accent-solid)]"
                        />
                        <span className="font-mono">{draft.boolVal ? "TRUE" : "FALSE"}</span>
                      </label>
                    ) : draft.type === "null" ? (
                      <span className="font-mono italic text-[var(--text-muted)]">NULL</span>
                    ) : (
                      <input
                        type="text"
                        aria-label={`Value for ${spec.name}`}
                        value={draft.rawText}
                        onChange={(e) =>
                          setDrafts((prev) => ({
                            ...prev,
                            [spec.name]: { ...draft, rawText: e.target.value },
                          }))
                        }
                        placeholder={
                          draft.type === "int"
                            ? "e.g. 42"
                            : draft.type === "float"
                              ? "e.g. 19.99"
                              : draft.type === "identifier"
                                ? "table or column name"
                                : "parameter value"
                        }
                        className="flex-1 rounded-md border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2 py-1 font-mono text-[var(--text-primary)] placeholder:text-[var(--text-muted)]"
                      />
                    )}
                  </div>
                  {err ? (
                    <p className="mt-1 font-mono text-[11px] text-[var(--env-prod)]">{err}</p>
                  ) : null}
                </div>
              );
            })}

            <div>
              <div className="mb-1 text-[10px] font-semibold uppercase text-[var(--text-muted)]">
                SQL Preview
              </div>
              <pre className="max-h-36 overflow-auto whitespace-pre-wrap rounded-xl border border-[var(--border-subtle)] bg-[var(--bg-canvas)] p-2.5 font-mono text-[11px] text-[var(--text-primary)]">
                {previewSql}
              </pre>
            </div>
          </div>

          <div className="flex justify-end gap-2 border-t border-[var(--border-subtle)] bg-[var(--bg-elevated)]/50 px-4 py-3 text-xs">
            <button
              type="button"
              onClick={onClose}
              className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-3 py-1 text-[var(--text-secondary)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
            >
              {t("conn.cancel")}
            </button>
            <button
              type="submit"
              disabled={hasErrors}
              className="rounded-lg bg-[var(--accent-solid)] px-4 py-1 font-semibold text-[var(--accent-fg)] hover:bg-[var(--accent-solid-hover)] disabled:opacity-40"
            >
              Execute with Parameters
            </button>
          </div>
        </form>
      </div>
    </div>
  );
}
