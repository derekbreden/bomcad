/**
 * Shared Stripe/Mercury RowActionMenu primitive.
 * Enforces the visual craft floor: max 1–2 concise inline actions + a laser-aligned `⋯` overflow
 * menu in every table row, eliminating multi-row stacked button towers across Bomcad.
 */
import React, { useEffect, useRef, useState } from "react";
import { MoreHorizontal } from "lucide-react";

export interface RowActionItem {
  label: string;
  onClick: () => void;
  disabled?: boolean;
  tone?: "default" | "danger";
  dividerBefore?: boolean;
  title?: string;
  testId?: string;
}

export interface RowActionMenuProps {
  /** Primary quiet inline action (at most 1 visible by default for calm scanning). */
  primary?: RowActionItem;
  /** Optional second inline action when genuinely high-frequency (max 2 inline total). */
  secondary?: RowActionItem;
  /** Additional actions tucked cleanly inside the `⋯` overflow menu. */
  overflow?: RowActionItem[];
  /** Optional ARIA label for the overflow trigger button. */
  menuLabel?: string;
  /** Reserve the overflow button width when empty so inline action buttons stay aligned across rows. */
  reserveOverflowSlot?: boolean;
}

export function RowActionMenu({
  primary,
  secondary,
  overflow = [],
  menuLabel = "Row actions",
  reserveOverflowSlot = false,
}: RowActionMenuProps) {
  const [open, setOpen] = useState(false);
  const [menuPos, setMenuPos] = useState<{ top: number; left: number }>({ top: 0, left: 0 });
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const menuRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!open) return;
    const onPointerDown = (ev: MouseEvent) => {
      if (
        menuRef.current &&
        !menuRef.current.contains(ev.target as Node) &&
        triggerRef.current &&
        !triggerRef.current.contains(ev.target as Node)
      ) {
        setOpen(false);
      }
    };
    const onKeyDown = (ev: KeyboardEvent) => {
      if (ev.key === "Escape") setOpen(false);
    };
    document.addEventListener("mousedown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("mousedown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [open]);

  const handleToggle = (e: React.MouseEvent) => {
    e.stopPropagation();
    if (!open && triggerRef.current) {
      const rect = triggerRef.current.getBoundingClientRect();
      const menuW = 196;
      const estimatedH = Math.min(280, overflow.length * 32 + 16);
      const top =
        rect.bottom + estimatedH + 8 > window.innerHeight
          ? Math.max(8, rect.top - estimatedH - 4)
          : rect.bottom + 4;
      const left = Math.max(8, Math.min(rect.right - menuW, window.innerWidth - menuW - 8));
      setMenuPos({ top, left });
    }
    setOpen((v) => !v);
  };

  const visibleOverflow = overflow.filter(Boolean);

  return (
    <div
      className="row-action-menu"
      onClick={(e) => e.stopPropagation()}
      onMouseDown={(e) => e.stopPropagation()}
    >
      {primary && (
        <button
          type="button"
          className={`row-act-btn${primary.tone === "danger" ? " row-act-btn--danger" : ""}`}
          disabled={primary.disabled}
          title={primary.title}
          data-testid={primary.testId}
          onClick={(e) => {
            e.stopPropagation();
            primary.onClick();
          }}
        >
          {primary.label}
        </button>
      )}
      {secondary && (
        <button
          type="button"
          className={`row-act-btn${secondary.tone === "danger" ? " row-act-btn--danger" : ""}`}
          disabled={secondary.disabled}
          title={secondary.title}
          data-testid={secondary.testId}
          onClick={(e) => {
            e.stopPropagation();
            secondary.onClick();
          }}
        >
          {secondary.label}
        </button>
      )}
      {visibleOverflow.length > 0 ? (
        <button
          ref={triggerRef}
          type="button"
          className="row-more-btn"
          aria-label={menuLabel}
          aria-expanded={open}
          aria-haspopup="menu"
          onClick={handleToggle}
        >
          <MoreHorizontal size={14} />
        </button>
      ) : reserveOverflowSlot ? (
        <span aria-hidden="true" style={{ display: "inline-block", width: 26, flexShrink: 0 }} />
      ) : null}
      {open && visibleOverflow.length > 0 && (
        <div
          ref={menuRef}
          className="row-overflow-popover"
          role="menu"
          style={{ top: menuPos.top, left: menuPos.left }}
        >
          {visibleOverflow.map((item, idx) => (
            <React.Fragment key={`${item.label}-${idx}`}>
              {item.dividerBefore && <div className="popover-sep" />}
              <button
                type="button"
                role="menuitem"
                className={`popover-item${item.tone === "danger" ? " popover-item--danger" : ""}`}
                disabled={item.disabled}
                title={item.title}
                data-testid={item.testId}
                onClick={(e) => {
                  e.stopPropagation();
                  setOpen(false);
                  item.onClick();
                }}
              >
                {item.label}
              </button>
            </React.Fragment>
          ))}
        </div>
      )}
    </div>
  );
}
