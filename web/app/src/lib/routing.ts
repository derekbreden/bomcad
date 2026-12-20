import { validDate } from "./format";
import { DESTINATIONS, type BomcadArea, type DestinationId } from "../types/domain";

export interface ResolvedNavigation {
  destination?: DestinationId;
  area?: BomcadArea;
  tenant?: string;
  recordId?: string;
  rawPath?: string;
  navHints?: Record<string, string>;
}

const VALID_DESTINATIONS = new Set<string>(DESTINATIONS.map((d) => d.id));

export const DEFAULT_BY_AREA: Record<BomcadArea, DestinationId> = {
  engineering: "eng.parts",
  operations: "ops.overview",
  work: "work.jobs",
  books: "books.overview",
};

const ROUTE_ALIAS_MAP: Record<string, DestinationId> = {
  // Engineering
  "eng.parts": "eng.parts",
  "engineering": "eng.parts",
  "engineering/parts": "eng.parts",
  "parts": "eng.parts",
  "3d": "eng.parts",
  "eng.cnc": "eng.cnc",
  "engineering/cnc": "eng.cnc",
  "cnc": "eng.cnc",
  "gcode": "eng.cnc",
  "eng.materials": "eng.materials",
  "engineering/materials": "eng.materials",
  "materials": "eng.materials",
  "bom": "eng.materials",
  "eng.fit": "eng.fit",
  "engineering/fit": "eng.fit",
  "engineering/fit-checks": "eng.fit",
  "engineering/fit_checks": "eng.fit",
  "fit": "eng.fit",
  "fit-checks": "eng.fit",
  "checks": "eng.fit",
  "eng.eco": "eng.eco",
  "engineering/eco": "eng.eco",
  "engineering/ecos": "eng.eco",
  "ecm": "eng.eco",
  "ecm/eco": "eng.eco",
  "ecm/ecos": "eng.eco",
  "eco": "eng.eco",
  "ecos": "eng.eco",
  "eto-ecm": "eng.eco",
  "changes": "eng.eco",
  "engineering/changes": "eng.eco",

  // Operations (including native Mac ErpSection.route mappings)
  "ops.overview": "ops.overview",
  "operations": "ops.overview",
  "operations/overview": "ops.overview",
  "overview": "ops.overview",
  "ops.review": "ops.review",
  "operations/review": "ops.review",
  "operations/pending-review": "ops.review",
  "operations/pending_review": "ops.review",
  "operations/approvals": "ops.review",
  "pending-review": "ops.review",
  "pending_review": "ops.review",
  "approvals": "ops.review",
  "review": "ops.review",
  "proposals": "ops.review",
  "copilots": "ops.review",
  "operations/copilots": "ops.review",
  "ops.planning": "ops.planning",
  "tickets": "work.jobs",
  "work": "work.jobs",
  "jobs": "work.jobs",
  "work/jobs": "work.jobs",
  "work/issues": "work.issues",
  "work/projects": "work.projects",
  "projects": "work.projects",
  "operations/issues": "work.issues",
  "engineering/issues": "work.issues",
  "issues": "work.issues",
  "boards": "work.issues",
  "sprints": "work.issues",
  "backlog": "work.issues",
  "operations/planning": "ops.planning",
  "operations/mrp": "ops.planning",
  "planning": "ops.planning",
  "mrp": "ops.planning",
  "md04": "ops.planning",
  "md07": "ops.planning",
  "cm25": "ops.planning",
  "ops.inventory": "ops.inventory",
  "operations/inventory": "ops.inventory",
  "operations/remnants": "ops.inventory",
  "operations/stock": "ops.inventory",
  "inventory": "ops.inventory",
  "remnants": "ops.inventory",
  "stock": "ops.inventory",
  "wms": "ops.inventory",
  "wms-pm": "ops.inventory",
  "operations/wms-pm": "ops.inventory",
  "warehouse": "ops.inventory",
  "ops.purchasing": "ops.purchasing",
  "operations/purchasing": "ops.purchasing",
  "operations/purchase-orders": "ops.purchasing",
  "purchasing": "ops.purchasing",
  "purchase-orders": "ops.purchasing",
  "ops.mes": "ops.mes",
  "operations/mes": "ops.mes",
  "operations/mes/bench": "ops.mes",
  "operations/mes/orders": "ops.mes",
  "operations/mes/stations": "ops.mes",
  "operations/mes/oee": "ops.mes",
  "mes": "ops.mes",
  "shop": "ops.mes",
  "manufacturing": "ops.mes",
  "bench": "ops.mes",
  "shop/bench": "ops.mes",
  "shop/work-orders": "ops.mes",
  "shop/stations": "ops.mes",
  "shop/oee": "ops.mes",
  "shop-floor": "ops.mes",
  "shop_floor": "ops.mes",
  "ops.quality": "ops.quality",
  "operations/quality": "ops.quality",
  "operations/quality/ncrs": "ops.quality",
  "operations/quality/ncr": "ops.quality",
  "operations/quality/capas": "ops.quality",
  "operations/quality/capa": "ops.quality",
  "operations/compliance": "ops.quality",
  "quality": "ops.quality",
  "quality/ncrs": "ops.quality",
  "quality/ncr": "ops.quality",
  "quality/capas": "ops.quality",
  "quality/capa": "ops.quality",
  "ncrs": "ops.quality",
  "ncr": "ops.quality",
  "capas": "ops.quality",
  "capa": "ops.quality",
  "compliance": "ops.quality",
  "certs": "ops.quality",
  "ops.sales": "ops.sales",
  "operations/sales": "ops.sales",
  "operations/sales/orders": "ops.sales",
  "operations/sales/quotes": "ops.quotes",
  "operations/sales/customers": "ops.sales",
  "operations/orders": "ops.sales",
  "operations/sales-orders": "ops.sales",
  "sales": "ops.sales",
  "orders": "ops.sales",
  "sales-orders": "ops.sales",
  "sap-atp": "ops.sales",
  "operations/sap-atp": "ops.sales",
  "quotes": "ops.quotes",
  "operations/quotes": "ops.quotes",
  "cpq": "ops.quotes",
  "configurator": "ops.quotes",
  "ops.escalations": "ops.escalations",
  "operations/escalations": "ops.escalations",
  "escalations": "ops.escalations",
  "ops.master": "ops.master",
  "operations/master": "ops.master",
  "operations/master-data": "ops.master",
  "operations/master_data": "ops.master",
  "master": "ops.master",
  "master-data": "ops.master",
  "ops.integrations": "ops.integrations",
  "operations/integrations": "ops.integrations",
  "integrations": "ops.integrations",
  "migrations": "ops.integrations",

  // Books (including native Mac BooksSection.route mappings)
  "books.overview": "books.overview",
  "books": "books.overview",
  "books/overview": "books.overview",
  "books.money-in": "books.money-in",
  "books/money-in": "books.money-in",
  "books/money_in": "books.money-in",
  "books/invoices": "books.money-in",
  "books/routes": "books.money-in",
  "money-in": "books.money-in",
  "money_in": "books.money-in",
  "invoices": "books.money-in",
  "field": "books.money-in",
  "operations/field": "books.money-in",
  "books.money-out": "books.money-out",
  "books/money-out": "books.money-out",
  "books/money_out": "books.money-out",
  "books/bills": "books.money-out",
  "money-out": "books.money-out",
  "money_out": "books.money-out",
  "bills": "books.money-out",
  "books.banking": "books.banking",
  "books/banking": "books.banking",
  "books/checkbook": "books.banking",
  "books/register": "books.banking",
  "books/reconcile": "books.banking",
  "banking": "books.banking",
  "checkbook": "books.banking",
  "register": "books.banking",
  "reconcile": "books.banking",
  "books.reports": "books.reports",
  "books/reports": "books.reports",
  "books/review": "books.reports",
  "books/accounts": "books.reports",
  "books/coa": "books.reports",
  "books/gl": "books.reports",
  "accounts": "books.reports",
  "coa": "books.reports",
  "gl": "books.reports",
  "reports": "books.reports",
  "ledger": "books.reports",
  "books/ledger": "books.reports",
  "finance": "books.reports",
  "journal": "books.reports",
  "books.assets-tax": "books.assets-tax",
  "books/assets-tax": "books.assets-tax",
  "books/assets_tax": "books.assets-tax",
  "books/assets": "books.assets-tax",
  "books/assets-loans": "books.assets-tax",
  "books/assets_loans": "books.assets-tax",
  "books/loans": "books.assets-tax",
  "assets-tax": "books.assets-tax",
  "assets-loans": "books.assets-tax",
};

const ROUTE_NAV_HINTS: Record<string, Record<string, string>> = {
  "configurator": { "bomcad.sales.tab": "configurator" },
  "shop": { "bomcad.mes.tab": "bench" },
  "manufacturing": { "bomcad.mes.tab": "bench" },
  "bench": { "bomcad.mes.tab": "bench" },
  "shop/bench": { "bomcad.mes.tab": "bench" },
  "operations/mes/bench": { "bomcad.mes.tab": "bench" },
  "shop/work-orders": { "bomcad.mes.tab": "orders" },
  "operations/mes/orders": { "bomcad.mes.tab": "orders" },
  "shop/stations": { "bomcad.mes.tab": "stations" },
  "operations/mes/stations": { "bomcad.mes.tab": "stations" },
  "shop/oee": { "bomcad.mes.tab": "oee" },
  "operations/mes/oee": { "bomcad.mes.tab": "oee" },
  "ops.purchasing": {},
  "operations/purchasing": {},
  "operations/purchase-orders": {},
  "purchasing": {},
  "purchase-orders": {},
  "ops.escalations": {},
  "operations/escalations": {},
  "escalations": {},
  "operations/issues": {},
  "engineering/issues": {},
  "issues": {},
  "eng.eco": {},
  "engineering/eco": {},
  "engineering/ecos": {},
  "ecm": {},
  "ecm/eco": {},
  "ecm/ecos": {},
  "eco": {},
  "ecos": {},
  "quality/ncrs": { "bomcad.quality.tab": "ncrs" },
  "quality/ncr": { "bomcad.quality.tab": "ncrs" },
  "operations/quality/ncrs": { "bomcad.quality.tab": "ncrs" },
  "operations/quality/ncr": { "bomcad.quality.tab": "ncrs" },
  "ncrs": { "bomcad.quality.tab": "ncrs" },
  "ncr": { "bomcad.quality.tab": "ncrs" },
  "quality/capas": { "bomcad.quality.tab": "capas" },
  "quality/capa": { "bomcad.quality.tab": "capas" },
  "operations/quality/capas": { "bomcad.quality.tab": "capas" },
  "operations/quality/capa": { "bomcad.quality.tab": "capas" },
  "capas": { "bomcad.quality.tab": "capas" },
  "capa": { "bomcad.quality.tab": "capas" },
};

const ECO_FOCUS_ALIASES = new Set([
  "eng.eco",
  "engineering/eco",
  "engineering/ecos",
  "ecm",
  "ecm/eco",
  "ecm/ecos",
  "eco",
  "ecos",
]);

const recordFocus = new Map([
  ["ops.quotes", "bomcad.sales.focusQuoteId"],
  ["ops.sales", "bomcad.sales.focusOrderId"],
  ["books.money-in", "bomcad.books.focusInvoiceId"],
  ["books.money-out", "bomcad.books.focusBill"],
  ["work.issues", "bomcad.issues.focusIssueKey"],
  ["work.jobs", "bomcad.work.focusVisitId"],
  ["work.projects", "bomcad.work.focusProjectKey"],
]);

function hintsForRouteAlias(aliasKey: string, recordId?: string): Record<string, string> | undefined {
  const route = ROUTE_ALIAS_MAP[aliasKey] ?? aliasKey;
  if (recordId && route === "ops.mes") {
    return { "bomcad.mes.focusWorkOrderId": recordId, "bomcad.mes.viewMode": "table" };
  }
  if (aliasKey === "configurator" || aliasKey === "cpq") return { "bomcad.sales.tab": "configurator" };
  if (aliasKey === "operations/sales/customers") {
    return { "bomcad.sales.tab": "customers", ...(recordId && { "bomcad.sales.focusCustomerId": recordId }) };
  }
  const focus = recordFocus.get(route);
  if (recordId && focus) return { [focus]: route === "ops.sales" ? recordId.split("/")[0] : recordId };
  const base = ROUTE_NAV_HINTS[aliasKey];
  if (!base) return undefined;
  const destination = ROUTE_ALIAS_MAP[aliasKey];
  if (recordId && destination === "ops.purchasing") {
    return { "bomcad.purchasing.focusPoId": recordId };
  }
  if (recordId && destination === "ops.escalations") {
    return { "bomcad.escalations.focusId": recordId };
  }
  if (recordId && ECO_FOCUS_ALIASES.has(aliasKey)) {
    return { "bomcad.eco.focusEcoId": recordId };
  }
  if (recordId && base["bomcad.quality.tab"] === "ncrs") {
    return { ...base, "bomcad.quality.focusNcrId": recordId };
  }
  if (recordId && base["bomcad.quality.tab"] === "capas") {
    return { ...base, "bomcad.quality.focusCapaId": recordId };
  }
  return Object.keys(base).length > 0 ? { ...base } : undefined;
}

export function bankingRecordPath(kind: "register" | "feed", id: string, account: string) {
  const section = kind === "register" ? "register/" : "";
  return `books/banking/${section}${encodeURIComponent(id)}?account=${encodeURIComponent(account)}`;
}

const KNOWN_TENANT_FOLLOWERS = new Set(["engineering", "operations", "shop", "work", "books", "ecm", "quality"]);

export function normalizeArea(raw?: string | null): BomcadArea | undefined {
  if (!raw) return undefined;
  const cleaned = raw.trim().toLowerCase();
  if (cleaned === "engineering" || cleaned === "eng") return "engineering";
  if (cleaned === "operations" || cleaned === "ops" || cleaned === "erp") return "operations";
  if (cleaned === "work") return "work";
  if (cleaned === "books" || cleaned === "finance") return "books";
  return undefined;
}

/**
 * Resolves a route string, URL hash, or Mac `WebAppHostConfig.route` into a canonical
 * `DestinationId`, optional tenant slug, and optional record ID.
 */
export function resolveRouteTarget(
  rawRoute?: string | null,
  rawArea?: string | null,
): ResolvedNavigation {
  const areaHint = normalizeArea(rawArea);
  const withoutHash = (rawRoute ?? "").trim().replace(/^#/, "");
  const [rawPathPart, rawQueryPart = ""] = withoutHash.split("?", 2);
  const queryParams = new URLSearchParams(rawQueryPart);
  const queryTenant = queryParams.get("tenant")?.trim() || undefined;
  const queryRecordId =
    queryParams.get("proposal")?.trim() ||
    queryParams.get("id")?.trim() ||
    queryParams.get("part")?.trim() ||
    queryParams.get("account")?.trim() ||
    undefined;

  const cleaned = rawPathPart.trim().replace(/^\/+/, "").replace(/\/+$/, "");

  if (!cleaned) {
    return areaHint
      ? {
          area: areaHint,
          destination: DEFAULT_BY_AREA[areaHint],
          tenant: queryTenant,
          recordId: queryRecordId,
        }
      : { tenant: queryTenant, recordId: queryRecordId };
  }

  const parts = cleaned.split("/").filter(Boolean);
  let tenant: string | undefined = queryTenant;
  let cursor = 0;

  const [first, second, third] = parts.slice(0, 3).map((part) => part.toLowerCase());
  if ((first === "tenants" || first === "t") && second) {
    tenant = decodeURIComponent(parts[1]);
    cursor = 2;
  } else if (KNOWN_TENANT_FOLLOWERS.has(second) && !ROUTE_ALIAS_MAP[first + "/" + second]) {
    // A full page after a company name takes precedence over a shortcut such as "field".
    if (!ROUTE_ALIAS_MAP[first] || (third && ROUTE_ALIAS_MAP[second + "/" + third])) {
      tenant = decodeURIComponent(parts[0]);
      cursor = 1;
    }
  }

  const rest = parts.slice(cursor);

  const path = rest.join("/");
  const lower = path.toLowerCase();
  const tab = queryParams.get("tab");
  const sales = ROUTE_ALIAS_MAP[lower] ?? lower;
  const day = queryParams.get("day");
  if (sales === "work.jobs" && tab === "recurring") {
    return { destination: "work.jobs", area: "work", tenant, rawPath: cleaned,
      navHints: { "bomcad.work.agreement": queryParams.get("agreement") || "all" } };
  }
  if (sales === "work.jobs" && validDate(day)) {
    const crew = queryParams.get("crew");
    return { destination: "work.jobs", area: "work", tenant, rawPath: cleaned,
      navHints: { "bomcad.work.calendarDate": day, ...(crew && { "bomcad.work.calendarCrew": crew }) } };
  }
  if (lower === "books/banking" || lower.startsWith("books/banking/")) {
    const register = rest[2]?.toLowerCase() === "register";
    const id = rest.slice(register ? 3 : 2).map(decodeURIComponent).join("/");
    const account = queryParams.get("account")?.trim();
    const action = register ? "register" : id ? "feed" : tab;
    if (id || account || action === "feed" || action === "register" || action === "cash") {
      return {
        destination: "books.banking", area: "books", tenant, rawPath: cleaned, recordId: id || undefined,
        navHints: {
          "bomcad.books.bankingAction": action === "feed" || action === "cash" ? action : "register",
          ...(id && { "bomcad.books.bankRecord": id }),
          ...(account && { "bomcad.books.bankAccount": account }),
        },
      };
    }
  }
  if (sales === "books.money-in" && tab && ["visits", "customers", "invoices", "farm", "batch", "crm"].includes(tab)) {
    return { destination: "books.money-in", area: "books", tenant, rawPath: cleaned,
      navHints: {
        "bomcad.books.moneyInTab": tab,
        ...(tab === "invoices" && queryParams.get("new") === "estimate" && { "bomcad.books.newEstimate": "1" }),
      } };
  }
  if (sales === "books.money-out" && tab && ["bills", "checks", "vendors", "landed", "1099"].includes(tab)) {
    return { destination: "books.money-out", area: "books", tenant, rawPath: cleaned,
      navHints: {
        "bomcad.books.moneyOutTab": tab,
        ...(tab === "bills" && queryParams.get("new") === "bill" && { "bomcad.books.newBill": "1" }),
      } };
  }
  if (sales === "ops.mes" && tab && ["bench", "orders", "stations", "oee"].includes(tab)) {
    return { destination: "ops.mes", area: "operations", tenant, recordId: queryRecordId, rawPath: cleaned,
      navHints: { "bomcad.mes.tab": tab } };
  }
  if (sales === "ops.inventory" && tab === "opening") {
    return { destination: "ops.inventory", area: "operations", tenant, rawPath: cleaned,
      navHints: { "bomcad.inventory.tab": "opening" } };
  }
  if (sales === "eng.parts" && (tab === "compare" || tab === "plate")) {
    const open = tab === "plate" ? queryParams.get("open") : null;
    const hint = open === "design" ? "file" : open === "flange" ? "flange" : "1";
    return { destination: "eng.parts", area: "engineering", tenant, rawPath: cleaned,
      navHints: { ["bomcad.parts." + tab]: hint } };
  }
  if (sales === "eng.materials" && (tab === "change" || tab === "builds")) {
    const example = queryParams.get("example");
    return { destination: "eng.materials", area: "engineering", tenant, rawPath: cleaned,
      navHints: { "bomcad.materials.tab": tab,
        ...(tab === "change" && example === "bracket" && { "bomcad.materials.example": example }) } };
  }
  const project = queryParams.get("project")?.trim();
  const ticket = /^work\/issues\/([^/]+)$/i.exec(path)?.[1];
  if ((sales === "work.issues" || ticket) && project) {
    return { destination: "work.issues", area: "work", tenant, rawPath: cleaned,
      recordId: ticket,
      navHints: { "bomcad.issues.focusProjectKey": project, ...(ticket && { "bomcad.issues.focusIssueKey": ticket }) } };
  }
  if (tab && (sales === "ops.quotes" || sales === "ops.sales") &&
      ["atp", "configurator", "customers", "price-lists", "new"].includes(tab)) {
    return { destination: sales, area: "operations", tenant, recordId: queryRecordId,
      rawPath: cleaned, navHints: { "bomcad.sales.tab": tab } };
  }
  if (VALID_DESTINATIONS.has(lower)) {
    const dest = lower as DestinationId;
    const meta = DESTINATIONS.find((d) => d.id === dest);
    const navHints = hintsForRouteAlias(lower, queryRecordId);
    return {
      destination: dest,
      area: meta?.area ?? areaHint,
      tenant,
      recordId: queryRecordId,
      rawPath: cleaned,
      ...(navHints ? { navHints } : {}),
    };
  }

  // Exact alias match (e.g. `mrp`, `books/money-out`, `approvals`, `eto-ecm`, `copilots`, `ledger`)
  const direct = Object.hasOwn(ROUTE_ALIAS_MAP, lower) ? ROUTE_ALIAS_MAP[lower] : undefined;
  if (direct) {
    if (lower === "overview" && areaHint === "books") {
      return {
        destination: "books.overview",
        area: "books",
        tenant,
        recordId: queryRecordId,
        rawPath: cleaned,
      };
    }
    const meta = DESTINATIONS.find((d) => d.id === direct);
    const navHints = hintsForRouteAlias(lower, queryRecordId);
    return {
      destination: direct,
      area: meta?.area ?? areaHint,
      tenant,
      recordId: queryRecordId,
      rawPath: cleaned,
      ...(navHints ? { navHints } : {}),
    };
  }

  // Area-prefixed alias match (e.g. area="books", route="review" -> books.reports)
  if (areaHint) {
    const combinedKey = `${areaHint}/${lower}`;
    const combined = ROUTE_ALIAS_MAP[combinedKey];
    if (combined) {
      const navHints = hintsForRouteAlias(combinedKey, queryRecordId) ?? hintsForRouteAlias(lower, queryRecordId);
      return {
        destination: combined,
        area: areaHint,
        tenant,
        recordId: queryRecordId,
        rawPath: cleaned,
        ...(navHints ? { navHints } : {}),
      };
    }
  }

  // Proposal deep links: `{area}/{company}/proposals/{id}` or `{area}/proposals/{id}` or `proposals/{id}`
  const proposalsIdx = rest.findIndex((seg) => seg.toLowerCase() === "proposals");
  if (proposalsIdx !== -1) {
    const recordFromPath = rest.slice(proposalsIdx + 1).map((s) => decodeURIComponent(s)).join("/") || undefined;
    return {
      destination: "ops.review",
      area: "operations",
      tenant,
      recordId: recordFromPath ?? queryRecordId,
      rawPath: cleaned,
    };
  }

  if (rest.length >= 3) {
    const threeSeg = `${rest[0].toLowerCase()}/${rest[1].toLowerCase()}/${rest[2].toLowerCase()}`;
    if (ROUTE_ALIAS_MAP[threeSeg]) {
      const dest = ROUTE_ALIAS_MAP[threeSeg];
      const meta = DESTINATIONS.find((d) => d.id === dest);
      const recordId = rest.slice(3).map((s) => decodeURIComponent(s)).join("/") || queryRecordId;
      const navHints = hintsForRouteAlias(threeSeg, recordId);
      return {
        destination: dest,
        area: meta?.area ?? areaHint,
        tenant,
        recordId,
        rawPath: cleaned,
        ...(navHints ? { navHints } : {}),
      };
    }
  }
  if (rest.length >= 2) {
    const twoSeg = `${rest[0].toLowerCase()}/${rest[1].toLowerCase()}`;
    if (ROUTE_ALIAS_MAP[twoSeg]) {
      const dest = ROUTE_ALIAS_MAP[twoSeg];
      const meta = DESTINATIONS.find((d) => d.id === dest);
      const recordId = rest.slice(2).map((s) => decodeURIComponent(s)).join("/") || queryRecordId;
      const navHints = hintsForRouteAlias(twoSeg, recordId);
      return {
        destination: dest,
        area: meta?.area ?? areaHint,
        tenant,
        recordId,
        rawPath: cleaned,
        ...(navHints ? { navHints } : {}),
      };
    }
  }
  if (rest.length >= 1) {
    const oneSeg = rest[0].toLowerCase();
    if (ROUTE_ALIAS_MAP[oneSeg]) {
      const dest = ROUTE_ALIAS_MAP[oneSeg];
      const meta = DESTINATIONS.find((d) => d.id === dest);
      const recordId = rest.slice(1).map((s) => decodeURIComponent(s)).join("/") || queryRecordId;
      const navHints = hintsForRouteAlias(oneSeg, recordId);
      return {
        destination: dest,
        area: meta?.area ?? areaHint,
        tenant,
        recordId,
        rawPath: cleaned,
        ...(navHints ? { navHints } : {}),
      };
    }
  }

  if (areaHint) {
    return {
      area: areaHint,
      destination: DEFAULT_BY_AREA[areaHint],
      tenant,
      recordId: queryRecordId,
      rawPath: cleaned,
    };
  }
  return { tenant, recordId: queryRecordId, rawPath: cleaned };
}

/**
 * Parses `bomcad://...` deep links emitted by Tauri (`bomcad://deep-link`), macOS, or Android.
 *
 * Examples:
 * - `bomcad://tenants/acme/books/invoices/INV-1001`
 * - `bomcad://operations/US01/proposals/PROP-42?tenant=acme`
 * - `bomcad://acme/operations/planning/md04/PLO-5012`
 * - `bomcad://open#operations/review?proposal=PROP-42&tenant=acme`
 * - `bomcad://3d/PM-0003`
 * - `bomcad://parts/PM-0001`
 */
export function parseBomcadDeepLink(rawUrl: string): ResolvedNavigation | null {
  const trimmed = rawUrl.trim();
  if (!/^bomcad:\/\//i.test(trimmed)) return null;

  const afterScheme = trimmed.replace(/^bomcad:\/\//i, "");
  const [beforeHash, hashPart = ""] = afterScheme.split("#", 2);
  const [pathPart, queryPart = ""] = beforeHash.split("?", 2);
  const queryParams = new URLSearchParams(queryPart);
  const recordFromQuery =
    queryParams.get("proposal") ||
    queryParams.get("part") ||
    queryParams.get("account") ||
    queryParams.get("id") ||
    undefined;

  // `bomcad://open#books/review` or `bomcad://open#operations/review?proposal=PROP-1` style
  if (pathPart.toLowerCase() === "open" && hashPart) {
    const fromHash = resolveRouteTarget(hashPart, queryParams.get("area"));
    return {
      ...fromHash,
      tenant: fromHash.tenant ?? queryParams.get("tenant") ?? undefined,
      recordId: fromHash.recordId ?? recordFromQuery,
    };
  }

  const resolved = resolveRouteTarget(beforeHash, queryParams.get("area"));

  return {
    ...resolved,
    tenant: resolved.tenant ?? queryParams.get("tenant") ?? undefined,
    recordId: resolved.recordId ?? recordFromQuery,
  };
}

/** The address a page is reached at, as the app writes it while a person moves around. */
export function addressOf(destination: DestinationId, readHint?: (key: string) => string | undefined): string {
  const route = "#" + DESTINATIONS.find(d => d.id === destination)!.route.slice(1);
  const focus = recordFocus.get(destination);
  const id = focus && readHint?.(focus);
  return id ? route + "/" + encodeURIComponent(id) : route;
}
