import { defaultKeymap, history, historyKeymap } from "@codemirror/commands";
import { SQLite, sql as sqlLang } from "@codemirror/lang-sql";
import { defaultHighlightStyle, syntaxHighlighting } from "@codemirror/language";
import { EditorState } from "@codemirror/state";
import { EditorView, keymap, placeholder } from "@codemirror/view";
import { useEffect, useRef } from "react";

interface SqlEditorProps {
  value: string;
  onChange: (nextValue: string) => void;
  onExecute: () => void;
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

export function SqlEditor({ value, onChange, onExecute }: SqlEditorProps) {
  const hostRef = useRef<HTMLDivElement | null>(null);
  const viewRef = useRef<EditorView | null>(null);
  const onChangeRef = useRef(onChange);
  const onExecuteRef = useRef(onExecute);

  onChangeRef.current = onChange;
  onExecuteRef.current = onExecute;

  useEffect(() => {
    const parent = hostRef.current;
    if (!parent) {
      return;
    }

    const state = EditorState.create({
      doc: value,
      extensions: [
        history(),
        sqlLang({ dialect: SQLite }),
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
    // Initialize CodeMirror instance once; external text sync is handled below.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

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
