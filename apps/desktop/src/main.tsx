import { StrictMode } from "react";
import { createRoot } from "react-dom/client";

import { App } from "./App";
import { detectInitialLocale, preloadLocale } from "./i18n";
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
} catch {
  // Ignore restricted storage environments
}

const initialLocale = detectInitialLocale();
document.documentElement.lang = initialLocale;

async function bootstrap(): Promise<void> {
  try {
    await preloadLocale(initialLocale);
  } catch {
    // Fall back gracefully to built-in English dictionary if dynamic chunk fails
  }
  const rootEl = document.getElementById("root");
  if (rootEl) {
    createRoot(rootEl).render(
      <StrictMode>
        <App />
      </StrictMode>,
    );
  }
}

void bootstrap();
