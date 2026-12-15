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
  moneyOutDefaultPayeePlaceholder: string;
  taxScheduleLabel: string;
}

/** A Money In tab: farm registers, batch billing, invoices, customers, field visits, service CRM. */
export type BooksMoneyInTab = "farm" | "batch" | "invoices" | "customers" | "visits" | "crm";

/** Prior bookkeeping a company brings into Books. */
export type BooksImportSource = "pcmars" | "quickbooks";

export type BooksEntityType = "sole_prop" | "llc" | "partnership" | "s_corp" | "c_corp";

/**
 * Where a company's Books open and what new records start with, by the kind of company.
 * Books views read these rather than deciding by company kind themselves.
 */
export interface ProfileBooksDefaults {
  /** Accounting basis the overview and reports open on. */
  basis: "cash" | "accrual";
  /** Money In tabs in the order shown. Money In opens on the first. */
  moneyInTabs: BooksMoneyInTab[];
  /** The Books overview shortcut into Money In. */
  moneyInShortcut: { label: string; detail: string };
  /** True when the company files Schedule F: Reports & CPA carry it and open on it. */
  scheduleF: boolean;
  /** Prior books the import reads, in the order offered. The first is selected. */
  importSources: BooksImportSource[];
  /** Accounts a new expense line is coded to. The first one in the chart is used. */
  expenseAccounts: string[];
  /** Accounts a new income line is coded to. The first one in the chart is used. */
  revenueAccounts: string[];
  /** True when the CPA package includes the extended schedules unless unticked. */
  cpaExtendedSchedules: boolean;
  /** True when Money Out carries landed cost (freight and duty onto received inventory). */
  landedCost: boolean;
  /** Federal payroll return and cost center a payroll import starts with. */
  payrollForm: "941" | "943";
  payrollCostCenter: string;
  /** Entity type the company tax details start with. */
  entityType: BooksEntityType;
  /** True when a new customer starts tax-exempt. */
  customerTaxExempt: boolean;
  /** True when a new invoice line starts as a service line. */
  invoiceLineIsService: boolean;
  /** Item category a destination sales tax quote uses. */
  salesTaxCategory: "agricultural_input" | "lawn_care_maintenance" | "tangible_goods";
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
  /** True when Additive / 3D-Print FFF mode tab is relevant in Engineering -> CNC/Additive. */
  showAdditive3dPrintTab: boolean;
  books: ProfileBooksDefaults;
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
  "ops.purchasing",
  "ops.mes",
  "ops.quality",
  "ops.sales",
  "ops.escalations",
  "ops.issues",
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
  defaultCpaProfile: CpaProfileShortKey;
  showMasterCountBadge: boolean;
  showFuelTaxCredit: boolean;
  showAdditive3dPrintTab: boolean;
  destinationLabelOverrides: Partial<Record<DestinationId, string>>;
  copy: ProfileCopyHints;
  books: ProfileBooksDefaults;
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
    ],
    defaultCpaProfile: "farm",
    showMasterCountBadge: false,
    showFuelTaxCredit: true,
    showAdditive3dPrintTab: false,
    destinationLabelOverrides: {
      "books.assets-tax": "Equipment, Loans & Tax",
      "ops.master": "Contacts & Accounts",
    },
    copy: {
      moneyOutDefaultPayeePlaceholder: "e.g. Frontier Ag Co-op",
      taxScheduleLabel: "Schedule F (Form 1040)",
    },
    books: {
      basis: "cash",
      moneyInTabs: ["farm", "invoices", "customers"],
      moneyInShortcut: {
        label: "Grain sales & money in",
        detail: "Scale tickets, grain contracts, co-op patronage & CCC loans",
      },
      scheduleF: true,
      importSources: ["pcmars", "quickbooks"],
      expenseAccounts: ["6280", "6329"],
      revenueAccounts: ["4120", "4000"],
      cpaExtendedSchedules: true,
      landedCost: false,
      payrollForm: "943",
      payrollCostCenter: "FARM-OPS",
      entityType: "sole_prop",
      customerTaxExempt: true,
      invoiceLineIsService: false,
      salesTaxCategory: "agricultural_input",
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
    ],
    defaultCpaProfile: "service",
    showMasterCountBadge: false,
    showFuelTaxCredit: true,
    showAdditive3dPrintTab: false,
    destinationLabelOverrides: {
      "ops.master": "Customers, Vendors & Catalog",
    },
    copy: {
      moneyOutDefaultPayeePlaceholder: "e.g. SiteOne Landscape Supply",
      taxScheduleLabel: "Schedule C / Form 1120-S",
    },
    books: {
      basis: "cash",
      moneyInTabs: ["batch", "invoices", "customers", "visits", "crm"],
      moneyInShortcut: {
        label: "Friday batch billing",
        detail: "Recurring routes, field visits & customer invoices",
      },
      scheduleF: false,
      importSources: ["quickbooks"],
      expenseAccounts: ["6320"],
      revenueAccounts: ["4000"],
      cpaExtendedSchedules: true,
      landedCost: false,
      payrollForm: "941",
      payrollCostCenter: "OPS-MAIN",
      entityType: "llc",
      customerTaxExempt: false,
      invoiceLineIsService: true,
      salesTaxCategory: "lawn_care_maintenance",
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
      "ops.purchasing",
      "ops.sales",
      "ops.escalations",
      "ops.issues",
      "ops.master",
      "ops.integrations",
    ],
    defaultCpaProfile: "general",
    showMasterCountBadge: false,
    showFuelTaxCredit: false,
    showAdditive3dPrintTab: false,
    destinationLabelOverrides: {
      "ops.master": "Master Records",
    },
    copy: {
      moneyOutDefaultPayeePlaceholder: "e.g. Office & Operating Vendor",
      taxScheduleLabel: "General SMB (Schedule C / 1120-S)",
    },
    books: {
      basis: "accrual",
      moneyInTabs: ["invoices", "customers"],
      moneyInShortcut: {
        label: "Invoices & money in",
        detail: "Estimates, invoices, deposits & customer payments",
      },
      scheduleF: false,
      importSources: ["quickbooks"],
      expenseAccounts: ["6320"],
      revenueAccounts: ["4000"],
      cpaExtendedSchedules: false,
      landedCost: true,
      payrollForm: "941",
      payrollCostCenter: "OPS-MAIN",
      entityType: "llc",
      customerTaxExempt: false,
      invoiceLineIsService: false,
      salesTaxCategory: "tangible_goods",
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
      "ops.planning",
      "ops.inventory",
      "ops.purchasing",
      "ops.mes",
      "ops.quality",
      "ops.sales",
      "ops.escalations",
      "ops.issues",
      "ops.master",
      "ops.integrations",
      "books.overview",
      "books.money-in",
      "books.money-out",
      "books.banking",
      "books.reports",
      "books.assets-tax",
    ],
    defaultCpaProfile: "hardware",
    showMasterCountBadge: true,
    showFuelTaxCredit: false,
    showAdditive3dPrintTab: true,
    destinationLabelOverrides: {
      "eng.cnc": "CNC & 3D Print",
    },
    copy: {
      moneyOutDefaultPayeePlaceholder: "e.g. Shenzhen PCB & Enclosure Co.",
      taxScheduleLabel: "Hardware Inventory & COGS (Form 1125-A)",
    },
    books: {
      basis: "accrual",
      moneyInTabs: ["invoices", "customers"],
      moneyInShortcut: {
        label: "Invoices & money in",
        detail: "Wholesale invoices, pre-order deposits & customer payments",
      },
      scheduleF: false,
      importSources: ["quickbooks"],
      expenseAccounts: ["6320"],
      revenueAccounts: ["4000"],
      cpaExtendedSchedules: false,
      landedCost: true,
      payrollForm: "941",
      payrollCostCenter: "OPS-MAIN",
      entityType: "c_corp",
      customerTaxExempt: false,
      invoiceLineIsService: false,
      salesTaxCategory: "tangible_goods",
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
      "ops.purchasing",
      "ops.mes",
      "ops.quality",
      "ops.sales",
      "ops.escalations",
      "ops.issues",
      "ops.master",
      "ops.integrations",
      "books.overview",
      "books.money-in",
      "books.money-out",
      "books.banking",
      "books.reports",
      "books.assets-tax",
    ],
    defaultCpaProfile: "cnc",
    showMasterCountBadge: true,
    showFuelTaxCredit: false,
    showAdditive3dPrintTab: true,
    destinationLabelOverrides: {},
    copy: {
      moneyOutDefaultPayeePlaceholder: "e.g. Midwest Bar Stock & Anodizing",
      taxScheduleLabel: "Manufacturing / Job-Shop CPA Pack",
    },
    books: {
      basis: "accrual",
      moneyInTabs: ["invoices", "customers"],
      moneyInShortcut: {
        label: "Invoices & money in",
        detail: "Job invoices, progress billing & customer payments",
      },
      scheduleF: false,
      importSources: ["quickbooks"],
      expenseAccounts: ["6420"],
      revenueAccounts: ["4000"],
      cpaExtendedSchedules: false,
      landedCost: true,
      payrollForm: "941",
      payrollCostCenter: "OPS-MAIN",
      entityType: "s_corp",
      customerTaxExempt: false,
      invoiceLineIsService: false,
      salesTaxCategory: "tangible_goods",
    },
  },
  enterprise_mfg: {
    label: "Enterprise Multi-Plant Manufacturing",
    shortLabel: "Enterprise Mfg",
    defaultArea: "operations",
    defaultRoute: "ops.overview",
    recommendedRoutes: [...ALL_DESTINATIONS],
    defaultCpaProfile: "enterprise",
    showMasterCountBadge: true,
    showFuelTaxCredit: false,
    showAdditive3dPrintTab: true,
    destinationLabelOverrides: {},
    copy: {
      moneyOutDefaultPayeePlaceholder: "e.g. Tier-1 Component Supplier",
      taxScheduleLabel: "Multi-Entity GAAP / IFRS Pack",
    },
    books: {
      basis: "accrual",
      moneyInTabs: ["invoices", "customers"],
      moneyInShortcut: {
        label: "Invoices & money in",
        detail: "Customer invoices, milestone billing & intercompany settlements",
      },
      scheduleF: false,
      importSources: ["quickbooks"],
      expenseAccounts: ["6150"],
      revenueAccounts: ["4000"],
      cpaExtendedSchedules: false,
      landedCost: true,
      payrollForm: "941",
      payrollCostCenter: "OPS-MAIN",
      entityType: "c_corp",
      customerTaxExempt: false,
      invoiceLineIsService: false,
      salesTaxCategory: "tangible_goods",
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
    showAdditive3dPrintTab: spec.showAdditive3dPrintTab,
    books: spec.books,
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
