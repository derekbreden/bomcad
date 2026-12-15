import { useCallback, type ReactNode } from "react";
import { emitNavHints } from "../lib/navHints";
import { RECORD_KIND_LABELS, recordRoute, type RecordKind } from "../lib/records";
import { useAppState } from "../state/AppStateContext";

/** Opens any record where it lives: the destination that owns it, focused on that record. */
export function useOpenRecord(): (kind: RecordKind, id: string) => void {
  const { navigate } = useAppState();
  return useCallback(
    (kind: RecordKind, id: string) => {
      const route = recordRoute(kind, id);
      if (!route) return;
      emitNavHints(route.hints);
      navigate(route.destination);
    },
    [navigate],
  );
}

interface RecordLinkProps {
  kind: RecordKind;
  id: string;
  /** What the link reads; the record's reference when omitted. */
  children?: ReactNode;
  /** Runs before the record opens, e.g. to close the drawer the link sits in. */
  onOpen?: () => void;
  mono?: boolean;
  testId?: string;
}

/** A record reference that opens the record, written the same way on every screen. */
export function RecordLink({ kind, id, children, onOpen, mono = true, testId }: RecordLinkProps) {
  const openRecord = useOpenRecord();
  return (
    <button
      type="button"
      className={`record-link${mono ? " mono" : ""}`}
      data-testid={testId}
      title={`Open ${RECORD_KIND_LABELS[kind].toLowerCase()} ${id}`}
      onClick={(event) => {
        event.stopPropagation();
        onOpen?.();
        openRecord(kind, id);
      }}
    >
      {children ?? id}
    </button>
  );
}
