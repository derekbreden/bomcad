import { expect, test } from "@playwright/test";

test.describe("Priya Gizmo — 3D Parts Stage, Dual Units, Materials & BOM, Landed-Cost POs & Binary Receipt", () => {
  test("interacts with 3D solid, verifies inspector name/coordinates/dual mm-in toggle, BOM, and binary receipt upload", async ({
    page,
  }) => {
    await page.goto("/");

    // Switch Level 1 to Engineering (lands on Parts & 3D)
    await page.getByRole("tab", { name: "Engineering" }).click();
    await expect(page.getByRole("heading", { name: /Parts & 3D Studio Stage/i })).toBeVisible();

    // Verify interactive 3D viewport renders cleanly with solids
    const viewport = page.locator('svg[aria-label="Interactive 3D solid viewport"]');
    await expect(viewport).toBeVisible();
    const shaftSolid = page.getByTestId("stage-solid-PRT-SHF-405");
    await expect(shaftSolid).toBeVisible();

    // Click solid -> verify Right-Side Properties Inspector shows exact solid name, coordinates & dual units
    await shaftSolid.click();
    const inspector = page.getByTestId("properties-inspector");
    await expect(page.getByTestId("inspector-record-id")).toHaveText("PRT-SHF-405");
    await expect(inspector).toContainText("Drive Spindle Shaft (Rev D)");
    await expect(inspector).toContainText("Coordinates (X, Y, Z)");
    await expect(inspector).toContainText("8.5000 in (215.90 mm)");
    await expect(inspector).toContainText("-3.6220 in (-92.00 mm)");

    // Toggle units to mm cleanly
    const unitGroup = page.getByRole("group", { name: "Engineering units" });
    await unitGroup.getByRole("button", { name: "mm", exact: true }).click();
    await expect(inspector).toContainText("215.90 mm");
    await expect(inspector).toContainText("-92.00 mm, 0.00 mm, 6.00 mm");
    await expect(inspector).not.toContainText("8.5000 in");

    // Toggle units to in cleanly
    await unitGroup.getByRole("button", { name: "in", exact: true }).click();
    await expect(inspector).toContainText("8.5000 in");
    await expect(inspector).toContainText("-3.6220 in, 0.0000 in, 0.2362 in");
    await expect(inspector).not.toContainText("215.90 mm");

    // Toggle back to dual in + mm
    await unitGroup.getByRole("button", { name: "in + mm", exact: true }).click();
    await expect(inspector).toContainText("8.5000 in (215.90 mm)");

    // Navigate to Engineering -> Materials & BOM
    const engNav = page.getByRole("navigation", { name: "Engineering destinations" });
    await engNav.getByRole("button", { name: /Materials & BOM/i }).click();
    await expect(page.getByRole("heading", { name: /Materials & Bill of Materials/i })).toBeVisible();
    await expect(page.getByText("Exploded BOM · Build 15 Units")).toBeVisible();
    await page.getByLabel("Build Qty:").fill("25");
    await expect(page.getByText("Exploded BOM · Build 25 Units")).toBeVisible();

    // Navigate to Books -> Money Out -> verify binary file input & landed-cost POs
    await page.getByRole("tab", { name: "Books" }).click();
    const booksNav = page.getByRole("navigation", { name: "Books destinations" });
    await booksNav.getByRole("button", { name: /Money Out/i }).click();
    await expect(page.getByRole("heading", { name: /Money Out/i })).toBeVisible();

    // Binary file input exists and encodes arbitrary binary PDF bytes via ArrayBuffer->base64 (NOT raw .text())
    const binaryUploadInput = page
      .getByTestId("binary-receipt-upload")
      .locator('input[type="file"]');
    await expect(binaryUploadInput).toHaveAttribute("accept", "application/pdf,image/*");

    // Raw PDF header + non-UTF-8 binary bytes (%PDF-1.4\n\xff\x00\xfe -> base64: JVBERi0xLjQK/wD+)
    const rawBinaryPdf = new Uint8Array([
      0x25, 0x50, 0x44, 0x46, 0x2d, 0x31, 0x2e, 0x34, 0x0a, 0xff, 0x00, 0xfe,
    ]);
    await binaryUploadInput.setInputFiles({
      name: "supplier-invoice.pdf",
      mimeType: "application/pdf",
      buffer: Buffer.from(rawBinaryPdf),
    });

    await expect(page.getByText("1 binary receipt(s) ingested via ArrayBuffer → Base64")).toBeVisible();
    await expect(page.getByText("JVBERi0xLjQK/wD+")).toBeVisible();

    // Switch to POs & Landed Cost subtab and capitalize freight + duty onto PO-4418
    await page.getByRole("button", { name: /POs & Landed Cost/i }).click();
    await expect(page.getByText("Purchase Order Landed Cost Capitalization")).toBeVisible();
    await expect(page.getByLabel("Purchase Order")).toHaveValue("PO-4418");
    await page.getByRole("button", { name: /Capitalize onto Inventory Layers/i }).click();
    await expect(page.getByText(/Capitalized \$525\.00 landed cost onto PO-4418/)).toBeVisible();
  });
});
