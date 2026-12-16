import { afterEach, describe, expect, it, vi } from "vitest";
import { bomcadApi } from "../api/client";
import {
  OFFLINE_DB_NAME,
  OFFLINE_DB_VERSION,
  ROUTE_CACHE_DB_NAME,
  clearOfflineQueue,
  clearOfflineRouteCache,
  enqueueOfflineServiceVisit,
  flushOfflineQueue,
  listQueuedMutations,
  loadOfflineRouteCache,
  saveOfflineRouteCache,
} from "./queue";

describe("Offline IndexedDB PWA Queue (bomcad_offline_v1)", () => {
  afterEach(async () => {
    vi.restoreAllMocks();
    await clearOfflineQueue();
    await clearOfflineRouteCache();
  });

  it("queues offline field service visits with photo receipts and prevents duplicates idempotently", async () => {
    const first = await enqueueOfflineServiceVisit({
      tenant: "greenline-lawn",
      visitId: "VIS-20260515-OAK1",
      routeId: "RTE-001",
      propertyName: "Oakridge Business Park · Lot 1",
      visitDate: "2026-05-15",
      crewId: "CREW-2",
      durationMinutes: 50,
      mileage: "6.4",
      notes: "Back gate unlocked; trimmed retention pond perimeter",
      attachment: {
        filename: "gate-photo.jpg",
        mimeType: "image/jpeg",
        sizeBytes: 1280,
        contentBase64: "JVBERi0xLjQ=",
      },
    });

    // Idempotent retry with identical visitId replaces in place rather than duplicating.
    await enqueueOfflineServiceVisit({
      tenant: "greenline-lawn",
      visitId: first.id,
      routeId: "RTE-001",
      propertyName: "Oakridge Business Park · Lot 1",
      visitDate: "2026-05-15",
      notes: "Updated note before reconnect",
    });

    const queued = await listQueuedMutations("greenline-lawn");
    expect(queued).toHaveLength(1);
    expect(queued[0].id).toBe("VIS-20260515-OAK1");
    expect(queued[0].endpoint).toBe(
      "/tenants/greenline-lawn/books/op/books.service.visits.record",
    );
    expect(queued[0].payload.notes).toBe("Updated note before reconnect");
  });

  it("queues distinct crew notes and photos against the same booking without inventing miles or time", async () => {
    const entry = {
      tenant: "clear-river", routeId: "JOB-101", existingVisitId: "101",
      visitDate: "2026-12-08", propertyName: "Juniper Diner",
      status: "completed" as const, notes: "Crew finished by 6:40.",
    };
    const first = await enqueueOfflineServiceVisit(entry);
    const other = await enqueueOfflineServiceVisit({ ...entry, notes: "Rosa closed the side door." });
    expect(first.id).not.toBe(other.id);
    expect((await listQueuedMutations(entry.tenant))).toHaveLength(2);
    expect(first.payload).toMatchObject({ visit_id: "101", field_entry_id: first.id, notes: entry.notes });
    expect(first.payload.duration_minutes).toBeUndefined();
    expect(first.payload.mileage).toBeUndefined();
    expect(first.payload.crew_id).toBeUndefined();
  });

  it("flushes queued mutations in FIFO order when online and preserves failed items for retry", async () => {
    await enqueueOfflineServiceVisit({
      tenant: "greenline-lawn",
      visitId: "VIS-001",
      routeId: "RTE-001",
      propertyName: "Property A",
      visitDate: "2026-05-15",
    });
    await enqueueOfflineServiceVisit({
      tenant: "greenline-lawn",
      visitId: "VIS-002",
      routeId: "RTE-002",
      propertyName: "Property B",
      visitDate: "2026-05-15",
    });

    const delivered: string[] = [];
    const sender = vi.fn(async (item: { id: string }) => {
      if (item.id === "VIS-002") {
        throw new Error("503 Service Unavailable");
      }
      delivered.push(item.id);
    });

    const result = await flushOfflineQueue(sender, "greenline-lawn");
    expect(delivered).toEqual(["VIS-001"]);
    expect(result.flushed).toBe(1);
    expect(result.failed).toBe(1);
    expect(result.remaining).toBe(1);

    const remaining = await listQueuedMutations("greenline-lawn");
    expect(remaining).toHaveLength(1);
    expect(remaining[0].id).toBe("VIS-002");
    expect(remaining[0].status).toBe("failed");
    expect(remaining[0].attempts).toBe(1);
    expect(remaining[0].lastError).toContain("503");
  });

  it("isolates queued items per tenant, normalizes C7 VisitAddOnLine, and keeps bomcad_offline_v1 strictly at version 1", async () => {
    expect(OFFLINE_DB_NAME).toBe("bomcad_offline_v1");
    expect(OFFLINE_DB_VERSION).toBe(1);
    expect(ROUTE_CACHE_DB_NAME).toBe("bomcad_route_cache_v1");

    await enqueueOfflineServiceVisit({
      tenant: "greenline-lawn",
      visitId: "VIS-A1",
      routeId: "RTE-001",
      propertyName: "Overland Park HOA",
      visitDate: "2026-06-12",
      status: "skipped_rain",
      addOnLines: [{ description: "Leaf haul-off", amount: "25.00" }],
    });
    await enqueueOfflineServiceVisit({
      tenant: "callahan-farm",
      visitId: "VIS-B1",
      routeId: "RTE-900",
      propertyName: "South Quarter",
      visitDate: "2026-06-12",
    });

    const lawnItems = await listQueuedMutations("greenline-lawn");
    const farmItems = await listQueuedMutations("callahan-farm");
    expect(lawnItems).toHaveLength(1);
    expect(farmItems).toHaveLength(1);
    expect(lawnItems[0].tenantSlug).toBe("greenline-lawn");
    expect(lawnItems[0].payload.status).toBe("skipped_rain");
    expect(lawnItems[0].payload.add_on_lines).toEqual([
      { description: "Leaf haul-off", quantity: "1", unit_price: "25.00", taxable: false },
    ]);

    const sentIds: string[] = [];
    const flushA = await flushOfflineQueue(async (item) => {
      sentIds.push(item.id);
    }, "greenline-lawn");
    expect(flushA.flushed).toBe(1);
    expect(sentIds).toEqual(["VIS-A1"]);
    // Tenant B's queued visit must NOT be flushed or leaked by Tenant A's flush.
    expect(await listQueuedMutations("callahan-farm")).toHaveLength(1);
  });

  it("keeps private photos on the visit, separate from receipts and customer proof", async () => {
    const calls: Array<{ url: string; idempotencyKey: string | null; body: Record<string, unknown> }> = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const headers = init?.headers as Headers | undefined;
      calls.push({
        url: String(input),
        idempotencyKey: headers?.get("Idempotency-Key") ?? null,
        body: init?.body ? (JSON.parse(String(init.body)) as Record<string, unknown>) : {},
      });
      return new Response(JSON.stringify({ ok: true, data: {} }), {
        status: 200,
        headers: { "Content-Type": "application/json" },
      });
    });

    const defaultReceiptVisit = await enqueueOfflineServiceVisit({
      tenant: "greenline-lawn",
      visitId: "VIS-REC-1",
      routeId: "RTE-1",
      propertyName: "Lot 1",
      visitDate: "2026-06-12",
      attachment: {
        filename: "fuel.jpg",
        mimeType: "image/jpeg",
        sizeBytes: 120,
        contentBase64: "AAAA",
      },
    });
    await bomcadApi.deliverOfflineMutation(defaultReceiptVisit);

    const proofVisit = await enqueueOfflineServiceVisit({
      tenant: "greenline-lawn",
      visitId: "VIS-PRF-1",
      routeId: "RTE-2",
      propertyName: "Lot 2",
      visitDate: "2026-06-12",
      attachmentKind: "visit_proof",
      attachment: {
        filename: "gate-closed.jpg",
        mimeType: "image/jpeg",
        sizeBytes: 240,
        contentBase64: "BBBB",
      },
    });
    await bomcadApi.deliverOfflineMutation(proofVisit);
    const privateVisit = await enqueueOfflineServiceVisit({
      tenant: "greenline-lawn", existingVisitId: "101", routeId: "RTE-2", propertyName: "Lot 2",
      visitDate: "2026-06-12", attachmentKind: "private_photo", attachment: proofVisit.attachment,
    });
    await bomcadApi.deliverOfflineMutation(privateVisit);

    expect(calls.map((c) => new URL(c.url).pathname)).toEqual([
      "/api/tenants/greenline-lawn/books/op/books.service.visits.record",
      "/api/tenants/greenline-lawn/books/op/books.receipts.ingest",
      "/api/tenants/greenline-lawn/books/op/books.service.visits.record",
      "/api/tenants/greenline-lawn/books/op/books.service.visits.attach_photo",
      "/api/tenants/greenline-lawn/books/op/books.service.visits.record",
      "/api/tenants/greenline-lawn/books/op/books.service.visits.attach_photo",
    ]);
    expect(calls[1].idempotencyKey).toBe("VIS-REC-1-receipt");
    expect(calls[3].body).toEqual({
      visit_id: "VIS-PRF-1",
      kind: "after",
      filename: "gate-closed.jpg",
      mime_type: "image/jpeg",
      content_base64: "BBBB",
    });
    expect(calls[5].body).toMatchObject({ visit_id: "101", kind: "private" });
  });

  it("persists and loads tenant-scoped offline routes in separate bomcad_route_cache_v1 IDB", async () => {
    await saveOfflineRouteCache(
      "greenline-lawn",
      [{ route_id: "RTE-KS-01", name: "Overland Park Friday" }],
      [{ customer_id: "CUST-1", gate_code: "4812#", dog_warning: true }],
    );

    const loaded = await loadOfflineRouteCache("greenline-lawn");
    expect(loaded).not.toBeNull();
    expect(loaded?.routes).toHaveLength(1);
    expect(loaded?.customers[0]?.gate_code).toBe("4812#");
    expect(await loadOfflineRouteCache("other-tenant")).toBeNull();
  });
});
