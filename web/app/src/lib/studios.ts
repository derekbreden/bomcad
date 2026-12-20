import jobs from "./starts.json";
import type { BusinessProfile, DestinationId } from "../types/domain";

interface Studio {
  id: string;
  title: string;
  task: string;
  pages: readonly DestinationId[];
  sample: BusinessProfile;
}

export const studios = [
  { id: "bom", title: "BOM", task: "Assembly costing", sample: "hardware_d2c", pages: [
    "eng.materials", "ops.inventory", "ops.purchasing", "ops.planning", "eng.eco",
  ] },
  { id: "cad", title: "CAD", task: "Open a model", sample: "hardware_d2c", pages: ["eng.parts", "eng.fit", "eng.cnc"] },
  { id: "shop", title: "Shop", task: "Today’s bench", sample: "cnc_job_shop", pages: ["ops.mes", "ops.quality"] },
  { id: "books", title: "Books", task: "Checkbook", sample: "ag_farm", pages: [
    "books.banking", "books.money-in", "books.money-out", "books.reports", "books.assets-tax", "books.overview",
  ] },
  { id: "tickets", title: "Tickets", task: "Crew schedule", sample: "local_service", pages: [
    "work.jobs", "work.issues", "work.projects",
  ] },
  { id: "sales", title: "Sales", task: "Orders", sample: "enterprise_mfg", pages: ["ops.sales", "ops.quotes"] },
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
  smb_general: { code: "US01", slug: "willow-spoke", name: "Willow Spoke Bikes" },
  hardware_d2c: { code: "SP01", slug: "sunpulse-telemetry", name: "Sunpulse Telemetry" },
  ag_farm: { code: "CRO1", slug: "cedar-ridge-orchard", name: "Cedar Ridge Orchard" },
  local_service: { code: "SE01", slug: "sparkline-exterior", name: "Sparkline Exterior" },
  enterprise_mfg: { code: "MH01", slug: "midwest-hydraulics", name: "Midwest Hydraulic Controls" },
  cnc_job_shop: { code: "RP01", slug: "redstone-precision", name: "Redstone Precision" },
};

export type SampleProfile = keyof typeof sampleCompanies;

export type Start = typeof jobs[number] & { page: DestinationId; sample: SampleProfile };
const starts = jobs as Start[];

export function startsFor(studio: typeof studios[number]) {
  return starts.filter(start => start.studio === studio.title);
}

export function requestedStart(params: URLSearchParams): Start | undefined {
  const studio = findStudio(params.get("studio"));
  if (!studio) return;
  const choices = startsFor(studio);
  return choices.find(task => task.id === params.get("start")) ?? choices[0];
}

export function sampleStart(page: DestinationId, hash = "") {
  const matches = starts.filter(task => task.page === page);
  const query = new URLSearchParams(hash.split("?")[1]);
  const project = query.get("project");
  const tab = query.get("tab");
  return matches.find(task => "#" + task.route === hash) ??
    matches.find(task => project && task.route.endsWith("?project=" + project)) ??
    matches.find(task => tab && task.route.endsWith("?tab=" + tab)) ?? matches[0];
}

export function startQuery(studio: StudioId, start?: Start) {
  return "?studio=" + studio + (start && start.id !== studio ? "&start=" + start.id : "");
}

export function sampleDownload(page: DestinationId, tenant: string, hash: string, params: URLSearchParams) {
  const requested = requestedStart(params);
  const returnedToPage = requested?.page === page && hash === "#" + requested.route.split("?")[0];
  const task = requested?.page === page && (!hash || returnedToPage) ? requested : sampleStart(page, hash);
  const sameCompany = (start: Start) => sampleCompanies[start.sample].slug === tenant;
  const studio = studioFor(page);
  const match = task && sameCompany(task) ? task :
    starts.find(start => sameCompany(start) && start.studio === studio?.title) ?? starts.find(sameCompany);
  return startQuery((match && studioFor(match.page)?.id) ?? studio?.id ?? "bom", match ?? task);
}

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
