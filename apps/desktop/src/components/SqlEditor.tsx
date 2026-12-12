import { defaultKeymap, history, historyKeymap } from "@codemirror/commands";
import { MySQL, PostgreSQL, SQLite, sql as sqlLang } from "@codemirror/lang-sql";
import { defaultHighlightStyle, syntaxHighlighting } from "@codemirror/language";
import { Compartment, EditorState } from "@codemirror/state";
import { EditorView, keymap, placeholder } from "@codemirror/view";
import { useEffect, useMemo, useRef } from "react";

import type { EngineId, RelationalSchema } from "../ipc/client";

interface SqlEditorProps {
  value: string;
  engine?: EngineId | undefined;
  schema?: RelationalSchema | null | undefined;
  onChange: (nextValue: string) => void;
  onExecute: () => void;
}

function buildSqlSchemaMap(schema: RelationalSchema | null | undefined): Record<string, string[]> {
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

function selectSqlDialect(engine: EngineId | undefined) {
  switch (engine) {
    case "postgres":
      return PostgreSQL;
    case "mysql":
    case "maria_db":
    case "ti_db":
      return MySQL;
    default:
      return SQLite;
  }
}

const editorTheme = EditorView.theme(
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
    "&.cm-focused": {
      outline: "none",
    },
  },
  { dark: true },
);

export function SqlEditor({ value, engine, schema, onChange, onExecute }: SqlEditorProps) {
  const hostRef = useRef<HTMLDivElement | null>(null);
  const viewRef = useRef<EditorView | null>(null);
  const langCompartmentRef = useRef(new Compartment());
  const onChangeRef = useRef(onChange);
  const onExecuteRef = useRef(onExecute);

  onChangeRef.current = onChange;
  onExecuteRef.current = onExecute;

  const schemaMap = useMemo(() => buildSqlSchemaMap(schema), [schema]);

  useEffect(() => {
    const parent = hostRef.current;
    if (!parent) {
      return;
    }

    const state = EditorState.create({
      doc: value,
      extensions: [
        history(),
        langCompartmentRef.current.of(
          sqlLang({ dialect: selectSqlDialect(engine), schema: schemaMap }),
        ),
        syntaxHighlighting(defaultHighlightStyle, { fallback: true }),
        editorTheme,
        placeholder("-- Enter SQL query (Cmd/Ctrl + Enter to run)"),
        keymap.of([
          {
            key: "Mod-Enter",
            run: () => {
              onExecuteRef.current();
              return true;
            },
          },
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

    const view = new EditorView({ state, parent });
    viewRef.current = view;

    return () => {
      view.destroy();
      viewRef.current = null;
    };
    // Initialize CodeMirror instance once; text & schema updates use dispatches below.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    const view = viewRef.current;
    if (!view) {
      return;
    }
    view.dispatch({
      effects: langCompartmentRef.current.reconfigure(
        sqlLang({ dialect: selectSqlDialect(engine), schema: schemaMap }),
      ),
    });
  }, [engine, schemaMap]);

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

  return <div ref={hostRef} className="h-44 w-full overflow-auto border-b border-slate-800" />;
}
