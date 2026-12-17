import { beforeAll, expect, it } from "vitest";
import { serviceSalePdf } from "../areas/operations/guest/guestSalesCopy";
import { newGuestSale, reviewGuestSale, salesKinds, type GuestSalesRecord } from "../areas/operations/guest/guestSalesRecord";
import { readWorkInput } from "./open";
import { workAt } from "./work";

beforeAll(async () => {
  const worker = "pdfjs-dist/legacy/build/pdf.worker.mjs";
  Object.assign(globalThis, { pdfjsWorker: await import(/* @vite-ignore */ worker) });
});

function estimate(): GuestSalesRecord {
  const blank = newGuestSale("estimate");
  const first = reviewGuestSale({ ...blank, draft: {
    ...blank.draft, seller: "Ray's Electric", customer: "Dana Whitfield", job: "Garage subpanel", tax: "48.20",
    lines: [
      { description: "Install 60 A subpanel", quantity: "1", unit: "ea", unitPrice: "640" },
      { description: "Run feeder from the main panel", quantity: "6", unit: "hr", unitPrice: "92.50" },
    ],
  } });
  return reviewGuestSale({ ...first, draft: { ...first.draft, notes: "Includes the permit and inspection." } });
}

async function pdfFile(record: GuestSalesRecord, revision: number) {
  const { blob, filename } = await serviceSalePdf(record, record.revisions[revision - 1]);
  return { bytes: new Uint8Array(await new File([blob], filename).arrayBuffer()), filename };
}

it("opens the estimate, its number and its revisions from the PDF the tool made", async () => {
  const record = estimate();
  const { bytes, filename } = await pdfFile(record, 2);
  expect(filename).toBe(`Dana Whitfield - Garage subpanel - ${record.id} - Rev 2.pdf`);
  expect(new TextDecoder().decode(bytes.subarray(0, 5))).toBe("%PDF-");
  expect(await readWorkInput(new File([bytes], filename, { type: "application/pdf" }), salesKinds)).toEqual(record);

  const earlier = await pdfFile(record, 1);
  expect(await readWorkInput(new File([earlier.bytes], earlier.filename), salesKinds)).toEqual(workAt(record, 1));
}, 30_000);

it("opens it from the link on the page when something saved the PDF again without its attachment", async () => {
  const record = estimate();
  const { bytes, filename } = await pdfFile(record, 2);
  const text = new TextDecoder("latin1").decode(bytes);
  expect(text).toContain("/EmbeddedFiles");
  const stripped = Uint8Array.from(text.replace("/EmbeddedFiles", "/EmbeddedFilez").replace(/\/AF \[/g, "/AZ ["), character => character.charCodeAt(0));
  expect(await readWorkInput(new File([stripped], filename), salesKinds)).toEqual(record);
}, 30_000);
