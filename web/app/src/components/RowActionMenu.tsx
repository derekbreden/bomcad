import React, { useLayoutEffect, useRef, useState } from "react";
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
  const lastFirst = useRef(false);
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const menuRef = useRef<HTMLDivElement | null>(null);

  const visibleOverflow = overflow.filter(Boolean);
  const entryCount = visibleOverflow.length;

  useLayoutEffect(() => {
    const trigger = triggerRef.current;
    const menu = menuRef.current;
    if (!open || !trigger || !menu) return;

    menu.showPopover?.();
    const place = () => {
      const anchor = trigger.getBoundingClientRect();
      const above = anchor.top - 12;
      const below = window.innerHeight - anchor.bottom - 12;
      const up = menu.scrollHeight > below && above > below;
      menu.style.maxHeight = Math.max(40, up ? above : below) + "px";
      menu.style.top = Math.max(8, up ? anchor.top - menu.offsetHeight - 4 : anchor.bottom + 4) + "px";
      menu.style.left = Math.max(8, Math.min(anchor.right, window.innerWidth - 8) - menu.offsetWidth) + "px";
    };
    const buttons = Array.from(menu.querySelectorAll<HTMLButtonElement>("button:enabled"));
    const dismissOutside = (ev: Event) => {
      if (ev.target instanceof Node && !menu.contains(ev.target) && !trigger.contains(ev.target)) setOpen(false);
    };
    const navigate = (ev: KeyboardEvent) => {
      if (ev.key === "Escape") {
        ev.preventDefault();
        ev.stopPropagation();
        setOpen(false);
        trigger.focus({ preventScroll: true });
        return;
      }
      if (!["Home", "End", "ArrowDown", "ArrowUp"].includes(ev.key) || !buttons.length) return;
      ev.preventDefault();
      ev.stopPropagation();
      const current = buttons.findIndex(b => b === document.activeElement);
      const index = ev.key === "Home" ? 0 : ev.key === "End" ? buttons.length - 1 :
        (current + (ev.key === "ArrowUp" ? -1 : 1) + buttons.length) % buttons.length;
      buttons[index].focus();
    };
    place();
    buttons.at(lastFirst.current ? -1 : 0)?.focus({ preventScroll: true });
    document.addEventListener("pointerdown", dismissOutside);
    document.addEventListener("focusin", dismissOutside);
    document.addEventListener("keydown", navigate, true);
    document.addEventListener("scroll", dismissOutside, true);
    window.addEventListener("resize", place);
    return () => {
      if (menu.isConnected) menu.hidePopover?.();
      document.removeEventListener("pointerdown", dismissOutside);
      document.removeEventListener("focusin", dismissOutside);
      document.removeEventListener("keydown", navigate, true);
      document.removeEventListener("scroll", dismissOutside, true);
      window.removeEventListener("resize", place);
    };
  }, [open, entryCount]);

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
          onClick={() => { lastFirst.current = false; setOpen(!open); }}
          onKeyDown={(e) => {
            if (e.key !== "ArrowDown" && e.key !== "ArrowUp") return;
            e.preventDefault();
            lastFirst.current = e.key === "ArrowUp";
            setOpen(true);
          }}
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
          aria-label={menuLabel}
          popover="manual"
          style={{ inset: "auto", margin: 0, overflowY: "auto", maxWidth: "calc(100vw - 16px)", zIndex: 120 }}
        >
          {visibleOverflow.map((item, idx) => (
            <React.Fragment key={`${item.label}-${idx}`}>
              {item.dividerBefore && <div className="popover-sep" />}
              <button
                type="button"
                role="menuitem"
                tabIndex={-1}
                style={{ flexShrink: 0, minHeight: 34, height: "auto", whiteSpace: "normal", overflowWrap: "anywhere" }}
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
