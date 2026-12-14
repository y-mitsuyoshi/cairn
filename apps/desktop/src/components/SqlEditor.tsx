import {
  type Completion,
  type CompletionContext,
  type CompletionResult,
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
import {
  type RenameAliasResult,
  type SqlDiagnostic,
  type SqlQuickFix,
  analyzeSqlAgainstSchema,
  renameAliasInStatement,
  resolveSymbolAtOffset,
} from "../utils/sqlAnalysis";
import { lintSqlText } from "../utils/sqlDiagnostics";
import { type SpannerDialectKind, engineToSqlDialect } from "../utils/sqlUtils";
import { IconAlertTriangle, IconCheck, IconClose } from "./ui/Icons";

export interface SqlGoToDefinitionTarget {
  kind: "table" | "column";
  schemaName?: string | undefined;
  tableName: string;
  columnName?: string | undefined;
}

export interface SqlInlineAiSelection {
  sql: string;
  selectedText: string;
  from: number;
  to: number;
}

export interface SqlLiveTemplate {
  trigger: string;
  label: string;
  body: string;
  description?: string | undefined;
}

/**
 * Strips `$0` cursor placeholder markers from a live template body and returns the
 * final text alongside the cursor offset where the first `$0` appeared (or end of text).
 */
export function resolveLiveTemplateExpansion(body: string): {
  text: string;
  cursorOffset: number;
} {
  const firstIdx = body.indexOf("$0");
  if (firstIdx === -1) {
    return { text: body, cursorOffset: body.length };
  }
  const text = body.replaceAll("$0", "");
  return { text, cursorOffset: firstIdx };
}

/**
 * Builds a CodeMirror 6 completion source for live SQL templates.
 * Shows each template with the `snippet` type badge and positions the cursor at `$0`.
 */
export function createLiveTemplateCompletionSource(
  getTemplates: () => ReadonlyArray<SqlLiveTemplate> | undefined,
): (context: CompletionContext) => CompletionResult | null {
  return (context: CompletionContext): CompletionResult | null => {
    const templates = getTemplates();
    if (!templates || templates.length === 0) {
      return null;
    }
    const word = context.matchBefore(/[A-Za-z_][A-Za-z0-9_-]*/);
    if (!word && !context.explicit) {
      return null;
    }
    if (word && word.from === word.to && !context.explicit) {
      return null;
    }
    const from = word ? word.from : context.pos;
    const options: Completion[] = templates.map((tpl) => {
      const completion: Completion = {
        label: tpl.trigger,
        detail: tpl.label,
        type: "snippet",
        boost: 5,
        apply(view, _completion, applyFrom, applyTo) {
          const { text, cursorOffset } = resolveLiveTemplateExpansion(tpl.body);
          view.dispatch({
            changes: { from: applyFrom, to: applyTo, insert: text },
            selection: { anchor: applyFrom + cursorOffset },
          });
        },
      };
      if (tpl.description) {
        completion.info = tpl.description;
      }
      return completion;
    });
    return {
      from,
      options,
      validFor: /^[A-Za-z0-9_-]*$/,
    };
  };
}

export interface SqlEditorHandle {
  getSelectedSql(): string;
  getCursorByteOffset(): number;
  getSelectionOffsets(): { cursor: number; start: number; end: number };
  selectRange(start: number, end?: number): void;
  focus(): void;
  openFind(): void;
  applyQuickFix(fix: SqlQuickFix): void;
  renameAliasAtCursor(newAlias: string): RenameAliasResult | null;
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
  onGoToDefinition?: ((target: SqlGoToDefinitionTarget) => void) | undefined;
  onDiagnosticsChange?: ((diagnostics: SqlDiagnostic[]) => void) | undefined;
  onOpenInlineAi?: ((selectionInfo: SqlInlineAiSelection) => void) | undefined;
  liveTemplates?: ReadonlyArray<SqlLiveTemplate> | undefined;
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
      dom.style.maxWidth = "340px";
      dom.style.lineHeight = "1.45";
      dom.style.display = "flex";
      dom.style.flexDirection = "column";
      dom.style.gap = "6px";

      const msgEl = document.createElement("div");
      msgEl.textContent = hit.message;
      dom.appendChild(msgEl);

      if (hit.quickFix) {
        const fix = hit.quickFix;
        const btn = document.createElement("button");
        btn.type = "button";
        btn.textContent = fix.label;
        btn.setAttribute("data-testid", "cm-quickfix-btn");
        btn.style.alignSelf = "flex-start";
        btn.style.padding = "2px 8px";
        btn.style.borderRadius = "5px";
        btn.style.border = "1px solid var(--border-strong)";
        btn.style.backgroundColor = "var(--accent-soft)";
        btn.style.color = "var(--accent)";
        btn.style.fontSize = "11px";
        btn.style.fontWeight = "600";
        btn.style.cursor = "pointer";
        btn.addEventListener("mousedown", (e) => {
          e.preventDefault();
          e.stopPropagation();
        });
        btn.addEventListener("click", (e) => {
          e.preventDefault();
          e.stopPropagation();
          const docLen = view.state.doc.length;
          if (fix.from >= 0 && fix.to <= docLen && fix.from <= fix.to) {
            view.dispatch({
              changes: { from: fix.from, to: fix.to, insert: fix.replacement },
              selection: { anchor: fix.from + fix.replacement.length },
            });
            view.focus();
          }
        });
        dom.appendChild(btn);
      }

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

/** Slate-Navy + Emerald syntax highlighting for Dark Mode (#121821 surface). */
export const darkHighlightStyle = HighlightStyle.define([
  { tag: [tags.keyword, tags.controlKeyword, tags.operatorKeyword], color: "#34D399", fontWeight: "600" },
  { tag: [tags.string, tags.special(tags.string)], color: "#7DD3FC" },
  { tag: [tags.number, tags.integer, tags.float], color: "#FBBF24" },
  { tag: [tags.bool, tags.null, tags.atom], color: "#C4B5FD", fontWeight: "600" },
  { tag: [tags.comment, tags.lineComment, tags.blockComment], color: "#76889C", fontStyle: "italic" },
  { tag: [tags.typeName, tags.standard(tags.name)], color: "#5EEAD4" },
  { tag: [tags.operator, tags.punctuation, tags.bracket], color: "#9FB0C3" },
  { tag: [tags.variableName, tags.propertyName, tags.name], color: "#F1F5F9" },
  { tag: [tags.invalid], color: "#F87171", textDecoration: "underline" },
]);

/** Crisp Stone-Paper + Emerald syntax highlighting for Light Mode (#FFFFFF surface). */
export const lightHighlightStyle = HighlightStyle.define([
  { tag: [tags.keyword, tags.controlKeyword, tags.operatorKeyword], color: "#0B7A58", fontWeight: "600" },
  { tag: [tags.string, tags.special(tags.string)], color: "#1D6F96" },
  { tag: [tags.number, tags.integer, tags.float], color: "#A16207" },
  { tag: [tags.bool, tags.null, tags.atom], color: "#6D3B8E", fontWeight: "600" },
  { tag: [tags.comment, tags.lineComment, tags.blockComment], color: "#6C7986", fontStyle: "italic" },
  { tag: [tags.typeName, tags.standard(tags.name)], color: "#0F766E" },
  { tag: [tags.operator, tags.punctuation, tags.bracket], color: "#4C5864" },
  { tag: [tags.variableName, tags.propertyName, tags.name], color: "#111820" },
  { tag: [tags.invalid], color: "#C23A3A", textDecoration: "underline" },
]);

const darkEditorTheme = EditorView.theme(
  {
    "&": {
      backgroundColor: "#121821",
      color: "#F1F5F9",
      height: "100%",
      fontSize: "13px",
      lineHeight: "1.55",
      fontFamily: "var(--font-mono)",
    },
    ".cm-content": {
      caretColor: "#10B981",
      padding: "10px 0",
    },
    ".cm-gutters": {
      backgroundColor: "#0E131A",
      color: "#76889C",
      borderRight: "1px solid #243041",
    },
    ".cm-activeLine": {
      backgroundColor: "rgba(226, 232, 240, 0.05)",
    },
    ".cm-activeLineGutter": {
      backgroundColor: "#1C2532",
      color: "#F1F5F9",
    },
    ".cm-selectionBackground, ::selection": {
      backgroundColor: "rgba(16, 185, 129, 0.24) !important",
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
      color: "#111820",
      height: "100%",
      fontSize: "13px",
      lineHeight: "1.55",
      fontFamily: "var(--font-mono)",
    },
    ".cm-content": {
      caretColor: "#0B7A58",
      padding: "10px 0",
    },
    ".cm-gutters": {
      backgroundColor: "#F6F7F5",
      color: "#6C7986",
      borderRight: "1px solid #DFE4DC",
    },
    ".cm-activeLine": {
      backgroundColor: "#F1F4EF",
    },
    ".cm-activeLineGutter": {
      backgroundColor: "#ECEFE9",
      color: "#111820",
    },
    ".cm-selectionBackground, ::selection": {
      backgroundColor: "rgba(11, 122, 88, 0.16) !important",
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
  onGoToDefinition,
  onDiagnosticsChange,
  onOpenInlineAi,
  liveTemplates,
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
  const onGoToDefinitionRef = useRef(onGoToDefinition);
  const onDiagnosticsChangeRef = useRef(onDiagnosticsChange);
  const onOpenInlineAiRef = useRef(onOpenInlineAi);
  const liveTemplatesRef = useRef(liveTemplates);
  const schemaRef = useRef(schema);
  const sqlDialect = useMemo(
    () => engineToSqlDialect(engine, spannerDialect),
    [engine, spannerDialect],
  );
  const sqlDialectRef = useRef(sqlDialect);

  const [findOpen, setFindOpen] = useState(false);
  const [findText, setFindText] = useState("");
  const [replaceText, setReplaceText] = useState("");
  const [diagnostics, setDiagnostics] = useState<SqlDiagnostic[]>([]);
  const [cursorCharOffset, setCursorCharOffset] = useState(0);
  const [modKeyHeld, setModKeyHeld] = useState(false);
  const findInputRef = useRef<HTMLInputElement | null>(null);

  onChangeRef.current = onChange;
  onExecuteRef.current = onExecute;
  onRunCurrentRef.current = onRunCurrent;
  onCursorOffsetChangeRef.current = onCursorOffsetChange;
  onSaveSnippetRef.current = onSaveSnippet;
  onGoToDefinitionRef.current = onGoToDefinition;
  onDiagnosticsChangeRef.current = onDiagnosticsChange;
  onOpenInlineAiRef.current = onOpenInlineAi;
  liveTemplatesRef.current = liveTemplates;
  schemaRef.current = schema;
  sqlDialectRef.current = sqlDialect;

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
        EditorState.languageData.of(() => [
          {
            autocomplete: createLiveTemplateCompletionSource(() => liveTemplatesRef.current),
          },
        ]),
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
          {
            key: "Mod-i",
            run: (view) => {
              if (onOpenInlineAiRef.current) {
                const sel = view.state.selection.main;
                const sql = view.state.doc.toString();
                const selectedText = sel.empty ? "" : view.state.sliceDoc(sel.from, sel.to);
                onOpenInlineAiRef.current({
                  sql,
                  selectedText,
                  from: sel.from,
                  to: sel.to,
                });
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
        EditorView.domEventHandlers({
          mousedown(event, view) {
            if (!(event.metaKey || event.ctrlKey) || event.button !== 0) {
              return false;
            }
            const handler = onGoToDefinitionRef.current;
            if (!handler) {
              return false;
            }
            const pos = view.posAtCoords({ x: event.clientX, y: event.clientY });
            if (pos === null) {
              return false;
            }
            const resolved = resolveSymbolAtOffset(
              view.state.doc.toString(),
              pos,
              schemaRef.current ?? null,
              sqlDialectRef.current,
            );
            if (!resolved) {
              return false;
            }
            event.preventDefault();
            handler({
              kind: resolved.kind,
              ...(resolved.schemaName ? { schemaName: resolved.schemaName } : {}),
              tableName: resolved.tableName,
              ...(resolved.columnName ? { columnName: resolved.columnName } : {}),
            });
            return true;
          },
        }),
        EditorView.updateListener.of((update) => {
          if (update.docChanged) {
            onChangeRef.current(update.state.doc.toString());
          }
          if (update.selectionSet || update.docChanged) {
            setCursorCharOffset(update.state.selection.main.head);
            if (onCursorOffsetChangeRef.current) {
              onCursorOffsetChangeRef.current(computeByteOffset(update.view));
            }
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
    applyQuickFix(fix: SqlQuickFix) {
      const view = viewRef.current;
      if (!view) return;
      const docLen = view.state.doc.length;
      if (fix.from < 0 || fix.to > docLen || fix.from > fix.to) return;
      view.dispatch({
        changes: { from: fix.from, to: fix.to, insert: fix.replacement },
        selection: { anchor: fix.from + fix.replacement.length },
      });
      view.focus();
    },
    renameAliasAtCursor(newAlias: string): RenameAliasResult | null {
      const view = viewRef.current;
      if (!view) return null;
      const doc = view.state.doc.toString();
      const cursor = view.state.selection.main.head;
      const result = renameAliasInStatement(doc, cursor, newAlias, sqlDialectRef.current);
      if (!result || result.edits.length === 0) {
        return result;
      }
      view.dispatch({
        changes: result.edits.map((e) => ({ from: e.from, to: e.to, insert: e.replacement })),
      });
      view.focus();
      return result;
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

  // Subtle pointer-cursor hint when Cmd/Ctrl is held and Go-to-Definition is wired
  useEffect(() => {
    if (!onGoToDefinition) {
      setModKeyHeld(false);
      return;
    }
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Meta" || e.key === "Control") {
        setModKeyHeld(true);
      }
    };
    const onKeyUp = (e: KeyboardEvent) => {
      if (e.key === "Meta" || e.key === "Control") {
        setModKeyHeld(false);
      }
    };
    const onBlur = () => setModKeyHeld(false);
    window.addEventListener("keydown", onKeyDown);
    window.addEventListener("keyup", onKeyUp);
    window.addEventListener("blur", onBlur);
    return () => {
      window.removeEventListener("keydown", onKeyDown);
      window.removeEventListener("keyup", onKeyUp);
      window.removeEventListener("blur", onBlur);
    };
  }, [onGoToDefinition]);

  // Debounced live SQL diagnostics (syntax linter + schema intelligence + 1-click Quick-Fixes)
  useEffect(() => {
    const timer = setTimeout(() => {
      const syntaxDiags: SqlDiagnostic[] = lintSqlText(
        value,
        schema,
        engine,
        spannerDialect,
      ).filter((d) => d.code !== "UNKNOWN_TABLE");
      const schemaDiags = analyzeSqlAgainstSchema(value, schema ?? null, sqlDialect);
      const next = [...syntaxDiags, ...schemaDiags].sort(
        (a, b) => a.from - b.from || a.to - b.to,
      );
      setDiagnostics(next);
      onDiagnosticsChangeRef.current?.(next);
      const view = viewRef.current;
      if (view) {
        view.dispatch({ effects: setDiagnosticsEffect.of(next) });
      }
    }, 180);
    return () => clearTimeout(timer);
  }, [value, schema, engine, spannerDialect, sqlDialect]);

  const errorCount = diagnostics.filter((d) => d.severity === "error").length;
  const warnCount = diagnostics.filter((d) => d.severity === "warning").length;

  const activeQuickFix = useMemo<SqlQuickFix | null>(() => {
    const underCursor = diagnostics.find(
      (d) => d.quickFix && cursorCharOffset >= d.from && cursorCharOffset <= d.to,
    );
    if (underCursor?.quickFix) return underCursor.quickFix;
    const firstFixable = diagnostics.find((d) => d.quickFix);
    return firstFixable?.quickFix ?? null;
  }, [diagnostics, cursorCharOffset]);

  const applyInlineQuickFix = (fix: SqlQuickFix) => {
    const view = viewRef.current;
    if (!view) return;
    const docLen = view.state.doc.length;
    if (fix.from < 0 || fix.to > docLen || fix.from > fix.to) return;
    view.dispatch({
      changes: { from: fix.from, to: fix.to, insert: fix.replacement },
      selection: { anchor: fix.from + fix.replacement.length },
    });
    view.focus();
  };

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

      <div
        ref={hostRef}
        className={`min-h-0 flex-1 overflow-auto ${modKeyHeld && onGoToDefinition ? "[&_.cm-content]:cursor-pointer" : ""}`}
      />

      {/* Quiet bottom-right quick-fix + diagnostic indicator pills */}
      {value.trim().length > 0 && (
        <div className="absolute right-3 bottom-2 flex items-center gap-1.5">
          {activeQuickFix ? (
            <button
              type="button"
              data-testid="sql-quickfix-pill"
              onClick={() => applyInlineQuickFix(activeQuickFix)}
              title={`Quick fix: ${activeQuickFix.label}`}
              className="inline-flex items-center gap-1 rounded-full border border-[var(--accent)]/40 bg-[var(--bg-surface)]/95 px-2 py-0.5 text-[10px] font-medium text-[var(--accent)] backdrop-blur-sm transition hover:bg-[var(--accent-soft)]"
            >
              <span>{activeQuickFix.label}</span>
            </button>
          ) : null}
          <button
            type="button"
            onClick={diagnostics.length > 0 ? jumpToFirstDiagnostic : undefined}
            title={diagnostics[0]?.message ?? t("editor.diagnosticsOk")}
            className={`inline-flex items-center gap-1 rounded-full border px-2 py-0.5 text-[10px] font-medium backdrop-blur-sm transition ${
              errorCount > 0
                ? "border-[var(--env-prod)]/40 bg-[var(--env-prod-soft)] text-[var(--env-prod)]"
                : warnCount > 0
                  ? "border-[var(--env-staging)]/40 bg-[var(--env-staging-soft)] text-[var(--env-staging)]"
                  : "border-[var(--border-subtle)] bg-[var(--bg-surface)]/90 text-[var(--text-muted)]"
            }`}
          >
            {errorCount > 0 || warnCount > 0 ? (
              <IconAlertTriangle size={11} />
            ) : (
              <IconCheck size={11} />
            )}
            <span>
              {errorCount > 0 || warnCount > 0
                ? t("editor.diagnosticsCount", { errors: errorCount, warnings: warnCount })
                : t("editor.diagnosticsOk")}
            </span>
          </button>
        </div>
      )}
    </div>
  );
}
