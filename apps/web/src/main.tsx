import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App";
import { applyLocaleToDocument, resolveInitialLocale } from "./i18n";
import { applyThemeToDocument, resolveInitialTheme } from "./lib/theme";
import "./index.css";

const initialTheme = resolveInitialTheme();
applyThemeToDocument(initialTheme, false);

const initialLocale = resolveInitialLocale();
applyLocaleToDocument(initialLocale);

const rootEl = document.getElementById("root");
if (rootEl) {
  createRoot(rootEl).render(
    <StrictMode>
      <App initialLocale={initialLocale} initialTheme={initialTheme} />
    </StrictMode>,
  );
}
