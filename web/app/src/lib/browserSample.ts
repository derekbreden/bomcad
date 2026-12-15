import { resolveRouteTarget } from "./routing";
import { findStudio, sampleCompanies, sampleStart, requestedStart, studioFor, studios, type SampleProfile } from "./studios";
import type { DestinationId, TenantSummary } from "../types/domain";

export const inBrowserSample = import.meta.env.MODE === "sample" ||
  (typeof document !== "undefined" && document.documentElement.hasAttribute("data-sample"));

export const samplePages: DestinationId[] = [
  "eng.materials", "eng.parts", "books.banking", "books.reports", "books.money-in", "work.jobs", "work.issues",
  "work.projects", "ops.inventory", "ops.planning", "ops.sales", "ops.quotes",
];

export function browserStart(params: URLSearchParams) {
  const page = resolveRouteTarget(window.location.hash).destination;
  if (page && samplePages.includes(page)) return studioFor(page) ?? studios[0];
  return findStudio(params.get("studio")) ?? studios[0];
}

export function sampleAt(page: DestinationId) {
  const profile = sampleStart(page)?.sample ?? studioFor(page)?.sample;
  return sampleCompany(profile ?? studios[0].sample);
}

export function initialSample(params: URLSearchParams) {
  const page = resolveRouteTarget(window.location.hash).destination;
  return page && samplePages.includes(page) ? sampleAt(page) : sampleCompany(requestedStart(params)?.sample ?? browserStart(params).sample);
}

export function sampleCompany(profile: SampleProfile): TenantSummary {
  const company = sampleCompanies[profile];
  return {
    slug: company.slug, legal_name: company.name, business_profile: profile, companies: [company.code],
    schema_version: 2, last_seq: 0, event_count: 0, wal_mode: false, reader_pool_size: 0,
  };
}
