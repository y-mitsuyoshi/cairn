import { type ReactNode, useEffect, useRef, useState } from "react";

export interface PopoverMenuProps {
  trigger: (args: { open: boolean; toggle: () => void }) => ReactNode;
  children: (args: { close: () => void }) => ReactNode;
  align?: "left" | "right";
  widthClass?: string | undefined;
}

/** Accessible click-outside + Escape dropdown popover for Tools, Export, Copy As, and Switcher menus. */
export function PopoverMenu({
  trigger,
  children,
  align = "right",
  widthClass = "w-56",
}: PopoverMenuProps) {
  const [open, setOpen] = useState(false);
  const rootRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!open) return;

    const handleClickOutside = (e: MouseEvent) => {
      if (rootRef.current && e.target instanceof Node && !rootRef.current.contains(e.target)) {
        setOpen(false);
      }
    };
    const handleKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        setOpen(false);
      }
    };

    document.addEventListener("mousedown", handleClickOutside);
    window.addEventListener("keydown", handleKey);
    return () => {
      document.removeEventListener("mousedown", handleClickOutside);
      window.removeEventListener("keydown", handleKey);
    };
  }, [open]);

  return (
    <div ref={rootRef} className="relative inline-flex">
      {trigger({ open, toggle: () => setOpen((v) => !v) })}
      {open && (
        <div
          role="menu"
          className={`absolute top-full z-40 mt-1.5 ${widthClass} ${
            align === "right" ? "right-0" : "left-0"
          } overflow-hidden rounded-xl border border-[var(--border-strong)] bg-[var(--bg-surface)] py-1.5 text-[var(--text-primary)]`}
          style={{ boxShadow: "var(--shadow-popover)" }}
        >
          {children({ close: () => setOpen(false) })}
        </div>
      )}
    </div>
  );
}
