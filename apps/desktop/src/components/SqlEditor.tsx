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
import { Compartment, EditorState } from "@codemirror/state";
import {
  EditorView,
  drawSelection,
  highlightActiveLine,
  highlightActiveLineGutter,
  keymap,
  lineNumbers,
  placeholder,
} from "@codemirror/view";
import { tags } from "@lezer/highlight";
import { useEffect, useImperativeHandle, useMemo, useRef, useState, type Ref } from "react";

import type { EngineId, RelationalSchema } from "../ipc/tauriClient";
import type { SpannerDialectKind } from "../utils/sqlUtils";

export interface SqlEditorHandle {
  getSelectedSql(): string;
  focus(): void;
  openFind(): void;
}

export interface SqlEditorProps {
  editorRef?: Ref<SqlEditorHandle> | undefined;
  tabId?: string | undefined;
  value: string;
  engine?: EngineId | undefined;
  spannerDialect?: SpannerDialectKind | undefined;
  schema?: RelationalSchema | null | undefined;
  theme?: string | undefined;
  isProduction?: boolean | undefined;
  heightPx?: number | undefined;
  onChange: (nextValue: string) => void;
  onExecute: (selectedSql?: string) => void;
  onSaveSnippet?: (() => void) | undefined;
}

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
      return PostgreSQL;
    case "mysql":
    case "maria_db":
    case "ti_db":
      return MySQL;
    case "cloud_spanner":
      return spannerDialect === "postgres" ? PostgreSQL : StandardSQL;
    default:
      return SQLite;
  }
}

/** WCAG-AA+ syntax highlighting for Dark Mode (#020617 surface). */
export const darkHighlightStyle = HighlightStyle.define([
  { tag: [tags.keyword, tags.controlKeyword, tags.operatorKeyword], color: "#38bdf8", fontWeight: "600" },
  { tag: [tags.string, tags.special(tags.string)], color: "#6ee7b7" },
  { tag: [tags.number, tags.integer, tags.float], color: "#fbbf24" },
  { tag: [tags.bool, tags.null, tags.atom], color: "#c4b5fd", fontWeight: "600" },
  { tag: [tags.comment, tags.lineComment, tags.blockComment], color: "#94a3b8", fontStyle: "italic" },
  { tag: [tags.typeName, tags.standard(tags.name)], color: "#a78bfa" },
  { tag: [tags.operator, tags.punctuation, tags.bracket], color: "#cbd5e1" },
  { tag: [tags.variableName, tags.propertyName, tags.name], color: "#f1f5f9" },
  { tag: [tags.invalid], color: "#fca5a5", textDecoration: "underline" },
]);

/** WCAG-AA+ syntax highlighting for Light Mode (#ffffff surface). */
export const lightHighlightStyle = HighlightStyle.define([
  { tag: [tags.keyword, tags.controlKeyword, tags.operatorKeyword], color: "#0369a1", fontWeight: "600" },
  { tag: [tags.string, tags.special(tags.string)], color: "#047857" },
  { tag: [tags.number, tags.integer, tags.float], color: "#b45309" },
  { tag: [tags.bool, tags.null, tags.atom], color: "#6d28d9", fontWeight: "600" },
  { tag: [tags.comment, tags.lineComment, tags.blockComment], color: "#64748b", fontStyle: "italic" },
  { tag: [tags.typeName, tags.standard(tags.name)], color: "#7c3aed" },
  { tag: [tags.operator, tags.punctuation, tags.bracket], color: "#334155" },
  { tag: [tags.variableName, tags.propertyName, tags.name], color: "#0f172a" },
  { tag: [tags.invalid], color: "#dc2626", textDecoration: "underline" },
]);

const darkEditorTheme = EditorView.theme(
  {
    "&": {
      backgroundColor: "#020617",
      color: "#e2e8f0",
      height: "100%",
      fontSize: "13px",
      fontFamily: "ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace",
    },
    ".cm-content": {
      caretColor: "#34d399",
      padding: "10px 0",
    },
    ".cm-gutters": {
      backgroundColor: "#0f172a",
      color: "#64748b",
      borderRight: "1px solid #1e293b",
    },
    ".cm-activeLine": {
      backgroundColor: "rgba(30, 41, 59, 0.45)",
    },
    ".cm-activeLineGutter": {
      backgroundColor: "#1e293b",
      color: "#cbd5e1",
    },
    ".cm-selectionBackground, ::selection": {
      backgroundColor: "rgba(16, 185, 129, 0.28) !important",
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
      backgroundColor: "#ffffff",
      color: "#0f172a",
      height: "100%",
      fontSize: "13px",
      fontFamily: "ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace",
    },
    ".cm-content": {
      caretColor: "#059669",
      padding: "10px 0",
    },
    ".cm-gutters": {
      backgroundColor: "#f8fafc",
      color: "#64748b",
      borderRight: "1px solid #e2e8f0",
    },
    ".cm-activeLine": {
      backgroundColor: "rgba(241, 245, 249, 0.8)",
    },
    ".cm-activeLineGutter": {
      backgroundColor: "#e2e8f0",
      color: "#334155",
    },
    ".cm-selectionBackground, ::selection": {
      backgroundColor: "rgba(16, 185, 129, 0.22) !important",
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
  value,
  engine,
  spannerDialect,
  schema,
  theme = "dark",
  isProduction = false,
  heightPx = 176,
  onChange,
  onExecute,
  onSaveSnippet,
}: SqlEditorProps) {
  const hostRef = useRef<HTMLDivElement | null>(null);
  const viewRef = useRef<EditorView | null>(null);
  const tabStatesRef = useRef<Map<string, EditorState>>(new Map());
  const activeTabIdRef = useRef<string>(tabId);
  const langCompartmentRef = useRef(new Compartment());
  const themeCompartmentRef = useRef(new Compartment());
  const highlightCompartmentRef = useRef(new Compartment());
  const onChangeRef = useRef(onChange);
  const onExecuteRef = useRef(onExecute);
  const onSaveSnippetRef = useRef(onSaveSnippet);

  const [findOpen, setFindOpen] = useState(false);
  const [findText, setFindText] = useState("");
  const [replaceText, setReplaceText] = useState("");
  const findInputRef = useRef<HTMLInputElement | null>(null);

  onChangeRef.current = onChange;
  onExecuteRef.current = onExecute;
  onSaveSnippetRef.current = onSaveSnippet;

  const schemaMap = useMemo(() => buildSqlSchemaMap(schema), [schema]);
  const isLight = theme === "light";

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
        placeholder("-- Enter SQL query (Cmd/Ctrl+Enter runs selection or full script)"),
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
    // Initialize CodeMirror instance once; tab switches & config updates use state/compartment dispatches below.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // P0 #5: Preserve per-tab CodeMirror EditorState (isolated Undo/Redo history & cursor per tab!)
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
    // Re-sync dialect, highlight style & theme compartments on the restored tab state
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
      // P1 #12 fix: scroll & highlight match without stealing focus away from the Find input!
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
      className={`relative flex w-full shrink-0 flex-col border-b ${
        isProduction
          ? "border-red-500/70 ring-1 ring-inset ring-red-500/50"
          : "border-slate-200 dark:border-slate-800"
      }`}
    >
      {findOpen ? (
        <div className="flex flex-wrap items-center gap-1.5 border-b border-slate-200 bg-slate-100 px-3 py-1 text-xs dark:border-slate-800 dark:bg-slate-900">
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
            placeholder="Find..."
            className="w-40 rounded border border-slate-300 bg-white px-2 py-0.5 font-mono text-xs text-slate-900 placeholder:text-slate-400 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-100 dark:placeholder:text-slate-500"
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
            placeholder="Replace..."
            className="w-40 rounded border border-slate-300 bg-white px-2 py-0.5 font-mono text-xs text-slate-900 placeholder:text-slate-400 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-100 dark:placeholder:text-slate-500"
          />
          <button
            type="button"
            onClick={findNextMatch}
            className="rounded border border-slate-300 bg-white px-2 py-0.5 text-[11px] text-slate-700 hover:bg-slate-200 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-200 dark:hover:bg-slate-800"
          >
            Next
          </button>
          <button
            type="button"
            onClick={replaceNextMatch}
            className="rounded border border-slate-300 bg-white px-2 py-0.5 text-[11px] text-slate-700 hover:bg-slate-200 dark:border-slate-700 dark:bg-slate-950 dark:text-slate-200 dark:hover:bg-slate-800"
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
            className="ml-auto rounded px-1.5 py-0.5 text-[11px] text-slate-600 hover:bg-slate-200 dark:text-slate-400 dark:hover:bg-slate-800"
          >
            ✕
          </button>
        </div>
      ) : null}
      <div ref={hostRef} className="min-h-0 flex-1 overflow-auto" />
    </div>
  );
}
