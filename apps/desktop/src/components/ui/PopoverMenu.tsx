import { type ReactNode, useEffect, useRef, useState } from "react";

import { isTopEscapeLayer, popEscapeLayer, pushEscapeLayer } from "./ModalShell";

export interface PopoverMenuProps {
  trigger: (args: { open: boolean; toggle: () => void }) => ReactNode;
  children: (args: { close: () => void }) => ReactNode;
  align?: "left" | "right";
  widthClass?: string | undefined;
  ariaLabel?: string | undefined;
}

/** Accessible click-outside + LIFO Escape + arrow-key dropdown popover for Tools, Export, Copy As, and Switcher menus. */
export function PopoverMenu({
  trigger,
  children,
  align = "right",
  widthClass = "w-56",
  ariaLabel,
}: PopoverMenuProps) {
  const [open, setOpen] = useState(false);
  const rootRef = useRef<HTMLDivElement | null>(null);
  const menuRef = useRef<HTMLDivElement | null>(null);
  const triggerElRef = useRef<HTMLElement | null>(null);

  useEffect(() => {
    if (!open) return;

    const layerToken = Symbol("popover-menu");
    pushEscapeLayer(layerToken);
    if (document.activeElement instanceof HTMLElement && rootRef.current?.contains(document.activeElement)) {
      triggerElRef.current = document.activeElement;
    }

    const restoreTriggerFocus = () => {
      const target =
        triggerElRef.current?.isConnected
          ? triggerElRef.current
          : rootRef.current?.querySelector<HTMLElement>("button:not([disabled])");
      target?.focus();
    };

    const handleClickOutside = (e: MouseEvent) => {
      if (rootRef.current && e.target instanceof Node && !rootRef.current.contains(e.target)) {
        setOpen(false);
      }
    };
    const handleKey = (e: KeyboardEvent) => {
      if (e.key === "Escape" && isTopEscapeLayer(layerToken)) {
        e.preventDefault();
        e.stopPropagation();
        setOpen(false);
        requestAnimationFrame(restoreTriggerFocus);
        return;
      }
      if (!menuRef.current) return;
      if (e.key === "ArrowDown" || e.key === "ArrowUp" || e.key === "Home" || e.key === "End") {
        // Don't hijack arrow keys while typing in an input/select inside the popover
        const activeTag = (document.activeElement as HTMLElement | null)?.tagName;
        if (activeTag === "INPUT" || activeTag === "SELECT" || activeTag === "TEXTAREA") {
          return;
        }
        const items = Array.from(
          menuRef.current.querySelectorAll<HTMLElement>(
            '[role="menuitem"]:not([disabled]), button:not([disabled])',
          ),
        );
        if (items.length === 0) return;
        e.preventDefault();
        const curIdx = items.indexOf(document.activeElement as HTMLElement);
        let nextIdx = 0;
        if (e.key === "Home") {
          nextIdx = 0;
        } else if (e.key === "End") {
          nextIdx = items.length - 1;
        } else if (e.key === "ArrowDown") {
          nextIdx = curIdx === -1 ? 0 : (curIdx + 1) % items.length;
        } else {
          nextIdx = curIdx <= 0 ? items.length - 1 : curIdx - 1;
        }
        items[nextIdx]?.focus();
      }
    };

    document.addEventListener("mousedown", handleClickOutside);
    window.addEventListener("keydown", handleKey);
    return () => {
      popEscapeLayer(layerToken);
      document.removeEventListener("mousedown", handleClickOutside);
      window.removeEventListener("keydown", handleKey);
    };
  }, [open]);

  return (
    <div ref={rootRef} className="relative inline-flex">
      {trigger({ open, toggle: () => setOpen((v) => !v) })}
      {open && (
        <div
          ref={menuRef}
          role="menu"
          aria-label={ariaLabel}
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
