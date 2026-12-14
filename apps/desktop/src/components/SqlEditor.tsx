import {
  autocompletion,
  closeBrackets,
  closeBracketsKeymap,
  completionKeymap,
} from "@codemirror/autocomplete";
import { defaultKeymap, history, historyKeymap } from "@codemirror/commands";
import {
  MySQL,
  PostgreSQL,
  SQLite,
  StandardSQL,
  sql as sqlLang,
} from "@codemirror/lang-sql";
import {
  HighlightStyle,
  bracketMatching,
  indentOnInput,
  syntaxHighlighting,
} from "@codemirror/language";
import { Compartment, EditorState, StateEffect, StateField } from "@codemirror/state";
import {
  Decoration,
  type DecorationSet,
  EditorView,
  drawSelection,
  highlightActiveLine,
  highlightActiveLineGutter,
  hoverTooltip,
  keymap,
  lineNumbers,
  placeholder,
} from "@codemirror/view";
import { tags } from "@lezer/highlight";
import { useEffect, useImperativeHandle, useMemo, useRef, useState, type Ref } from "react";

import { useI18n } from "../i18n";
import type { EngineId, RelationalSchema } from "../ipc/tauriClient";
import { type SqlDiagnostic, lintSqlText } from "../utils/sqlDiagnostics";
import type { SpannerDialectKind } from "../utils/sqlUtils";
import { IconAlertTriangle, IconCheck, IconClose } from "./ui/Icons";

export interface SqlEditorHandle {
  getSelectedSql(): string;
  getCursorByteOffset(): number;
  getSelectionOffsets(): { cursor: number; start: number; end: number };
  selectRange(start: number, end?: number): void;
  focus(): void;
  openFind(): void;
}

export interface SqlEditorProps {
  editorRef?: Ref<SqlEditorHandle> | undefined;
  tabId?: string | undefined;
  activeTabIds?: string[] | undefined;
  value: string;
  engine?: EngineId | undefined;
  spannerDialect?: SpannerDialectKind | undefined;
  schema?: RelationalSchema | null | undefined;
  theme?: string | undefined;
  isProduction?: boolean | undefined;
  heightPx?: number | undefined;
  onChange: (nextValue: string) => void;
  onExecute: (selectedSql?: string) => void;
  onRunCurrent?: ((byteOffset: number) => void) | undefined;
  onCursorOffsetChange?: ((byteOffset: number) => void) | undefined;
  onSaveSnippet?: (() => void) | undefined;
}

const setDiagnosticsEffect = StateEffect.define<SqlDiagnostic[]>();

const diagnosticsListField = StateField.define<SqlDiagnostic[]>({
  create: () => [],
  update(diags, tr) {
    for (const eff of tr.effects) {
      if (eff.is(setDiagnosticsEffect)) {
        return eff.value;
      }
    }
    return diags;
  },
});

const diagnosticsDecoField = StateField.define<DecorationSet>({
  create: () => Decoration.none,
  update(decos, tr) {
    let next = decos.map(tr.changes);
    for (const eff of tr.effects) {
      if (eff.is(setDiagnosticsEffect)) {
        const docLen = tr.state.doc.length;
        const marks = eff.value
          .filter((d) => d.from >= 0 && d.to > d.from && d.to <= docLen)
          .sort((a, b) => a.from - b.from || a.to - b.to)
          .map((d) =>
            Decoration.mark({
              class:
                d.severity === "error"
                  ? "cm-sql-diag-error"
                  : d.severity === "warning"
                    ? "cm-sql-diag-warning"
                    : "cm-sql-diag-info",
            }).range(d.from, d.to),
          );
        next = Decoration.set(marks, true);
      }
    }
    return next;
  },
  provide: (f) => EditorView.decorations.from(f),
});

const diagnosticsHoverTooltip = hoverTooltip((view, pos) => {
  const diags = view.state.field(diagnosticsListField, false) ?? [];
  const hit = diags.find((d) => pos >= d.from && pos <= d.to);
  if (!hit) return null;
  return {
    pos: hit.from,
    end: hit.to,
    above: true,
    create() {
      const dom = document.createElement("div");
      dom.style.padding = "6px 10px";
      dom.style.fontSize = "11px";
      dom.style.maxWidth = "320px";
      dom.style.lineHeight = "1.45";
      dom.textContent = `[${hit.severity.toUpperCase()}] ${hit.message}`;
      return { dom };
    },
  };
});

export function buildSqlSchemaMap(
  schema: RelationalSchema | null | undefined,
): Record<string, string[]> {
  const map: Record<string, string[]> = {};
  if (!schema) {
    return map;
  }
  for (const ns of schema.namespaces) {
    for (const table of ns.tables) {
      const cols = table.columns.map((c) => c.name);
      map[table.name] = cols;
      map[`${ns.name}.${table.name}`] = cols;
    }
  }
  return map;
}

export function selectSqlDialect(
  engine: EngineId | undefined,
  spannerDialect?: SpannerDialectKind,
) {
  switch (engine) {
    case "postgres":
    case "cockroach_db":
    case "redshift":
      return PostgreSQL;
    case "mysql":
    case "maria_db":
    case "ti_db":
    case "click_house":
    case "big_query":
      return MySQL;
    case "cloud_spanner":
      return spannerDialect === "postgres" ? PostgreSQL : StandardSQL;
    case "sql_server":
    case "cassandra":
    case "duck_db":
    case "snowflake":
    case "athena":
    case "oracle":
      return StandardSQL;
    default:
      return SQLite;
  }
}

/** Warm Editorial syntax highlighting for Warm Dark Mode (#1A1815 surface). */
export const darkHighlightStyle = HighlightStyle.define([
  { tag: [tags.keyword, tags.controlKeyword, tags.operatorKeyword], color: "#E88B63", fontWeight: "600" },
  { tag: [tags.string, tags.special(tags.string)], color: "#7BC79A" },
  { tag: [tags.number, tags.integer, tags.float], color: "#E6B465" },
  { tag: [tags.bool, tags.null, tags.atom], color: "#D494B8", fontWeight: "600" },
  { tag: [tags.comment, tags.lineComment, tags.blockComment], color: "#8B8378", fontStyle: "italic" },
  { tag: [tags.typeName, tags.standard(tags.name)], color: "#7DB8C7" },
  { tag: [tags.operator, tags.punctuation, tags.bracket], color: "#B8B0A4" },
  { tag: [tags.variableName, tags.propertyName, tags.name], color: "#F2EEE7" },
  { tag: [tags.invalid], color: "#F07878", textDecoration: "underline" },
]);

/** Warm Editorial syntax highlighting for Warm Light Mode (#FFFFFF surface). */
export const lightHighlightStyle = HighlightStyle.define([
  { tag: [tags.keyword, tags.controlKeyword, tags.operatorKeyword], color: "#A94424", fontWeight: "600" },
  { tag: [tags.string, tags.special(tags.string)], color: "#276B49" },
  { tag: [tags.number, tags.integer, tags.float], color: "#9A5B13" },
  { tag: [tags.bool, tags.null, tags.atom], color: "#7A3E65", fontWeight: "600" },
  { tag: [tags.comment, tags.lineComment, tags.blockComment], color: "#7D756A", fontStyle: "italic" },
  { tag: [tags.typeName, tags.standard(tags.name)], color: "#2C6473" },
  { tag: [tags.operator, tags.punctuation, tags.bracket], color: "#5A5248" },
  { tag: [tags.variableName, tags.propertyName, tags.name], color: "#1F1C18" },
  { tag: [tags.invalid], color: "#C53B3B", textDecoration: "underline" },
]);

const darkEditorTheme = EditorView.theme(
  {
    "&": {
      backgroundColor: "#1A1815",
      color: "#F2EEE7",
      height: "100%",
      fontSize: "13px",
      lineHeight: "1.55",
      fontFamily: "var(--font-mono)",
    },
    ".cm-content": {
      caretColor: "#E27B52",
      padding: "10px 0",
    },
    ".cm-gutters": {
      backgroundColor: "#151412",
      color: "#7D756A",
      borderRight: "1px solid #35302A",
    },
    ".cm-activeLine": {
      backgroundColor: "rgba(242, 238, 231, 0.045)",
    },
    ".cm-activeLineGutter": {
      backgroundColor: "#272420",
      color: "#F2EEE7",
    },
    ".cm-selectionBackground, ::selection": {
      backgroundColor: "rgba(226, 123, 82, 0.24) !important",
    },
    "&.cm-focused": {
      outline: "none",
    },
  },
  { dark: true },
);

const lightEditorTheme = EditorView.theme(
  {
    "&": {
      backgroundColor: "#FFFFFF",
      color: "#1F1C18",
      height: "100%",
      fontSize: "13px",
      lineHeight: "1.55",
      fontFamily: "var(--font-mono)",
    },
    ".cm-content": {
      caretColor: "#C25934",
      padding: "10px 0",
    },
    ".cm-gutters": {
      backgroundColor: "#F7F4EE",
      color: "#7D756A",
      borderRight: "1px solid #E4DFD4",
    },
    ".cm-activeLine": {
      backgroundColor: "#F5F1E9",
    },
    ".cm-activeLineGutter": {
      backgroundColor: "#EFECE4",
      color: "#1F1C18",
    },
    ".cm-selectionBackground, ::selection": {
      backgroundColor: "rgba(194, 89, 52, 0.18) !important",
    },
    "&.cm-focused": {
      outline: "none",
    },
  },
  { dark: false },
);

export function SqlEditor({
  editorRef,
  tabId = "default",
  activeTabIds,
  value,
  engine,
  spannerDialect,
  schema,
  theme = "dark",
  isProduction = false,
  heightPx = 176,
  onChange,
  onExecute,
  onRunCurrent,
  onCursorOffsetChange,
  onSaveSnippet,
}: SqlEditorProps) {
  const { t } = useI18n();
  const hostRef = useRef<HTMLDivElement | null>(null);
  const viewRef = useRef<EditorView | null>(null);
  const tabStatesRef = useRef<Map<string, EditorState>>(new Map());
  const activeTabIdRef = useRef<string>(tabId);
  const langCompartmentRef = useRef(new Compartment());
  const themeCompartmentRef = useRef(new Compartment());
  const highlightCompartmentRef = useRef(new Compartment());
  const onChangeRef = useRef(onChange);
  const onExecuteRef = useRef(onExecute);
  const onRunCurrentRef = useRef(onRunCurrent);
  const onCursorOffsetChangeRef = useRef(onCursorOffsetChange);
  const onSaveSnippetRef = useRef(onSaveSnippet);

  const [findOpen, setFindOpen] = useState(false);
  const [findText, setFindText] = useState("");
  const [replaceText, setReplaceText] = useState("");
  const [diagnostics, setDiagnostics] = useState<SqlDiagnostic[]>([]);
  const findInputRef = useRef<HTMLInputElement | null>(null);

  onChangeRef.current = onChange;
  onExecuteRef.current = onExecute;
  onRunCurrentRef.current = onRunCurrent;
  onCursorOffsetChangeRef.current = onCursorOffsetChange;
  onSaveSnippetRef.current = onSaveSnippet;

  const schemaMap = useMemo(() => buildSqlSchemaMap(schema), [schema]);
  const isLight = theme === "light";

  const computeByteOffset = (view: EditorView): number => {
    const head = view.state.selection.main.head;
    const prefix = view.state.sliceDoc(0, head);
    return typeof TextEncoder !== "undefined" ? new TextEncoder().encode(prefix).length : prefix.length;
  };

  const createTabEditorState = (docText: string) =>
    EditorState.create({
      doc: docText,
      extensions: [
        lineNumbers(),
        highlightActiveLineGutter(),
        highlightActiveLine(),
        drawSelection(),
        history(),
        indentOnInput(),
        bracketMatching(),
        closeBrackets(),
        autocompletion({ activateOnTyping: true, maxRenderedOptions: 30 }),
        diagnosticsListField,
        diagnosticsDecoField,
        diagnosticsHoverTooltip,
        langCompartmentRef.current.of(
          sqlLang({
            dialect: selectSqlDialect(engine, spannerDialect),
            schema: schemaMap,
            upperCaseKeywords: true,
          }),
        ),
        highlightCompartmentRef.current.of(
          syntaxHighlighting(isLight ? lightHighlightStyle : darkHighlightStyle, { fallback: true }),
        ),
        themeCompartmentRef.current.of(isLight ? lightEditorTheme : darkEditorTheme),
        placeholder("-- Enter SQL query (Cmd/Ctrl+Enter runs selection or script, Cmd/Ctrl+R runs statement at cursor)"),
        keymap.of([
          {
            key: "Mod-Enter",
            run: (view) => {
              const sel = view.state.selection.main;
              const selected = sel.empty ? "" : view.state.sliceDoc(sel.from, sel.to);
              onExecuteRef.current(selected.trim() ? selected : undefined);
              return true;
            },
          },
          {
            key: "Mod-r",
            run: (view) => {
              if (onRunCurrentRef.current) {
                onRunCurrentRef.current(computeByteOffset(view));
                return true;
              }
              return false;
            },
          },
          {
            key: "Mod-f",
            run: () => {
              setFindOpen(true);
              requestAnimationFrame(() => findInputRef.current?.focus());
              return true;
            },
          },
          {
            key: "Mod-s",
            run: () => {
              if (onSaveSnippetRef.current) {
                onSaveSnippetRef.current();
                return true;
              }
              return false;
            },
          },
          ...closeBracketsKeymap,
          ...completionKeymap,
          ...defaultKeymap,
          ...historyKeymap,
        ]),
        EditorView.updateListener.of((update) => {
          if (update.docChanged) {
            onChangeRef.current(update.state.doc.toString());
          }
          if ((update.selectionSet || update.docChanged) && onCursorOffsetChangeRef.current) {
            onCursorOffsetChangeRef.current(computeByteOffset(update.view));
          }
        }),
      ],
    });

  useImperativeHandle(editorRef, () => ({
    getSelectedSql() {
      const view = viewRef.current;
      if (!view) return "";
      const sel = view.state.selection.main;
      if (sel.empty) return "";
      return view.state.sliceDoc(sel.from, sel.to);
    },
    getCursorByteOffset() {
      const view = viewRef.current;
      if (!view) return 0;
      return computeByteOffset(view);
    },
    getSelectionOffsets() {
      const view = viewRef.current;
      if (!view) return { cursor: 0, start: 0, end: 0 };
      const sel = view.state.selection.main;
      return { cursor: sel.head, start: sel.from, end: sel.to };
    },
    selectRange(start: number, end?: number) {
      const view = viewRef.current;
      if (!view) return;
      const docLen = view.state.doc.length;
      const clampedStart = Math.max(0, Math.min(start, docLen));
      const clampedEnd = Math.max(clampedStart, Math.min(end ?? clampedStart, docLen));
      view.dispatch({
        selection: { anchor: clampedStart, head: clampedEnd },
        scrollIntoView: true,
      });
      view.focus();
    },
    focus() {
      viewRef.current?.focus();
    },
    openFind() {
      setFindOpen(true);
      requestAnimationFrame(() => findInputRef.current?.focus());
    },
  }));

  useEffect(() => {
    const parent = hostRef.current;
    if (!parent) {
      return;
    }

    const initialState = createTabEditorState(value);
    tabStatesRef.current.set(tabId, initialState);
    activeTabIdRef.current = tabId;

    const view = new EditorView({ state: initialState, parent });
    viewRef.current = view;

    return () => {
      view.destroy();
      viewRef.current = null;
      tabStatesRef.current.clear();
    };
    // Initialize CodeMirror once; tab switches & config updates use compartment dispatches below.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // Preserve per-tab CodeMirror EditorState (isolated Undo/Redo history & cursor per tab)
  useEffect(() => {
    const view = viewRef.current;
    if (!view || activeTabIdRef.current === tabId) {
      return;
    }
    tabStatesRef.current.set(activeTabIdRef.current, view.state);
    activeTabIdRef.current = tabId;

    const saved = tabStatesRef.current.get(tabId);
    if (saved) {
      view.setState(saved);
    } else {
      const fresh = createTabEditorState(value);
      tabStatesRef.current.set(tabId, fresh);
      view.setState(fresh);
    }
    view.dispatch({
      effects: [
        langCompartmentRef.current.reconfigure(
          sqlLang({
            dialect: selectSqlDialect(engine, spannerDialect),
            schema: schemaMap,
            upperCaseKeywords: true,
          }),
        ),
        highlightCompartmentRef.current.reconfigure(
          syntaxHighlighting(isLight ? lightHighlightStyle : darkHighlightStyle, { fallback: true }),
        ),
        themeCompartmentRef.current.reconfigure(isLight ? lightEditorTheme : darkEditorTheme),
      ],
    });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [tabId]);

  // Prune CodeMirror EditorState snapshots for closed tabs to avoid retaining undo history forever.
  useEffect(() => {
    if (!activeTabIds) {
      return;
    }
    const live = new Set(activeTabIds);
    for (const id of tabStatesRef.current.keys()) {
      if (id !== activeTabIdRef.current && !live.has(id)) {
        tabStatesRef.current.delete(id);
      }
    }
  }, [activeTabIds]);

  useEffect(() => {
    const view = viewRef.current;
    if (!view) {
      return;
    }
    view.dispatch({
      effects: langCompartmentRef.current.reconfigure(
        sqlLang({
          dialect: selectSqlDialect(engine, spannerDialect),
          schema: schemaMap,
          upperCaseKeywords: true,
        }),
      ),
    });
  }, [engine, spannerDialect, schemaMap]);

  useEffect(() => {
    const view = viewRef.current;
    if (!view) {
      return;
    }
    view.dispatch({
      effects: [
        highlightCompartmentRef.current.reconfigure(
          syntaxHighlighting(isLight ? lightHighlightStyle : darkHighlightStyle, { fallback: true }),
        ),
        themeCompartmentRef.current.reconfigure(isLight ? lightEditorTheme : darkEditorTheme),
      ],
    });
  }, [isLight]);

  useEffect(() => {
    const view = viewRef.current;
    if (!view) {
      return;
    }
    const current = view.state.doc.toString();
    if (current !== value) {
      view.dispatch({
        changes: { from: 0, to: current.length, insert: value },
      });
    }
  }, [value]);

  // Debounced live SQL diagnostics (DataGrip-style inline linter)
  useEffect(() => {
    const timer = setTimeout(() => {
      const next = lintSqlText(value, schema, engine, spannerDialect);
      setDiagnostics(next);
      const view = viewRef.current;
      if (view) {
        view.dispatch({ effects: setDiagnosticsEffect.of(next) });
      }
    }, 180);
    return () => clearTimeout(timer);
  }, [value, schema, engine, spannerDialect]);

  const errorCount = diagnostics.filter((d) => d.severity === "error").length;
  const warnCount = diagnostics.filter((d) => d.severity !== "error").length;

  const jumpToFirstDiagnostic = () => {
    const first = diagnostics[0];
    const view = viewRef.current;
    if (!first || !view) return;
    view.dispatch({
      selection: { anchor: first.from, head: first.to },
      scrollIntoView: true,
    });
    view.focus();
  };

  const findNextMatch = () => {
    const view = viewRef.current;
    if (!view || !findText) return;
    const docText = view.state.doc.toString();
    const lowerDoc = docText.toLowerCase();
    const needle = findText.toLowerCase();
    const fromPos = view.state.selection.main.to;
    let idx = lowerDoc.indexOf(needle, fromPos);
    if (idx === -1) {
      idx = lowerDoc.indexOf(needle, 0);
    }
    if (idx !== -1) {
      view.dispatch({
        selection: { anchor: idx, head: idx + findText.length },
        scrollIntoView: true,
      });
    }
  };

  const replaceNextMatch = () => {
    const view = viewRef.current;
    if (!view || !findText) return;
    const sel = view.state.selection.main;
    const currentSel = view.state.sliceDoc(sel.from, sel.to);
    if (currentSel.toLowerCase() === findText.toLowerCase()) {
      view.dispatch({
        changes: { from: sel.from, to: sel.to, insert: replaceText },
        selection: { anchor: sel.from + replaceText.length },
      });
    }
    findNextMatch();
  };

  return (
    <div
      style={{ height: `${heightPx}px` }}
      data-theme={isLight ? "light" : "dark"}
      data-production={isProduction ? "true" : "false"}
      className={`relative flex w-full shrink-0 flex-col border-b ${
        isProduction
          ? "border-[var(--env-prod)]/75 ring-1 ring-inset ring-[var(--env-prod)]/45"
          : "border-[var(--border-subtle)]"
      }`}
    >
      {findOpen ? (
        <div className="flex flex-wrap items-center gap-1.5 border-b border-[var(--border-subtle)] bg-[var(--bg-elevated)] px-3 py-1.5 text-xs">
          <input
            ref={findInputRef}
            type="text"
            aria-label="Find in SQL"
            value={findText}
            onChange={(e) => setFindText(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") {
                e.preventDefault();
                findNextMatch();
              } else if (e.key === "Escape") {
                setFindOpen(false);
                viewRef.current?.focus();
              }
            }}
            placeholder={`${t("editor.find")}…`}
            className="w-40 rounded-md border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2 py-0.5 font-mono text-xs text-[var(--text-primary)] placeholder:text-[var(--text-muted)]"
          />
          <input
            type="text"
            aria-label="Replace in SQL"
            value={replaceText}
            onChange={(e) => setReplaceText(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") {
                e.preventDefault();
                replaceNextMatch();
              } else if (e.key === "Escape") {
                setFindOpen(false);
                viewRef.current?.focus();
              }
            }}
            placeholder="Replace…"
            className="w-40 rounded-md border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2 py-0.5 font-mono text-xs text-[var(--text-primary)] placeholder:text-[var(--text-muted)]"
          />
          <button
            type="button"
            onClick={findNextMatch}
            className="rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 py-0.5 text-[11px] text-[var(--text-primary)] hover:bg-[var(--bg-hover)]"
          >
            {t("grid.next")}
          </button>
          <button
            type="button"
            onClick={replaceNextMatch}
            className="rounded-md border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 py-0.5 text-[11px] text-[var(--text-primary)] hover:bg-[var(--bg-hover)]"
          >
            Replace
          </button>
          <button
            type="button"
            aria-label="Close find bar"
            onClick={() => {
              setFindOpen(false);
              viewRef.current?.focus();
            }}
            className="ml-auto rounded p-1 text-[var(--text-muted)] hover:bg-[var(--bg-hover)] hover:text-[var(--text-primary)]"
          >
            <IconClose size={12} />
          </button>
        </div>
      ) : null}

      <div ref={hostRef} className="min-h-0 flex-1 overflow-auto" />

      {/* Quiet bottom-right diagnostic indicator pill */}
      {value.trim().length > 0 && (
        <button
          type="button"
          onClick={diagnostics.length > 0 ? jumpToFirstDiagnostic : undefined}
          title={diagnostics[0]?.message ?? t("editor.diagnosticsOk")}
          className={`absolute right-3 bottom-2 inline-flex items-center gap-1 rounded-full border px-2 py-0.5 text-[10px] font-medium backdrop-blur-sm transition ${
            errorCount > 0
              ? "border-[var(--env-prod)]/40 bg-[var(--env-prod-soft)] text-[var(--env-prod)]"
              : warnCount > 0
                ? "border-[var(--env-staging)]/40 bg-[var(--env-staging-soft)] text-[var(--env-staging)]"
                : "border-[var(--border-subtle)] bg-[var(--bg-surface)]/90 text-[var(--text-muted)]"
          }`}
        >
          {diagnostics.length > 0 ? <IconAlertTriangle size={11} /> : <IconCheck size={11} />}
          <span>
            {diagnostics.length > 0
              ? t("editor.diagnosticsCount", { errors: errorCount, warnings: warnCount })
              : t("editor.diagnosticsOk")}
          </span>
        </button>
      )}
    </div>
  );
}
