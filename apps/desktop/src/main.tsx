import { StrictMode } from "react";
import { createRoot } from "react-dom/client";

import { App } from "./App";
import { LOCALE_STORAGE_KEY, normalizeLocaleId } from "./i18n";
import "./index.css";

// Synchronize persisted theme & locale before initial paint to eliminate startup FOUC (CSP-safe).
try {
  const savedTheme = window.localStorage.getItem("cairn:theme");
  if (savedTheme === "light") {
    document.documentElement.classList.remove("dark");
    document.documentElement.classList.add("light");
  } else if (savedTheme === "dark") {
    document.documentElement.classList.remove("light");
    document.documentElement.classList.add("dark");
  }
  const savedLocale = normalizeLocaleId(window.localStorage.getItem(LOCALE_STORAGE_KEY));
  if (savedLocale) {
    document.documentElement.lang = savedLocale;
  }
} catch {
  // Ignore restricted storage environments
}

const rootEl = document.getElementById("root");
if (rootEl) {
  createRoot(rootEl).render(
    <StrictMode>
      <App />
    </StrictMode>,
  );
}
