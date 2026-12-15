import { useCallback, useEffect, useRef, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { bomcadApi, formatApiError } from "../api/client";
import {
  enqueueOfflineServiceVisit,
  flushOfflineQueue,
  listQueuedMutations,
  markQueueFailure,
  removeQueuedMutation,
  type FlushResult,
  type OfflineQueuedMutation,
} from "./queue";

export interface OfflineSyncState {
  isOnline: boolean;
  isFlushing: boolean;
  queued: OfflineQueuedMutation[];
  lastFlush: FlushResult | null;
  refreshQueue: () => Promise<void>;
  recordServiceVisit: (args: Parameters<typeof enqueueOfflineServiceVisit>[0]) =>
    Promise<{ mode: "online" | "offline-queued" | "failed"; id: string }>;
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
  const client = useQueryClient();
  const refreshVisits = useCallback((tenant: string) =>
    Promise.all(["service-jobs", "books-service-profitability", "books-visits"].map((name) =>
      client.invalidateQueries({ queryKey: [name, tenant] }))), [client]);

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
        if (result.flushed) await refreshVisits(targetTenant);
        await refreshQueue();
        return result;
      } finally {
        flushingRef.current = false;
        setIsFlushing(false);
      }
    },
    [activeTenant, refreshQueue, refreshVisits],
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
    async (args: Parameters<typeof enqueueOfflineServiceVisit>[0]): ReturnType<OfflineSyncState["recordServiceVisit"]> => {
      const item = await enqueueOfflineServiceVisit(args);
      await refreshQueue();

      if (typeof navigator !== "undefined" && navigator.onLine) {
        try {
          await bomcadApi.deliverOfflineMutation(item);
          await removeQueuedMutation(item.id);
          await Promise.all([refreshQueue(), refreshVisits(item.tenant)]);
          return { mode: "online", id: String(item.payload.visit_id) };
        } catch (error) {
          const { status, message } = formatApiError(error);
          if (status && status >= 400 && status < 500 && status !== 408 && status !== 429) {
            await markQueueFailure(item, message);
            await Promise.all([refreshQueue(), refreshVisits(item.tenant)]);
            return { mode: "failed", id: item.id };
          }
          await refreshQueue();
          return { mode: "offline-queued", id: item.id };
        }
      }

      return { mode: "offline-queued", id: item.id };
    },
    [refreshQueue, refreshVisits],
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
