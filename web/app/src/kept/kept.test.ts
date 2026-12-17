import { beforeEach, describe, expect, it } from "vitest";
import { newGuestSale, readSalesWork, reviewGuestSale, salesKinds, type GuestSalesRecord } from "../areas/operations/guest/guestSalesRecord";
import { readWorkLink, workLink } from "./link";
import { readWorkInput } from "./open";
import { qrCode } from "./qr";
import { keepOpened, keepWork, keptWork, keptWorkOf } from "./store";
import { estimates } from "../areas/operations/guest/guestSalesRecord";
import { newerWork, workAt, workFile } from "./work";

function estimate(lines = 1, job = "Garage subpanel"): GuestSalesRecord {
  const blank = newGuestSale("estimate");
  return reviewGuestSale({ ...blank, draft: {
    ...blank.draft, seller: "Ray's Electric", customer: "Dana Whitfield", job,
    lines: Array.from({ length: lines }, (_, index) => ({
      description: `Run circuit ${index + 1} for the garage subpanel`, quantity: "2.5", unit: "hr", unitPrice: "95",
    })),
  } });
}

function revise(record: GuestSalesRecord, job: string) {
  return reviewGuestSale({ ...record, draft: { ...record.draft, job } });
}

beforeEach(async () => {
  await new Promise<void>(resolve => {
    const request = indexedDB.deleteDatabase("bomcad-kept");
    request.onsuccess = request.onerror = request.onblocked = () => resolve();
  });
});

describe("links that carry kept work", () => {
  it("round-trips an estimate and its revisions through the address alone", async () => {
    const record = revise(estimate(3), "Garage subpanel and outlets");
    const link = await workLink(estimates, record);
    expect(link).toMatch(/^https:\/\/bomcad\.com\/quoting-software\/#work=[A-Za-z0-9_-]+$/);
    expect(await readWorkLink(link, salesKinds)).toEqual(record);
    expect(await readWorkInput(link, salesKinds)).toEqual(record);
  });

  it("opens nothing from a link that was cut short or changed", async () => {
    const link = await workLink(estimates, estimate());
    expect(await readWorkLink(link.slice(0, -12), salesKinds)).toBeUndefined();
    expect(await readWorkLink(link.replace("quoting-software", "elsewhere") + "@", salesKinds)).toBeUndefined();
    expect(await readWorkLink("https://bomcad.com/quoting-software/#open=EST-20261216-00000000", salesKinds)).toBeUndefined();
  });
});

describe("one record per number", () => {
  it("keeps the copy with the later revision, or the later change at the same revision", () => {
    const first = estimate();
    const second = revise(first, "Garage subpanel and outlets");
    expect(newerWork(first, second)).toBe(second);
    expect(newerWork(second, first)).toBe(second);
    const elsewhere = revise(first, "Garage subpanel, rewired");
    const later = { ...elsewhere, updatedAt: new Date(Date.parse(second.updatedAt) + 1000).toISOString() };
    expect(newerWork(second, later)).toBe(later);
    expect(workAt(second, 1)).toEqual(first);
  });

  it("refuses a change made from a copy the device no longer holds", async () => {
    const record = estimate();
    expect(await keepWork(record)).toBe(true);
    const edited = { ...record, draft: { ...record.draft, notes: "Panel in the garage" } };
    expect(await keepWork(edited, record)).toBe(true);
    expect(await keepWork({ ...record, draft: { ...record.draft, notes: "Other tab" } }, record)).toBe(false);
    expect(await keptWork(record.id, salesKinds)).toEqual(edited);
    expect((await keptWorkOf(estimates)).map(kept => kept.id)).toEqual([record.id]);
  });

  it("brings back an older paper as the revision it shows, without losing the newer one", async () => {
    const first = estimate();
    const second = revise(first, "Garage subpanel and outlets");
    await keepWork(second);
    const opened = await keepOpened(workAt(second, 1), salesKinds);
    expect(opened.work).toEqual(second);
    expect(opened.shown).toBe(1);
  });
});

describe("kept files", () => {
  it("opens the record from a kept file and nothing from another file", async () => {
    const record = estimate();
    const file = new File([workFile(record)], record.id + ".bomcad.json", { type: "application/json" });
    expect(await readWorkInput(file, salesKinds)).toEqual(record);
    expect(await readWorkInput(new File(["{}"], "notes.json"), salesKinds)).toBeUndefined();
    expect(readSalesWork({ ...record, revisions: [{ ...record.revisions[0], revision: 3 }, record.revisions[0]] })).toBeUndefined();
  });
});

describe("QR codes", () => {
  it("draws the same modules as pdfmake's own encoder, for every mask", async () => {
    const encoder = "pdfmake/src/qrEnc.js";
    const { default: pdfmake } = await import(/* @vite-ignore */ encoder) as {
      default: { measure(node: object): { _canvas: { x: number; y: number; w: number }[] } };
    };
    for (const text of ["https://bomcad.com/", (await workLink(estimates, estimate(4))).slice(0, 700)]) {
      const size = qrCode(text)!.size;
      for (let mask = 0; mask < 8; mask++) {
        const ours = qrCode(text, mask)!;
        const theirs = pdfmake.measure({ qr: text, mode: "octet", eccLevel: "L", version: (size - 17) / 4, mask, fit: size })._canvas;
        const dark = new Set(theirs.slice(1).map(({ x, y }) => `${x},${y}`));
        expect(ours.dark.flatMap((row, y) => row.flatMap((on, x) => on ? [`${x},${y}`] : []))).toEqual([...dark].sort((a, b) => {
          const [ax, ay] = a.split(",").map(Number);
          const [bx, by] = b.split(",").map(Number);
          return ay - by || ax - bx;
        }));
      }
    }
  });
});
