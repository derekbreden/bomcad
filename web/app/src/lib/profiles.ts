/**
 * Business-Profile Workspace Configuration Matrix
 *
 * Tailors navigation visibility, default routes, plain-English labels, CPA export profile,
 * and HANA tab gating across all 6 Bomcad business profiles while strictly preserving the
 * 3-Area Level-1 tab switcher (`Engineering`, `Operations`, `Books`) and allowing power users
 * to opt into "Show all workspaces".
 */

import type { BomcadArea, BusinessProfile, DestinationId } from "../types/domain";

export const SHOW_ALL_WORKSPACES_STORAGE_KEY = "bomcad.ui.showAllWorkspaces";

export type BusinessProfileAlias =
  | BusinessProfile
  | "general"
  | "hardware_gizmo"
  | "enterprise_manufacturing";

export type CpaProfileShortKey =
  | "farm"
  | "service"
  | "general"
  | "hardware"
  | "cnc"
  | "enterprise";

export interface ProfileCopyHints {
  moneyInPrimaryActionLabel: string;
  moneyInSummarySubtitle: string;
  moneyOutDefaultPayeePlaceholder: string;
  booksOverviewActionLabel: string;
  booksOverviewActionRoute: DestinationId;
  enterpriseDimensionLabel: string;
  taxScheduleLabel: string;
}

export interface ProfileWorkspaceConfig {
  profile: BusinessProfile;
  label: string;
  shortLabel: string;
  defaultArea: BomcadArea;
  defaultRoute: DestinationId;
  /** Alias for `defaultRoute` used after `CreateTenantModal` provisions a new vault. */
  postCreateDestination: DestinationId;
  recommendedRoutes: DestinationId[];
  hiddenByDefaultRoutes: DestinationId[];
  primaryDestinationsByArea: Record<BomcadArea, DestinationId[]>;
  secondaryDestinationsByArea: Record<BomcadArea, DestinationId[]>;
  /** True when the workspace uses the calm Books-first shell (`ag_farm` / `local_service` unless `showAllWorkspaces`). */
  isCalmBooksFirst: boolean;
  /** True when the company code badge (e.g. `US01`) should be shown in the sidebar header. */
  showCompanyCodeBadge: boolean;
  /** True when the Topbar `Agents` button should be displayed directly instead of inside the user menu. */
  showTopbarAgentsButton: boolean;
  /** True when SAP HANA sandbox tabs should be visible for this tenant/profile. */
  showHanaTabs: boolean;
  /** True when the "(21)" entity count badge should be shown on Master Data. */
  showMasterCountBadge: boolean;
  /** True when Form 4136 off-road fuel tax credit panel should be shown. */
  showFuelTaxCredit: boolean;
  /** True when recurring lawn/field service CRM route tools should be emphasized. */
  showServiceCrmRoutes: boolean;
  /** True when Additive / 3D-Print FFF mode tab is relevant in Engineering -> CNC/Additive. */
  showAdditive3dPrintTab: boolean;
  /** Default Money In tab key (`"routes"` for `local_service`, `"invoices"` otherwise). */
  defaultMoneyInTab: "invoices" | "routes";
  /** Compat alias matching `MoneyInView` subtab ids (`"batch"` vs `"invoices"`). */
  defaultMoneyInSubtab: "batch" | "invoices";
  /** Short CPA profile key (`ag_farm` -> `"farm"`, etc.). */
  defaultCpaProfile: CpaProfileShortKey;
  /** Canonical backend query value sent to `/exports/accountant/download?profile=...`. */
  cpaZipProfileParam: BusinessProfile;
  /** Plain-English destination label overrides for this profile (keeps core labels intact). */
  destinationLabelOverrides: Partial<Record<DestinationId, string>>;
  copy: ProfileCopyHints;
}

export interface ProfileConfigOptions {
  isLive?: boolean;
  hasHanaSandbox?: boolean;
  isOfflineHanaTenant?: boolean;
  showAllWorkspaces?: boolean;
}

const ALL_ENG_DESTINATIONS: DestinationId[] = [
  "eng.parts",
  "eng.cnc",
  "eng.materials",
  "eng.fit",
  "eng.eco",
];

const ALL_OPS_DESTINATIONS: DestinationId[] = [
  "ops.overview",
  "ops.review",
  "ops.planning",
  "ops.inventory",
  "ops.mes",
  "ops.quality",
  "ops.sales",
  "ops.master",
  "ops.integrations",
];

const ALL_BOOKS_DESTINATIONS: DestinationId[] = [
  "books.overview",
  "books.money-in",
  "books.money-out",
  "books.banking",
  "books.reports",
  "books.assets-tax",
];

const ALL_DESTINATIONS: DestinationId[] = [
  ...ALL_ENG_DESTINATIONS,
  ...ALL_OPS_DESTINATIONS,
  ...ALL_BOOKS_DESTINATIONS,
];

/**
 * Normalizes canonical profile keys and friendly aliases (`general`, `hardware_gizmo`,
 * `enterprise_manufacturing`) into the 6 canonical Rust `BusinessProfile` values.
 */
export function normalizeBusinessProfile(raw: string | null | undefined): BusinessProfile {
  const key = (raw ?? "").trim().toLowerCase();
  switch (key) {
    case "ag_farm":
    case "farm":
    case "agriculture":
      return "ag_farm";
    case "local_service":
    case "service":
    case "field_service":
      return "local_service";
    case "hardware_d2c":
    case "hardware_gizmo":
    case "hardware":
    case "d2c":
      return "hardware_d2c";
    case "cnc_job_shop":
    case "cnc":
    case "job_shop":
      return "cnc_job_shop";
    case "enterprise_mfg":
    case "enterprise_manufacturing":
    case "enterprise":
      return "enterprise_mfg";
    case "smb_general":
    case "general":
    default:
      return "smb_general";
  }
}

/**
 * T8 Safeguard: Determines whether a live `/hana/coverage` response represents an active
 * HANA sandbox. Returns `false` for mocked-live empty `{}` responses so non-HANA tenants
 * never display bogus HANA badges or tabs.
 */
export function isHanaActiveFromCoverage(
  coverage: Record<string, unknown> | null | undefined,
): boolean {
  if (!coverage || typeof coverage !== "object") return false;
  const tablesDiscovered = Number(coverage.tables_discovered ?? 0);
  if (Number.isFinite(tablesDiscovered) && tablesDiscovered > 0) {
    return true;
  }
  const mandt = coverage.mandt;
  return typeof mandt === "string" && mandt.trim().length > 0;
}

interface StaticProfileSpec {
  label: string;
  shortLabel: string;
  defaultArea: BomcadArea;
  defaultRoute: DestinationId;
  recommendedRoutes: DestinationId[];
  defaultMoneyInTab: "invoices" | "routes";
  defaultMoneyInSubtab: "batch" | "invoices";
  defaultCpaProfile: CpaProfileShortKey;
  showMasterCountBadge: boolean;
  showFuelTaxCredit: boolean;
  showServiceCrmRoutes: boolean;
  showAdditive3dPrintTab: boolean;
  destinationLabelOverrides: Partial<Record<DestinationId, string>>;
  copy: ProfileCopyHints;
}

const PROFILE_SPECS: Record<BusinessProfile, StaticProfileSpec> = {
  ag_farm: {
    label: "Farm / Agriculture (Schedule F)",
    shortLabel: "Ag / Schedule F",
    defaultArea: "books",
    defaultRoute: "books.overview",
    recommendedRoutes: [
      "books.overview",
      "books.money-in",
      "books.money-out",
      "books.banking",
      "books.reports",
      "books.assets-tax",
      "ops.overview",
      "ops.review",
      "ops.master",
      "ops.integrations",
    ],
    defaultMoneyInTab: "invoices",
    defaultMoneyInSubtab: "invoices",
    defaultCpaProfile: "farm",
    showMasterCountBadge: false,
    showFuelTaxCredit: true,
    showServiceCrmRoutes: false,
    showAdditive3dPrintTab: false,
    destinationLabelOverrides: {
      "books.assets-tax": "Equipment, Loans & Tax",
      "ops.master": "Contacts & Accounts",
    },
    copy: {
      moneyInPrimaryActionLabel: "Record Grain / Livestock Sale",
      moneyInSummarySubtitle: "Elevator grain settlements, livestock sales, and customer invoices",
      moneyOutDefaultPayeePlaceholder: "e.g. Frontier Ag Co-op",
      booksOverviewActionLabel: "Open Schedule F Reports",
      booksOverviewActionRoute: "books.reports",
      enterpriseDimensionLabel: "Crop / Livestock Enterprise",
      taxScheduleLabel: "Schedule F (Form 1040)",
    },
  },
  local_service: {
    label: "Local Service",
    shortLabel: "Local Service",
    defaultArea: "books",
    defaultRoute: "books.overview",
    recommendedRoutes: [
      "books.overview",
      "books.money-in",
      "books.money-out",
      "books.banking",
      "books.reports",
      "books.assets-tax",
      "ops.overview",
      "ops.review",
      "ops.master",
      "ops.integrations",
    ],
    defaultMoneyInTab: "routes",
    defaultMoneyInSubtab: "batch",
    defaultCpaProfile: "service",
    showMasterCountBadge: false,
    showFuelTaxCredit: true,
    showServiceCrmRoutes: true,
    showAdditive3dPrintTab: false,
    destinationLabelOverrides: {
      "ops.master": "Customers, Vendors & Catalog",
    },
    copy: {
      moneyInPrimaryActionLabel: "Run Friday Batch Invoicing",
      moneyInSummarySubtitle: "Recurring routes, mobile field visits, estimates, and customer invoices",
      moneyOutDefaultPayeePlaceholder: "e.g. SiteOne Landscape Supply",
      booksOverviewActionLabel: "Friday Batch Billing",
      booksOverviewActionRoute: "books.money-in",
      enterpriseDimensionLabel: "Crew / Service Line",
      taxScheduleLabel: "Schedule C / Form 1120-S",
    },
  },
  smb_general: {
    label: "General SMB",
    shortLabel: "General SMB",
    defaultArea: "books",
    defaultRoute: "books.overview",
    recommendedRoutes: [
      "books.overview",
      "books.money-in",
      "books.money-out",
      "books.banking",
      "books.reports",
      "books.assets-tax",
      "ops.overview",
      "ops.review",
      "ops.inventory",
      "ops.sales",
      "ops.master",
      "ops.integrations",
    ],
    defaultMoneyInTab: "invoices",
    defaultMoneyInSubtab: "invoices",
    defaultCpaProfile: "general",
    showMasterCountBadge: false,
    showFuelTaxCredit: false,
    showServiceCrmRoutes: false,
    showAdditive3dPrintTab: false,
    destinationLabelOverrides: {
      "ops.master": "Master Records",
    },
    copy: {
      moneyInPrimaryActionLabel: "New Customer Invoice",
      moneyInSummarySubtitle: "Estimates, invoices, customer payments, and credit memos",
      moneyOutDefaultPayeePlaceholder: "e.g. Office & Operating Vendor",
      booksOverviewActionLabel: "Open Financial Statements",
      booksOverviewActionRoute: "books.reports",
      enterpriseDimensionLabel: "Department / Project",
      taxScheduleLabel: "General SMB (Schedule C / 1120-S)",
    },
  },
  hardware_d2c: {
    label: "Hardware / D2C Maker",
    shortLabel: "Hardware / D2C",
    defaultArea: "engineering",
    defaultRoute: "eng.parts",
    recommendedRoutes: [
      "eng.parts",
      "eng.cnc",
      "eng.materials",
      "eng.fit",
      "eng.eco",
      "ops.overview",
      "ops.review",
      "ops.inventory",
      "ops.mes",
      "ops.sales",
      "ops.master",
      "ops.integrations",
      "books.overview",
      "books.money-in",
      "books.money-out",
      "books.banking",
      "books.reports",
      "books.assets-tax",
    ],
    defaultMoneyInTab: "invoices",
    defaultMoneyInSubtab: "invoices",
    defaultCpaProfile: "hardware",
    showMasterCountBadge: true,
    showFuelTaxCredit: false,
    showServiceCrmRoutes: false,
    showAdditive3dPrintTab: true,
    destinationLabelOverrides: {
      "eng.cnc": "CNC & 3D Print",
    },
    copy: {
      moneyInPrimaryActionLabel: "New Sales Invoice / Pre-Order",
      moneyInSummarySubtitle: "D2C payouts, wholesale invoices, deposits, and warranty RMAs",
      moneyOutDefaultPayeePlaceholder: "e.g. Shenzhen PCB & Enclosure Co.",
      booksOverviewActionLabel: "Open Hardware P&L & COGS",
      booksOverviewActionRoute: "books.reports",
      enterpriseDimensionLabel: "Product Line / Batch",
      taxScheduleLabel: "Hardware Inventory & COGS (Form 1125-A)",
    },
  },
  cnc_job_shop: {
    label: "CNC Job Shop",
    shortLabel: "CNC Job Shop",
    defaultArea: "operations",
    defaultRoute: "ops.overview",
    recommendedRoutes: [
      "eng.parts",
      "eng.cnc",
      "eng.materials",
      "eng.fit",
      "eng.eco",
      "ops.overview",
      "ops.review",
      "ops.planning",
      "ops.inventory",
      "ops.mes",
      "ops.quality",
      "ops.sales",
      "ops.master",
      "ops.integrations",
      "books.overview",
      "books.money-in",
      "books.money-out",
      "books.banking",
      "books.reports",
      "books.assets-tax",
    ],
    defaultMoneyInTab: "invoices",
    defaultMoneyInSubtab: "invoices",
    defaultCpaProfile: "cnc",
    showMasterCountBadge: true,
    showFuelTaxCredit: false,
    showServiceCrmRoutes: false,
    showAdditive3dPrintTab: true,
    destinationLabelOverrides: {},
    copy: {
      moneyInPrimaryActionLabel: "New Job Invoice",
      moneyInSummarySubtitle: "Progress billing, finished job invoices, and customer payments",
      moneyOutDefaultPayeePlaceholder: "e.g. Midwest Bar Stock & Anodizing",
      booksOverviewActionLabel: "Open Job-Shop P&L",
      booksOverviewActionRoute: "books.reports",
      enterpriseDimensionLabel: "Work Order / Customer Job",
      taxScheduleLabel: "Manufacturing / Job-Shop CPA Pack",
    },
  },
  enterprise_mfg: {
    label: "Enterprise Multi-Plant Manufacturing",
    shortLabel: "Enterprise Mfg",
    defaultArea: "operations",
    defaultRoute: "ops.overview",
    recommendedRoutes: [...ALL_DESTINATIONS],
    defaultMoneyInTab: "invoices",
    defaultMoneyInSubtab: "invoices",
    defaultCpaProfile: "enterprise",
    showMasterCountBadge: true,
    showFuelTaxCredit: false,
    showServiceCrmRoutes: false,
    showAdditive3dPrintTab: true,
    destinationLabelOverrides: {},
    copy: {
      moneyInPrimaryActionLabel: "New Customer Invoice",
      moneyInSummarySubtitle: "AR billing, intercompany settlements, and milestone invoicing",
      moneyOutDefaultPayeePlaceholder: "e.g. Tier-1 Component Supplier",
      booksOverviewActionLabel: "Consolidated Statements",
      booksOverviewActionRoute: "books.reports",
      enterpriseDimensionLabel: "Plant / Profit Center / WBS",
      taxScheduleLabel: "Multi-Entity GAAP / IFRS Pack",
    },
  },
};

export function getProfileConfig(
  profileInput: BusinessProfileAlias | string | null | undefined,
  opts: ProfileConfigOptions = {},
): ProfileWorkspaceConfig {
  const profile = normalizeBusinessProfile(profileInput);
  const spec = PROFILE_SPECS[profile];
  const isLive = opts.isLive ?? false;
  const hasHanaSandbox = opts.hasHanaSandbox ?? false;
  const isOfflineHanaTenant = opts.isOfflineHanaTenant ?? false;
  const showAll = opts.showAllWorkspaces ?? false;

  // In offline Studio Preview or when user explicitly opts into "Show all workspaces",
  // keep all destinations primary so existing offline preview tests & power users have 1-click access.
  const recommendedSet = new Set<DestinationId>(
    showAll || !isLive ? ALL_DESTINATIONS : spec.recommendedRoutes,
  );

  const splitArea = (ids: DestinationId[]) => {
    const primary: DestinationId[] = [];
    const secondary: DestinationId[] = [];
    for (const id of ids) {
      if (recommendedSet.has(id)) primary.push(id);
      else secondary.push(id);
    }
    return { primary, secondary };
  };

  const eng = splitArea(ALL_ENG_DESTINATIONS);
  const ops = splitArea(ALL_OPS_DESTINATIONS);
  const books = splitArea(ALL_BOOKS_DESTINATIONS);

  const hiddenByDefaultRoutes: DestinationId[] = [
    ...eng.secondary,
    ...ops.secondary,
    ...books.secondary,
  ];

  // HANA tabs are visible ONLY when a live HANA sandbox is active or in offline HANA preview.
  const showHanaTabs = hasHanaSandbox || (!isLive && isOfflineHanaTenant);

  const isCalmBooksFirst =
    !showAll && (profile === "ag_farm" || profile === "local_service");
  const showCompanyCodeBadge = showAll || profile === "enterprise_mfg";
  const showTopbarAgentsButton =
    !isLive ||
    showAll ||
    profile === "hardware_d2c" ||
    profile === "cnc_job_shop" ||
    profile === "enterprise_mfg";

  // Preserve offline preview default `"batch"` / `"routes"` on Money In for existing tests.
  const defaultMoneyInTab = !isLive ? "routes" : spec.defaultMoneyInTab;
  const defaultMoneyInSubtab = !isLive ? "batch" : spec.defaultMoneyInSubtab;

  return {
    profile,
    label: spec.label,
    shortLabel: spec.shortLabel,
    defaultArea: spec.defaultArea,
    defaultRoute: spec.defaultRoute,
    postCreateDestination: spec.defaultRoute,
    recommendedRoutes: [...recommendedSet],
    hiddenByDefaultRoutes,
    primaryDestinationsByArea: {
      engineering: eng.primary,
      operations: ops.primary,
      books: books.primary,
    },
    secondaryDestinationsByArea: {
      engineering: eng.secondary,
      operations: ops.secondary,
      books: books.secondary,
    },
    isCalmBooksFirst,
    showCompanyCodeBadge,
    showTopbarAgentsButton,
    showHanaTabs,
    showMasterCountBadge: !isLive || spec.showMasterCountBadge,
    showFuelTaxCredit: !isLive || spec.showFuelTaxCredit,
    showServiceCrmRoutes: !isLive || spec.showServiceCrmRoutes,
    showAdditive3dPrintTab: spec.showAdditive3dPrintTab,
    defaultMoneyInTab,
    defaultMoneyInSubtab,
    defaultCpaProfile: spec.defaultCpaProfile,
    cpaZipProfileParam: profile,
    destinationLabelOverrides: spec.destinationLabelOverrides,
    copy: spec.copy,
  };
}

export function getDestinationDisplayLabel(
  destId: DestinationId,
  defaultLabel: string,
  profileInput: BusinessProfileAlias | string | null | undefined,
  isLive = true,
): string {
  if (!isLive) return defaultLabel;
  const profile = normalizeBusinessProfile(profileInput);
  return PROFILE_SPECS[profile].destinationLabelOverrides[destId] ?? defaultLabel;
}

export function readShowAllWorkspacesPreference(): boolean {
  try {
    return localStorage.getItem(SHOW_ALL_WORKSPACES_STORAGE_KEY) === "1";
  } catch {
    return false;
  }
}

export function writeShowAllWorkspacesPreference(showAll: boolean): void {
  try {
    if (showAll) {
      localStorage.setItem(SHOW_ALL_WORKSPACES_STORAGE_KEY, "1");
    } else {
      localStorage.removeItem(SHOW_ALL_WORKSPACES_STORAGE_KEY);
    }
  } catch {
    // Ignore restricted storage contexts.
  }
}
