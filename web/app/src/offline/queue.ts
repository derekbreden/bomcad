/**
 * Bomcad Offline IndexedDB PWA Queue (`bomcad_offline_v1`) + Route Cache (`bomcad_route_cache_v1`)
 *
 * CRITICAL INVARIANT:
 * `OFFLINE_DB_NAME = "bomcad_offline_v1"` MUST remain strictly at version `1` so existing
 * IndexedDB assertions (`e2e/offline-pwa.spec.ts`) and persisted PWA clients open cleanly
 * without version mismatch errors. Offline route caching lives in a separate database
 * (`bomcad_route_cache_v1`).
 */

import type { VisitAddOnLine, VisitStatus } from "../types/domain";

export const OFFLINE_DB_NAME = "bomcad_offline_v1";
export const OFFLINE_DB_VERSION = 1;
export const OFFLINE_STORE_NAME = "mutation_queue";

export const ROUTE_CACHE_DB_NAME = "bomcad_route_cache_v1";
export const ROUTE_CACHE_DB_VERSION = 1;
export const ROUTE_CACHE_STORE_NAME = "route_snapshots";

export type OfflineMutationStatus = "queued" | "syncing" | "failed";
export type OfflineAttachmentKind = "receipt" | "visit_proof";

export interface OfflinePhotoAttachment {
  filename: string;
  mimeType: string;
  sizeBytes: number;
  contentBase64: string;
  /** Default `"receipt"` (`books.receipts.ingest`); `"visit_proof"` routes to `books.service.visits.attach_photo` (C7). */
  kind?: OfflineAttachmentKind;
}

export interface OfflineQueuedMutation {
  /** Deterministic idempotency key (e.g. `VIS-OFFLINE-...`) */
  id: string;
  tenant: string;
  /** Explicit alias stored alongside `tenant` for strict tenant-scoped filtering. */
  tenantSlug?: string;
  /** Target books op, default `books.service.visits.record` */
  op: string;
  /** Target HTTP endpoint path under `/api` */
  endpoint: string;
  label: string;
  payload: Record<string, unknown>;
  attachment?: OfflinePhotoAttachment;
  /** Explicit attachment delivery kind (`"receipt"` default -> `books.receipts.ingest`; `"visit_proof"` -> `books.service.visits.attach_photo`). */
  attachmentKind?: OfflineAttachmentKind;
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

export type VisitAddOnInput =
  | VisitAddOnLine
  | {
      description: string;
      amount: string;
      quantity?: string;
      taxable?: boolean;
    };

export interface OfflineRouteCacheSnapshot {
  tenant: string;
  cachedAt: string;
  routes: Array<Record<string, unknown>>;
  customers: Array<Record<string, unknown>>;
}

function normalizeVisitAddOnLine(line: VisitAddOnInput): VisitAddOnLine {
  const unitPrice = "unit_price" in line ? line.unit_price : line.amount;
  return {
    description: line.description,
    quantity: line.quantity && line.quantity.trim().length > 0 ? line.quantity : "1",
    unit_price: unitPrice,
    taxable: line.taxable ?? false,
  };
}

function openOfflineDb(): Promise<IDBDatabase> {
  return new Promise((resolve, reject) => {
    if (typeof indexedDB === "undefined") {
      reject(new Error("This browser can't keep changes while offline."));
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
    req.onerror = () => reject(req.error ?? new Error("This browser couldn't open its offline storage."));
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
    req.onerror = () => reject(req.error ?? new Error("This browser couldn't save the change offline."));
    tx.oncomplete = () => db.close();
    tx.onerror = () => {
      db.close();
      reject(tx.error ?? new Error("This browser couldn't save the change offline."));
    };
  });
}

export async function listQueuedMutations(tenant?: string): Promise<OfflineQueuedMutation[]> {
  const all = await runTx<OfflineQueuedMutation[]>("readonly", (store) => store.getAll());
  const filtered = tenant
    ? all.filter((item) => (item.tenantSlug ?? item.tenant) === tenant)
    : all;
  return filtered.sort((a, b) => a.createdAt.localeCompare(b.createdAt));
}

export async function enqueueOfflineMutation(
  input: Omit<OfflineQueuedMutation, "status" | "attempts" | "createdAt"> & {
    createdAt?: string;
  },
): Promise<OfflineQueuedMutation> {
  const tenantSlug = input.tenantSlug ?? input.tenant;
  const attachmentKind = input.attachmentKind ?? input.attachment?.kind ?? "receipt";
  const record: OfflineQueuedMutation = {
    ...input,
    tenant: tenantSlug,
    tenantSlug,
    attachmentKind: input.attachment ? attachmentKind : input.attachmentKind,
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
  existingVisitId?: string;
  routeId: string;
  propertyName: string;
  visitDate: string;
  status?: VisitStatus | "scheduled";
  addOnLines?: VisitAddOnInput[];
  crewId?: string;
  durationMinutes?: number;
  mileage?: string;
  notes?: string;
  attachment?: OfflinePhotoAttachment;
  attachmentKind?: OfflineAttachmentKind;
}): Promise<OfflineQueuedMutation> {
  const entryId = args.visitId?.trim() ||
    `VIS-${args.visitDate.replace(/-/g, "")}-${globalThis.crypto?.randomUUID?.() ?? Math.random().toString(36).slice(2)}`;
  const booked = args.existingVisitId?.trim();

  const resolvedAttachmentKind: OfflineAttachmentKind =
    args.attachmentKind ?? args.attachment?.kind ?? "receipt";

  const normalizedAddOns: VisitAddOnLine[] = (args.addOnLines ?? []).map(normalizeVisitAddOnLine);

  return enqueueOfflineMutation({
    id: entryId,
    tenant: args.tenant,
    tenantSlug: args.tenant,
    op: "books.service.visits.record",
    endpoint: `/tenants/${encodeURIComponent(args.tenant)}/books/op/books.service.visits.record`,
    label: `${args.propertyName} · ${args.visitDate}`,
    payload: {
      visit_id: booked || entryId,
      field_entry_id: booked ? entryId : undefined,
      route_id: args.routeId,
      visit_date: args.visitDate,
      status: args.status ?? "completed",
      crew_id: args.crewId || undefined,
      duration_minutes: args.durationMinutes,
      mileage: args.mileage,
      notes: args.notes ?? "",
      add_on_lines: normalizedAddOns,
      idempotency_key: entryId,
    },
    attachment: args.attachment
      ? {
          ...args.attachment,
          kind: resolvedAttachmentKind,
        }
      : undefined,
    attachmentKind: args.attachment ? resolvedAttachmentKind : undefined,
  });
}

export async function markQueueFailure(item: OfflineQueuedMutation, message: string) {
  await runTx("readwrite", store => store.put({
    ...item, status: "failed", attempts: item.attempts + 1,
    lastAttemptAt: new Date().toISOString(), lastError: message,
  }));
}

export async function removeQueuedMutation(id: string): Promise<void> {
  await runTx("readwrite", (store) => store.delete(id));
}

export async function clearOfflineQueue(): Promise<void> {
  await runTx("readwrite", (store) => store.clear());
}

/**
 * Flushes queued mutations sequentially and idempotently in FIFO order (scoped to `tenant` when provided).
 * If an item includes a photo attachment, `send` delivers the visit AND either ingests a receipt
 * (`books.receipts.ingest`, default) or attaches visit proof (`books.service.visits.attach_photo`).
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

// ============================================================================
// Separate Route Cache IDB (`bomcad_route_cache_v1` — leaves `bomcad_offline_v1` v1 untouched)
// ============================================================================

function openRouteCacheDb(): Promise<IDBDatabase> {
  return new Promise((resolve, reject) => {
    if (typeof indexedDB === "undefined") {
      reject(new Error("This browser can't keep changes while offline."));
      return;
    }
    const req = indexedDB.open(ROUTE_CACHE_DB_NAME, ROUTE_CACHE_DB_VERSION);
    req.onupgradeneeded = () => {
      const db = req.result;
      if (!db.objectStoreNames.contains(ROUTE_CACHE_STORE_NAME)) {
        db.createObjectStore(ROUTE_CACHE_STORE_NAME, { keyPath: "tenant" });
      }
    };
    req.onsuccess = () => resolve(req.result);
    req.onerror = () => reject(req.error ?? new Error("This browser couldn't open its offline storage."));
  });
}

async function runRouteCacheTx<T>(
  mode: IDBTransactionMode,
  fn: (store: IDBObjectStore) => IDBRequest<T>,
): Promise<T> {
  const db = await openRouteCacheDb();
  return new Promise<T>((resolve, reject) => {
    const tx = db.transaction(ROUTE_CACHE_STORE_NAME, mode);
    const store = tx.objectStore(ROUTE_CACHE_STORE_NAME);
    const req = fn(store);
    req.onsuccess = () => resolve(req.result);
    req.onerror = () => reject(req.error ?? new Error("This browser couldn't keep this page for offline use."));
    tx.oncomplete = () => db.close();
    tx.onerror = () => {
      db.close();
      reject(tx.error ?? new Error("This browser couldn't keep this page for offline use."));
    };
  });
}

export async function saveOfflineRouteCache(
  tenant: string,
  routes: Array<Record<string, unknown>>,
  customers: Array<Record<string, unknown>> = [],
): Promise<OfflineRouteCacheSnapshot> {
  const entry: OfflineRouteCacheSnapshot = {
    tenant,
    cachedAt: new Date().toISOString(),
    routes,
    customers,
  };
  await runRouteCacheTx("readwrite", (store) => store.put(entry));
  return entry;
}

export async function loadOfflineRouteCache(
  tenant: string,
): Promise<OfflineRouteCacheSnapshot | null> {
  try {
    const found = await runRouteCacheTx<OfflineRouteCacheSnapshot | undefined>(
      "readonly",
      (store) => store.get(tenant),
    );
    return found ?? null;
  } catch {
    return null;
  }
}

export async function clearOfflineRouteCache(tenant?: string): Promise<void> {
  if (tenant) {
    await runRouteCacheTx("readwrite", (store) => store.delete(tenant));
  } else {
    await runRouteCacheTx("readwrite", (store) => store.clear());
  }
}
