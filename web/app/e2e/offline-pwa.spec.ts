import { expect, test } from "@playwright/test";

test.describe("Offline IndexedDB PWA — Field Service Visit Queue, Reload Persistence & Auto-Flush", () => {
  test("queues field service visit + photo receipt offline in IndexedDB, persists across reload, and auto-flushes via HTTP POST on reconnect", async ({
    page,
    context,
  }) => {
    const visitPosts: Array<{
      url: string;
      idempotencyKey: string | null;
      body: Record<string, unknown>;
    }> = [];
    const receiptPosts: Array<{
      url: string;
      idempotencyKey: string | null;
      body: Record<string, unknown>;
    }> = [];

    await page.route("**/api/tenants/*/books/op/books.service.visits.record", async (route) => {
      const req = route.request();
      visitPosts.push({
        url: req.url(),
        idempotencyKey: req.headers()["idempotency-key"] ?? null,
        body: req.postDataJSON() as Record<string, unknown>,
      });
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          ok: true,
          data: { status: "recorded", id: (req.postDataJSON() as Record<string, unknown>).visit_id },
        }),
      });
    });

    await page.route("**/api/tenants/*/books/op/books.receipts.ingest", async (route) => {
      const req = route.request();
      receiptPosts.push({
        url: req.url(),
        idempotencyKey: req.headers()["idempotency-key"] ?? null,
        body: req.postDataJSON() as Record<string, unknown>,
      });
      await route.fulfill({
        status: 200,
        contentType: "application/json",
        body: JSON.stringify({
          ok: true,
          data: { status: "ingested" },
        }),
      });
    });

    await page.goto("/");

    // Wait for Service Worker registration and warm the app shell cache once online
    // so an offline reload boots the built Vite bundle from SW cache cleanly.
    await page.evaluate(async () => {
      if ("serviceWorker" in navigator) {
        await navigator.serviceWorker.ready;
      }
    });
    await page.reload();
    await expect(page.getByRole("navigation", { name: "Books destinations" })).toBeVisible();

    // Field visits belong to the local service company
    await page.getByLabel("Company scope selector").selectOption("greenline-lawn");

    // Navigate to Books -> Money In -> Offline Field Visits logger
    await page
      .getByRole("navigation", { name: "Books destinations" })
      .getByRole("button", { name: /Money In/i })
      .click();
    await page.getByRole("button", { name: /Offline Field Visits/i }).click();
    await expect(
      page.getByText(/Log Field Service Visit \(Offline PWA Ready\)/i),
    ).toBeVisible();

    // Go offline in real browser context
    await context.setOffline(true);
    await page.evaluate(() => {
      window.dispatchEvent(new Event("offline"));
    });

    const offlineBadge = page.getByTestId("offline-status-badge");
    await expect(offlineBadge).toHaveText("Offline · 0 queued");

    // Fill field visit notes and attach binary JPEG photo receipt
    await page
      .getByLabel(/Property Notes & Add-On Details/i)
      .fill("Offline crew visit: mowed North retention basin and verified gate latch");

    const jpegBytes = new Uint8Array([0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, 0x4a, 0x46, 0x49, 0x46]);
    const photoInput = page.locator('form input[type="file"]');
    await photoInput.setInputFiles({
      name: "gate-latch-photo.jpg",
      mimeType: "image/jpeg",
      buffer: Buffer.from(jpegBytes),
    });
    await expect(page.getByText("Photo: gate-latch-photo.jpg").first()).toBeVisible();

    // Submit offline field visit into real IndexedDB (bomcad_offline_v1)
    await page.getByRole("button", { name: /Queue Visit Offline/i }).click();

    // Verify header displays exact "Offline · 1 queued" badge and zero network calls fired
    await expect(offlineBadge).toHaveText("Offline · 1 queued");
    expect(visitPosts).toHaveLength(0);
    expect(receiptPosts).toHaveLength(0);

    // Verify real IndexedDB (`bomcad_offline_v1`) durability directly
    const idbBeforeReload = await page.evaluate(async () => {
      return new Promise<Array<Record<string, unknown>>>((resolve, reject) => {
        const req = indexedDB.open("bomcad_offline_v1", 1);
        req.onsuccess = () => {
          const db = req.result;
          const tx = db.transaction("mutation_queue", "readonly");
          const getAll = tx.objectStore("mutation_queue").getAll();
          getAll.onsuccess = () => {
            db.close();
            resolve(getAll.result as Array<Record<string, unknown>>);
          };
          getAll.onerror = () => reject(getAll.error);
        };
        req.onerror = () => reject(req.error);
      });
    });
    expect(idbBeforeReload).toHaveLength(1);
    expect(idbBeforeReload[0].op).toBe("books.service.visits.record");
    expect((idbBeforeReload[0].attachment as Record<string, unknown>).filename).toBe(
      "gate-latch-photo.jpg",
    );

    // Reload WHILE STILL OFFLINE and verify IndexedDB persistence across remount
    await page.reload();
    await expect(page.getByTestId("offline-status-badge")).toHaveText("Offline · 1 queued");

    // Reconnect browser context online and verify automatic HTTP POST flush
    await context.setOffline(false);
    await page.evaluate(() => {
      window.dispatchEvent(new Event("online"));
    });

    // Offline queue badge clears to 0 (disappears, replaced by Online status badge)
    await expect(page.getByTestId("offline-status-badge")).toHaveCount(0);

    // Verify exact HTTP POSTs flushed cleanly (visit + binary photo receipt)
    await expect.poll(() => visitPosts.length).toBe(1);
    await expect.poll(() => receiptPosts.length).toBe(1);

    expect(visitPosts[0].url).toContain("/api/tenants/");
    expect(visitPosts[0].url).toContain("/books/op/books.service.visits.record");
    expect(visitPosts[0].idempotencyKey).toMatch(/^VIS-/);
    expect(visitPosts[0].body.notes).toBe(
      "Offline crew visit: mowed North retention basin and verified gate latch",
    );

    expect(receiptPosts[0].url).toContain("/books/op/books.receipts.ingest");
    expect(receiptPosts[0].idempotencyKey).toBe(`${visitPosts[0].idempotencyKey}-receipt`);
    expect(receiptPosts[0].body.filename).toBe("gate-latch-photo.jpg");
    expect(receiptPosts[0].body.mime_type).toBe("image/jpeg");
    expect(receiptPosts[0].body.content_base64).toBe(Buffer.from(jpegBytes).toString("base64"));

    // Verify IndexedDB queue is completely empty after flush
    const idbAfterFlush = await page.evaluate(async () => {
      return new Promise<Array<Record<string, unknown>>>((resolve, reject) => {
        const req = indexedDB.open("bomcad_offline_v1", 1);
        req.onsuccess = () => {
          const db = req.result;
          const tx = db.transaction("mutation_queue", "readonly");
          const getAll = tx.objectStore("mutation_queue").getAll();
          getAll.onsuccess = () => {
            db.close();
            resolve(getAll.result as Array<Record<string, unknown>>);
          };
          getAll.onerror = () => reject(getAll.error);
        };
        req.onerror = () => reject(req.error);
      });
    });
    expect(idbAfterFlush).toHaveLength(0);
  });
});
