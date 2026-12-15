import type { BusinessProfile, DestinationId } from "../types/domain";

interface Studio {
  id: string;
  title: string;
  task: string;
  pages: readonly DestinationId[];
  sample: BusinessProfile;
}

export const studios = [
  { id: "bom", title: "BOM", task: "Cost a build", sample: "hardware_d2c", pages: ["eng.materials", "eng.eco"] },
  { id: "cad", title: "CAD", task: "Open a model", sample: "hardware_d2c", pages: ["eng.parts", "eng.fit", "eng.cnc"] },
  { id: "books", title: "Books", task: "Balance the books", sample: "ag_farm", pages: [
    "books.banking", "books.money-in", "books.money-out", "books.reports", "books.assets-tax", "books.overview",
  ] },
  { id: "work", title: "Work", task: "Track jobs & issues", sample: "local_service", pages: [
    "work.jobs", "work.issues", "work.projects", "ops.mes", "ops.quality",
  ] },
  { id: "inventory", title: "Inventory", task: "Check stock", sample: "enterprise_mfg", pages: [
    "ops.inventory", "ops.purchasing", "ops.planning",
  ] },
  { id: "orders", title: "Orders", task: "Take an order", sample: "enterprise_mfg", pages: ["ops.sales"] },
  { id: "quotes", title: "Quotes", task: "Price a job", sample: "enterprise_mfg", pages: ["ops.quotes"] },
] as const satisfies readonly Studio[];

export type StudioId = typeof studios[number]["id"];
export const companyPages: DestinationId[] = [
  "ops.overview", "ops.review", "ops.escalations", "ops.master", "ops.integrations",
];

export function studioFor(page: DestinationId) {
  return studios.find((studio: Studio) => studio.pages.includes(page));
}

export function findStudio(value: string | null) {
  return studios.find(studio => studio.id === value?.toLowerCase());
}

export const sampleCompanies = {
  hardware_d2c: { code: "SP01", slug: "sunpulse-telemetry", name: "Sunpulse Telemetry" },
  ag_farm: { code: "CRO1", slug: "cedar-ridge-orchard", name: "Cedar Ridge Orchard" },
  local_service: { code: "SE01", slug: "sparkline-exterior", name: "Sparkline Exterior" },
  enterprise_mfg: { code: "MH01", slug: "midwest-hydraulics", name: "Midwest Hydraulic Controls" },
  cnc_job_shop: { code: "RP01", slug: "redstone-precision", name: "Redstone Precision" },
};

export type SampleProfile = keyof typeof sampleCompanies;

export const DEST_SAP_TCODE: Partial<Record<DestinationId, string>> = {
  "eng.parts": "CV03N",
  "eng.materials": "CS03",
  "eng.eco": "CC01",
  "ops.review": "VKM3",
  "ops.planning": "MD04",
  "ops.inventory": "MMBE",
  "ops.purchasing": "ME21N",
  "ops.mes": "CO01",
  "ops.quality": "QA32",
  "ops.quotes": "VA21",
  "ops.sales": "VA01",
  "ops.master": "MM03",
  "books.money-in": "FBL5N",
  "books.money-out": "FBL1N",
  "books.reports": "FB50",
};
