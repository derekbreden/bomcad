import { useEffect, useRef } from "react";
import { BomcadApiError } from "./client";
import { useAppState } from "../state/AppStateContext";

export interface QueryErrorToastOptions {
  /** Optional HTTP status codes that should be silenced (e.g. `[404]` for optional probes). */
  ignoreStatuses?: number[];
}

/**
 * Surfaces an honest red error toast whenever a live TanStack Query fails with a 4xx/5xx error.
 * Deduplicates by error reference so re-renders never spam duplicate toasts.
 */
export function useQueryErrorToast(
  actionLabel: string,
  error: unknown,
  enabled: boolean,
  options?: QueryErrorToastOptions,
): void {
  const { reportApiError } = useAppState();
  const lastReportedRef = useRef<unknown>(null);
  const ignored = options?.ignoreStatuses;

  useEffect(() => {
    if (!enabled || !error) {
      lastReportedRef.current = null;
      return;
    }
    if (
      ignored &&
      ignored.length > 0 &&
      error instanceof BomcadApiError &&
      ignored.includes(error.status)
    ) {
      return;
    }
    if (lastReportedRef.current !== error) {
      lastReportedRef.current = error;
      reportApiError(actionLabel, error);
    }
  }, [actionLabel, enabled, error, ignored, reportApiError]);
}
