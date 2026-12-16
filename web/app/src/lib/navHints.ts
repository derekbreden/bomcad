import { useEffect, useRef } from "react";

export const BOMCAD_NAV_HINT_EVENT = "bomcad:nav-hint";

export function peekNavHint(key: string) {
  try {
    return sessionStorage.getItem(key) ?? undefined;
  } catch {
    return undefined;
  }
}

/** Queue without notifying the mounted page when switching companies. */
export function queueNavHints(hints: Record<string, string>): void {
  try {
    for (const [key, value] of Object.entries(hints)) {
      sessionStorage.setItem(key, value);
    }
  } catch {
    // Ignore restricted storage contexts.
  }
}

export function emitNavHints(hints: Record<string, string>): void {
  queueNavHints(hints);
  if (typeof window !== "undefined") {
    window.dispatchEvent(new CustomEvent(BOMCAD_NAV_HINT_EVENT, { detail: hints }));
  }
}

/**
 * Reads and atomically removes a single navigation hint key from `sessionStorage`.
 */
export function consumeNavHint(key: string): string | null {
  try {
    const val = sessionStorage.getItem(key);
    if (val !== null) {
      sessionStorage.removeItem(key);
    }
    return val;
  } catch {
    return null;
  }
}

/**
 * Runs `onHint` once on mount (consuming any hints queued prior to route mount)
 * and subscribes cleanly to live `bomcad:nav-hint` events for same-route jumps.
 */
export function useNavHintListener(onHint: () => void): void {
  const onHintRef = useRef(onHint);
  onHintRef.current = onHint;

  useEffect(() => {
    onHintRef.current();
    if (typeof window === "undefined") return;
    const handler = () => {
      onHintRef.current();
    };
    window.addEventListener(BOMCAD_NAV_HINT_EVENT, handler);
    return () => {
      window.removeEventListener(BOMCAD_NAV_HINT_EVENT, handler);
    };
  }, []);
}
