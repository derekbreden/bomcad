import { describe, expect, it } from "vitest";
import { renderHook } from "@testing-library/react";
import { usePageAddress } from "./usePageAddress";
import { DESTINATIONS } from "../types/domain";
import { addressOf, bankingRecordPath, parseBomcadDeepLink, resolveRouteTarget } from "./routing";
import { rememberPage, returnPage } from "./returnPage";
import { sampleAt } from "./browserSample";

describe("page addresses", () => {
  it("leads every page's address back to that page", () => {
    for (const dest of DESTINATIONS) {
      expect(resolveRouteTarget(addressOf(dest.id)).destination, addressOf(dest.id)).toBe(dest.id);
    }
  });

  it("keeps a linked credit memo while loading and drops it immediately on close", async () => {
    const before = location.href;
    const list = "#books/money-in?tab=invoices";
    const memo = "#books/invoices/CM%2F34";
    history.replaceState(null, "", "?tenant=bike" + memo);
    try {
      const { rerender } = renderHook((hash: string) => usePageAddress("bike", hash), {initialProps: list});
      await Promise.resolve();
      expect(location.hash).toBe(memo);
      rerender(memo);
      rerender(list);
      expect(location.hash).toBe(list);
    } finally {
      history.replaceState(null, "", before);
    }
  });

  it("keeps the company when its name also opens a page", () => {
    for (const company of ["field", "sales", "quality", "books", "operations"]) {
      for (const page of DESTINATIONS) {
        expect(resolveRouteTarget("#" + company + page.route)).toMatchObject({
          tenant: company, destination: page.id,
        });
      }
    }
    expect(parseBomcadDeepLink("bomcad://field/books/invoices/INV-237")).toMatchObject({
      tenant: "field", destination: "books.money-in", navHints: { "bomcad.books.focusInvoiceId": "INV-237" },
    });
    expect(parseBomcadDeepLink("bomcad://books/operations/sales/customers/C-24")).toMatchObject({
      tenant: "books", destination: "ops.sales", navHints: { "bomcad.sales.focusCustomerId": "C-24" },
    });
    expect(resolveRouteTarget("#operations/quality/ncrs/100")).toMatchObject({
      destination: "ops.quality", tenant: undefined, navHints: { "bomcad.quality.focusNcrId": "100" },
    });
    expect(resolveRouteTarget("#field/INV-237")).toMatchObject({
      destination: "books.money-in", tenant: undefined, recordId: "INV-237",
    });
  });

  it("distinguishes a register entry from a bank feed line and remembers the selected account", () => {
    const id = "Deposit / North #3?A&B";
    const record = bankingRecordPath("register", id, "1137");
    const target = {
      destination: "books.banking", recordId: id,
      navHints: { "bomcad.books.bankingAction": "register", "bomcad.books.bankRecord": id, "bomcad.books.bankAccount": "1137" },
    };
    expect(parseBomcadDeepLink("bomcad://field/" + record)).toMatchObject({ ...target, tenant: "field" });
    expect(resolveRouteTarget("#tenants/field/" + record)).toMatchObject({ ...target, tenant: "field" });
    expect(resolveRouteTarget("#books/banking/register/PAY-81")).toMatchObject({
      recordId: "PAY-81", navHints: { "bomcad.books.bankingAction": "register", "bomcad.books.bankRecord": "PAY-81" },
    });
    expect(resolveRouteTarget("#books/banking/STL-1137")).toMatchObject({
      recordId: "STL-1137", navHints: { "bomcad.books.bankingAction": "feed", "bomcad.books.bankRecord": "STL-1137" },
    });
    const company = sampleAt("books.banking");
    rememberPage("sam", company.slug, "books.banking", "#" + record);
    expect(returnPage(company, "sam")).toBe("#" + record);
    rememberPage("sam", company.slug, "books.banking", "#" + record + "&tenant=other");
    expect(returnPage(company, "sam")).toBe("books.banking");
  });

  it("opens the chosen tab and date inside the named company", () => {
    expect(resolveRouteTarget("#tenants/valves/books/money-in?tab=customers")).toMatchObject({
      tenant: "valves", destination: "books.money-in", navHints: { "bomcad.books.moneyInTab": "customers" },
    });
    expect(resolveRouteTarget("#t/front/work/jobs?day=2027-01-02&crew=Blue")).toMatchObject({
      tenant: "front", destination: "work.jobs",
      navHints: { "bomcad.work.calendarDate": "2027-01-02", "bomcad.work.calendarCrew": "Blue" },
    });
  });

  it("requests a new Books estimate only for its explicit invoice-tab route", () => {
    expect(resolveRouteTarget("books/money-in?tab=invoices&new=estimate")).toMatchObject({
      destination: "books.money-in",
      navHints: { "bomcad.books.moneyInTab": "invoices", "bomcad.books.newEstimate": "1" },
    });
    expect(resolveRouteTarget("books/money-in?tab=invoices").navHints).toEqual({
      "bomcad.books.moneyInTab": "invoices",
    });
  });

  it("opens the plate editor, a drawing picker, or sample stock from its address", () => {
    expect(resolveRouteTarget("#engineering/parts?tab=plate")).toMatchObject({
      destination: "eng.parts", navHints: { "bomcad.parts.plate": "1" },
    });
    expect(resolveRouteTarget("#engineering/parts?tab=plate&open=design")).toMatchObject({
      destination: "eng.parts", navHints: { "bomcad.parts.plate": "file" },
    });
    expect(resolveRouteTarget("#engineering/parts?tab=plate&open=flange")).toMatchObject({
      destination: "eng.parts", navHints: { "bomcad.parts.plate": "flange" },
    });
    expect(resolveRouteTarget("#engineering/parts?tab=compare&open=flange")).toMatchObject({
      destination: "eng.parts", navHints: { "bomcad.parts.compare": "1" },
    });
  });

  it("opens the work order named on the production copy", () => {
    expect(resolveRouteTarget("#operations/mes/WO-MH-3001").navHints)
      .toEqual({ "bomcad.mes.focusWorkOrderId": "WO-MH-3001", "bomcad.mes.viewMode": "table" });
  });

  it("opens the bracket example only from its explicit change preview address", () => {
    const materials = "#engineering/materials?tab=";
    expect(resolveRouteTarget(materials + "change&example=bracket").navHints).toEqual({
      "bomcad.materials.tab": "change",
      "bomcad.materials.example": "bracket",
    });
    expect(resolveRouteTarget(materials + "change").navHints).toEqual({ "bomcad.materials.tab": "change" });
    expect(resolveRouteTarget(materials + "builds&example=bracket").navHints).toEqual({ "bomcad.materials.tab": "builds" });
  });

  it("opens the saved calendar or visit, including encoded crew names and invoice numbers", () => {
    expect(resolveRouteTarget("#work/jobs?day=2026-12-16&crew=North+%26+West").navHints)
      .toEqual({ "bomcad.work.calendarDate": "2026-12-16", "bomcad.work.calendarCrew": "North & West" });
    expect(resolveRouteTarget("#work/jobs?day=2026-02-30").navHints).toBeUndefined();
    expect(resolveRouteTarget("#work/jobs/VISIT-2").navHints)
      .toEqual({ "bomcad.work.focusVisitId": "VISIT-2" });
    expect(resolveRouteTarget("#books/money-in?tab=batch").navHints)
      .toEqual({ "bomcad.books.moneyInTab": "batch" });
    expect(resolveRouteTarget("#books/invoices/B%2F17%20%23A").navHints)
      .toEqual({ "bomcad.books.focusInvoiceId": "B/17 #A" });
    expect(resolveRouteTarget("#books/bills/Harbor%3A%3AB%2F17%20%23A").navHints)
      .toEqual({ "bomcad.books.focusBill": "Harbor::B/17 #A" });
    expect(resolveRouteTarget("#books/money-out?tab=checks").navHints)
      .toEqual({ "bomcad.books.moneyOutTab": "checks" });
  });
});
