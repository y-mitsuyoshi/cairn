/**
 * Cross-platform OS detection and keyboard shortcut formatting helpers.
 * Automatically renders macOS glyphs (⌘/⌥/⇧) vs Windows/Linux labels (Ctrl/Alt/Shift).
 */

export function isMacOs(): boolean {
  if (typeof navigator === "undefined") {
    return false;
  }
  const platform = navigator.platform ?? "";
  const ua = navigator.userAgent ?? "";
  return /mac|iphone|ipad|ipod/i.test(platform) || /mac os x/i.test(ua);
}

/**
 * Format a portable shortcut spec like `"Mod+Enter"` or `"Mod+Shift+F"` for the current OS.
 */
export function formatShortcut(spec: string, mac = isMacOs()): string {
  const parts = spec.split("+").map((p) => p.trim());
  const mapped = parts.map((part) => {
    switch (part.toLowerCase()) {
      case "mod":
        return mac ? "⌘" : "Ctrl";
      case "alt":
        return mac ? "⌥" : "Alt";
      case "shift":
        return mac ? "⇧" : "Shift";
      case "enter":
        return mac ? "↵" : "Enter";
      case "esc":
      case "escape":
        return "Esc";
      case "space":
        return "Space";
      default:
        return part;
    }
  });
  return mac ? mapped.join("") : mapped.join("+");
}

export interface ShortcutEntry {
  id: string;
  group: "General" | "SQL Editor" | "Data Grid" | "Workspace";
  label: string;
  shortcut: string;
}

export const APP_SHORTCUTS: readonly ShortcutEntry[] = [
  { id: "palette", group: "General", label: "Search Everywhere / Command Palette", shortcut: "Mod+K" },
  { id: "ai-assistant", group: "General", label: "Toggle AI Assistant Drawer", shortcut: "Mod+Shift+A" },
  { id: "connections", group: "General", label: "Open Connection Manager", shortcut: "Mod+O" },
  { id: "saved", group: "General", label: "Saved Queries Library", shortcut: "Mod+S" },
  { id: "shortcuts", group: "General", label: "Keyboard Shortcuts Cheat Sheet", shortcut: "?" },
  { id: "zoom-in", group: "General", label: "Zoom In (Larger Text)", shortcut: "Mod++" },
  { id: "zoom-out", group: "General", label: "Zoom Out (Smaller Text)", shortcut: "Mod+-" },
  { id: "zoom-reset", group: "General", label: "Reset Text Size (100%)", shortcut: "Mod+0" },
  { id: "new-tab", group: "Workspace", label: "New Workspace Tab", shortcut: "Mod+T" },
  { id: "close-tab", group: "Workspace", label: "Close Active Tab", shortcut: "Mod+W" },
  { id: "switch-tab", group: "Workspace", label: "Switch to Tab 1–9", shortcut: "Mod+1" },
  { id: "console", group: "Workspace", label: "Toggle Activity Console", shortcut: "Mod+`" },
  { id: "run-sql", group: "SQL Editor", label: "Run Query (or Selection)", shortcut: "Mod+Enter" },
  { id: "run-current", group: "SQL Editor", label: "Run Statement at Cursor", shortcut: "Mod+R" },
  { id: "format-sql", group: "SQL Editor", label: "Format SQL", shortcut: "Mod+Shift+F" },
  { id: "find-sql", group: "SQL Editor", label: "Find in Editor", shortcut: "Mod+F" },
  { id: "quick-look", group: "Data Grid", label: "Quick Look Selected Cell", shortcut: "Space" },
  { id: "copy-cell", group: "Data Grid", label: "Copy Selected Cell", shortcut: "Mod+C" },
  { id: "grid-nav", group: "Data Grid", label: "Navigate Cells", shortcut: "Arrow Keys" },
  { id: "fk-tab", group: "Data Grid", label: "Open Foreign Key Row in New Tab", shortcut: "Mod+Click" },
] as const;
