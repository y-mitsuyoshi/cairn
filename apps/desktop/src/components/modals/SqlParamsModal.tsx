import { useEffect, useMemo, useRef, useState } from "react";

import {
  type NamedSqlParam,
  type SqlParamBinding,
  type SqlParamKind,
  bindNamedSqlParams,
  formatSqlParamValue,
  validateSqlParamBinding,
} from "../../utils/sqlParams";
import { ModalShell } from "../ui/ModalShell";

export interface SqlParamsModalLabels {
  title?: string | undefined;
  subtitle?: string | undefined;
  cancel?: string | undefined;
  execute?: string | undefined;
  previewLabel?: string | undefined;
  showPreview?: string | undefined;
  hidePreview?: string | undefined;
  typeText?: string | undefined;
  typeNumber?: string | undefined;
  typeBoolean?: string | undefined;
  typeNull?: string | undefined;
  textPlaceholder?: string | undefined;
  numberPlaceholder?: string | undefined;
  trueLabel?: string | undefined;
  falseLabel?: string | undefined;
}

export interface SqlParamsModalProps {
  isOpen: boolean;
  params: NamedSqlParam[];
  sql?: string | undefined;
  dialect?: string | undefined;
  initialValues?: Record<string, SqlParamBinding> | undefined;
  onClose: () => void;
  onExecute: (boundValues: Record<string, SqlParamBinding>) => void;
  labels?: SqlParamsModalLabels | undefined;
}

interface ParamDraft {
  kind: SqlParamKind;
  textValue: string;
  boolValue: boolean;
}

const PILL_KINDS: ReadonlyArray<"text" | "number" | "boolean" | "null"> = [
  "text",
  "number",
  "boolean",
  "null",
];

function createInitialDraft(existing?: SqlParamBinding): ParamDraft {
  if (!existing) {
    return { kind: "text", textValue: "", boolValue: true };
  }
  switch (existing.kind) {
    case "null":
      return { kind: "null", textValue: "", boolValue: true };
    case "boolean": {
      const b =
        typeof existing.value === "boolean"
          ? existing.value
          : String(existing.value ?? "").toLowerCase() === "true";
      return { kind: "boolean", textValue: b ? "true" : "false", boolValue: b };
    }
    case "number":
      return {
        kind: "number",
        textValue: existing.value !== undefined && existing.value !== null ? String(existing.value) : "",
        boolValue: true,
      };
    case "raw_ident":
    case "text":
      return {
        kind: existing.kind,
        textValue: existing.value !== undefined && existing.value !== null ? String(existing.value) : "",
        boolValue: true,
      };
  }
}

function draftToBinding(draft: ParamDraft): SqlParamBinding {
  switch (draft.kind) {
    case "null":
      return { kind: "null", value: null };
    case "boolean":
      return { kind: "boolean", value: draft.boolValue };
    case "number":
      return { kind: "number", value: draft.textValue.trim() };
    case "raw_ident":
      return { kind: "raw_ident", value: draft.textValue };
    case "text":
      return { kind: "text", value: draft.textValue };
  }
}

function formatParamToken(param: NamedSqlParam): string {
  if (param.style === "brace") return `\${${param.name}}`;
  if (param.style === "at") return `@${param.name}`;
  return `:${param.name}`;
}

export function SqlParamsModal({
  isOpen,
  params,
  sql,
  dialect,
  initialValues,
  onClose,
  onExecute,
  labels,
}: SqlParamsModalProps) {
  const initialValuesRef = useRef(initialValues);
  initialValuesRef.current = initialValues;

  const [drafts, setDrafts] = useState<Record<string, ParamDraft>>({});
  const [previewExpanded, setPreviewExpanded] = useState(true);

  const paramsSignature = useMemo(
    () => params.map((p) => `${p.name}:${p.style}:${p.occurrences.length}`).join("|"),
    [params],
  );

  useEffect(() => {
    if (!isOpen) return;
    const next: Record<string, ParamDraft> = {};
    for (const p of params) {
      next[p.name] = createInitialDraft(initialValuesRef.current?.[p.name]);
    }
    setDrafts(next);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [isOpen, paramsSignature]);

  const { bindings, errors, hasErrors } = useMemo(() => {
    const nextBindings: Record<string, SqlParamBinding> = {};
    const nextErrors: Record<string, string> = {};
    for (const p of params) {
      const draft = drafts[p.name] ?? createInitialDraft(initialValuesRef.current?.[p.name]);
      const binding = draftToBinding(draft);
      nextBindings[p.name] = binding;
      const err = validateSqlParamBinding(binding);
      if (err) {
        nextErrors[p.name] = err;
      }
    }
    return {
      bindings: nextBindings,
      errors: nextErrors,
      hasErrors: Object.keys(nextErrors).length > 0,
    };
  }, [params, drafts]);

  const previewText = useMemo(() => {
    const safeBindings: Record<string, SqlParamBinding> = {};
    for (const p of params) {
      const b = bindings[p.name];
      if (b && !errors[p.name]) {
        safeBindings[p.name] = b;
      }
    }
    if (sql && sql.trim().length > 0) {
      try {
        return bindNamedSqlParams(sql, safeBindings, dialect);
      } catch {
        return sql;
      }
    }
    return params
      .map((p) => {
        const b = safeBindings[p.name];
        const formatted = b ? formatSqlParamValue(b, dialect) : "?";
        return `${formatParamToken(p)} = ${formatted}`;
      })
      .join("  ");
  }, [sql, params, bindings, errors, dialect]);

  const resolvedLabels = {
    title: labels?.title ?? "Query Parameters",
    subtitle: labels?.subtitle ?? `${params.length} ${params.length === 1 ? "parameter" : "parameters"}`,
    cancel: labels?.cancel ?? "Cancel",
    execute: labels?.execute ?? "Run Query",
    previewLabel: labels?.previewLabel ?? "Preview",
    showPreview: labels?.showPreview ?? "Show preview",
    hidePreview: labels?.hidePreview ?? "Hide preview",
    typeText: labels?.typeText ?? "Text",
    typeNumber: labels?.typeNumber ?? "Number",
    typeBoolean: labels?.typeBoolean ?? "Boolean",
    typeNull: labels?.typeNull ?? "NULL",
    textPlaceholder: labels?.textPlaceholder ?? "Enter value…",
    numberPlaceholder: labels?.numberPlaceholder ?? "0",
    trueLabel: labels?.trueLabel ?? "TRUE",
    falseLabel: labels?.falseLabel ?? "FALSE",
  };

  const pillLabel = (kind: "text" | "number" | "boolean" | "null"): string => {
    switch (kind) {
      case "text":
        return resolvedLabels.typeText;
      case "number":
        return resolvedLabels.typeNumber;
      case "boolean":
        return resolvedLabels.typeBoolean;
      case "null":
        return resolvedLabels.typeNull;
    }
  };

  const formId = "cairn-sql-params-form";

  return (
    <ModalShell
      open={isOpen}
      onClose={onClose}
      title={resolvedLabels.title}
      subtitle={resolvedLabels.subtitle}
      maxWidthClass="max-w-xl"
      heightClass="max-h-[82vh]"
      ariaLabel={resolvedLabels.title}
      footer={
        <>
          <span className="text-[11px] text-[var(--text-muted)]">
            Enter to run · Esc to cancel
          </span>
          <div className="flex items-center gap-2">
            <button
              type="button"
              onClick={onClose}
              className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-3 py-1.5 text-xs text-[var(--text-secondary)] transition hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
            >
              {resolvedLabels.cancel}
            </button>
            <button
              type="submit"
              form={formId}
              disabled={hasErrors}
              data-testid="sql-params-execute-btn"
              className="rounded-lg bg-[var(--accent-solid)] px-3.5 py-1.5 text-xs font-semibold text-[var(--accent-fg)] transition hover:bg-[var(--accent-solid-hover)] disabled:cursor-not-allowed disabled:opacity-45"
            >
              {resolvedLabels.execute}
            </button>
          </div>
        </>
      }
    >
      <form
        id={formId}
        onSubmit={(e) => {
          e.preventDefault();
          if (hasErrors) return;
          onExecute(bindings);
        }}
        className="space-y-3 p-4"
      >
        <div className="space-y-2.5">
          {params.map((param) => {
            const draft = drafts[param.name] ?? createInitialDraft();
            const err = errors[param.name];
            const occCount = param.occurrences.length;

            return (
              <div
                key={param.name}
                data-testid={`sql-param-row-${param.name}`}
                className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)] px-3 py-2.5"
              >
                <div className="mb-2 flex flex-wrap items-center justify-between gap-2">
                  <div className="flex items-center gap-2">
                    <code className="font-mono text-xs font-semibold text-[var(--accent)]">
                      {formatParamToken(param)}
                    </code>
                    {occCount > 1 ? (
                      <span className="rounded bg-[var(--bg-elevated)] px-1.5 py-0.5 text-[10px] tabular-nums text-[var(--text-muted)]">
                        ×{occCount}
                      </span>
                    ) : null}
                  </div>

                  <div
                    role="group"
                    aria-label={`Type for ${param.name}`}
                    className="inline-flex rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-0.5"
                  >
                    {PILL_KINDS.map((kind) => {
                      const active = draft.kind === kind;
                      return (
                        <button
                          key={kind}
                          type="button"
                          aria-pressed={active}
                          onClick={() =>
                            setDrafts((prev) => ({
                              ...prev,
                              [param.name]: { ...draft, kind },
                            }))
                          }
                          className={`rounded px-2 py-0.5 text-[10px] font-medium transition ${
                            active
                              ? "bg-[var(--accent-soft)] text-[var(--accent)]"
                              : "text-[var(--text-muted)] hover:text-[var(--text-primary)]"
                          }`}
                        >
                          {pillLabel(kind)}
                        </button>
                      );
                    })}
                  </div>
                </div>

                {draft.kind === "null" ? (
                  <div className="rounded-md border border-dashed border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2.5 py-1.5 font-mono text-xs italic text-[var(--text-muted)]">
                    NULL
                  </div>
                ) : draft.kind === "boolean" ? (
                  <div className="flex items-center gap-1.5">
                    <button
                      type="button"
                      aria-pressed={draft.boolValue}
                      onClick={() =>
                        setDrafts((prev) => ({
                          ...prev,
                          [param.name]: { ...draft, boolValue: true },
                        }))
                      }
                      className={`rounded-md border px-2.5 py-1 font-mono text-xs transition ${
                        draft.boolValue
                          ? "border-[var(--accent)] bg-[var(--accent-soft)] font-semibold text-[var(--accent)]"
                          : "border-[var(--border-subtle)] bg-[var(--bg-surface)] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]"
                      }`}
                    >
                      {resolvedLabels.trueLabel}
                    </button>
                    <button
                      type="button"
                      aria-pressed={!draft.boolValue}
                      onClick={() =>
                        setDrafts((prev) => ({
                          ...prev,
                          [param.name]: { ...draft, boolValue: false },
                        }))
                      }
                      className={`rounded-md border px-2.5 py-1 font-mono text-xs transition ${
                        !draft.boolValue
                          ? "border-[var(--accent)] bg-[var(--accent-soft)] font-semibold text-[var(--accent)]"
                          : "border-[var(--border-subtle)] bg-[var(--bg-surface)] text-[var(--text-secondary)] hover:bg-[var(--bg-hover)]"
                      }`}
                    >
                      {resolvedLabels.falseLabel}
                    </button>
                  </div>
                ) : (
                  <input
                    type="text"
                    aria-label={`Value for ${param.name}`}
                    value={draft.textValue}
                    onChange={(e) =>
                      setDrafts((prev) => ({
                        ...prev,
                        [param.name]: { ...draft, textValue: e.target.value },
                      }))
                    }
                    placeholder={
                      draft.kind === "number"
                        ? resolvedLabels.numberPlaceholder
                        : resolvedLabels.textPlaceholder
                    }
                    className={`w-full rounded-md border bg-[var(--bg-surface)] px-2.5 py-1.5 font-mono text-xs text-[var(--text-primary)] placeholder:text-[var(--text-muted)] focus:border-[var(--accent)] focus:outline-none ${
                      err ? "border-[var(--env-prod)]" : "border-[var(--border-strong)]"
                    }`}
                  />
                )}

                {err ? (
                  <p className="mt-1 text-[11px] text-[var(--env-prod)]" role="alert">
                    {err}
                  </p>
                ) : null}
              </div>
            );
          })}
        </div>

        {/* Compact live bound SQL preview */}
        <div className="rounded-lg border border-[var(--border-subtle)] bg-[var(--bg-canvas)]">
          <button
            type="button"
            onClick={() => setPreviewExpanded((prev) => !prev)}
            className="flex w-full items-center justify-between px-3 py-1.5 text-[11px] font-medium text-[var(--text-secondary)] hover:text-[var(--text-primary)]"
          >
            <span>{resolvedLabels.previewLabel}</span>
            <span className="text-[10px] text-[var(--text-muted)]">
              {previewExpanded ? resolvedLabels.hidePreview : resolvedLabels.showPreview}
            </span>
          </button>
          {previewExpanded ? (
            <pre
              data-testid="sql-params-preview"
              className="max-h-24 overflow-auto whitespace-pre-wrap border-t border-[var(--border-subtle)] px-3 py-2 font-mono text-[11px] leading-relaxed text-[var(--text-primary)]"
            >
              {previewText}
            </pre>
          ) : null}
        </div>
      </form>
    </ModalShell>
  );
}
