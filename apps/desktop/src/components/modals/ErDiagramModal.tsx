import { useEffect, useRef } from "react";

import type { EngineId, RelationalSchema } from "../../ipc/tauriClient";
import type { SpannerDialectKind } from "../../utils/sqlUtils";
import { ErDiagramView } from "../er/ErDiagramView";
import { isTopEscapeLayer, popEscapeLayer, pushEscapeLayer } from "../ui/ModalShell";

export interface ErDiagramModalProps {
  open: boolean;
  schema: RelationalSchema | null;
  engine: EngineId;
  spannerDialect?: SpannerDialectKind | undefined;
  onClose: () => void;
  onOpenTable?: ((namespace: string | null, table: string) => void) | undefined;
  onPreviewTable?: ((qualifiedName: string, previewSql: string) => void) | undefined;
  onInspectDdl?: ((namespace: string, table: string) => void) | undefined;
}

export function ErDiagramModal({
  open,
  schema,
  engine,
  spannerDialect,
  onClose,
  onOpenTable,
  onPreviewTable,
  onInspectDdl,
}: ErDiagramModalProps) {
  const dialogRef = useRef<HTMLDivElement | null>(null);
  const layerIdRef = useRef<symbol>(Symbol("er-diagram-modal"));
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;

  useEffect(() => {
    if (!open) return;
    const prev =
      document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const layerId = layerIdRef.current;
    pushEscapeLayer(layerId);
    const onWinKey = (e: KeyboardEvent) => {
      if (e.key === "Escape" && isTopEscapeLayer(layerId)) {
        e.preventDefault();
        e.stopPropagation();
        onCloseRef.current();
      }
    };
    window.addEventListener("keydown", onWinKey);
    return () => {
      window.removeEventListener("keydown", onWinKey);
      popEscapeLayer(layerId);
      if (prev && prev.isConnected) {
        prev.focus();
      }
    };
  }, [open]);

  if (!open) {
    return null;
  }

  return (
    <div
      role="dialog"
      aria-modal="true"
      aria-label="Schema ER Diagram"
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/50 p-4 backdrop-blur-[2px]"
      onClick={onClose}
      onKeyDown={(e) => {
        if (e.key === "Escape" && isTopEscapeLayer(layerIdRef.current)) {
          e.preventDefault();
          e.stopPropagation();
          onClose();
        } else if (e.key === "Tab" && dialogRef.current) {
          const focusables = dialogRef.current.querySelectorAll<HTMLElement>(
            'input:not([disabled]), select:not([disabled]), button:not([disabled]), [tabindex]:not([tabindex="-1"])',
          );
          if (focusables.length > 0) {
            const first = focusables[0];
            const last = focusables[focusables.length - 1];
            if (e.shiftKey && document.activeElement === first) {
              e.preventDefault();
              last?.focus();
            } else if (!e.shiftKey && document.activeElement === last) {
              e.preventDefault();
              first?.focus();
            }
          }
        }
      }}
    >
      <div
        ref={dialogRef}
        style={{ boxShadow: "var(--shadow-modal)" }}
        className="flex h-[88vh] w-full max-w-6xl flex-col overflow-hidden rounded-xl border border-[var(--border-strong)] bg-[var(--bg-surface)] text-[var(--text-primary)]"
        onClick={(e) => e.stopPropagation()}
      >
        <ErDiagramView
          schema={schema}
          engine={engine}
          spannerDialect={spannerDialect}
          showTitle={true}
          onClose={onClose}
          onOpenTable={onOpenTable}
          onPreviewTable={onPreviewTable}
          onInspectDdl={onInspectDdl}
        />
      </div>
    </div>
  );
}
