/**
 * Bomcad Offline IndexedDB PWA Queue (`bomcad_offline_v1`)
 *
 * Allows field crews to log service visits, property notes, and binary photo receipts
 * cleanly when `navigator.onLine === false`, persisting durably in IndexedDB and flushing
 * idempotently to `/api/v2/tenants/{tenant}/books/op/{op}` when connectivity returns.
 */

export const OFFLINE_DB_NAME = "bomcad_offline_v1";
export const OFFLINE_DB_VERSION = 1;
export const OFFLINE_STORE_NAME = "mutation_queue";

export type OfflineMutationStatus = "queued" | "syncing" | "failed";

export interface OfflinePhotoAttachment {
  filename: string;
  mimeType: string;
  sizeBytes: number;
  contentBase64: string;
}

export interface OfflineQueuedMutation {
  /** Deterministic idempotency key (e.g. `VIS-OFFLINE-...`) */
  id: string;
  tenant: string;
  /** Target books op, default `books.service.visits.record` */
  op: string;
  /** Target HTTP endpoint path under `/api/v2` */
  endpoint: string;
  label: string;
  payload: Record<string, unknown>;
  attachment?: OfflinePhotoAttachment;
  status: OfflineMutationStatus;
  attempts: number;
  createdAt: string;
  lastAttemptAt?: string;
  lastError?: string;
}

export interface FlushResult {
  flushed: number;
  failed: number;
  remaining: number;
  errors: Array<{ id: string; message: string }>;
}

export type MutationSender = (item: OfflineQueuedMutation) => Promise<void>;

function openOfflineDb(): Promise<IDBDatabase> {
  return new Promise((resolve, reject) => {
    if (typeof indexedDB === "undefined") {
      reject(new Error("IndexedDB is unavailable in this browser context"));
      return;
    }
    const req = indexedDB.open(OFFLINE_DB_NAME, OFFLINE_DB_VERSION);
    req.onupgradeneeded = () => {
      const db = req.result;
      if (!db.objectStoreNames.contains(OFFLINE_STORE_NAME)) {
        const store = db.createObjectStore(OFFLINE_STORE_NAME, { keyPath: "id" });
        store.createIndex("by_created", "createdAt", { unique: false });
        store.createIndex("by_tenant", "tenant", { unique: false });
      }
    };
    req.onsuccess = () => resolve(req.result);
    req.onerror = () => reject(req.error ?? new Error("Failed opening IndexedDB"));
  });
}

async function runTx<T>(
  mode: IDBTransactionMode,
  fn: (store: IDBObjectStore) => IDBRequest<T>,
): Promise<T> {
  const db = await openOfflineDb();
  return new Promise<T>((resolve, reject) => {
    const tx = db.transaction(OFFLINE_STORE_NAME, mode);
    const store = tx.objectStore(OFFLINE_STORE_NAME);
    const req = fn(store);
    req.onsuccess = () => resolve(req.result);
    req.onerror = () => reject(req.error ?? new Error("IndexedDB transaction failed"));
    tx.oncomplete = () => db.close();
    tx.onerror = () => {
      db.close();
      reject(tx.error ?? new Error("IndexedDB transaction error"));
    };
  });
}

export async function listQueuedMutations(tenant?: string): Promise<OfflineQueuedMutation[]> {
  const all = await runTx<OfflineQueuedMutation[]>("readonly", (store) => store.getAll());
  const filtered = tenant ? all.filter((item) => item.tenant === tenant) : all;
  return filtered.sort((a, b) => a.createdAt.localeCompare(b.createdAt));
}

export async function enqueueOfflineMutation(
  input: Omit<OfflineQueuedMutation, "status" | "attempts" | "createdAt"> & {
    createdAt?: string;
  },
): Promise<OfflineQueuedMutation> {
  const record: OfflineQueuedMutation = {
    ...input,
    status: "queued",
    attempts: 0,
    createdAt: input.createdAt ?? new Date().toISOString(),
  };
  // Put by deterministic id ensures idempotent re-saves never duplicate rows.
  await runTx("readwrite", (store) => store.put(record));
  return record;
}

export async function enqueueOfflineServiceVisit(args: {
  tenant: string;
  visitId?: string;
  routeId: string;
  propertyName: string;
  visitDate: string;
  crewId?: string;
  durationMinutes?: number;
  mileage?: string;
  notes?: string;
  attachment?: OfflinePhotoAttachment;
}): Promise<OfflineQueuedMutation> {
  const visitId =
    args.visitId?.trim() ||
    `VIS-${args.visitDate.replace(/-/g, "")}-${Math.random().toString(36).slice(2, 7).toUpperCase()}`;

  return enqueueOfflineMutation({
    id: visitId,
    tenant: args.tenant,
    op: "books.service.visits.record",
    endpoint: `/tenants/${encodeURIComponent(args.tenant)}/books/op/books.service.visits.record`,
    label: `Service visit · ${args.propertyName} (${args.routeId})`,
    payload: {
      visit_id: visitId,
      route_id: args.routeId,
      visit_date: args.visitDate,
      status: "completed",
      crew_id: args.crewId || "CREW-1",
      duration_minutes: args.durationMinutes ?? 45,
      mileage: args.mileage ?? "4.2",
      notes: args.notes ?? "",
      add_on_lines: [],
      idempotency_key: visitId,
    },
    attachment: args.attachment,
  });
}

export async function removeQueuedMutation(id: string): Promise<void> {
  await runTx("readwrite", (store) => store.delete(id));
}

export async function clearOfflineQueue(): Promise<void> {
  await runTx("readwrite", (store) => store.clear());
}

/**
 * Flushes queued mutations sequentially and idempotently in FIFO order.
 * If an item includes a binary photo receipt attachment, the caller's `send` handler
 * delivers the visit AND (optionally) ingests the binary photo receipt via `books.receipts.ingest`.
 */
export async function flushOfflineQueue(
  send: MutationSender,
  tenant?: string,
): Promise<FlushResult> {
  const items = await listQueuedMutations(tenant);
  let flushed = 0;
  let failed = 0;
  const errors: Array<{ id: string; message: string }> = [];

  for (const item of items) {
    const syncing: OfflineQueuedMutation = {
      ...item,
      status: "syncing",
      attempts: item.attempts + 1,
      lastAttemptAt: new Date().toISOString(),
    };
    await runTx("readwrite", (store) => store.put(syncing));

    try {
      await send(syncing);
      await removeQueuedMutation(item.id);
      flushed += 1;
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      failed += 1;
      errors.push({ id: item.id, message });
      const failedRecord: OfflineQueuedMutation = {
        ...syncing,
        status: "failed",
        lastError: message,
      };
      await runTx("readwrite", (store) => store.put(failedRecord));
    }
  }

  const remaining = (await listQueuedMutations(tenant)).length;
  return { flushed, failed, remaining, errors };
}
