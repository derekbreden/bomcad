import { useEffect, useRef } from "react";
import { BomcadApiError } from "./client";
import { useAppState } from "../state/AppStateContext";

export interface QueryErrorToastOptions {
  /** Optional HTTP status codes that should be silenced (e.g. `[404]` for optional probes). */
  ignoreStatuses?: number[];
}

/**
 * Says "Couldn't load <what>" once for each failed load of a live query. `what` names the records
 * in a person's words, in lower case: "fixed assets", "the checkbook register".
 */
export function useQueryErrorToast(
  what: string,
  error: unknown,
  enabled: boolean,
  options?: QueryErrorToastOptions,
): void {
  const { reportLoadError } = useAppState();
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
      reportLoadError(what, error);
    }
  }, [what, enabled, error, ignored, reportLoadError]);
}
