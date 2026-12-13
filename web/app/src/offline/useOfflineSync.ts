import { useCallback, useEffect, useRef, useState } from "react";
import { bomcadApi } from "../api/client";
import type { VisitStatus } from "../types/domain";
import {
  enqueueOfflineServiceVisit,
  flushOfflineQueue,
  listQueuedMutations,
  removeQueuedMutation,
  type FlushResult,
  type OfflineAttachmentKind,
  type OfflinePhotoAttachment,
  type OfflineQueuedMutation,
  type VisitAddOnInput,
} from "./queue";

export interface OfflineSyncState {
  isOnline: boolean;
  isFlushing: boolean;
  queued: OfflineQueuedMutation[];
  lastFlush: FlushResult | null;
  refreshQueue: () => Promise<void>;
  recordServiceVisit: (args: {
    tenant: string;
    routeId: string;
    propertyName: string;
    visitDate: string;
    status?: VisitStatus;
    addOnLines?: VisitAddOnInput[];
    crewId?: string;
    durationMinutes?: number;
    mileage?: string;
    notes?: string;
    attachment?: OfflinePhotoAttachment;
    attachmentKind?: OfflineAttachmentKind;
  }) => Promise<{ mode: "online" | "offline-queued"; id: string }>;
  flushNow: (tenant?: string) => Promise<FlushResult>;
  discardQueued: (id: string) => Promise<void>;
}

export function useOfflineSync(activeTenant: string): OfflineSyncState {
  const [isOnline, setIsOnline] = useState<boolean>(() =>
    typeof navigator === "undefined" ? true : navigator.onLine,
  );
  const [queued, setQueued] = useState<OfflineQueuedMutation[]>([]);
  const [isFlushing, setIsFlushing] = useState(false);
  const [lastFlush, setLastFlush] = useState<FlushResult | null>(null);
  const flushingRef = useRef(false);

  const refreshQueue = useCallback(async () => {
    try {
      const items = await listQueuedMutations(activeTenant);
      setQueued(items);
    } catch {
      setQueued([]);
    }
  }, [activeTenant]);

  const flushNow = useCallback(
    async (tenant?: string): Promise<FlushResult> => {
      const targetTenant = tenant ?? activeTenant;
      if (flushingRef.current) {
        const items = await listQueuedMutations(targetTenant);
        return { flushed: 0, failed: 0, remaining: items.length, errors: [] };
      }
      flushingRef.current = true;
      setIsFlushing(true);
      try {
        const result = await flushOfflineQueue(bomcadApi.deliverOfflineMutation, targetTenant);
        setLastFlush(result);
        await refreshQueue();
        return result;
      } finally {
        flushingRef.current = false;
        setIsFlushing(false);
      }
    },
    [activeTenant, refreshQueue],
  );

  useEffect(() => {
    void refreshQueue();
  }, [refreshQueue]);

  useEffect(() => {
    const handleOnline = () => {
      setIsOnline(true);
      void flushNow(activeTenant);
    };
    const handleOffline = () => {
      setIsOnline(false);
    };
    window.addEventListener("online", handleOnline);
    window.addEventListener("offline", handleOffline);
    return () => {
      window.removeEventListener("online", handleOnline);
      window.removeEventListener("offline", handleOffline);
    };
  }, [activeTenant, flushNow]);

  const recordServiceVisit = useCallback(
    async (args: {
      tenant: string;
      routeId: string;
      propertyName: string;
      visitDate: string;
      status?: VisitStatus;
      addOnLines?: VisitAddOnInput[];
      crewId?: string;
      durationMinutes?: number;
      mileage?: string;
      notes?: string;
      attachment?: OfflinePhotoAttachment;
      attachmentKind?: OfflineAttachmentKind;
    }): Promise<{ mode: "online" | "offline-queued"; id: string }> => {
      const item = await enqueueOfflineServiceVisit(args);
      await refreshQueue();

      if (typeof navigator !== "undefined" && navigator.onLine) {
        try {
          await bomcadApi.deliverOfflineMutation(item);
          await removeQueuedMutation(item.id);
          await refreshQueue();
          return { mode: "online", id: item.id };
        } catch {
          // Keep safely queued in IndexedDB for automatic retry once backend/network recovers.
          await refreshQueue();
          return { mode: "offline-queued", id: item.id };
        }
      }

      return { mode: "offline-queued", id: item.id };
    },
    [refreshQueue],
  );

  const discardQueued = useCallback(
    async (id: string) => {
      await removeQueuedMutation(id);
      await refreshQueue();
    },
    [refreshQueue],
  );

  return {
    isOnline,
    isFlushing,
    queued,
    lastFlush,
    refreshQueue,
    recordServiceVisit,
    flushNow,
    discardQueued,
  };
}
