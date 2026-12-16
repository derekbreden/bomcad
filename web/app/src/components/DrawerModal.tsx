import React, { useEffect, useRef } from "react";
import { X } from "lucide-react";

export interface DrawerModalProps {
  open: boolean;
  onClose: () => void;
  title: string;
  subtitle?: string;
  /** `"drawer"` slides flush on the right edge; `"modal"` centers in viewport. Default `"drawer"`. */
  variant?: "drawer" | "modal";
  /** Horizontal size preset. Default `"md"`. */
  width?: "sm" | "md" | "lg" | "xl" | "wide";
  footer?: React.ReactNode;
  ariaLabel?: string;
  testId?: string;
  children: React.ReactNode;
}

const WIDTH_MAP: Record<NonNullable<DrawerModalProps["width"]>, string> = {
  sm: "440px",
  md: "560px",
  lg: "720px",
  xl: "880px",
  wide: "1120px",
};

/**
 * Accessible, theme-aware slide-over drawer / centered modal primitive shared across
 * the workbenches. Closes on Escape key or backdrop click.
 */
export function DrawerModal({
  open,
  onClose,
  title,
  subtitle,
  variant = "drawer",
  width = "md",
  footer,
  ariaLabel,
  testId,
  children,
}: DrawerModalProps) {
  const dialog = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!open) return;
    const handleKeyDown = (ev: KeyboardEvent) => {
      if (ev.key !== "Escape" || ev.defaultPrevented) return;
      const stack = document.querySelectorAll('.modal-card[aria-modal="true"]');
      if (stack[stack.length - 1] !== dialog.current) return;
      ev.preventDefault();
      onClose();
    };
    window.addEventListener("keydown", handleKeyDown);
    return () => {
      window.removeEventListener("keydown", handleKeyDown);
    };
  }, [open, onClose]);

  if (!open) return null;

  const isDrawer = variant === "drawer";
  const maxWidth = WIDTH_MAP[width];

  const backdropStyle: React.CSSProperties = isDrawer
    ? {
        justifyContent: "flex-end",
        alignItems: "stretch",
        padding: 0,
      }
    : {};

  const cardStyle: React.CSSProperties = isDrawer
    ? {
        maxWidth,
        width: "100%",
        height: "100vh",
        maxHeight: "100vh",
        borderRadius: 0,
        borderTop: "none",
        borderRight: "none",
        borderBottom: "none",
      }
    : {
        maxWidth,
      };

  return (
    <div
      className="modal-backdrop"
      style={backdropStyle}
      role="presentation"
      onMouseDown={(ev) => {
        if (ev.target === ev.currentTarget) {
          onClose();
        }
      }}
    >
      <div
        ref={dialog}
        className="modal-card"
        style={cardStyle}
        role="dialog"
        aria-modal="true"
        aria-label={ariaLabel ?? title}
        data-testid={testId}
      >
        <div className="modal-header">
          <div style={{ minWidth: 0 }}>
            <h2 style={{ margin: 0, fontSize: "15px", fontWeight: 600 }}>{title}</h2>
            {subtitle && (
              <p
                style={{
                  margin: "3px 0 0",
                  fontSize: "12px",
                  color: "var(--text-secondary)",
                }}
              >
                {subtitle}
              </p>
            )}
          </div>
          <button
            type="button"
            className="btn btn-icon btn-ghost"
            onClick={onClose}
            aria-label="Close"
            title="Close (Esc)"
          >
            <X size={16} />
          </button>
        </div>

        <div className="modal-body" style={{ flex: 1, overflowY: "auto" }}>
          {children}
        </div>

        {footer && <div className="modal-footer">{footer}</div>}
      </div>
    </div>
  );
}
