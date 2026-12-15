import { describe, expect, it } from "vitest";
import { DESTINATIONS } from "../types/domain";
import { resolveRouteTarget } from "./routing";
import { companyPages, findStudio, studioFor, studios } from "./studios";
import { browserStart, initialSample, sampleAt, sampleCompany, samplePages } from "./browserSample";

describe("Studio navigation", () => {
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

  it("opens a project board from the relevant work example", () => {
    expect(resolveRouteTarget("#work/issues?project=APP")).toMatchObject({
      destination: "work.issues", navHints: { "bomcad.issues.focusProjectKey": "APP" },
    });
  });

  it("keeps service invoices in the same company as the job, including a direct link", () => {
    const before = window.location.href;
    try {
      window.history.replaceState(null, "", "/try/?studio=books#books/money-in");
      const sample = initialSample(new URLSearchParams(window.location.search));
      expect(sample.slug).toBe(sampleAt("work.jobs").slug);
      expect(sample.slug).not.toBe(sampleAt("books.banking").slug);
    } finally {
      window.history.replaceState(null, "", before);
    }
  });

  it("leaves a studio choice optional", () => {
    expect(findStudio(null)).toBeUndefined();
    expect(findStudio("missing")).toBeUndefined();
  });
});
