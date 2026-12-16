import { beforeEach, expect, it } from "vitest";
import { guestSalesFile, newGuestSale, parseGuestSalesFile } from "./guestSalesRecord";
import { readGuestSale, writeGuestSale } from "./guestSalesStore";

beforeEach(() => {
  localStorage.clear();
  sessionStorage.clear();
});

it("reopens an identical downloaded draft without overwriting a newer local edit", () => {
  const draft = newGuestSale("estimate");
  draft.draft.customer = "Cedar Finch";
  draft.draft.job = "Garage workshop";
  draft.draft.lines[0].description = "Labor";
  draft.draft.lines[0].unitPrice = "570";
  const reopened = parseGuestSalesFile(guestSalesFile(draft));
  expect(guestSalesFile(reopened)).not.toBe(guestSalesFile(draft));

  expect(writeGuestSale(draft)).toBe(true);
  expect(writeGuestSale(reopened)).toBe(true);

  const revised = { ...reopened, draft: { ...reopened.draft, job: "Garage and panel" } };
  expect(writeGuestSale(revised, reopened)).toBe(true);
  expect(writeGuestSale(reopened)).toBe(false);
  expect(readGuestSale(draft.id)).toEqual(revised);
});
