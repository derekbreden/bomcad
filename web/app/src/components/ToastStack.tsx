import { CheckCircle2, Info, TriangleAlert, X, XCircle } from "lucide-react";
import { useEffect } from "react";
import { useAppState } from "../state/AppStateContext";

export function ToastStack() {
  const { toasts, dismissToast, inspectorOpen } = useAppState();
  useEffect(() => {
    const confirmations = toasts.filter(t => t.tone === "ok");
    if (!confirmations.length) return;
    const onNextAction = (event: PointerEvent | KeyboardEvent) => {
      if (event instanceof KeyboardEvent && event.key !== "Enter" && event.key !== " ") return;
      if (event.target instanceof Element && event.target.closest(".toast-stack")) return;
      confirmations.forEach(t => dismissToast(t.id));
    };
    document.addEventListener("pointerdown", onNextAction, true);
    document.addEventListener("keydown", onNextAction, true);
    return () => {
      document.removeEventListener("pointerdown", onNextAction, true);
      document.removeEventListener("keydown", onNextAction, true);
    };
  }, [toasts, dismissToast]);
  if (toasts.length === 0) return null;

  return (
    <div
      className={`toast-stack${inspectorOpen ? " toast-stack--inspector-open" : ""}`}
      role="status"
      aria-live="polite"
      data-testid="toast-stack"
    >
      {toasts.map((t) => (
        <div
          key={t.id}
          className={`toast toast-${t.tone}`}
          data-toast-tone={t.tone}
          data-testid={`toast-${t.tone}`}
        >
          <div style={{ display: "flex", alignItems: "flex-start", gap: 8, minWidth: 0 }}>
            {t.tone === "ok" ? (
              <CheckCircle2 size={15} style={{ color: "var(--status-green)", marginTop: 2, flexShrink: 0 }} />
            ) : t.tone === "error" ? (
              <XCircle size={15} style={{ color: "var(--status-red)", marginTop: 2, flexShrink: 0 }} />
            ) : t.tone === "warn" ? (
              <TriangleAlert size={15} style={{ color: "var(--status-orange)", marginTop: 2, flexShrink: 0 }} />
            ) : (
              <Info size={15} style={{ color: "var(--accent-ink)", marginTop: 2, flexShrink: 0 }} />
            )}
            <div style={{ minWidth: 0 }}>
              <div style={{ fontWeight: 600 }}>{t.title}</div>
              {t.detail && (
                <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                  {t.detail}
                </div>
              )}
            </div>
          </div>
          <button
            type="button"
            className="btn btn-icon btn-ghost"
            onClick={() => dismissToast(t.id)}
            aria-label="Dismiss notification"
            style={{ flexShrink: 0 }}
          >
            <X size={13} />
          </button>
        </div>
      ))}
    </div>
  );
}
