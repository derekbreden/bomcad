import { rememberPage, returnPage } from "./returnPage";
import { describe, expect, it } from "vitest";
import { DESTINATIONS } from "../types/domain";
import { resolveRouteTarget } from "./routing";
import { companyPages, findStudio, studioFor, studios, requestedStart, sampleStart, sampleDownload, startsFor, startQuery } from "./studios";
import { linkedSample, browserStart, initialSample, sampleAt, sampleCompany, samplePages } from "./browserSample";

describe("Studio navigation", () => {
  it("keeps the build list when its drawer closes and honors a different task on the same page", () => {
    const address = new URLSearchParams("studio=bom&start=builds");
    const company = sampleCompany("hardware_d2c").slug;
    const link = "#engineering/materials?tab=builds";
    expect(resolveRouteTarget(link).navHints?.["bomcad.materials.tab"]).toBe("builds");
    expect(sampleDownload("eng.materials", company, link, address)).toBe("?studio=bom&start=builds");
    expect(sampleDownload("eng.materials", company, "#engineering/materials", address)).toBe("?studio=bom&start=builds");
    expect(sampleDownload("eng.materials", company, "#engineering/materials?tab=change", address)).toBe("?studio=bom&start=change");
  });
  it("gives each collection exactly one home", () => {
    const pages = [...studios.flatMap(s => [...s.pages]), ...companyPages];
    expect(pages.sort()).toEqual(DESTINATIONS.map(d => d.id).sort());
  });

  it.each(studios)("lands in the $title sample when following its invitation", studio => {
    const fromLink = browserStart(new URLSearchParams({ studio: studio.id }));
    expect(fromLink).toBe(studio);
    const page = fromLink.pages[0];
    expect(samplePages).toContain(page);
    expect(studioFor(page)).toBe(studio);
    expect(sampleCompany(fromLink.sample).business_profile).toBe(studio.sample);
  });

  it.each([
    ["work/jobs/V-59", "work.jobs", "bomcad.work.focusVisitId", "V-59"],
    ["work/projects/SITE", "work.projects", "bomcad.work.focusProjectKey", "SITE"],
    ["work/issues/SITE-1", "work.issues", "bomcad.issues.focusIssueKey", "SITE-1"],
    ["operations/sales/orders/SO-1/20", "ops.sales", "bomcad.sales.focusOrderId", "SO-1"],
    ["operations/sales/quotes/Q-1", "ops.quotes", "bomcad.sales.focusQuoteId", "Q-1"],
  ])("opens a specific record from %s", (route, destination, key, id) => {
    expect(resolveRouteTarget(route)).toMatchObject({ destination, navHints: { [key]: id } });
  });

  it("takes a new shop straight to the opening stock sheet and carries it into setup", () => {
    const address = new URLSearchParams("studio=bom&start=opening");
    const hash = "#" + requestedStart(address)?.route;
    const shop = sampleCompany("smb_general");
    expect(resolveRouteTarget(hash)).toMatchObject({
      destination: "ops.inventory", navHints: { "bomcad.inventory.tab": "opening" },
    });
    expect(sampleAt("ops.inventory", linkedSample("ops.inventory", address))).toEqual(shop);
    expect(sampleDownload("ops.inventory", shop.slug, hash, address)).toBe("?studio=bom&start=opening");
  });

  it("takes the selected agreement from the crew trial to a clean recurring schedule", () => {
    const address = new URLSearchParams("studio=tickets&start=recurring");
    const hash = "#" + requestedStart(address)?.route + "&agreement=103";
    expect(resolveRouteTarget(hash)).toMatchObject({
      destination:"work.jobs",navHints:{"bomcad.work.agreement":"103"},
    });
    expect(sampleDownload("work.jobs", sampleCompany("local_service").slug, hash, address))
      .toBe("?studio=tickets&start=recurring");
    expect(resolveRouteTarget("#" + requestedStart(address)?.route).navHints).toEqual({"bomcad.work.agreement":"all"});
  });

  it("opens the specific lift request from the capital purchases invitation", () => {
    const start = requestedStart(new URLSearchParams("studio=tickets&start=capex"));
    expect(resolveRouteTarget("#" + start?.route)).toMatchObject({
      destination: "work.issues", navHints: { "bomcad.issues.focusIssueKey": "CAP-1" },
    });
    expect(sampleStart("work.issues", "#work/issues?project=CAP")).toBe(start);
  });

  it("opens a project board from the relevant work example", () => {
    expect(resolveRouteTarget("#work/issues?project=APP")).toMatchObject({
      destination: "work.issues", navHints: { "bomcad.issues.focusProjectKey": "APP" },
    });
  });

  it("keeps shop stock, sales and paid receipts together without changing the factory entry", () => {
    const shop = sampleCompany("smb_general");
    const address = new URLSearchParams("studio=bom&start=counter");
    expect(sampleAt("ops.inventory", linkedSample("ops.inventory", address))).toEqual(shop);
    for (const page of ["ops.quotes", "ops.sales", "books.money-in", "books.reports", "ops.inventory"] as const) {
      expect(sampleAt(page, shop.slug)).toEqual(shop);
      expect(sampleDownload(page, shop.slug, "", address)).toBe("?studio=bom&start=counter");
    }
    expect(sampleDownload("books.money-in", shop.slug, "#books/invoices/RCPT-42",
      new URLSearchParams("studio=books&sample=willow-spoke"))).toBe("?studio=bom&start=counter");
    expect(sampleAt("books.reports")).toEqual(sampleCompany("ag_farm"));
    expect(sampleAt("ops.inventory")).toEqual(sampleCompany("enterprise_mfg"));
  });

  it.each(["smb_general", "enterprise_mfg", "hardware_d2c"] as const)("keeps %s sales visits with their order", profile => {
    const seller = sampleCompany(profile);
    for (const page of ["work.jobs", "work.projects", "work.issues", "ops.inventory", "ops.sales", "ops.quotes"] as const) {
      expect(sampleAt(page, seller.slug)).toEqual(seller);
    }
    expect(sampleAt("work.jobs")).toEqual(sampleCompany("local_service"));
  });

  it("keeps service invoices in the same company as the job, including a direct link", () => {
    const before = window.location.href;
    try {
      window.history.replaceState(null, "", "/try/?studio=books#books/money-in");
      const sample = initialSample(new URLSearchParams(window.location.search));
      expect(sample.slug).toBe(sampleAt("work.jobs").slug);
      expect(sample.slug).not.toBe(sampleAt("books.banking").slug);
      expect(sampleStart("books.money-in")?.id).toBe("billing");
      expect(sampleStart("books.money-in", "#books/money-in?tab=invoices&new=estimate")?.id).toBe("estimate-billing");
    } finally {
      window.history.replaceState(null, "", before);
    }
  });

  it("opens service estimates at the service company and keeps its download invitation", () => {
    const service = sampleCompany("local_service");
    const address = new URLSearchParams("studio=books&start=estimate-billing");
    expect(sampleAt("books.money-in", linkedSample("books.money-in", address))).toEqual(service);
    expect(sampleDownload("books.money-in", service.slug, "#books/money-in?tab=invoices&new=estimate", address)).toBe("?studio=books&start=estimate-billing");
  });

  it("keeps the same engineering company through review, quotation and order", () => {
    const hardware = sampleAt("eng.materials");
    for (const page of ["work.issues", "ops.quotes", "ops.sales", "ops.inventory"] as const) {
      expect(sampleAt(page, hardware.slug)).toEqual(hardware);
    }
    expect(sampleAt("work.issues", undefined, "ENG")).toEqual(hardware);
    expect(sampleAt("work.issues", hardware.slug, "APP")).toEqual(sampleAt("work.jobs"));
    expect(sampleAt("ops.sales", "not-a-sample")).toEqual(sampleAt("ops.sales"));
    const before = window.location.href;
    try {
      window.history.replaceState(null, "", "/try/?studio=tickets#work/issues/ENG-1?project=ENG");
      expect(initialSample(new URLSearchParams(window.location.search))).toEqual(hardware);
      window.history.replaceState(null, "", "/try/?studio=sales&sample=" + hardware.slug + "#operations/orders");
      expect(initialSample(new URLSearchParams(window.location.search))).toEqual(hardware);
    } finally {
      window.history.replaceState(null, "", before);
    }
  });

  it("keeps a manufacturer’s parts, orders and engineering decisions together on reopen", () => {
    const factory = sampleCompany("enterprise_mfg");
    for (const page of ["eng.materials", "work.issues", "ops.inventory", "ops.quotes", "ops.sales"] as const) {
      expect(sampleAt(page, factory.slug)).toEqual(factory);
    }
    expect(sampleAt("work.issues", factory.slug, "ENG")).toEqual(factory);
    expect(sampleAt("work.issues", factory.slug, "APP")).toEqual(sampleAt("work.jobs"));
    const before = window.location.href;
    try {
      window.history.replaceState(null, "", "/try/?studio=bom&sample=" + factory.slug + "#engineering/materials");
      expect(initialSample(new URLSearchParams(window.location.search))).toEqual(factory);
    } finally {
      window.history.replaceState(null, "", before);
    }
  });

  it("opens the requested job with the company whose records it uses", () => {
    expect(studios.map(item => item.title)).toEqual(["BOM", "CAD", "Shop", "Books", "Tickets", "Sales"]);
    for (const studio of studios) {
      for (const start of startsFor(studio)) {
        const query = new URLSearchParams(startQuery(studio.id, start));
        expect(requestedStart(query)).toEqual(start);
        expect(sampleAt(start.page, linkedSample(start.page, query)).slug).toBe(sampleCompany(start.sample).slug);
        expect(samplePages).toContain(start.page);
        expect(studioFor(start.page)).toBe(studio);
        expect(resolveRouteTarget(start.route).destination).toBe(start.page);
      }
    }
    expect(requestedStart(new URLSearchParams("studio=cad&start=inventory"))?.page).toBe("eng.parts");
    expect(sampleAt("ops.inventory").slug).toBe(sampleAt("ops.sales").slug);
    expect(sampleAt("ops.inventory").slug).not.toBe(sampleAt("eng.materials").slug);
    expect(sampleAt("ops.mes")).toEqual(sampleCompany("cnc_job_shop"));
    expect(sampleAt("ops.quality", sampleCompany("cnc_job_shop").slug)).toEqual(sampleCompany("cnc_job_shop"));
    expect(resolveRouteTarget("shop/bench")).toMatchObject({ destination: "ops.mes", navHints: { "bomcad.mes.tab": "bench" } });
    expect(resolveRouteTarget("shop/stations")).toMatchObject({ destination: "ops.mes", navHints: { "bomcad.mes.tab": "stations" } });
    expect(resolveRouteTarget("shop/oee")).toMatchObject({ destination: "ops.mes", navHints: { "bomcad.mes.tab": "oee" } });
  });

  it("returns to each person's work in each company without storing record details", () => {
    const company = sampleAt("books.banking");
    const ana = { user_id: "ana" };
    const ben = { user_id: "ben" };
    rememberPage("ana", company.slug, "ops.inventory");
    rememberPage("ana", company.slug, "ops.master");
    rememberPage("ben", company.slug, "ops.quotes");
    rememberPage("ana", "another", "work.jobs");
    expect(returnPage(company, ana)).toBe("ops.inventory");
    expect(returnPage(company, ben)).toBe("ops.quotes");
    expect(returnPage({ ...company, slug: "another" }, ana)).toBe("work.jobs");
  });

  it("remembers only an address on the current page for the signed-in person and company", () => {
    const company = sampleAt("work.jobs");
    const ticket = "#work/issues/MOB-1?project=MOB";
    const route = "#work/jobs?day=2026-12-16&crew=North+%26+West";
    rememberPage("ana", company.slug, "work.issues", ticket);
    rememberPage("ben", company.slug, "work.jobs", route);
    expect(returnPage(company, { user_id: "ana" })).toBe(ticket);
    expect(returnPage(company, { user_id: "ben" })).toBe(route);
    expect(returnPage({ ...company, slug: "south" }, { user_id: "ana" })).not.toBe(ticket);
    for (const unsafe of [ticket, "#elsewhere/work/jobs/25", "#work/jobs/25?tenant=south", "#work/jobs/25?access=secret"]) {
      rememberPage("ben", company.slug, "work.jobs", unsafe);
      expect(returnPage(company, { user_id: "ben" })).toBe("work.jobs");
    }
  });

  it("opens a specific ticket on the board in a shared link", () => {
    expect(resolveRouteTarget("#work/issues/APP-4?project=APP").navHints).toEqual({
      "bomcad.issues.focusProjectKey": "APP", "bomcad.issues.focusIssueKey": "APP-4",
    });
  });

  it("leaves a studio choice optional", () => {
    expect(findStudio(null)).toBeUndefined();
    expect(findStudio("missing")).toBeUndefined();
  });
});
