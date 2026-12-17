import { beforeAll, expect, it } from "vitest";
import { salesPapersPdf, serviceSalePdf } from "../areas/operations/guest/guestSalesCopy";
import { newGuestSale, reviewGuestSale, salesKinds, type GuestSalesRecord } from "../areas/operations/guest/guestSalesRecord";
import { readWorkLink } from "./link";
import { readWorkChoices, readWorkInput } from "./open";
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

function withoutAttachments(bytes: Uint8Array, filename: string) {
  const text = new TextDecoder("latin1").decode(bytes);
  expect(text).toContain("/EmbeddedFiles");
  const stripped = Uint8Array.from(text.replace("/EmbeddedFiles", "/EmbeddedFilez").replace(/\/AF \[/g, "/AZ ["), character => character.charCodeAt(0));
  return new File([stripped], filename);
}

it("opens it from the link on the page when something saved the PDF again without its attachment", async () => {
  const record = estimate();
  const { bytes, filename } = await pdfFile(record, 2);
  expect(await readWorkInput(withoutAttachments(bytes, filename), salesKinds)).toEqual(record);
}, 30_000);

it("prints each estimate's own code and link on its own pages in one PDF of several, and carries them all", async () => {
  const customer = (name: string, lines: number) => {
    const blank = newGuestSale("estimate");
    return reviewGuestSale({ ...blank, draft: { ...blank.draft, seller: "Ray's Electric", customer: name, job: "Spring check",
      lines: Array.from({ length: lines }, (_, line) => ({ description: `Circuit ${line + 1}`, quantity: "1", unit: "ea", unitPrice: "40" })) } });
  };
  const records = [customer("Dana Whitlock", 1), customer("Maria Russo", 40), customer("Tom Okafor", 2)];
  const { blob, copies } = await salesPapersPdf(records);
  expect(copies.map(copy => copy.customer)).toEqual(["Dana Whitlock", "Maria Russo", "Tom Okafor"]);
  const pdfjs = await import("pdfjs-dist/legacy/build/pdf.mjs");
  const packet = new File([blob], "estimates.pdf");
  const bytes = new Uint8Array(await packet.arrayBuffer());
  expect(await readWorkInput(packet, salesKinds)).toBeUndefined();
  const choices = await readWorkChoices(packet, salesKinds);
  expect(choices).toHaveLength(3);
  expect(choices).toEqual(expect.arrayContaining(records));
  expect(await readWorkChoices(withoutAttachments(bytes, packet.name), salesKinds)).toEqual(records);
  const pdf = await pdfjs.getDocument({ data: bytes }).promise;
  const opened: string[] = [];
  for (let number = 1; number <= pdf.numPages; number++) {
    const links = (await (await pdf.getPage(number)).getAnnotations() as { url?: string }[]).flatMap(note => note.url ? [note.url] : []);
    opened.push((await readWorkLink(links[0], salesKinds))!.draft.customer);
  }
  expect(opened.length).toBeGreaterThan(3);
  expect(opened).toEqual(["Dana Whitlock", ...Array(opened.length - 2).fill("Maria Russo"), "Tom Okafor"]);
  expect([...await pdf.getAttachments() ?? []]).toHaveLength(3);
}, 60_000);
