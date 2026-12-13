import { afterEach, describe, expect, it, vi } from "vitest";
import {
  clearOfflineQueue,
  enqueueOfflineServiceVisit,
  flushOfflineQueue,
  listQueuedMutations,
} from "./queue";

describe("Offline IndexedDB PWA Queue (bomcad_offline_v1)", () => {
  afterEach(async () => {
    await clearOfflineQueue();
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
});
