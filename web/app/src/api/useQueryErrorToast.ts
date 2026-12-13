import { useEffect, useRef } from "react";
import { useAppState } from "../state/AppStateContext";

/**
 * Surfaces an honest red error toast whenever a live TanStack Query fails with a 4xx/5xx error.
 * Deduplicates by error reference so re-renders never spam duplicate toasts.
 */
export function useQueryErrorToast(
  actionLabel: string,
  error: unknown,
  enabled: boolean,
): void {
  const { reportApiError } = useAppState();
  const lastReportedRef = useRef<unknown>(null);

  useEffect(() => {
    if (!enabled || !error) {
      lastReportedRef.current = null;
      return;
    }
    if (lastReportedRef.current !== error) {
      lastReportedRef.current = error;
      reportApiError(actionLabel, error);
    }
  }, [actionLabel, enabled, error, reportApiError]);
}
