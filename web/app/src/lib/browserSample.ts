import { resolveRouteTarget } from "./routing";
import { findStudio, sampleCompanies, sampleStart, requestedStart, studioFor, studios, type SampleProfile } from "./studios";
import type { DestinationId, TenantSummary } from "../types/domain";

export const inBrowserSample = import.meta.env.MODE === "sample" ||
  (typeof document !== "undefined" && document.documentElement.hasAttribute("data-sample"));

export const samplePages: DestinationId[] = [
  "eng.materials", "eng.parts", "ops.mes", "ops.quality", "books.banking", "books.reports", "books.money-in",
  "work.jobs", "work.issues", "work.projects", "ops.inventory", "ops.planning", "ops.sales", "ops.quotes",
];

export const personalStockCompany = { slug: "personal-stock", code: "US01", name: "Your stock" };

/** The address asks for the person's own stock, kept on this device. */
export function personalStockRequested(params: URLSearchParams) {
  return params.has("stock");
}

function personalStockPage(page?: DestinationId) {
  return page === "ops.inventory" || page === "ops.sales";
}

function personalStockTenant(): TenantSummary {
  const { slug, name, code } = personalStockCompany;
  return { slug, legal_name: name, companies: [code], business_profile: "smb_general",
    schema_version: 2, last_seq: 0, event_count: 0, wal_mode: false, reader_pool_size: 0 };
}

export function browserStart(params: URLSearchParams) {
  const page = resolveRouteTarget(window.location.hash).destination;
  if (page && samplePages.includes(page)) return studioFor(page) ?? studios[0];
  return findStudio(params.get("studio")) ?? studios[0];
}

export function sampleAt(page: DestinationId, tenant?: string | null, project?: string) {
  if (tenant === personalStockCompany.slug && personalStockPage(page)) return personalStockTenant();
  if (page === "ops.quotes" && tenant === sampleCompanies.local_service.slug) return sampleCompany("local_service");
  if (tenant === sampleCompanies.smb_general.slug &&
      ["ops.inventory", "ops.sales", "ops.quotes", "books.money-in", "books.reports", "work.jobs", "work.issues", "work.projects"].includes(page)) {
    return sampleCompany("smb_general");
  }
  if (tenant === sampleCompanies.cnc_job_shop.slug &&
      ["ops.mes", "ops.quality", "eng.parts", "eng.materials", "ops.inventory", "ops.quotes", "ops.sales", "work.issues"].includes(page)) {
    return sampleCompany("cnc_job_shop");
  }
  const factory = tenant === sampleCompanies.enterprise_mfg.slug;
  const manufacturer = factory || tenant === sampleCompanies.hardware_d2c.slug;
  if ((page === "work.issues" && (project ? project === "ENG" : manufacturer)) ||
      (manufacturer && ["eng.materials", "ops.inventory", "ops.sales", "ops.quotes", "work.jobs", "work.projects"].includes(page))) {
    return sampleCompany(factory ? "enterprise_mfg" : "hardware_d2c");
  }
  const profile = sampleStart(page)?.sample ?? studioFor(page)?.sample;
  return sampleCompany(profile ?? studios[0].sample);
}

export function linkedSample(page: DestinationId, params: URLSearchParams) {
  if (personalStockRequested(params) && personalStockPage(page)) return personalStockCompany.slug;
  const task = requestedStart(params);
  return params.get("sample") ?? (task?.page === page && params.has("start") ? sampleCompanies[task.sample].slug : null);
}

export function initialSample(params: URLSearchParams) {
  const { destination: page, navHints } = resolveRouteTarget(window.location.hash);
  if (personalStockRequested(params) && (!page || personalStockPage(page))) return personalStockTenant();
  return page && samplePages.includes(page)
    ? sampleAt(page, linkedSample(page, params), navHints?.["bomcad.issues.focusProjectKey"])
    : sampleCompany(requestedStart(params)?.sample ?? browserStart(params).sample);
}

export function sampleCompany(profile: SampleProfile): TenantSummary {
  const company = sampleCompanies[profile];
  return {
    slug: company.slug, legal_name: company.name, business_profile: profile, companies: [company.code],
    schema_version: 2, last_seq: 0, event_count: 0, wal_mode: false, reader_pool_size: 0,
  };
}
