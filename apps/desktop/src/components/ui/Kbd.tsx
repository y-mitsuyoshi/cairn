import { formatShortcut } from "../../utils/platform";

export function Kbd({ shortcut, className = "" }: { shortcut: string; className?: string }) {
  return (
    <kbd
      className={`inline-flex items-center rounded border border-[var(--border-strong)] bg-[var(--bg-elevated)] px-1.5 py-0.5 font-mono text-[10px] font-medium text-[var(--text-secondary)] ${className}`}
    >
      {formatShortcut(shortcut)}
    </kbd>
  );
}
