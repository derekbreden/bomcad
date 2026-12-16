import { DEST_SAP_TCODE, studioFor } from "../lib/studios";
import { useServerStatus } from "../api/useServerStatus";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { ArrowRight, HardDrive, Plus, Search, SlidersHorizontal, SunMoon, Terminal } from "lucide-react";
import { bomcadApi } from "../api/client";
import { formatMoney, formatShortDate, todayIsoDate } from "../lib/format";
import { customerSearchText, quoteSearchText } from "../areas/operations/customerSearch";
import { formatStatusLabel } from "../lib/enumLabels";
import { billKey, billSearchText, billStatus, extractLiveBills, vendorBillQuery } from "../areas/books/vendorBills";
import { formatIssueStatusLabel } from "../areas/issues/issueLabels";
import { jobSearchText, jobStatus, useJobs, visitWhen, workBoard } from "../areas/issues/work";
import { ticketMatch, useTicketSearch } from "../areas/issues/ticketSearch";
import { useAppState, useCapabilities } from "../state/AppStateContext";
import { DESTINATIONS, type DestinationId } from "../types/domain";
import { recordRoute, type RecordKind } from "../lib/records";
import { DEMO_ENGINEERING_PARTS, DEMO_INVOICES, DEMO_PROPOSALS } from "../data/demoWorkspace";
import { isHanaSandboxTenant } from "../data/hanaSandboxData";
import { emitNavHints } from "../lib/navHints";
import { useShowSapCodes } from "../lib/preferences";
import { getDestinationDisplayLabel, getProfileConfig } from "../lib/profiles";

interface CommandPaletteProps {
  onOpenBackupRestore?: () => void;
}

interface CommandEntry {
  id: string;
  group: string;
  label: string;
  detail: string;
  keywords: string;
  tcode?: string;
  tcodeAliases?: string[];
  showWhenEmpty?: boolean;
  run: () => void;
}

interface TcodeShortcutDef {
  id: string;
  code: string;
  aliases?: string[];
  group: string;
  label: string;
  detail: string;
  destination: DestinationId;
  sessionHints?: Record<string, string>;
  extraKeywords?: string;
}

const SAP_TCODE_SHORTCUTS: TcodeShortcutDef[] = [
  // Sales
  {
    id: "tcode-va01",
    code: "VA01",
    aliases: ["VA02", "VA03", "V.02"],
    group: "SALES",
    label: "Sales Orders & Readiness Checks",
    detail: "Create, edit, and clear incomplete sales orders",
    destination: "ops.sales",
    sessionHints: { "bomcad.sales.tab": "orders" },
    extraKeywords: "sales order incomplete va01 va02 va03 v.02 v02 backlog ship",
  },
  {
    id: "tcode-vkm3",
    code: "VKM3",
    group: "APPROVALS",
    label: "Credit Release & Approvals",
    detail: "Review and release held sales orders and pending approvals",
    destination: "ops.review",
    extraKeywords: "vkm3 credit hold release approval review block",
  },
  {
    id: "tcode-cu50",
    code: "CU50",
    group: "SALES",
    label: "3D Variant Configurator",
    detail: "Configure custom product variants with constraint checks and 3D preview",
    destination: "ops.quotes",
    sessionHints: { "bomcad.sales.tab": "configurator" },
    extraKeywords: "cu50 variant configurator cpq 3d options",
  },
  {
    id: "tcode-co09",
    code: "CO09",
    group: "SALES",
    label: "Multi-Plant Availability",
    detail: "Check available stock across plants and arrange transfers",
    destination: "ops.sales",
    sessionHints: { "bomcad.sales.tab": "atp" },
    extraKeywords: "co09 atp ctp multi-plant promise rescue transfer sto availability",
  },
  {
    id: "tcode-xd03",
    code: "XD03",
    group: "SALES",
    label: "Customer Account Overview",
    detail: "Inspect customer credit limits, contacts, quotes, orders, and open balances",
    destination: "ops.sales",
    sessionHints: { "bomcad.sales.tab": "customer360" },
    extraKeywords: "xd03 customer 360 profile contacts credit limit exposure",
  },
  {
    id: "tcode-vk11",
    code: "VK11",
    group: "SALES",
    label: "Sales Price Lists & Margin Floors",
    detail: "Manage tiered volume price lists, discounts, and margin checks",
    destination: "ops.quotes",
    sessionHints: { "bomcad.sales.tab": "price-lists" },
    extraKeywords: "vk11 price list volume tier discount margin lookup",
  },
  {
    id: "tcode-fbl5n",
    code: "FBL5N",
    group: "BOOKS",
    label: "Open Customer Receivables",
    detail: "View open customer invoices, balances due, and incoming payments",
    destination: "books.money-in",
    extraKeywords: "fbl5n open ar accounts receivable invoices customer balances",
  },
  // Planning, Operations, Purchasing & Engineering
  {
    id: "tcode-mm02",
    code: "MM02",
    aliases: ["MM03"],
    group: "MASTER DATA",
    label: "Item & Part Catalog",
    detail: "View and maintain part definitions, costs, units, and plant planning settings",
    destination: "ops.master",
    sessionHints: { "bomcad.master.kind": "items" },
    extraKeywords: "mm02 mm03 material master items parts catalog sku",
  },
  {
    id: "tcode-md04",
    code: "MD04",
    aliases: ["MD01N"],
    group: "PLANNING",
    label: "MRP Supply & Demand",
    detail: "Review supply and demand schedules and run material planning",
    destination: "ops.planning",
    sessionHints: { "bomcad.planning.tab": "md04" },
    extraKeywords: "md04 md01n mrp planning stock requirements shortage pegged",
  },
  {
    id: "tcode-md07",
    code: "MD07",
    group: "PLANNING",
    label: "Planning Exceptions",
    detail: "Review expedite, defer, and cancel rescheduling alerts",
    destination: "ops.planning",
    sessionHints: { "bomcad.planning.tab": "md07" },
    extraKeywords: "md07 mrp exceptions expedite defer alerts controller",
  },
  {
    id: "tcode-cm25",
    code: "CM25",
    group: "PLANNING",
    label: "Capacity Schedule",
    detail: "Schedule operations across work centers and review equipment outages",
    destination: "ops.planning",
    sessionHints: { "bomcad.planning.tab": "cm25" },
    extraKeywords: "cm25 capacity dispatch gantt finite aps work center schedule",
  },
  {
    id: "tcode-ms01",
    code: "MS01",
    group: "PLANNING",
    label: "What-If Planning Simulation",
    detail: "Run supply and demand simulations before committing orders",
    destination: "ops.planning",
    sessionHints: { "bomcad.planning.tab": "what-if" },
    extraKeywords: "ms01 what-if simulation scenario planning ltp",
  },
  {
    id: "tcode-co01",
    code: "CO01",
    aliases: ["CO02"],
    group: "OPERATIONS",
    label: "Work Orders & Shop Floor",
    detail: "Create, release, kit, track time on, and monitor production work orders",
    destination: "ops.mes",
    extraKeywords: "co01 co02 work orders production shop floor release mes",
  },
  {
    id: "tcode-cohv",
    code: "COHV",
    group: "OPERATIONS",
    label: "Work Order Control Table",
    detail: "Filter missing parts, prioritize rush jobs, and release work orders in bulk",
    destination: "ops.mes",
    sessionHints: { "bomcad.mes.viewMode": "table" },
    extraKeywords: "cohv mass processing work order control table missing parts rush mes",
  },
  {
    id: "tcode-me21n",
    code: "ME21N",
    aliases: ["ME51N"],
    group: "PURCHASING",
    label: "Purchasing",
    detail: "Create, issue, expedite, and receive supplier purchase orders and requisitions",
    destination: "ops.purchasing",
    extraKeywords: "me21n me51n purchase order po requisition procurement vendor expedite",
  },
  {
    id: "tcode-migo",
    code: "MIGO",
    group: "INVENTORY",
    label: "Stock Movements & Goods Receipts",
    detail: "Record goods receipts, issues, transfers, and review stock movement history",
    destination: "ops.inventory",
    sessionHints: { "bomcad.inventory.tab": "stock" },
    extraKeywords: "migo goods receipt stock movement inventory transfer ledger",
  },
  {
    id: "tcode-cs02",
    code: "CS02",
    aliases: ["CS03"],
    group: "MASTER DATA",
    label: "Bill of Materials (BOM) Editor",
    detail: "Edit parent and component bills of materials, quantities, and scrap factors",
    destination: "ops.master",
    sessionHints: { "bomcad.master.kind": "boms" },
    extraKeywords: "cs02 cs03 bom bill of materials components editor",
  },
  {
    id: "tcode-cs15",
    code: "CS15",
    group: "ENGINEERING",
    label: "Multi-Level Where-Used Analysis",
    detail: "Trace every parent assembly and open order affected by a component",
    destination: "eng.materials",
    sessionHints: { "bomcad.materials.tab": "where-used" },
    extraKeywords: "cs15 where-used reverse bom impact assembly",
  },
  {
    id: "tcode-cc01",
    code: "CC01",
    group: "ENGINEERING",
    label: "Engineering Change Orders (ECO)",
    detail: "Draft, route for review, and release controlled engineering changes",
    destination: "eng.eco",
    extraKeywords: "cc01 eco ecm engineering change order revision ccb workflow",
  },
  {
    id: "tcode-va21",
    code: "VA21",
    group: "SALES",
    label: "Sales Quotations & Proposals",
    detail: "Create customer quotes and convert them into sales orders",
    destination: "ops.quotes",
    sessionHints: { "bomcad.sales.tab": "quotes" },
    extraKeywords: "va21 quote quotation proposal sales estimate",
  },
  {
    id: "tcode-ca02",
    code: "CA02",
    group: "MASTER DATA",
    label: "Work-Center Routings Editor",
    detail: "Maintain operation sequences, setup and run times, and work centers",
    destination: "ops.master",
    sessionHints: { "bomcad.master.kind": "routings" },
    extraKeywords: "ca02 routing operations setup run work center",
  },
  {
    id: "tcode-mmbe",
    code: "MMBE",
    group: "INVENTORY",
    label: "Parts & Stock on Shelf Overview",
    detail: "Inspect on-hand stock by warehouse, lot, and reorder level",
    destination: "ops.inventory",
    sessionHints: { "bomcad.inventory.tab": "shelf" },
    extraKeywords: "mmbe stock overview shelf inventory warehouse on hand",
  },
  {
    id: "tcode-qa32",
    code: "QA32",
    aliases: ["QM01"],
    group: "QUALITY",
    label: "Quality Inspections & Non-Conformances",
    detail: "Inspect lots, log quality issues, corrective actions, and certificate packets",
    destination: "ops.quality",
    extraKeywords: "qa32 qm01 quality inspection ncr capa mtr cert packet",
  },
  {
    id: "tcode-cj20n",
    code: "CJ20N",
    group: "ENGINEERING",
    label: "Engineer-to-Order Projects",
    detail: "Manage custom engineering projects, work breakdown structures, and milestones",
    destination: "eng.eco",
    sessionHints: { "bomcad.eco.tab": "eto" },
    extraKeywords: "cj20n eto project wbs milestone engineering",
  },
  {
    id: "tcode-cv03n",
    code: "CV03N",
    group: "ENGINEERING",
    label: "Controlled Drawings & CAD Vault",
    detail: "Browse controlled revisions, check CAD files and drawings in or out, and inspect history",
    destination: "eng.parts",
    sessionHints: { "bomcad.parts.focusPdm": "1" },
    extraKeywords: "cv03n cv01n cv02n pdm vault controlled drawings document management revision dms",
  },
  {
    id: "tcode-fbl1n",
    code: "FBL1N",
    group: "BOOKS",
    label: "Vendor Bills & Open Payables",
    detail: "Review unpaid vendor bills, 1099 payees, and outgoing payments",
    destination: "books.money-out",
    extraKeywords: "fbl1n ap vendor bills payables money out 1099",
  },
  {
    id: "tcode-fs00",
    code: "FS00",
    group: "BOOKS",
    label: "Chart of Accounts & General Ledger",
    detail: "Browse accounts, balances, Schedule F lines, and account registers",
    destination: "books.reports",
    sessionHints: { "bomcad.books.reportsTab": "coa" },
    extraKeywords: "fs00 coa chart of accounts general ledger schedule f",
  },
  {
    id: "tcode-fb50",
    code: "FB50",
    aliases: ["OB52"],
    group: "BOOKS",
    label: "Financial Reports, Journals & Close",
    detail: "Post journal entries, review Profit & Loss or Balance Sheet, and close periods",
    destination: "books.reports",
    extraKeywords: "fb50 ob52 journal entry period close financial statements trial balance",
  },
];

function asStr(val: unknown, fallback = ""): string {
  if (typeof val === "string") return val;
  if (typeof val === "number" || typeof val === "boolean") return String(val);
  return fallback;
}

export function CommandPalette({ onOpenBackupRestore }: CommandPaletteProps = {}) {
  const hosted = useServerStatus(false).data?.hosted;
  const {
    commandPaletteOpen,
    setCommandPaletteOpen,
    navigate,
    theme,
    setTheme,
    density,
    setDensity,
    setInspectorOpen,
    setCreateTenantOpen,
    setAgentConnectOpen,
    inspect,
    activeTenant,
    activeCompany,
    activeTenantObj,
    authUser,
    activeTenantProfile,
    isLiveServerConnected,
    liveAuthenticated,
    hanaMeta,
    showAllWorkspaces,
    setShowAllWorkspaces,
  } = useAppState();
  const caps = useCapabilities();
  const [showSapCodes] = useShowSapCodes();

  const [query, setQuery] = useState("");
  const [selectedIndex, setSelectedIndex] = useState(0);
  const [pendingEnter, setPendingEnter] = useState("");
  const inputRef = useRef<HTMLInputElement | null>(null);
  const resultsRef = useRef<HTMLDivElement | null>(null);

  const liveSearchEnabled = commandPaletteOpen && liveAuthenticated && caps.can_read_all;
  const viewer = authUser?.email;
  const asOf = todayIsoDate();
  const tickets = useTicketSearch(activeTenant, liveSearchEnabled ? query : "", 12);
  const search = tickets.term.toLowerCase();
  const scope = [activeTenant, activeCompany, viewer];
  const liveOptions = { enabled: liveSearchEnabled, retry: false, gcTime: 0 };
  const masterSearch = (kind: "items" | "customers" | "sales-orders" | "purchase-orders", prefix: RegExp) => {
    const text = search.replace(prefix, "");
    return {
      queryKey: ["cmd-master", kind, ...scope, text],
      queryFn: () => bomcadApi.listMaster(activeTenant, kind, { company: activeCompany, search: text, limit: 50 }),
      ...liveOptions,
      enabled: liveSearchEnabled && (!query.trim() || !!search),
    };
  };
  const projects = useQuery({
    queryKey: ["issues", activeTenant, "projects", viewer],
    queryFn: () => workBoard.listProjects(activeTenant),
    ...liveOptions,
  });
  const jobs = useJobs(liveSearchEnabled);
  const liveItemsQuery = useQuery(masterSearch("items", /^(?:item|part|master|mm02)(?:\s+|$)/));
  const directory = useQuery({
    queryKey: ["cmd-accounts", ...scope],
    queryFn: () => bomcadApi.listMaster(activeTenant, "customers", { company: activeCompany, limit: 250 }),
    ...liveOptions,
  });
  const liveCustomersQuery = useQuery({
    ...masterSearch("customers", /^(?:customer|account|xd03)(?:\s+|$)/),
    enabled: liveSearchEnabled && !!search && (directory.data?.total ?? 0) > (directory.data?.items?.length ?? 0),
  });
  const liveQuotesQuery = useQuery({
    queryKey: ["cmd-quotes", ...scope, asOf],
    queryFn: () => bomcadApi.listSalesQuotes(activeTenant, { company: activeCompany }),
    ...liveOptions,
  });
  const liveSalesOrdersQuery = useQuery(masterSearch("sales-orders", /^(?:sales order|so|va01|va02)(?:\s+|$)/));
  const liveWorkOrdersQuery = useQuery({
    queryKey: ["cmd-work-orders", ...scope],
    queryFn: () => bomcadApi.listWorkOrders(activeTenant),
    ...liveOptions,
  });
  const livePurchaseOrdersQuery = useQuery(masterSearch("purchase-orders", /^(?:purchase order|po|me21n|vendor)(?:\s+|$)/));
  const liveEcosQuery = useQuery({
    queryKey: ["cmd-ecos", ...scope],
    queryFn: () => bomcadApi.listEcos(activeTenant),
    ...liveOptions,
  });
  const liveInvoicesQuery = useQuery({
    queryKey: ["cmd-invoices", ...scope, asOf],
    queryFn: () => bomcadApi.booksOp(activeTenant, "books.invoices.list", { as_of: asOf }),
    ...liveOptions,
  });
  const liveBillsQuery = useQuery({
    ...vendorBillQuery(activeTenant, viewer, asOf),
    enabled: liveSearchEnabled,
    select: extractLiveBills,
  });
  const liveProposalsQuery = useQuery({
    queryKey: ["cmd-proposals", ...scope],
    queryFn: () => bomcadApi.listProposals(activeTenant),
    ...liveOptions,
  });

  const sources = [projects, jobs, liveItemsQuery, directory, liveCustomersQuery, liveQuotesQuery, liveSalesOrdersQuery,
    liveWorkOrdersQuery, livePurchaseOrdersQuery, liveEcosQuery, liveInvoicesQuery, liveBillsQuery, liveProposalsQuery];
  const isLoadingLiveRecords = liveSearchEnabled && (tickets.loading || sources.some((source) => source.isFetching));
  const failed = liveSearchEnabled ? sources.filter((source) => source.isError) : [];

  const isOfflineHana = !isLiveServerConnected && isHanaSandboxTenant(activeTenant);
  const profileConfig = useMemo(
    () =>
      getProfileConfig(activeTenantProfile, {
        isLive: isLiveServerConnected,
        hasHanaSandbox: hanaMeta.active,
        isOfflineHanaTenant: isOfflineHana,
        showAllWorkspaces,
      }),
    [activeTenantProfile, hanaMeta.active, isLiveServerConnected, isOfflineHana, showAllWorkspaces],
  );
  const baseProfileConfig = useMemo(
    () =>
      getProfileConfig(activeTenantProfile, {
        isLive: isLiveServerConnected,
        hasHanaSandbox: hanaMeta.active,
        isOfflineHanaTenant: isOfflineHana,
        showAllWorkspaces: false,
      }),
    [activeTenantProfile, hanaMeta.active, isLiveServerConnected, isOfflineHana],
  );

  // Selecting a route currently collapsed under `hiddenByDefaultRoutes` automatically switches cleanly.
  const navigateClean = useCallback(
    (dest: DestinationId, sessionHints?: Record<string, string>, preserveInspector = false) => {
      if (sessionHints) {
        emitNavHints(sessionHints);
      }
      if (
        isLiveServerConnected &&
        !showAllWorkspaces &&
        profileConfig.hiddenByDefaultRoutes.includes(dest)
      ) {
        setShowAllWorkspaces(true);
      }
      navigate(dest, { preserveInspector });
      setCommandPaletteOpen(false);
    },
    [
      isLiveServerConnected,
      navigate,
      profileConfig.hiddenByDefaultRoutes,
      setCommandPaletteOpen,
      setShowAllWorkspaces,
      showAllWorkspaces,
    ],
  );

  const openRecordFromPalette = useCallback(
    (kind: RecordKind, id: string) => {
      const route = recordRoute(kind, id);
      if (route) navigateClean(route.destination, route.hints);
    },
    [navigateClean],
  );

  const entries = useMemo<CommandEntry[]>(() => {
    const allowedRouteSet = new Set<DestinationId>(profileConfig.recommendedRoutes);

    const recommendedDestinations = DESTINATIONS.filter((d) => allowedRouteSet.has(d.id));
    const collapsedDestinations = DESTINATIONS.filter((d) => !allowedRouteSet.has(d.id));
    const orderedDestinations = [
      ...recommendedDestinations.filter((d) => d.area === profileConfig.defaultArea),
      ...recommendedDestinations.filter((d) => d.area !== profileConfig.defaultArea),
      ...collapsedDestinations,
    ];

    const destEntries: CommandEntry[] = orderedDestinations.map((d) => {
      const displayLabel = getDestinationDisplayLabel(
        d.id,
        d.label,
        activeTenantProfile,
        isLiveServerConnected,
      );
      const isVisible = allowedRouteSet.has(d.id);
      const destCode = DEST_SAP_TCODE[d.id];
      return {
        id: `dest-${d.id}`,
        group: (studioFor(d.id)?.title ?? "Company").toUpperCase(),
        label: displayLabel,
        detail: d.description,
        tcode: showSapCodes ? destCode : undefined,
        tcodeAliases: destCode ? [destCode.toLowerCase()] : undefined,
        keywords: `${studioFor(d.id)?.title ?? "Company"} ${d.area} ${d.label} ${displayLabel} ${d.route} ${d.description} ${destCode ?? ""}`.toLowerCase(),
        showWhenEmpty: isVisible,
        run: () => navigateClean(d.id),
      };
    });

    const tcodeEntries: CommandEntry[] = SAP_TCODE_SHORTCUTS.map((sc) => {
      const allCodes = [sc.code, ...(sc.aliases ?? [])];
      return {
        id: sc.id,
        group: sc.group,
        label: sc.label,
        detail: sc.detail,
        tcode: showSapCodes
          ? sc.aliases && sc.aliases.length > 0
            ? allCodes.join(" · ")
            : sc.code
          : undefined,
        tcodeAliases: allCodes.map((c) => c.toLowerCase()),
        keywords: `${allCodes.join(" ")} ${sc.label} ${sc.detail} ${sc.extraKeywords ?? ""}`.toLowerCase(),
        showWhenEmpty: false,
        run: () => navigateClean(sc.destination, sc.sessionHints),
      };
    });

    const workEntries: CommandEntry[] = [];
    let itemEntries: CommandEntry[] = [];
    let customerEntries: CommandEntry[] = [];
    let quoteEntries: CommandEntry[] = [];
    let salesOrderEntries: CommandEntry[] = [];
    let workOrderEntries: CommandEntry[] = [];
    let purchaseOrderEntries: CommandEntry[] = [];
    let ecoEntries: CommandEntry[] = [];
    let invoiceEntries: CommandEntry[] = [];
    let billEntries: CommandEntry[] = [];
    let proposalEntries: CommandEntry[] = [];

    if (liveSearchEnabled) {
      const byProject = new Map(projects.data?.map((project) => [project.key, project]));
      for (const issue of tickets.data?.items ?? []) {
        const project = byProject.get(issue.project_key);
        const status = project?.workflow.statuses.find((step) => step.key === issue.status)?.name
          ?? formatIssueStatusLabel(issue.status);
        const source = ticketMatch(issue, tickets.data, search);
        workEntries.push({
          id: "live-ticket-" + issue.key,
          group: "TICKET",
          label: issue.key + " · " + issue.title,
          detail: [source, project?.name, status].filter(Boolean).join(" · "),
          keywords: search,
          showWhenEmpty: false,
          run: () => openRecordFromPalette("issue", issue.key),
        });
      }
      for (const project of byProject.values()) {
        workEntries.push({
          id: "live-project-" + project.key,
          group: "PROJECT",
          label: project.key + " · " + project.name,
          detail: project.description || "Ticket board",
          keywords: (project.description + " project").toLowerCase(),
          showWhenEmpty: false,
          run: () => navigateClean("work.projects", { "bomcad.work.focusProjectKey": project.key }),
        });
      }
      workEntries.push({
        id: "job-calendar",
        group: "JOBS",
        label: "Calendar",
        detail: "View visits by day and crew",
        keywords: "jobs visits schedule service calendar appointments dispatch crew routes",
        showWhenEmpty: false,
        run: () => navigateClean("work.jobs", { "bomcad.work.calendarDate": todayIsoDate() }),
      });
      const accounts = new Map(
        [...(directory.data?.items ?? []), ...(liveCustomersQuery.data?.items ?? [])].map((entry) => [
          entry.id, { entry, name: asStr(entry.data.name, entry.id), text: customerSearchText(entry.data) },
        ]),
      );
      for (const job of jobs.data ?? []) {
        workEntries.push({
          id: "live-job-" + job.visit.visit_id,
          group: "JOB",
          label: job.name + " · " + job.customer,
          detail: [visitWhen(job.visit), job.visit.crew_id, jobStatus(job)].filter(Boolean).join(" · "),
          keywords: [
            jobSearchText(job), "job visit", job.visit.customer_id, accounts.get(job.visit.customer_id)?.text,
            ...(job.lines ?? []).map((line) => line.description),
          ].join(" ").toLowerCase(),
          showWhenEmpty: false,
          run: () => openRecordFromPalette("service_visit", job.visit.visit_id),
        });
      }
      const rawItems = Array.isArray(liveItemsQuery.data?.items) ? liveItemsQuery.data.items : [];
      const jumpToMm02 =
        activeTenantProfile === "hardware_d2c" ||
        activeTenantProfile === "cnc_job_shop" ||
        activeTenantProfile === "enterprise_mfg";
      const itemDest: DestinationId = jumpToMm02
        ? "ops.master"
        : profileConfig.primaryDestinationsByArea.engineering.includes("eng.parts")
          ? "eng.parts"
          : "ops.master";
      itemEntries = rawItems.map((entry) => {
        const data = (entry.data ?? {}) as Record<string, unknown>;
        const id = asStr(entry.id || data.id, "ITEM");
        const sku = asStr(data.sku, id);
        const name = asStr(data.name, sku);
        const kind = asStr(data.kind, "item");
        const baseUnit = asStr(data.base_unit, "EA");
        const stdCost = asStr(data.standard_unit_cost_6dp, "—");
        const sellPrice = asStr(data.default_sell_price, "—");
        return {
          id: `live-item-${id}`,
          group: "ITEMS",
          label: `${sku} · ${name}`,
          detail: `${kind} · ${baseUnit} · Cost ${stdCost} · Sell ${sellPrice}`,
          keywords: `${id} ${sku} ${name} ${kind} ${baseUnit} item part master mm02`.toLowerCase(),
          showWhenEmpty: true,
          run: () => {
            inspect({
              id,
              kind: "Master Item",
              area: itemDest === "eng.parts" ? "engineering" : "operations",
              title: name,
              status: { label: kind, tone: "teal" },
              version: entry.version,
              deepLink: `bomcad://${activeTenant}/operations/master/items/${id}`,
              hanaLineageRef: hanaMeta.active ? { entity: "item", id } : undefined,
              sections: [
                {
                  title: "Item Master",
                  items: [
                    { label: "SKU", value: sku, mono: true },
                    { label: "Kind", value: kind },
                    { label: "Base Unit", value: baseUnit, mono: true },
                    { label: "Standard Cost", value: stdCost, mono: true },
                    { label: "Default Sell Price", value: sellPrice, mono: true },
                  ],
                },
              ],
            });
            navigateClean(
              itemDest,
              jumpToMm02
                ? {
                    "bomcad.master.kind": "items",
                    "bomcad.master.focusId": id,
                    "bomcad.master.openMm02": "1",
                  }
                : {
                    "bomcad.master.kind": "items",
                    "bomcad.master.focusId": id,
                  },
            );
          },
        };
      });

      customerEntries = Array.from(accounts.values(), ({ entry, text }) => {
        const data = (entry.data ?? {}) as Record<string, unknown>;
        const id = asStr(entry.id || data.id, "CUST");
        const code = asStr(data.code, id);
        const name = asStr(data.name, code);
        const email = asStr(data.email, "");
        const phone = asStr(data.phone, "");
        const creditLimit = asStr(data.credit_limit, "—");
        const creditHold = Boolean(data.credit_hold);
        return {
          id: `live-cust-${id}`,
          group: "CUSTOMERS",
          label: `${name}${code && code !== name ? ` (${code})` : ""}`,
          detail: [phone, email, creditHold ? "Credit hold" : ""].filter(Boolean).join(" · ") || "Customer",
          keywords: [id, text, "customer account xd03"].join(" ").toLowerCase(),
          showWhenEmpty: false,
          run: () => {
            inspect({
              id,
              kind: "Customer",
              area: "operations",
              title: name,
              subtitle: code,
              status: { label: creditHold ? "Credit Hold" : "Active", tone: creditHold ? "red" : "green" },
              version: entry.version,
              deepLink: `bomcad://${activeTenant}/operations/sales/customers/${id}`,
              sections: [
                {
                  title: "Customer Summary",
                  items: [
                    { label: "Customer ID", value: id, mono: true },
                    { label: "Code", value: code, mono: true },
                    { label: "Email", value: email || "—" },
                    { label: "Credit Limit", value: creditLimit, mono: true },
                  ],
                },
              ],
            });
            openRecordFromPalette("customer", id);
          },
        };
      });

      const rawQuotes = Array.isArray(liveQuotesQuery.data?.quotes)
        ? liveQuotesQuery.data.quotes
        : [];
      quoteEntries = rawQuotes.map((q, idx) => {
        const id = asStr(q.id, `QT-${idx + 1}`);
        const title = asStr(q.title, id);
        const customerId = asStr(q.customer_id, "");
        const account = accounts.get(customerId);
        const status = asStr(q.lifecycle_status ?? q.status, "draft");
        const quoteDate = asStr(q.quote_date, "—");
        return {
          id: `live-quote-${id}`,
          group: "QUOTES",
          label: `${id} · ${title}`,
          detail: [account?.name || customerId, formatStatusLabel(status), formatShortDate(quoteDate, true)].filter(Boolean).join(" · "),
          keywords: [id, title, account?.text, quoteSearchText(q), q.customer_po, status, "quote estimate cpq"].join(" ").toLowerCase(),
          showWhenEmpty: false,
          run: () => {
            inspect({
              id,
              kind: "Sales Quote",
              area: "operations",
              title,
              subtitle: customerId || undefined,
              status: {
                label: status,
                tone:
                  status.toLowerCase() === "approved" || status.toLowerCase() === "converted"
                    ? "green"
                    : status.toLowerCase() === "declined"
                      ? "red"
                      : "teal",
              },
              deepLink: `bomcad://${activeTenant}/operations/sales/quotes/${id}`,
              sections: [
                {
                  title: "Quote Details",
                  items: [
                    { label: "Quote ID", value: id, mono: true },
                    { label: "Customer", value: customerId || "—", mono: true },
                    { label: "Date", value: quoteDate, mono: true },
                    { label: "Status", value: status },
                  ],
                },
              ],
            });
            openRecordFromPalette("quote", id);
          },
        };
      });

      const rawSalesOrders = Array.isArray(liveSalesOrdersQuery.data?.items)
        ? liveSalesOrdersQuery.data.items
        : [];
      salesOrderEntries = rawSalesOrders.map((entry) => {
        const data = (entry.data ?? {}) as Record<string, unknown>;
        const id = asStr(entry.id || data.id, "SO");
        const customerId = asStr(data.customer_id, "Customer");
        const customerPo = asStr(data.customer_po, "");
        const status = asStr(data.status, "confirmed");
        const plantId = asStr(data.plant_id, "—");
        const requestedDate = asStr(data.requested_date ?? data.order_date, "—");
        return {
          id: `live-so-${id}`,
          group: "SALES ORDERS",
          label: `${id} · ${customerId}${customerPo ? ` (PO ${customerPo})` : ""}`,
          detail: `${status} · Plant ${plantId} · Req ${requestedDate}`,
          keywords: `${id} ${customerId} ${customerPo} ${status} ${plantId} sales order so va01 va02`.toLowerCase(),
          showWhenEmpty: false,
          run: () => {
            inspect({
              id,
              kind: "Sales Order",
              area: "operations",
              title: `${id} — ${customerId}`,
              subtitle: customerPo ? `Customer PO ${customerPo}` : undefined,
              status: {
                label: status,
                tone:
                  status.toLowerCase() === "shipped" || status.toLowerCase() === "closed"
                    ? "green"
                    : status.toLowerCase() === "cancelled"
                      ? "red"
                      : "blue",
              },
              version: entry.version,
              deepLink: `bomcad://${activeTenant}/operations/sales/orders/${id}`,
              sections: [
                {
                  title: "Sales Order",
                  items: [
                    { label: "Order ID", value: id, mono: true },
                    { label: "Customer", value: customerId, mono: true },
                    { label: "Plant", value: plantId, mono: true },
                    { label: "Requested Date", value: requestedDate, mono: true },
                  ],
                },
              ],
            });
            openRecordFromPalette("sales_order", id);
          },
        };
      });

      const rawWorkOrders = Array.isArray(liveWorkOrdersQuery.data?.work_orders)
        ? liveWorkOrdersQuery.data.work_orders
        : [];
      workOrderEntries = rawWorkOrders.map((wo, idx) => {
        const id = asStr(wo.id ?? wo.work_order_id, `WO-${idx + 1}`);
        const itemId = asStr(wo.item_id ?? wo.part_id, "Part");
        const status = asStr(wo.status, "planned");
        const qtyOrdered = asStr(wo.qty_ordered ?? wo.planned_qty, "—");
        const dueDate = asStr(wo.due_date ?? wo.planned_due, "—");
        const plantId = asStr(wo.plant_id ?? wo.plant, "—");
        return {
          id: `live-wo-${id}`,
          group: "WORK ORDERS",
          label: `${id} · ${itemId}`,
          detail: `${status} · Qty ${qtyOrdered} · Due ${dueDate} · Plant ${plantId}`,
          keywords: `${id} ${itemId} ${status} ${plantId} work order wo co01 co02 shop floor`.toLowerCase(),
          showWhenEmpty: false,
          run: () => {
            inspect({
              id,
              kind: "Work Order",
              area: "operations",
              title: `${id} — ${itemId}`,
              status: {
                label: status,
                tone:
                  status.toLowerCase() === "completed" || status.toLowerCase() === "closed"
                    ? "green"
                    : status.toLowerCase() === "on_hold" || status.toLowerCase() === "cancelled"
                      ? "red"
                      : "blue",
              },
              deepLink: `bomcad://${activeTenant}/operations/mes/work-orders/${id}`,
              sections: [
                {
                  title: "Work Order",
                  items: [
                    { label: "Work Order", value: id, mono: true },
                    { label: "Part", value: itemId, mono: true },
                    { label: "Quantity", value: qtyOrdered, mono: true },
                    { label: "Due Date", value: dueDate, mono: true },
                  ],
                },
              ],
            });
            openRecordFromPalette("work_order", id);
          },
        };
      });

      const rawPurchaseOrders = Array.isArray(livePurchaseOrdersQuery.data?.items)
        ? livePurchaseOrdersQuery.data.items
        : [];
      purchaseOrderEntries = rawPurchaseOrders.map((entry) => {
        const data = (entry.data ?? {}) as Record<string, unknown>;
        const id = asStr(entry.id || data.id, "PO");
        const vendorId = asStr(data.vendor_id, "Vendor");
        const status = asStr(data.status, "draft");
        const expectedDate = asStr(data.vendor_confirmed_date ?? data.expected_date ?? data.order_date, "—");
        const plantId = asStr(data.plant_id, "—");
        return {
          id: `live-po-${id}`,
          group: "PURCHASE ORDERS",
          label: `${id} · ${vendorId}`,
          detail: `${status} · Plant ${plantId} · Expected ${expectedDate}`,
          keywords: `${id} ${vendorId} ${status} ${plantId} purchase order po me21n vendor`.toLowerCase(),
          showWhenEmpty: false,
          run: () => {
            inspect({
              id,
              kind: "Purchase Order",
              area: "operations",
              title: `${id} — ${vendorId}`,
              status: {
                label: status,
                tone:
                  status.toLowerCase() === "received" || status.toLowerCase() === "closed"
                    ? "green"
                    : status.toLowerCase() === "cancelled"
                      ? "red"
                      : "teal",
              },
              version: entry.version,
              deepLink: `bomcad://${activeTenant}/operations/purchasing/${id}`,
              sections: [
                {
                  title: "Purchase Order",
                  items: [
                    { label: "PO Number", value: id, mono: true },
                    { label: "Vendor", value: vendorId, mono: true },
                    { label: "Plant", value: plantId, mono: true },
                    { label: "Expected Date", value: expectedDate, mono: true },
                  ],
                },
              ],
            });
            openRecordFromPalette("purchase_order", id);
          },
        };
      });

      const rawEcos = Array.isArray(liveEcosQuery.data?.ecos) ? liveEcosQuery.data.ecos : [];
      ecoEntries = rawEcos.map((eco) => {
        const id = asStr(eco.eco_id, "ECO");
        const title = asStr(eco.title, id);
        const partId = asStr(eco.part_id, "");
        const fromRev = asStr(eco.from_rev, "");
        const toRev = asStr(eco.to_rev, "");
        const status = asStr(eco.status, "draft");
        return {
          id: `live-eco-${id}`,
          group: "ENGINEERING · ECO",
          label: `${id} · ${title}`,
          detail: `${partId} · Rev ${fromRev} → ${toRev} · ${status}`,
          keywords: `${id} ${title} ${partId} ${fromRev} ${toRev} ${status} eco ecm cc01 change order`.toLowerCase(),
          showWhenEmpty: false,
          run: () => {
            inspect({
              id,
              kind: "Engineering Change Order",
              area: "engineering",
              title,
              subtitle: `${partId} (${fromRev} → ${toRev})`,
              status: {
                label: status,
                tone:
                  status.toLowerCase() === "implemented" || status.toLowerCase() === "approved"
                    ? "green"
                    : status.toLowerCase() === "rejected"
                      ? "red"
                      : "orange",
              },
              deepLink: `bomcad://${activeTenant}/engineering/eco/${id}`,
              sections: [
                {
                  title: "Change Summary",
                  items: [
                    { label: "ECO Number", value: id, mono: true },
                    { label: "Part", value: partId, mono: true },
                    { label: "Revision", value: `${fromRev} → ${toRev}`, mono: true },
                    { label: "Status", value: status },
                  ],
                },
              ],
            });
            openRecordFromPalette("eco", id);
          },
        };
      });

      const invPayload = liveInvoicesQuery.data as Record<string, unknown> | undefined;
      const rawInvoices = Array.isArray(invPayload?.invoices)
        ? (invPayload.invoices as Array<Record<string, unknown>>)
        : Array.isArray(invPayload)
          ? (invPayload as Array<Record<string, unknown>>)
          : [];
      invoiceEntries = rawInvoices.map((inv) => {
        const id = asStr(inv.invoice_id ?? inv.id);
        const customer = asStr(inv.customer_name ?? inv.customer_id, "Customer");
        const total = asStr(inv.grand_total ?? inv.total ?? inv.subtotal, "0.00");
        const kind = inv.counter_sale ? "Receipt" : Number(total) < 0 ? "Credit memo" : "Invoice";
        const status = formatStatusLabel(asStr(inv.status, "Open"));
        const date = asStr(inv.date ?? inv.issue_date);
        return {
          id: `live-inv-${id}`,
          group: kind.toUpperCase(),
          label: `${id} · ${customer}`,
          detail: `${formatMoney(total)} · ${status}`,
          keywords: `${id} ${customer} ${kind} ${status} ${total} ${date} invoice ar fbl5n`.toLowerCase(),
          showWhenEmpty: true,
          run: () => navigateClean("books.money-in", {
            "bomcad.books.focusInvoiceId": id,
            "bomcad.books.invoiceDate": date,
          }),
        };
      });

      billEntries = (liveBillsQuery.data ?? []).map((bill) => {
        const status = billStatus(bill, asOf);
        const ref = bill.poRef !== "—" ? bill.poRef : "";
        return {
          id: "live-bill-" + billKey(bill),
          group: "VENDOR BILL",
          label: [bill.vendor, ref].filter(Boolean).join(" · "),
          detail: [formatMoney(bill.amount), status, bill.description].filter(Boolean).join(" · "),
          keywords: [billSearchText(bill), status, bill.amount, bill.billDate, "vendor bill ap fbl1n"].join(" ").toLowerCase(),
          showWhenEmpty: false,
          run: () => navigateClean("books.money-out", { "bomcad.books.focusBill": billKey(bill) }),
        };
      });

      const rawProposals = Array.isArray(liveProposalsQuery.data?.proposals)
        ? liveProposalsQuery.data.proposals
        : [];
      proposalEntries = rawProposals.map((prop, idx) => {
        const id = asStr(prop.id, `PROP-${idx + 1}`);
        const title = asStr(prop.title ?? prop.summary, id);
        const status = asStr(prop.status, "verified");
        const kind = asStr(prop.kind, "proposal");
        const proposedBy = asStr(prop.proposed_by, "system");
        return {
          id: `live-prop-${id}`,
          group: "PENDING REVIEW",
          label: `${id} · ${title}`,
          detail: `${status} · ${kind} · by ${proposedBy}`,
          keywords: `${id} ${title} ${kind} ${status} ${proposedBy} proposal review approval`.toLowerCase(),
          showWhenEmpty: true,
          run: () => {
            inspect({
              id,
              kind: "Proposal",
              area: "operations",
              title,
              status: {
                label: status,
                tone:
                  status.toLowerCase() === "executed" || status.toLowerCase() === "approved"
                    ? "green"
                    : status.toLowerCase() === "blocked" || status.toLowerCase() === "rejected"
                      ? "red"
                      : "orange",
              },
              deepLink: `bomcad://${activeTenant}/operations/review/${id}`,
              sections: [
                {
                  title: "Proposal Details",
                  items: [
                    { label: "Kind", value: kind, mono: true },
                    { label: "Status", value: status },
                    { label: "Proposed By", value: proposedBy, mono: true },
                  ],
                },
              ],
            });
            navigateClean("ops.review");
          },
        };
      });
    } else if (!isLiveServerConnected) {
      itemEntries = DEMO_ENGINEERING_PARTS.map((p) => ({
        id: `part-${p.id}`,
        group: "PARTS",
        label: `${p.id} · ${p.name}`,
        detail: `${p.material} · Rev ${p.revision} · Stock ${p.stockOnHand}`,
        keywords: `${p.id} ${p.name} ${p.material} ${p.heatLot}`.toLowerCase(),
        showWhenEmpty: true,
        run: () => {
          inspect({
            id: p.id,
            kind: "CAD Part",
            area: "engineering",
            title: `${p.name} (Rev ${p.revision})`,
            status: {
              label:
                p.fitStatus === "in_range"
                  ? "In Range"
                  : p.fitStatus === "tight"
                    ? "Tight"
                    : "Interference",
              tone: p.fitStatus === "in_range" ? "green" : p.fitStatus === "tight" ? "orange" : "red",
            },
            deepLink: `bomcad://${activeTenant}/engineering/parts/${p.id}`,
            sections: [
              {
                title: "Geometry & Alloy",
                items: [
                  { label: "Material", value: p.material },
                  { label: "Heat / Lot", value: p.heatLot, mono: true },
                  { label: "MRR", value: `${p.mrrPct.toFixed(1)}%` },
                ],
              },
            ],
          });
          navigateClean("eng.parts");
        },
      }));

      invoiceEntries = DEMO_INVOICES.map((inv) => ({
        id: `inv-${inv.id}`,
        group: "BOOKS · INVOICES",
        label: `${inv.id} · ${inv.customer}`,
        detail: `$${inv.total} · ${inv.status}`,
        keywords: `${inv.id} ${inv.customer} ${inv.status} invoice`.toLowerCase(),
        showWhenEmpty: true,
        run: () => {
          inspect({
            id: inv.id,
            kind: inv.status === "Credit Memo" ? "Credit Memo" : "Customer Invoice",
            area: "books",
            title: inv.customer,
            status: {
              label: inv.status,
              tone: inv.status === "Paid" ? "green" : inv.status === "Overdue" ? "red" : "teal",
            },
            deepLink: `bomcad://${activeTenant}/books/invoices/${inv.id}`,
            sections: [
              {
                title: "Amounts & Terms",
                items: [
                  { label: "Invoice Total", value: `$${inv.total}`, mono: true },
                  { label: "Balance Due", value: `$${inv.balanceDue}`, mono: true },
                  { label: "Due Date", value: inv.dueDate, mono: true },
                ],
              },
            ],
          });
          navigateClean("books.money-in");
        },
      }));

      proposalEntries = DEMO_PROPOSALS.map((prop) => ({
        id: `prop-${prop.id}`,
        group: "PENDING REVIEW",
        label: `${prop.id} · ${prop.title}`,
        detail: `${prop.status} · ${prop.impactValue}`,
        keywords: `${prop.id} ${prop.title} ${prop.kind} proposal review`.toLowerCase(),
        showWhenEmpty: true,
        run: () => navigateClean("ops.review"),
      }));
    }

    const actions: CommandEntry[] = [
      ...(hosted ? [] : [{
        id: "act-create-tenant",
        group: "ACTIONS",
        label: "Create New Company",
        detail: "Start a new company workspace with industry starter accounts",
        keywords: "create company tenant new workspace schedule f farm cnc smb",
        showWhenEmpty: true,
        run: () => {
          setCommandPaletteOpen(false);
          setCreateTenantOpen(true);
        },
      } as CommandEntry]),
      ...(isLiveServerConnected &&
      (caps.can_download_backup || caps.can_restore_backup) &&
      onOpenBackupRestore
        ? [
            {
              id: "act-backup-restore",
              group: "ACTIONS",
              label: "Backup & Restore Workspace",
              detail: "Download a .tar.gz archive or restore this workspace from a backup",
              keywords: "backup restore archive tar gz export snapshot disaster recovery",
              showWhenEmpty: true,
              run: () => {
                setCommandPaletteOpen(false);
                onOpenBackupRestore();
              },
            },
          ]
        : []),
      {
        id: "act-connect-agent",
        group: "ACTIONS",
        label: "Connect Agent",
        detail: "Create a draft-only token and copy setup commands for Claude Code, Codex, Antigravity, or OpenCode",
        keywords: "connect ai agent mcp claude codex antigravity opencode token approvals",
        showWhenEmpty: true,
        run: () => {
          setCommandPaletteOpen(false);
          setAgentConnectOpen(true);
        },
      },
      ...(baseProfileConfig.hiddenByDefaultRoutes.length > 0
        ? [
            {
              id: "act-toggle-workspaces",
              group: "ACTIONS",
              label: showAllWorkspaces ? "Use business defaults" : "Show all business tools",
              detail: showAllWorkspaces
                ? `Return to tools tailored for ${profileConfig.shortLabel}`
                : "Include extra tax, inventory and accounting tools",
              keywords: "more modules show all workspaces hide extra advanced manufacturing cad cnc",
              showWhenEmpty: true,
              run: () => {
                setShowAllWorkspaces(!showAllWorkspaces);
                setCommandPaletteOpen(false);
              },
            },
          ]
        : []),
      {
        id: "act-theme",
        group: "ACTIONS",
        label: `Switch to ${theme === "light" ? "Dark" : "Light"} Theme`,
        detail: "Toggle Light / Dark appearance",
        keywords: "theme dark light mode appearance",
        showWhenEmpty: true,
        run: () => {
          setTheme(theme === "light" ? "dark" : "light");
          setCommandPaletteOpen(false);
        },
      },
      {
        id: "act-density",
        group: "ACTIONS",
        label: density === "comfortable" ? "Dense rows" : "Comfortable rows",
        detail: density === "comfortable" ? "Fit more rows on the screen" : "More room between rows",
        keywords: "density dense comfortable compact",
        showWhenEmpty: true,
        run: () => {
          setDensity(density === "comfortable" ? "dense" : "comfortable");
          setCommandPaletteOpen(false);
        },
      },
      {
        id: "act-inspector",
        group: "ACTIONS",
        label: "Toggle Properties Inspector (⌥⌘I)",
        detail: "Show or hide the details panel for the selected record",
        keywords: "inspector properties details panel",
        showWhenEmpty: true,
        run: () => {
          setInspectorOpen((v) => !v);
          setCommandPaletteOpen(false);
        },
      },
    ];

    return [
      ...destEntries,
      ...tcodeEntries,
      ...actions,
      ...workEntries,
      ...salesOrderEntries,
      ...customerEntries,
      ...quoteEntries,
      ...workOrderEntries,
      ...purchaseOrderEntries,
      ...ecoEntries,
      ...itemEntries,
      ...invoiceEntries,
      ...billEntries,
      ...proposalEntries,
    ];
  }, [
    activeTenant,
    activeTenantProfile,
    baseProfileConfig.hiddenByDefaultRoutes.length,
    caps.can_download_backup,
    caps.can_restore_backup,
    density,
    hanaMeta.active,
    inspect,
    hosted,
    isLiveServerConnected,
    jobs.data,
    projects.data,
    tickets.data,
    search,
    liveSearchEnabled,
    openRecordFromPalette,
    directory.data,
    liveCustomersQuery.data,
    liveEcosQuery.data,
    liveInvoicesQuery.data,
    liveBillsQuery.data,
    asOf,
    liveItemsQuery.data,
    liveProposalsQuery.data,
    livePurchaseOrdersQuery.data,
    liveQuotesQuery.data,
    liveSalesOrdersQuery.data,
    liveWorkOrdersQuery.data,
    navigateClean,
    onOpenBackupRestore,
    profileConfig.defaultArea,
    profileConfig.primaryDestinationsByArea.engineering,
    profileConfig.recommendedRoutes,
    profileConfig.shortLabel,
    setAgentConnectOpen,
    setCommandPaletteOpen,
    setCreateTenantOpen,
    setDensity,
    setInspectorOpen,
    setShowAllWorkspaces,
    setTheme,
    showAllWorkspaces,
    showSapCodes,
    theme,
  ]);

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) {
      return entries.filter((e) => e.showWhenEmpty !== false).slice(0, 14);
    }
    const terms = q.split(/\s+/).filter(Boolean);
    const scored: Array<{ entry: CommandEntry; score: number }> = [];
    for (const entry of entries) {
      const lowerLabel = entry.label.toLowerCase();
      if (!terms.every((term) => lowerLabel.includes(term) || entry.keywords.includes(term))) continue;
      let score = 0;
      if (entry.tcodeAliases?.some((code) => code === q)) {
        score += 100;
      } else if (entry.tcodeAliases?.some((code) => code.startsWith(q))) {
        score += 75;
      }
      if (lowerLabel === q || lowerLabel.startsWith(q + " · ")) score += 80;
      else if (lowerLabel.startsWith(q)) score += 50;
      else if (lowerLabel.includes(q)) score += 25;
      if (entry.id.startsWith("live-")) score += 15;
      scored.push({ entry, score });
    }
    scored.sort((a, b) => b.score - a.score);
    const results = scored.slice(0, 18).map((s) => s.entry);
    if (tickets.data && tickets.data.total > results.filter((item) => item.id.startsWith("live-ticket-")).length) {
      results.push({
        id: "more-tickets", group: "TICKETS", label: `See all ${tickets.data.total} matching tickets`,
        detail: "All projects", keywords: "",
        run: () => navigateClean("work.issues", { "bomcad.issues.search": tickets.term }),
      });
    }
    return results;
  }, [entries, query, tickets.data, tickets.term, navigateClean]);

  useEffect(() => {
    if (commandPaletteOpen) {
      setQuery("");
      setSelectedIndex(0);
      inputRef.current?.focus();
    }
    setPendingEnter("");
  }, [commandPaletteOpen, activeTenant, viewer]);

  useEffect(() => {
    setSelectedIndex(0);
  }, [query]);

  useEffect(() => {
    if (pendingEnter && commandPaletteOpen && pendingEnter === query && !isLoadingLiveRecords) {
      setPendingEnter("");
      filtered[0]?.run();
    }
  }, [pendingEnter, commandPaletteOpen, query, isLoadingLiveRecords, filtered]);

  useEffect(() => {
    resultsRef.current?.querySelector(".cmd-item.active")?.scrollIntoView?.({ block: "nearest" });
  }, [selectedIndex, query]);

  if (!commandPaletteOpen) return null;

  return (
    <div
      className="modal-backdrop"
      onClick={() => setCommandPaletteOpen(false)}
    >
      <div className="modal-card cmd-modal" role="dialog" aria-modal="true"
        aria-label="Command Palette" onClick={(e) => e.stopPropagation()}>
        <div
          style={{
            display: "flex",
            alignItems: "center",
            gap: 8,
            padding: "12px 14px",
            borderBottom: "1px solid var(--border-hairline)",
          }}
        >
          <Search size={15} style={{ color: "var(--accent-ink)", flexShrink: 0 }} />
          <input
            ref={inputRef}
            aria-label="Search"
            autoComplete="off"
            type="text"
            value={query}
            onChange={(e) => { setPendingEnter(""); setQuery(e.target.value); }}
            onKeyDown={(e) => {
              if (e.key === "Escape") {
                e.preventDefault();
                setCommandPaletteOpen(false);
              } else if (e.key === "ArrowDown") {
                e.preventDefault();
                setSelectedIndex((i) => Math.min(i + 1, Math.max(0, filtered.length - 1)));
              } else if (e.key === "ArrowUp") {
                e.preventDefault();
                setSelectedIndex((i) => Math.max(0, i - 1));
              } else if (e.key === "Enter" && !e.nativeEvent.isComposing) {
                e.preventDefault();
                if (isLoadingLiveRecords && query.trim() && selectedIndex === 0) setPendingEnter(query);
                else filtered[selectedIndex]?.run();
              }
            }}
            placeholder={
              showSapCodes
                ? `Search ${activeTenantObj?.legal_name || activeTenant} views, SAP codes (VA01, MD04, CC01), orders, or records…`
                : isLiveServerConnected
                  ? `Search ${activeTenantObj?.legal_name || activeTenant}…`
                  : "Search views, parts, invoices, customers, or actions…"
            }
            style={{
              border: "none",
              outline: "none",
              background: "transparent",
              width: "100%",
              minWidth: 0,
              fontSize: "var(--text-md)",
            }}
          />
          {isLoadingLiveRecords && (
            <span className="badge badge-neutral" style={{ flexShrink: 0 }}>
              Searching…
            </span>
          )}
          <button type="button" className="kbd" aria-label="Close search" onClick={() => setCommandPaletteOpen(false)}>ESC</button>
        </div>

        <div className="cmd-list" ref={resultsRef} aria-busy={isLoadingLiveRecords}>
          {(tickets.failed || failed.length > 0) && <div className="cmd-status" role="alert">
            {tickets.failed ? "Couldn’t search tickets." : "Some records couldn’t be searched."}{" "}
            <button type="button" className="btn-link" onClick={() => {
              if (tickets.failed) void tickets.retry();
              for (const source of failed) void source.refetch();
            }}>Try again</button>
          </div>}
          {!filtered.length && !isLoadingLiveRecords && !tickets.failed && !failed.length &&
            <div role="status" className="cmd-status">No matching views or records.</div>}
          {filtered.map((item, idx) => (
              <button
                key={item.id}
                type="button"
                className={`cmd-item${idx === selectedIndex ? " active" : ""}`}
                onMouseMove={() => setSelectedIndex(idx)}
                onClick={item.run}
              >
                <div style={{ minWidth: 0 }}>
                  <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                    {item.tcode && (
                      <span
                        className="badge badge-blue mono"
                        data-testid={`cmd-tcode-${item.id}`}
                        style={{ fontSize: "10px", padding: "1px 5px", flexShrink: 0 }}
                      >
                        {item.tcode}
                      </span>
                    )}
                    <span style={{ fontWeight: 600, fontSize: "var(--text-sm)" }}>{item.label}</span>
                  </div>
                  <div
                    style={{
                      fontSize: "var(--text-xs)",
                      color: "var(--text-muted)",
                      overflow: "hidden",
                      textOverflow: "ellipsis",
                      whiteSpace: "nowrap",
                    }}
                  >
                    {item.detail}
                  </div>
                </div>
                <span style={{ display: "inline-flex", alignItems: "center", gap: 6, flexShrink: 0 }}>
                  <span className="badge badge-neutral">{item.group}</span>
                  {item.id.startsWith("act-create") ? (
                    <Plus size={12} />
                  ) : item.id.startsWith("act-backup") ? (
                    <HardDrive size={12} />
                  ) : item.id.startsWith("act-connect-agent") ? (
                    <Terminal size={12} />
                  ) : item.id.startsWith("act-theme") ? (
                    <SunMoon size={12} />
                  ) : item.id.startsWith("act-inspector") || item.id.startsWith("act-toggle") ? (
                    <SlidersHorizontal size={12} />
                  ) : (
                    <ArrowRight size={12} />
                  )}
                </span>
              </button>
            ))}
        </div>
      </div>
    </div>
  );
}
