import { useEffect, useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  AlertTriangle,
  CheckCircle2,
  Database,
  FileSpreadsheet,
  GitCompare,
  KeyRound,
  Link2,
  Plug,
  RefreshCw,
  RotateCcw,
  Search,
  ShieldCheck,
  Table2,
  Upload,
} from "lucide-react";
import { BomcadApiError, bomcadApi, formatApiError } from "../../api/client";
import { useQueryErrorToast } from "../../api/useQueryErrorToast";
import { DrawerModal } from "../../components/DrawerModal";
import { RowActionMenu } from "../../components/RowActionMenu";
import {
  BKQ_COVERAGE_SUMMARY,
  BKQ_EXTENSION_SEARCH_INDEX,
  BKQ_PARITY_CHECKSUMS,
  BKQ_TABLE_COVERAGE,
  isHanaSandboxTenant,
  type HanaExtensionSearchMatch,
  type HanaParityChecksumRow,
  type HanaTableCoverageItem,
} from "../../data/hanaSandboxData";
import { formatEnumLabel, formatStatusLabel } from "../../lib/enumLabels";
import { fileToBase64, todayIsoDate } from "../../lib/format";
import { getProfileConfig, isHanaActiveFromCoverage } from "../../lib/profiles";
import { useAppState, useCapabilities } from "../../state/AppStateContext";
import type { HanaImportRequest, HanaSourceKind } from "../../types/domain";

interface ConnectorItem {
  id: string;
  name: string;
  category: string;
  status: "Configured" | "Available";
  detail: string;
}

interface PendingMigrationState {
  kind: "quickbooks" | "sap";
  fileNames: string[];
  requestBody: Record<string, unknown>;
  report: Record<string, unknown>;
  canCommit: boolean;
  committed: boolean;
}

interface LiveParityRow {
  id: string;
  scope: string;
  company: string;
  currency: string;
  tableGroup: string;
  sourceTotal: string;
  sandboxTotal: string;
  variance: string;
  passed: boolean;
  scalingNote: string;
}

interface VaultProviderDef {
  provider: string;
  label: string;
  category: string;
  extraField?: { key: string; label: string; placeholder: string };
}

const VAULT_PROVIDERS: VaultProviderDef[] = [
  { provider: "stripe", label: "Stripe", category: "Payments & Payouts" },
  {
    provider: "shopify",
    label: "Shopify",
    category: "D2C Storefront & Orders",
    extraField: { key: "shop_domain", label: "Shop Domain", placeholder: "my-store.myshopify.com" },
  },
  {
    provider: "plaid",
    label: "Plaid",
    category: "Bank Feeds",
    extraField: { key: "environment", label: "Environment", placeholder: "sandbox | production" },
  },
  { provider: "gusto", label: "Gusto", category: "Payroll (GL 2230)" },
  {
    provider: "avalara",
    label: "Avalara AvaTax",
    category: "Sales Tax & Nexus",
    extraField: { key: "company_code", label: "Avalara Company Code", placeholder: "DEFAULT" },
  },
];

// Supported HANA source kinds (native hdb driver is excluded)
const HANA_SOURCE_KIND_OPTIONS: Array<{ value: HanaSourceKind; label: string }> = [
  { value: "http_sql", label: "SAP HANA Cloud / XSA SQL Gateway (HTTPS)" },
  { value: "postgres", label: "PostgreSQL HANA Mirror" },
  { value: "sqlite", label: "SQLite HANA Mirror File" },
  { value: "csv_dir", label: "HANA CSV Export Directory" },
  { value: "csv_tables", label: "Inline CSV Tables Upload" },
  { value: "bkq_fixture", label: "Reference BKQ Fixture" },
];

const PREVIEW_CONNECTORS: ConnectorItem[] = [
  { id: "conn-plaid", name: "Plaid / Finicity Bank Feeds", category: "Banking", status: "Configured", detail: "Preview mode" },
  { id: "conn-stripe", name: "Stripe Payments & Payouts", category: "Payments", status: "Configured", detail: "Preview mode" },
  { id: "conn-sap-odata", name: "SAP S/4HANA OData v4 Bridge", category: "ERP Bridge", status: "Configured", detail: "OData sync" },
  { id: "conn-hana-sql", name: "SAP HANA 2.0 Read-Only SQL Sandbox", category: "HANA SQL", status: "Configured", detail: "MANDT 100 · PII Masked" },
  { id: "conn-gusto", name: "Gusto / ADP Payroll Register", category: "Payroll (2230)", status: "Available", detail: "CSV import active" },
];

function extractMigrationWarnings(report: Record<string, unknown>): string[] {
  const out: string[] = [];
  if (Array.isArray(report.warnings)) {
    for (const w of report.warnings) {
      out.push(typeof w === "string" ? w : JSON.stringify(w));
    }
  }
  if (Array.isArray(report.errors)) {
    for (const e of report.errors) {
      out.push(typeof e === "string" ? e : JSON.stringify(e));
    }
  }
  if (Array.isArray(report.issues)) {
    for (const i of report.issues) {
      if (typeof i === "string") out.push(i);
      else if (i && typeof i === "object") {
        const rec = i as Record<string, unknown>;
        out.push(String(rec.message ?? rec.detail ?? JSON.stringify(rec)));
      }
    }
  }
  return out;
}

export function IntegrationsImportView() {
  const {
    activeTenant,
    activeTenantObj,
    hanaMeta,
    isLiveServerConnected,
    liveAuthenticated,
    setAgentConnectOpen,
    inspect,
    pushToast,
    reportApiError,
    hanaSandboxDeltas,
    resetHanaSandboxPreview,
    setTenants,
  } = useAppState();
  const caps = useCapabilities();
  const canManageIntegrations =
    caps.is_admin || caps.can_manage_finance_master || caps.can_manage_agents;
  const queryClient = useQueryClient();

  const isBkqTenant = isHanaSandboxTenant(activeTenant);
  const profileConfig = getProfileConfig(activeTenantObj?.business_profile, {
    isLive: isLiveServerConnected,
    hasHanaSandbox: hanaMeta.active,
    isOfflineHanaTenant: isBkqTenant,
  });
  const showHanaTab =
    profileConfig.showHanaTabs || profileConfig.profile === "enterprise_mfg";

  const [activeTab, setActiveTab] = useState<"adapters" | "hana">(
    showHanaTab && (hanaMeta.active || isBkqTenant) ? "hana" : "adapters",
  );
  const [importLog, setImportLog] = useState<{ tone: "ok" | "error" | "info"; text: string } | null>(null);
  const [importing, setImporting] = useState(false);
  const [pendingMigration, setPendingMigration] = useState<PendingMigrationState | null>(null);

  // Credential Vault drawer state (write-only; secret values are never displayed)
  const [credDrawerProvider, setCredDrawerProvider] = useState<VaultProviderDef | null>(null);
  const [credApiKey, setCredApiKey] = useState("");
  const [credApiSecret, setCredApiSecret] = useState("");
  const [credWebhookSecret, setCredWebhookSecret] = useState("");
  const [credExtraValue, setCredExtraValue] = useState("");
  const [savingCred, setSavingCred] = useState(false);
  const [syncingProvider, setSyncingProvider] = useState<string | null>(null);

  // HANA connection and import drawer state
  const [hanaConnectOpen, setHanaConnectOpen] = useState(false);
  const [hanaSourceKind, setHanaSourceKind] = useState<HanaSourceKind>("http_sql");
  const [hanaConnectionUrl, setHanaConnectionUrl] = useState("");
  const [hanaSourcePath, setHanaSourcePath] = useState("");
  const [hanaSchema, setHanaSchema] = useState("SAPHANADB");
  const [hanaMandt, setHanaMandt] = useState("100");
  const [hanaAsOfDate, setHanaAsOfDate] = useState(todayIsoDate);
  const [hanaFiscalYearFrom, setHanaFiscalYearFrom] = useState("");
  const [hanaMaskPii, setHanaMaskPii] = useState(true);
  const [hanaExcludeTables, setHanaExcludeTables] = useState("TST03, PCL2, BALHDR");
  const [hanaBearerToken, setHanaBearerToken] = useState("");
  const [hanaBasicUser, setHanaBasicUser] = useState("");
  const [hanaBasicPass, setHanaBasicPass] = useState("");
  const [hanaCsvTables, setHanaCsvTables] = useState<Record<string, string>>({});
  const [hanaDryRunReport, setHanaDryRunReport] = useState<Record<string, unknown> | null>(null);

  // HANA Sandbox explorer controls
  const [coverageFilter, setCoverageFilter] = useState<"all" | "mapped" | "raw_custom" | "unmapped">("all");
  const [extQueryInput, setExtQueryInput] = useState("2B201");
  const [submittedExtQuery, setSubmittedExtQuery] = useState("2B201");
  const [syncingHana, setSyncingHana] = useState(false);
  const [resettingSnapshot, setResettingSnapshot] = useState(false);
  const [recomparing, setRecomparing] = useState(false);

  // Paginated Custom Z* Table Explorer Drawer (T3)
  const [customTableDrawer, setCustomTableDrawer] = useState<string | null>(null);
  const [customTableOffset, setCustomTableOffset] = useState(0);
  const CUSTOM_TABLE_LIMIT = 50;

  useEffect(() => {
    const nextCfg = getProfileConfig(activeTenantObj?.business_profile, {
      isLive: isLiveServerConnected,
      hasHanaSandbox: hanaMeta.active,
      isOfflineHanaTenant: isHanaSandboxTenant(activeTenant),
    });
    const nextShowHana = nextCfg.showHanaTabs || nextCfg.profile === "enterprise_mfg";
    setActiveTab(
      nextShowHana && (hanaMeta.active || isHanaSandboxTenant(activeTenant)) ? "hana" : "adapters",
    );
    setPendingMigration(null);
    setImportLog(null);
    setCustomTableDrawer(null);
    setCustomTableOffset(0);
  }, [activeTenant]);

  useEffect(() => {
    if (!showHanaTab && activeTab === "hana") {
      setActiveTab("adapters");
    }
  }, [showHanaTab, activeTab]);

  useEffect(() => {
    if (isLiveServerConnected && hanaMeta.active) {
      if (hanaMeta.mandt && hanaMeta.mandt !== "—") setHanaMandt(hanaMeta.mandt);
      if (hanaMeta.schema) setHanaSchema(hanaMeta.schema);
      if (hanaMeta.asOfDate) setHanaAsOfDate(hanaMeta.asOfDate);
    }
  }, [isLiveServerConnected, hanaMeta.active, hanaMeta.mandt, hanaMeta.schema, hanaMeta.asOfDate]);

  const integrationsQuery = useQuery({
    queryKey: ["integrations-status", activeTenant],
    queryFn: () => bomcadApi.getIntegrationsStatus(activeTenant),
    enabled: liveAuthenticated,
    retry: false,
  });

  const credentialsQuery = useQuery({
    queryKey: ["integration-credentials", activeTenant],
    queryFn: () => bomcadApi.listIntegrationCredentials(activeTenant),
    enabled: liveAuthenticated && activeTab === "adapters",
    retry: false,
  });

  const canQueryHanaSandbox =
    liveAuthenticated &&
    showHanaTab &&
    activeTab === "hana" &&
    (hanaMeta.active || activeTenantObj?.has_hana_sandbox !== false);

  const hanaCoverageQuery = useQuery({
    queryKey: ["hana-coverage", activeTenant],
    queryFn: () => bomcadApi.getHanaCoverage(activeTenant),
    enabled: canQueryHanaSandbox,
    retry: false,
  });

  const liveHanaHasData =
    liveAuthenticated && isHanaActiveFromCoverage(hanaCoverageQuery.data);

  const hanaCompareQuery = useQuery({
    queryKey: ["hana-compare-source", activeTenant],
    queryFn: () => bomcadApi.getHanaCompareSource(activeTenant),
    enabled: canQueryHanaSandbox,
    retry: false,
  });

  const hanaSearchQuery = useQuery({
    queryKey: ["hana-search-extensions", activeTenant, submittedExtQuery],
    queryFn: () => bomcadApi.searchHanaExtensions(activeTenant, submittedExtQuery),
    enabled:
      canQueryHanaSandbox &&
      submittedExtQuery.trim().length > 0,
    retry: false,
  });

  const customTableRowsQuery = useQuery({
    queryKey: [
      "hana-custom-table-rows",
      activeTenant,
      customTableDrawer,
      CUSTOM_TABLE_LIMIT,
      customTableOffset,
    ],
    queryFn: () =>
      bomcadApi.getHanaCustomTableRows(activeTenant, customTableDrawer!, {
        limit: CUSTOM_TABLE_LIMIT,
        offset: customTableOffset,
      }),
    enabled: liveAuthenticated && customTableDrawer !== null,
    retry: false,
  });

  const isCoverage404 =
    hanaCoverageQuery.error instanceof BomcadApiError && hanaCoverageQuery.error.status === 404;
  useQueryErrorToast(
    "HANA coverage query",
    isCoverage404 ? null : hanaCoverageQuery.error,
    liveAuthenticated && activeTab === "hana",
  );
  useQueryErrorToast(
    "HANA source comparison",
    isCoverage404 ? null : hanaCompareQuery.error,
    liveAuthenticated && activeTab === "hana" && liveHanaHasData,
  );
  useQueryErrorToast(
    "HANA extension search",
    isCoverage404 ? null : hanaSearchQuery.error,
    liveAuthenticated && activeTab === "hana" && liveHanaHasData,
  );

  const connectors = useMemo<ConnectorItem[]>(() => {
    if (isLiveServerConnected && integrationsQuery.data?.adapters) {
      return integrationsQuery.data.adapters.map((adapter, idx) => {
        const id = String(adapter.id ?? adapter.provider ?? adapter.name ?? `adapter-${idx}`);
        const name = String(adapter.name ?? adapter.provider ?? id);
        const category = formatEnumLabel(String(adapter.category ?? "Integration"));
        const configured = Boolean(adapter.configured ?? adapter.ready);
        const rawDetail = String(
          adapter.reason ??
            adapter.status ??
            (configured ? "Configured" : "Not configured"),
        );
        const detail = rawDetail.includes("_") ? formatStatusLabel(rawDetail) : rawDetail;
        return {
          id,
          name,
          category,
          status: configured ? "Configured" : "Available",
          detail,
        };
      });
    }
    return isLiveServerConnected ? [] : PREVIEW_CONNECTORS;
  }, [isLiveServerConnected, integrationsQuery.data]);

  const vaultCredentialMap = useMemo(() => {
    const map = new Map<string, { configured: boolean; updated_at?: string }>();
    const creds = credentialsQuery.data?.credentials;
    if (Array.isArray(creds)) {
      for (const c of creds) {
        if (c && typeof c.provider === "string") {
          map.set(c.provider.toLowerCase(), {
            configured: Boolean(c.configured),
            updated_at: c.updated_at,
          });
        }
      }
    }
    return map;
  }, [credentialsQuery.data]);

  // Coverage summary sourced from server when connected, preview fixture otherwise
  const coverageSummary = useMemo(() => {
    if (!isLiveServerConnected) {
      return {
        sid: BKQ_COVERAGE_SUMMARY.sid,
        schema: BKQ_COVERAGE_SUMMARY.schema,
        mandt: BKQ_COVERAGE_SUMMARY.mandt,
        asOfDate: BKQ_COVERAGE_SUMMARY.asOfDate,
        readOnlyUser: BKQ_COVERAGE_SUMMARY.readOnlyUser,
        piiMasked: BKQ_COVERAGE_SUMMARY.piiMasked,
        tablesDiscovered: BKQ_COVERAGE_SUMMARY.tablesDiscovered,
        tablesMapped: BKQ_COVERAGE_SUMMARY.tablesMapped,
        tablesPreservedRaw: BKQ_COVERAGE_SUMMARY.tablesPreservedRaw,
        columnsMappedFirstClass: BKQ_COVERAGE_SUMMARY.columnsMappedFirstClass,
        columnsPreservedExtensions: BKQ_COVERAGE_SUMMARY.columnsPreservedExtensions,
        columnsSilentlyDropped: BKQ_COVERAGE_SUMMARY.tablesSilentDrops,
        columnsTotal: BKQ_COVERAGE_SUMMARY.columnsTotal,
        columnCoveragePct: BKQ_COVERAGE_SUMMARY.columnCoveragePct,
        excludedClients: ["000", "200"],
        decoyRowsFiltered: 4,
        tcurxNote: BKQ_COVERAGE_SUMMARY.tcurxNote,
        tcurrNote: BKQ_COVERAGE_SUMMARY.tcurrNote,
        bpDualRoleNote: BKQ_COVERAGE_SUMMARY.bpDualRoleNote,
        tieOutNotes: [] as string[],
        jpyTcurxVerified: true,
        mandtIsolated: true,
        acdoca0lBalanced: true,
        acdoca2lBalanced: true,
      };
    }

    const live = hanaCoverageQuery.data as Record<string, unknown> | undefined;
    if (!live || !isHanaActiveFromCoverage(live)) return null;

    const discovered = Number(live.tables_discovered ?? 0);
    const mapped = Number(live.tables_mapped_first_class ?? live.tables_imported ?? 0);
    const customZCount = Number(live.tables_custom_z ?? 0);
    const rawCount = Number(live.tables_preserved_raw ?? 0);
    const customTablesArr = Array.isArray(live.custom_tables) ? live.custom_tables : [];
    const preservedRawTotal =
      customZCount + rawCount > 0
        ? customZCount + rawCount
        : customTablesArr.length > 0
          ? customTablesArr.length
          : Math.max(0, discovered - mapped);
    const firstClass = Number(live.columns_mapped_first_class ?? 0);
    const extCols = Number(live.columns_preserved_as_extensions ?? 0);
    const colsTotal = Number(live.columns_discovered ?? firstClass + extCols);
    const silentDrops = Number(live.columns_silently_dropped ?? 0);
    const pctNum =
      typeof live.column_coverage_pct === "number"
        ? live.column_coverage_pct
        : colsTotal > 0
          ? ((colsTotal - silentDrops) / colsTotal) * 100
          : 100;

    const tie = (live.tie_out_checks ?? {}) as Record<string, unknown>;
    const excludedClients = Array.isArray(tie.excluded_clients)
      ? tie.excluded_clients.map((c) => String(c))
      : [];
    const decoyRowsFiltered = Number(tie.decoy_rows_filtered ?? 0);
    const tieOutNotes = Array.isArray(tie.notes) ? tie.notes.map((n) => String(n)) : [];

    const sid = String(
      live.sid ??
        live.source_system ??
        (hanaMeta.active && hanaMeta.sid ? hanaMeta.sid : "") ??
        live.sandbox_id ??
        "HANA",
    );

    return {
      sid,
      schema: String(live.schema ?? hanaMeta.schema ?? "SAPHANADB"),
      mandt: String(live.mandt ?? hanaMeta.mandt ?? "—"),
      asOfDate: String(live.as_of_date ?? hanaMeta.asOfDate ?? ""),
      readOnlyUser: String(live.source_label ?? live.source_kind ?? "READ-ONLY"),
      piiMasked: Boolean(live.pii_masked),
      tablesDiscovered: discovered,
      tablesMapped: mapped,
      tablesPreservedRaw: preservedRawTotal,
      columnsMappedFirstClass: firstClass,
      columnsPreservedExtensions: extCols,
      columnsSilentlyDropped: silentDrops,
      columnsTotal: colsTotal,
      columnCoveragePct: `${pctNum.toFixed(1)}%`,
      excludedClients,
      decoyRowsFiltered,
      tcurxNote: tie.jpy_tcurx_verified
        ? "TCURX currency decimal scaling verified against the HANA snapshot."
        : "TCURX currency decimal scaling active.",
      tcurrNote: `TCURR/TCURF exchange rates loaded as of ${String(live.as_of_date ?? "snapshot date")}.`,
      bpDualRoleNote: Boolean(live.pii_masked)
        ? "PII anonymization active across partner bank, tax, and contact columns."
        : "PII masking disabled for this snapshot.",
      tieOutNotes,
      jpyTcurxVerified: Boolean(tie.jpy_tcurx_verified ?? true),
      mandtIsolated: Boolean(tie.mandt_isolated ?? true),
      acdoca0lBalanced: Boolean(tie.acdoca_0l_balanced ?? true),
      acdoca2lBalanced: Boolean(tie.acdoca_2l_balanced ?? true),
    };
  }, [hanaCoverageQuery.data, hanaMeta, isLiveServerConnected]);

  // Table coverage explorer rows sourced from server when connected
  const tableCoverageRows = useMemo<HanaTableCoverageItem[]>(() => {
    if (!isLiveServerConnected) {
      return BKQ_TABLE_COVERAGE;
    }
    const live = hanaCoverageQuery.data as Record<string, unknown> | undefined;
    if (!live || !isHanaActiveFromCoverage(live)) return [];

    const byTable = new Map<string, HanaTableCoverageItem>();

    // 1. Authoritative Rust `table_entries[]`
    if (Array.isArray(live.table_entries)) {
      for (const rawEntry of live.table_entries as Array<Record<string, unknown>>) {
        const sapTable = String(rawEntry.sap_table ?? rawEntry.table_name ?? "").trim();
        if (!sapTable) continue;
        const statusRaw = String(rawEntry.mapping_status ?? "mapped_first_class").toLowerCase();
        const bucket: HanaTableCoverageItem["bucket"] =
          statusRaw === "mapped_first_class"
            ? "mapped"
            : statusRaw === "preserved_custom_z" || statusRaw === "preserved_raw"
              ? "raw_custom"
              : "unmapped";
        const dests = Array.isArray(rawEntry.ui_destinations)
          ? rawEntry.ui_destinations.map((d) => String(d)).join(", ")
          : Array.isArray(rawEntry.target_entities)
            ? rawEntry.target_entities.map((d) => String(d)).join(", ")
            : "";
        byTable.set(sapTable, {
          table: sapTable,
          domain: String(rawEntry.domain ?? (bucket === "raw_custom" ? "Custom Z* / Preserved Raw" : "SAP Table")),
          bucket,
          rows: Number(rawEntry.rows_imported ?? rawEntry.rows_source_total ?? 0),
          columnsTotal: Number(rawEntry.columns_total ?? 0),
          columnsMapped: Number(rawEntry.columns_mapped ?? 0),
          columnsExtension: Number(
            rawEntry.columns_extension_zz ?? rawEntry.columns_preserved_raw ?? 0,
          ),
          destination: dests || (bucket === "raw_custom" ? "Preserved Raw Custom Explorer" : "Mapped First-Class"),
          reason: rawEntry.business_need_note ? String(rawEntry.business_need_note) : undefined,
        });
      }
    }

    // 2. C13: Merge `custom_tables[]` reading `ct.sap_table ?? ct.table_name`
    if (Array.isArray(live.custom_tables)) {
      for (const ct of live.custom_tables as Array<Record<string, unknown>>) {
        const sapTable = String(ct.sap_table ?? ct.table_name ?? "").trim();
        if (!sapTable || byTable.has(sapTable)) continue;
        const colsArr = Array.isArray(ct.columns) ? ct.columns : [];
        const rowsCount = Number(
          ct.total_rows ?? ct.rows_preserved_raw ?? ct.row_count ?? (Array.isArray(ct.rows) ? ct.rows.length : 0),
        );
        byTable.set(sapTable, {
          table: sapTable,
          domain: String(ct.domain ?? "Custom Z* Table (Preserved Raw)"),
          bucket: "raw_custom",
          rows: rowsCount,
          columnsTotal: colsArr.length,
          columnsMapped: 0,
          columnsExtension: colsArr.length,
          destination: `Custom Z* Explorer (${rowsCount} rows)`,
          reason: ct.business_need_note ? String(ct.business_need_note) : undefined,
        });
      }
    }

    // 3. Explicit `tables_unmapped[]` using exact Rust `UnmappedTableNote` field names
    if (Array.isArray(live.tables_unmapped)) {
      for (const row of live.tables_unmapped as Array<Record<string, unknown>>) {
        const sapTable = String(row.sap_table ?? row.table_name ?? row.table ?? "").trim();
        if (!sapTable) continue;
        if (byTable.has(sapTable)) continue;
        const isCustomZ = Boolean(row.is_custom_z);
        byTable.set(sapTable, {
          table: sapTable,
          domain: isCustomZ ? "Custom Z* Table (Preserved Raw)" : String(row.domain ?? "Explicitly Excluded / Raw"),
          bucket: isCustomZ ? "raw_custom" : "unmapped",
          rows: Number(row.rows_preserved_raw ?? row.row_count ?? row.rows ?? 0),
          columnsTotal: Number(row.columns_preserved_raw ?? row.columns ?? 0),
          columnsMapped: 0,
          columnsExtension: isCustomZ ? Number(row.columns_preserved_raw ?? row.columns ?? 0) : 0,
          destination: isCustomZ ? "Preserved Raw Custom Explorer" : "Not Imported (Explicit)",
          reason: String(row.business_need_note ?? row.business_need ?? row.reason ?? "Preserved / excluded explicitly."),
        });
      }
    }

    return Array.from(byTable.values());
  }, [hanaCoverageQuery.data, isLiveServerConnected]);

  const bucketCounts = useMemo(
    () => ({
      mapped: tableCoverageRows.filter((r) => r.bucket === "mapped").length,
      rawCustom: tableCoverageRows.filter((r) => r.bucket === "raw_custom").length,
      unmapped: tableCoverageRows.filter((r) => r.bucket === "unmapped").length,
    }),
    [tableCoverageRows],
  );

  const filteredTableCoverage = useMemo(() => {
    if (coverageFilter === "all") return tableCoverageRows;
    return tableCoverageRows.filter((row) => row.bucket === coverageFilter);
  }, [coverageFilter, tableCoverageRows]);

  // Custom field and extension table search results sourced from server when connected
  const extensionMatches = useMemo<HanaExtensionSearchMatch[]>(() => {
    if (!isLiveServerConnected) {
      const q = submittedExtQuery.trim().toLowerCase();
      if (!q) return BKQ_EXTENSION_SEARCH_INDEX;
      return BKQ_EXTENSION_SEARCH_INDEX.filter((item) =>
        [item.table, item.column, item.value, item.entityKind, item.entityId, item.sapKey, item.summary]
          .join(" ")
          .toLowerCase()
          .includes(q),
      );
    }

    const live = hanaSearchQuery.data as Record<string, unknown> | undefined;
    if (!live) return [];

    const out: HanaExtensionSearchMatch[] = [];
    const seen = new Set<string>();

    const matchesArr = Array.isArray(live.matches) ? (live.matches as Array<Record<string, unknown>>) : [];
    for (let idx = 0; idx < matchesArr.length; idx++) {
      const m = matchesArr[idx];
      const table = String(m.sap_table ?? m.table ?? "SAP");
      // C13: Read `matched_field ?? column` and `matched_value ?? value`
      const column = String(m.matched_field ?? m.column ?? m.field ?? "ZZ_*");
      const value = String(m.matched_value ?? m.value ?? "");
      const entityKind = String(m.entity_kind ?? m.entity ?? "Entity");
      const entityId = String(m.entity_id ?? m.record_id ?? m.sap_key ?? "");
      const sapKey = String(m.sap_key ?? entityId);
      const summary =
        typeof m.summary === "string" && m.summary.trim().length > 0
          ? m.summary
          : `${table}.${column} = ${value}`;
      const dedupKey = `${table}:${column}:${entityId}:${value}`;
      if (seen.has(dedupKey)) continue;
      seen.add(dedupKey);
      out.push({
        id: `live-ext-${idx}`,
        table,
        column,
        value,
        entityKind,
        entityId,
        sapKey,
        summary,
        zzExtensions:
          m.zz_extensions && typeof m.zz_extensions === "object"
            ? (m.zz_extensions as Record<string, string>)
            : { [column]: value },
      });
    }

    const customArr = Array.isArray(live.custom_table_matches)
      ? (live.custom_table_matches as Array<Record<string, unknown>>)
      : [];
    for (let idx = 0; idx < customArr.length; idx++) {
      const c = customArr[idx];
      // C13: Read `sap_table ?? table_name`
      const table = String(c.sap_table ?? c.table_name ?? c.table ?? "Z*");
      const matchedField = String(c.matched_field ?? c.column ?? `CUSTOM_TABLE (${String(c.row_count ?? 0)} rows)`);
      const matchedValue = String(c.matched_value ?? c.value ?? c.summary ?? `${String(c.row_count ?? 0)} rows`);
      const sapKey = String(c.sap_key ?? `${coverageSummary?.schema ?? "SAPHANADB"}.${table}`);
      const summary = String(c.summary ?? c.description ?? `${matchedField} = ${matchedValue}`);
      const dedupKey = `${table}:${matchedField}:${sapKey}:${matchedValue}`;
      if (seen.has(dedupKey)) continue;
      seen.add(dedupKey);
      out.push({
        id: `live-custom-${idx}`,
        table,
        column: matchedField,
        value: matchedValue,
        entityKind: "Custom Z* Table",
        entityId: table,
        sapKey,
        summary,
        zzExtensions: {
          SAP_TABLE: table,
          ...(c.row_count !== undefined ? { ROW_COUNT: String(c.row_count) } : {}),
        },
      });
    }

    return out;
  }, [coverageSummary?.schema, hanaSearchQuery.data, isLiveServerConnected, submittedExtQuery]);

  const extensionQuickChips = useMemo<string[]>(() => {
    if (!isLiveServerConnected) {
      return ["2B201", "XV-4401A", "ZBK_ECO_REDLINE", "HL-JP-88412", "ACTUATORS"];
    }
    const chips: string[] = [];
    for (const row of tableCoverageRows) {
      if (row.bucket === "raw_custom" && !chips.includes(row.table)) {
        chips.push(row.table);
      }
      if (chips.length >= 4) break;
    }
    for (const m of extensionMatches) {
      if (m.value && m.value.length <= 24 && !chips.includes(m.value)) {
        chips.push(m.value);
      }
      if (chips.length >= 6) break;
    }
    return chips;
  }, [extensionMatches, isLiveServerConnected, tableCoverageRows]);

  // Compare-vs-source parity checksums sourced from server when connected
  const parityChecksums = useMemo<LiveParityRow[]>(() => {
    if (!isLiveServerConnected) {
      return BKQ_PARITY_CHECKSUMS.map((row: HanaParityChecksumRow) => ({
        ...row,
        passed: true,
      }));
    }
    const live = hanaCompareQuery.data as Record<string, unknown> | undefined;
    if (!live) return [];

    if (Array.isArray(live.checksums) && live.checksums.length > 0) {
      return (live.checksums as Array<Record<string, unknown>>).map((c, idx) => ({
        id: `live-chk-${idx}`,
        scope: String(c.scope ?? c.metric ?? c.company ?? `Check ${idx + 1}`),
        company: String(c.company ?? ""),
        currency: String(c.currency ?? "").toUpperCase(),
        tableGroup: String(c.table_group ?? c.table ?? "Parity Check"),
        sourceTotal: String(c.source_total ?? c.source_value ?? "0.00"),
        sandboxTotal: String(c.sandbox_total ?? c.sandbox_value ?? "0.00"),
        variance: String(c.variance ?? "0.00"),
        passed: c.passed !== false,
        scalingNote: String(c.scaling_note ?? "Exact checksum tie-out"),
      }));
    }

    if (Array.isArray(live.parity_checks) && live.parity_checks.length > 0) {
      return (live.parity_checks as Array<Record<string, unknown>>).map((chk, idx) => ({
        id: `live-pc-${idx}`,
        scope: String(chk.metric ?? `Parity ${idx + 1}`),
        company: String(chk.company ?? ""),
        currency: String(chk.currency ?? "").toUpperCase(),
        tableGroup: String(chk.table_group ?? chk.metric ?? "Parity"),
        sourceTotal: String(chk.source_value ?? "0.00"),
        sandboxTotal: String(chk.sandbox_value ?? "0.00"),
        variance: String(chk.variance ?? "0.00"),
        passed: chk.passed !== false,
        scalingNote: chk.passed !== false ? "Verified against source" : "Variance detected",
      }));
    }

    return [];
  }, [hanaCompareQuery.data, isLiveServerConnected]);

  const compareVarianceLabel = useMemo(() => {
    if (!isLiveServerConnected) return "0.00";
    const live = hanaCompareQuery.data as Record<string, unknown> | undefined;
    if (!live) return "—";
    if (live.variance !== undefined && live.variance !== null) return String(live.variance);
    if (live.ingestion_variance_zero === true) return "0.00";
    if (live.ingestion_variance_zero === false) return "NONZERO";
    return "0.00";
  }, [hanaCompareQuery.data, isLiveServerConnected]);

  const activeDeltas = useMemo(() => {
    const live = hanaCompareQuery.data;
    if (isLiveServerConnected && live && Array.isArray(live.local_deltas)) {
      return live.local_deltas.map((d, idx) => ({
        id: String(d.id ?? d.delta_id ?? `live-delta-${idx}`),
        entity: String(d.entity ?? d.entity_kind ?? "Sandbox"),
        recordId: String(d.record_id ?? d.entity_id ?? d.id ?? ""),
        action: String(d.action ?? "local_delta"),
        detail: String(d.detail ?? d.summary ?? "Local sandbox mutation"),
        timestamp: String(d.timestamp ?? d.created_at ?? ""),
      }));
    }
    return isLiveServerConnected ? [] : hanaSandboxDeltas;
  }, [hanaCompareQuery.data, hanaSandboxDeltas, isLiveServerConnected]);

  const localDeltaCount = useMemo(() => {
    const live = hanaCompareQuery.data;
    if (isLiveServerConnected && live && typeof live.local_delta_count === "number") {
      return live.local_delta_count;
    }
    return activeDeltas.length;
  }, [activeDeltas.length, hanaCompareQuery.data, isLiveServerConnected]);

  // =========================================================================
  // Handlers: Credential Vault, Migrations (Dry-Run -> Commit), HANA Sync/Reset
  // =========================================================================

  const openCredentialDrawer = (def: VaultProviderDef) => {
    setCredDrawerProvider(def);
    setCredApiKey("");
    setCredApiSecret("");
    setCredWebhookSecret("");
    setCredExtraValue("");
  };

  const handleSaveCredential = async () => {
    if (!credDrawerProvider) return;
    setSavingCred(true);
    try {
      const extra: Record<string, string> = {};
      if (credDrawerProvider.extraField && credExtraValue.trim()) {
        extra[credDrawerProvider.extraField.key] = credExtraValue.trim();
      }
      await bomcadApi.upsertIntegrationCredential(activeTenant, credDrawerProvider.provider, {
        ...(credApiKey.trim() ? { api_key: credApiKey.trim() } : {}),
        ...(credApiSecret.trim() ? { api_secret: credApiSecret.trim() } : {}),
        ...(credWebhookSecret.trim() ? { webhook_secret: credWebhookSecret.trim() } : {}),
        ...(Object.keys(extra).length > 0 ? { extra } : {}),
      });
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["integration-credentials", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["integrations-status", activeTenant] }),
      ]);
      pushToast({
        tone: "ok",
        title: `Encrypted credentials saved for ${credDrawerProvider.label}`,
        detail: "Stored in per-tenant encrypted vault (secrets are never returned to the browser).",
      });
      setCredDrawerProvider(null);
      setCredApiKey("");
      setCredApiSecret("");
      setCredWebhookSecret("");
      setCredExtraValue("");
    } catch (err) {
      reportApiError(`Save ${credDrawerProvider.label} credentials`, err);
    } finally {
      setSavingCred(false);
    }
  };

  const handleDeleteCredential = async (def: VaultProviderDef) => {
    setSyncingProvider(def.provider);
    try {
      await bomcadApi.deleteIntegrationCredential(activeTenant, def.provider);
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["integration-credentials", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["integrations-status", activeTenant] }),
      ]);
      pushToast({ tone: "info", title: `Removed stored credentials for ${def.label}` });
    } catch (err) {
      reportApiError(`Delete ${def.label} credentials`, err);
    } finally {
      setSyncingProvider(null);
    }
  };

  const handleSyncProvider = async (def: VaultProviderDef) => {
    setSyncingProvider(def.provider);
    try {
      const res = await bomcadApi.triggerIntegrationSync(activeTenant, def.provider, {});
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["statements", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["integrations-status", activeTenant] }),
      ]);
      const synced = res.synced_count ?? res.imported_count ?? res.status ?? "complete";
      pushToast({
        tone: "ok",
        title: `${def.label} sync completed`,
        detail: `Result: ${String(synced)}`,
      });
    } catch (err) {
      reportApiError(`Sync ${def.label}`, err);
    } finally {
      setSyncingProvider(null);
    }
  };

  const handleHanaCsvUpload = async (fileList: FileList | null) => {
    if (!fileList || fileList.length === 0) return;
    const next: Record<string, string> = { ...hanaCsvTables };
    for (const file of Array.from(fileList)) {
      next[file.name] = await file.text();
    }
    setHanaCsvTables(next);
  };

  const handleHanaConnectSubmit = async (commit: boolean) => {
    setSyncingHana(true);
    try {
      if (!isLiveServerConnected) {
        pushToast({
          tone: "ok",
          title: "BKQ HANA Sandbox snapshot verified (MANDT 100)",
          detail: "Preview mode — connect to your workspace to sync external HANA sources.",
        });
        setHanaConnectOpen(false);
        return;
      }

      const excludeList = hanaExcludeTables
        .split(/[,\n]+/)
        .map((s) => s.trim().toUpperCase())
        .filter(Boolean);
      const fyNum = hanaFiscalYearFrom.trim() ? Number(hanaFiscalYearFrom.trim()) : undefined;

      const payload: HanaImportRequest & Record<string, unknown> = {
        source_kind: hanaSourceKind,
        mandt: hanaMandt.trim() || "100",
        schema: hanaSchema.trim() || "SAPHANADB",
        mask_pii: hanaMaskPii,
        as_of_date: hanaAsOfDate || undefined,
        ...(fyNum && Number.isFinite(fyNum) ? { fiscal_year_from: fyNum } : {}),
        ...(excludeList.length > 0 ? { exclude_tables: excludeList } : {}),
        commit,
      };

      if (hanaSourceKind === "http_sql" || hanaSourceKind === "postgres") {
        if (hanaConnectionUrl.trim()) {
          payload.connection_url = hanaConnectionUrl.trim();
          if (hanaSourceKind === "http_sql") {
            payload.url = hanaConnectionUrl.trim();
          }
        }
        if (hanaSourceKind === "http_sql") {
          if (hanaBearerToken.trim()) payload.bearer_token = hanaBearerToken.trim();
          if (hanaBasicUser.trim()) payload.basic_user = hanaBasicUser.trim();
          if (hanaBasicPass) payload.basic_pass = hanaBasicPass;
        }
      } else if (hanaSourceKind === "sqlite" || hanaSourceKind === "csv_dir") {
        if (hanaSourcePath.trim()) {
          payload.source_path = hanaSourcePath.trim();
        }
      } else if (hanaSourceKind === "csv_tables") {
        payload.tables = hanaCsvTables;
      }

      const res = await bomcadApi.hanaImport(activeTenant, payload);
      if (!commit) {
        setHanaDryRunReport(res);
        pushToast({
          tone: "info",
          title: "HANA Dry-Run Preview completed (0 rows committed)",
          detail: `Source: ${hanaSourceKind} · MANDT ${payload.mandt}`,
        });
      } else {
        setHanaDryRunReport(null);
        setHanaConnectOpen(false);
        setTenants((prev) =>
          prev.map((t) => (t.slug === activeTenant ? { ...t, has_hana_sandbox: true } : t)),
        );
        await Promise.all([
          queryClient.invalidateQueries({ queryKey: ["hana-coverage", activeTenant] }),
          queryClient.invalidateQueries({ queryKey: ["hana-compare-source", activeTenant] }),
          queryClient.invalidateQueries({ queryKey: ["hana-search-extensions", activeTenant] }),
          queryClient.invalidateQueries({ queryKey: ["hana-sales-orders", activeTenant] }),
          queryClient.invalidateQueries({ queryKey: ["hana-finance-ledgers", activeTenant] }),
          queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] }),
          queryClient.invalidateQueries({ queryKey: ["shell-overview", activeTenant] }),
        ]);
        const sc = (res.scorecard ?? {}) as Record<string, unknown>;
        const imported = Number(sc.tables_imported ?? 0);
        const discovered = Number(sc.tables_discovered ?? imported);
        pushToast({
          tone: "ok",
          title: `HANA snapshot committed (MANDT ${String(res.mandt ?? payload.mandt)})`,
          detail: `${imported}/${discovered} tables imported cleanly into this workspace.`,
        });
      }
    } catch (err) {
      reportApiError(commit ? "HANA SQL Sandbox sync" : "HANA Dry-Run preview", err);
    } finally {
      setSyncingHana(false);
    }
  };

  const handleRecompareSource = async () => {
    setRecomparing(true);
    try {
      await hanaCompareQuery.refetch();
      pushToast({ tone: "ok", title: "Re-compared sandbox parity against HANA source" });
    } catch (err) {
      reportApiError("Compare vs Source", err);
    } finally {
      setRecomparing(false);
    }
  };

  const handleResetSnapshot = async () => {
    setResettingSnapshot(true);
    const sidLabel = coverageSummary?.sid ?? "HANA";
    try {
      if (isLiveServerConnected) {
        await bomcadApi.resetHanaSnapshot(activeTenant);
        resetHanaSandboxPreview();
        await Promise.all([
          queryClient.invalidateQueries({ queryKey: ["hana-compare-source", activeTenant] }),
          queryClient.invalidateQueries({ queryKey: ["hana-sales-orders", activeTenant] }),
          queryClient.invalidateQueries({ queryKey: ["hana-coverage", activeTenant] }),
        ]);
        pushToast({
          tone: "ok",
          title: `Reset to HANA ${sidLabel} Snapshot complete`,
          detail: "0 Local Sandbox Deltas · Baseline parity restored (read-only against HANA).",
        });
      } else {
        resetHanaSandboxPreview();
        pushToast({
          tone: "ok",
          title: "Reset to HANA BKQ Snapshot complete",
          detail: "0 Local Sandbox Deltas · All simulated credit releases reverted to baseline.",
        });
      }
    } catch (err) {
      reportApiError("Reset HANA Snapshot", err);
    } finally {
      setResettingSnapshot(false);
    }
  };

  const handleRunExtensionSearch = (qOverride?: string) => {
    const next = (qOverride ?? extQueryInput).trim();
    if (qOverride !== undefined) {
      setExtQueryInput(qOverride);
    }
    setSubmittedExtQuery(next);
  };

  // Step 1: Dry-run migration upload (commit: false)
  const handleMigrationUpload = async (kind: "quickbooks" | "sap", fileList: FileList | null) => {
    if (!fileList || fileList.length === 0) return;
    const files = Array.from(fileList);
    const firstFile = files[0];
    setImporting(true);
    try {
      if (kind === "quickbooks") {
        let body: Record<string, unknown>;
        if (files.length > 1) {
          const fileMap: Record<string, string> = {};
          for (const f of files) {
            fileMap[f.name] = await f.text();
          }
          body = { format: "csv", files: fileMap, commit: false };
        } else {
          const lowerName = firstFile.name.toLowerCase();
          const isZip = lowerName.endsWith(".zip");
          const isText =
            lowerName.endsWith(".iif") ||
            lowerName.endsWith(".csv") ||
            lowerName.endsWith(".json") ||
            lowerName.endsWith(".xml");
          const format = isZip
            ? "zip"
            : lowerName.endsWith(".iif")
              ? "iif"
              : lowerName.endsWith(".json")
                ? "qbo_json"
                : lowerName.endsWith(".csv")
                  ? "csv"
                  : "auto";
          body = isText
            ? { format, filename: firstFile.name, payload: await firstFile.text(), commit: false }
            : {
                format,
                filename: firstFile.name,
                content_base64: await fileToBase64(firstFile),
                commit: false,
              };
        }

        const res = await bomcadApi.migrateQuickbooks(activeTenant, body);
        const balanced = res.balanced !== false && res.trial_balance_balanced !== false;
        setPendingMigration({
          kind: "quickbooks",
          fileNames: files.map((f) => f.name),
          requestBody: body,
          report: res,
          canCommit: balanced,
          committed: false,
        });
        setImportLog({
          tone: balanced ? "ok" : "error",
          text: `QuickBooks dry-run validated ${files.map((f) => f.name).join(", ")} (balanced=${String(balanced)}).`,
        });
        pushToast({ tone: "ok", title: `QuickBooks migration previewed: ${firstFile.name}` });
      } else {
        const tables: Record<string, string> = {};
        for (const f of files) {
          const lowerName = f.name.toLowerCase();
          const isText =
            lowerName.endsWith(".csv") ||
            lowerName.endsWith(".json") ||
            lowerName.endsWith(".xml") ||
            lowerName.endsWith(".txt");
          tables[f.name] = isText ? await f.text() : await fileToBase64(f);
        }
        const body: Record<string, unknown> = { tables, commit: false };
        const res = await bomcadApi.migrateSap(activeTenant, body);
        const blocked = Boolean(res.blocked ?? false);
        setPendingMigration({
          kind: "sap",
          fileNames: files.map((f) => f.name),
          requestBody: body,
          report: res,
          canCommit: !blocked,
          committed: false,
        });
        // Keep exact "SAP LTMC pre-check completed for <file>" log format for contract tests
        const fileLabel = files.length === 1 ? firstFile.name : files.map((f) => f.name).join(", ");
        setImportLog({
          tone: blocked ? "error" : "ok",
          text: `SAP LTMC pre-check completed for ${fileLabel} (blocked=${String(blocked)}).`,
        });
        pushToast({ tone: "ok", title: `SAP LTMC migration previewed: ${firstFile.name}` });
      }
    } catch (err) {
      if (isLiveServerConnected) {
        const formatted = formatApiError(err);
        setImportLog({
          tone: "error",
          text: `${formatted.title}: ${formatted.message}`,
        });
        reportApiError(`${kind === "quickbooks" ? "QuickBooks" : "SAP LTMC"} dry-run`, err);
      } else {
        await fileToBase64(firstFile);
        setPendingMigration({
          kind,
          fileNames: files.map((f) => f.name),
          requestBody: { commit: false },
          report: { balanced: true, blocked: false, preview: true },
          canCommit: true,
          committed: false,
        });
        const sizeLabel =
          firstFile.size < 1024 ? `${firstFile.size} B` : `${(firstFile.size / 1024).toFixed(1)} KB`;
        setImportLog({
          tone: "info",
          text: `Validated ${firstFile.name} (${sizeLabel}) in Preview mode. Connect to your workspace to commit this ${kind === "quickbooks" ? "QuickBooks" : "SAP LTMC"} import.`,
        });
        pushToast({ tone: "info", title: `Validated ${firstFile.name} for ${kind} migration (Preview)` });
      }
    } finally {
      setImporting(false);
    }
  };

  // Step 2: Commit validated Dry-Run Migration (`commit: true`)
  const handleCommitPendingMigration = async () => {
    if (!pendingMigration || !pendingMigration.canCommit || pendingMigration.committed) return;
    setImporting(true);
    try {
      if (!isLiveServerConnected) {
        setPendingMigration((prev) => (prev ? { ...prev, committed: true } : null));
        pushToast({
          tone: "info",
          title: "Preview commit simulated",
          detail: "Connect to your workspace to commit this migration to your books.",
        });
        return;
      }

      const commitBody = { ...pendingMigration.requestBody, commit: true };
      const res =
        pendingMigration.kind === "quickbooks"
          ? await bomcadApi.migrateQuickbooks(activeTenant, commitBody)
          : await bomcadApi.migrateSap(activeTenant, commitBody);

      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["statements", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["trial-balance", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["dimension-pnl", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["shell-overview", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["master", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["books-accounts", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["books-bills", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["books-invoices", activeTenant] }),
      ]);

      setPendingMigration((prev) => (prev ? { ...prev, report: res, committed: true } : null));
      const label = pendingMigration.kind === "quickbooks" ? "QuickBooks" : "SAP LTMC";
      setImportLog({
        tone: "ok",
        text: `${label} migration committed to ledger (${pendingMigration.fileNames.join(", ")}).`,
      });
      pushToast({
        tone: "ok",
        title: `${label} migration committed to ledger`,
        detail: "Financial statements, COA, and master records refreshed.",
      });
    } catch (err) {
      const formatted = formatApiError(err);
      setImportLog({ tone: "error", text: `${formatted.title}: ${formatted.message}` });
      reportApiError("Commit migration", err);
    } finally {
      setImporting(false);
    }
  };

  const openCustomTableDrawer = (tableName: string) => {
    setCustomTableDrawer(tableName);
    setCustomTableOffset(0);
  };

  const hanaTabLabel =
    isLiveServerConnected && coverageSummary
      ? `HANA SQL Production Sandbox (${coverageSummary.sid})`
      : !isLiveServerConnected && isBkqTenant
        ? "HANA SQL Production Sandbox (BKQ)"
        : "HANA SQL Production Sandbox";

  return (
    <>
      <div className="page-header">
        <div className="page-header-left">
          <h1 className="page-title">Integrations &amp; Migration Import</h1>
        </div>
        {showHanaTab && activeTab === "hana" ? (
          <div className="page-actions">
            <button
              type="button"
              className="btn"
              data-testid="hana-connect-open-btn"
              disabled={!canManageIntegrations}
              onClick={() => setHanaConnectOpen(true)}
            >
              <Plug size={13} />
              <span>Configure HANA Source</span>
            </button>
            <button
              type="button"
              className="btn"
              onClick={() => void handleRecompareSource()}
              disabled={recomparing || (isLiveServerConnected && !coverageSummary)}
              data-testid="hana-recompare-btn"
            >
              <GitCompare size={13} />
              <span>{recomparing ? "Comparing…" : "Compare vs Source"}</span>
            </button>
            <button
              type="button"
              className="btn btn-primary"
              data-testid="hana-reset-snapshot-btn"
              onClick={() => void handleResetSnapshot()}
              disabled={!canManageIntegrations || resettingSnapshot || (isLiveServerConnected && !coverageSummary)}
            >
              <RotateCcw size={13} />
              <span>{resettingSnapshot ? "Resetting…" : "Reset to HANA Snapshot"}</span>
            </button>
          </div>
        ) : (
          <div className="page-actions">
            <div className="inline-metric">
              <span>
                {connectors.filter((c) => c.status === "Configured").length}/{connectors.length} adapters configured
              </span>
            </div>
            {caps.can_manage_agents && (
              <button
                type="button"
                className="btn btn-primary"
                onClick={() => setAgentConnectOpen(true)}
                data-testid="integrations-connect-agent-btn"
              >
                <Plug size={13} />
                <span>Connect Agent</span>
              </button>
            )}
          </div>
        )}
      </div>

      <div className="subtabs" role="tablist" aria-label="Integrations sections">
        <button
          type="button"
          role="tab"
          aria-selected={activeTab === "adapters"}
          className={`subtab${activeTab === "adapters" ? " active" : ""}`}
          onClick={() => setActiveTab("adapters")}
        >
          <Link2 size={13} />
          <span>Adapters, Vault &amp; File Migration</span>
        </button>
        {showHanaTab && (
          <button
            type="button"
            role="tab"
            aria-selected={activeTab === "hana"}
            className={`subtab${activeTab === "hana" ? " active" : ""}`}
            onClick={() => setActiveTab("hana")}
            data-testid="hana-sandbox-tab"
          >
            <Database size={13} />
            <span>{hanaTabLabel}</span>
          </button>
        )}
      </div>

      {activeTab === "adapters" && (
        <div style={{ display: "flex", flexDirection: "column", gap: "var(--gap-md)" }}>
          <div className="grid-2">
            {/* Adapter Readiness Catalog — Hairline Table */}
            <div className="card">
              <div className="card-header">
                <h2 className="card-title">
                  <Link2 size={14} />
                  <span>Adapters</span>
                </h2>
                <span className="cell-muted num">
                  {connectors.filter((c) => c.status === "Configured").length}/{connectors.length} ready
                </span>
              </div>
              {connectors.length === 0 ? (
                <div className="card-body cell-muted">
                  {integrationsQuery.isLoading
                    ? "Checking connected integrations…"
                    : "No integration adapters returned."}
                </div>
              ) : (
                <div className="table-wrap">
                  <table className="data-table">
                    <thead>
                      <tr>
                        <th>Adapter</th>
                        <th>Category</th>
                        <th>Status</th>
                      </tr>
                    </thead>
                    <tbody>
                      {connectors.map((c) => {
                        const isConfigured = c.status === "Configured";
                        const statusLabel = formatStatusLabel(c.status);
                        return (
                          <tr
                            key={c.id}
                            onClick={() =>
                              inspect({
                                id: c.id,
                                kind: `Integration · ${c.category}`,
                                area: "operations",
                                title: c.name,
                                status: { label: statusLabel, tone: isConfigured ? "green" : "neutral" },
                                deepLink: `bomcad://${activeTenant}/operations/integrations/${c.id}`,
                                sections: [
                                  {
                                    title: "Adapter Status",
                                    items: [
                                      { label: "Category", value: c.category },
                                      { label: "Readiness", value: c.detail },
                                    ],
                                  },
                                ],
                              })
                            }
                          >
                            <td>
                              <div className="cell-focal">{c.name}</div>
                              {c.detail && c.detail !== c.status && (
                                <div className="cell-muted" style={{ fontSize: "11.5px" }}>
                                  {c.detail}
                                </div>
                              )}
                            </td>
                            <td className="cell-secondary">{c.category}</td>
                            <td>
                              <span className={`status-signal ${isConfigured ? "ok" : "neutral"}`}>
                                <span className={`dot${isConfigured ? "" : " hollow"}`} />
                                <span>{statusLabel}</span>
                              </span>
                            </td>
                          </tr>
                        );
                      })}
                    </tbody>
                  </table>
                </div>
              )}
            </div>

            {/* 2-Step QuickBooks & SAP LTMC Migration Wizard (Dry-Run -> Commit) */}
            <div className="card" data-testid="migration-wizard-card">
              <div className="card-header">
                <h2 className="card-title">
                  <FileSpreadsheet size={14} />
                  <span>QuickBooks & SAP LTMC 2-Step Cutover</span>
                </h2>
                <span className="badge badge-teal mono">Step 1 Dry-Run → Step 2 Commit</span>
              </div>
              <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 12 }}>
                <p style={{ margin: 0, fontSize: "var(--text-sm)", color: "var(--text-secondary)" }}>
                  Step 1 runs a read-only Trial Balance tie-out and pre-check. Step 2 commits validated records to your ledger.
                </p>
                <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
                  <label className="btn btn-primary" style={{ cursor: "pointer" }}>
                    {importing ? <RefreshCw size={13} /> : <Upload size={13} />}
                    <span>Import QuickBooks Export</span>
                    <input
                      type="file"
                      accept=".csv,.iif,.zip,.json"
                      multiple
                      hidden
                      onChange={(e) => {
                        void handleMigrationUpload("quickbooks", e.target.files);
                        e.target.value = "";
                      }}
                    />
                  </label>
                  <label className="btn" style={{ cursor: "pointer" }}>
                    <Upload size={13} />
                    <span>Import SAP LTMC Template</span>
                    <input
                      type="file"
                      accept=".xml,.csv,.xlsx,.json"
                      multiple
                      hidden
                      onChange={(e) => {
                        void handleMigrationUpload("sap", e.target.files);
                        e.target.value = "";
                      }}
                    />
                  </label>
                </div>

                {importLog && (
                  <div
                    className={`banner ${
                      importLog.tone === "error"
                        ? "banner-error"
                        : importLog.tone === "ok"
                          ? "banner-ok"
                          : "banner-info"
                    }`}
                    data-testid="migration-import-log"
                  >
                    {importLog.text}
                  </div>
                )}

                {pendingMigration && (
                  <div
                    data-testid="migration-dry-run-panel"
                    style={{
                      display: "flex",
                      flexDirection: "column",
                      gap: 10,
                      padding: 10,
                      borderRadius: "var(--radius-sm)",
                      border: "1px solid var(--border-hairline)",
                      background: "var(--bg-panel)",
                    }}
                  >
                    <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                      <div>
                        <strong style={{ fontSize: "var(--text-sm)" }}>
                          {pendingMigration.kind === "quickbooks" ? "QuickBooks" : "SAP LTMC"} Tie-Out Preview
                        </strong>
                        <div className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                          {pendingMigration.fileNames.join(", ")}
                        </div>
                      </div>
                      <span
                        className={`badge ${
                          pendingMigration.committed
                            ? "badge-green"
                            : pendingMigration.canCommit
                              ? "badge-teal"
                              : "badge-red"
                        }`}
                      >
                        {pendingMigration.committed
                          ? "Committed"
                          : pendingMigration.canCommit
                            ? "Ready to Commit"
                            : "Blocked / Out of Balance"}
                      </span>
                    </div>

                    {/* Entity counts & TB tie-out summary */}
                    <div
                      style={{
                        display: "grid",
                        gridTemplateColumns: "repeat(auto-fill, minmax(135px, 1fr))",
                        gap: 6,
                        fontSize: "var(--text-xs)",
                      }}
                    >
                      {pendingMigration.report.trial_balance_debits !== undefined && (
                        <div className="kpi-card" style={{ padding: 6 }}>
                          <span className="kpi-label">TB Debits</span>
                          <span className="mono" style={{ fontWeight: 700 }}>
                            {String(pendingMigration.report.trial_balance_debits)}
                          </span>
                        </div>
                      )}
                      {pendingMigration.report.trial_balance_credits !== undefined && (
                        <div className="kpi-card" style={{ padding: 6 }}>
                          <span className="kpi-label">TB Credits</span>
                          <span className="mono" style={{ fontWeight: 700 }}>
                            {String(pendingMigration.report.trial_balance_credits)}
                          </span>
                        </div>
                      )}
                      {[
                        ["accounts_persisted", "Accounts"],
                        ["customers_persisted", "Customers"],
                        ["vendors_persisted", "Vendors"],
                        ["items_persisted", "Items"],
                        ["journals_persisted", "Journals"],
                        ["total_stock_qty", "Stock Qty"],
                        ["total_stock_value", "Stock Value"],
                      ]
                        .filter(([k]) => pendingMigration.report[k] !== undefined)
                        .map(([k, label]) => (
                          <div key={k} className="kpi-card" style={{ padding: 6 }}>
                            <span className="kpi-label">{label}</span>
                            <span className="mono" style={{ fontWeight: 700 }}>
                              {String(pendingMigration.report[k])}
                            </span>
                          </div>
                        ))}
                    </div>

                    {extractMigrationWarnings(pendingMigration.report).length > 0 && (
                      <div className="banner banner-warn" style={{ flexDirection: "column", gap: 4, fontSize: "var(--text-xs)" }}>
                        <strong>Pre-Check Warnings / Diagnostics:</strong>
                        {extractMigrationWarnings(pendingMigration.report)
                          .slice(0, 6)
                          .map((w, idx) => (
                            <div key={idx}>• {w}</div>
                          ))}
                      </div>
                    )}

                    <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
                      <button
                        type="button"
                        className="btn btn-ghost"
                        onClick={() => setPendingMigration(null)}
                      >
                        Dismiss
                      </button>
                      <button
                        type="button"
                        className="btn btn-primary"
                        data-testid="commit-migration-btn"
                        disabled={!canManageIntegrations || !pendingMigration.canCommit || pendingMigration.committed || importing}
                        onClick={() => void handleCommitPendingMigration()}
                      >
                        <CheckCircle2 size={13} />
                        <span>
                          {pendingMigration.committed
                            ? "Committed to Ledger"
                            : importing
                              ? "Committing…"
                              : "Commit Migration to Ledger"}
                        </span>
                      </button>
                    </div>
                  </div>
                )}
              </div>
            </div>
          </div>

          {/* Per-Tenant Encrypted Credential Vault UI */}
          <div className="card" data-testid="credential-vault-card">
            <div className="card-header">
              <h2 className="card-title">
                <KeyRound size={14} />
                <span>Per-Tenant Encrypted Credential Vault & Sync</span>
              </h2>
              <span className="badge badge-green">Encrypted · Write-Only</span>
            </div>
            <div className="table-wrap">
              <table className="data-table">
                <thead>
                  <tr>
                    <th>Provider</th>
                    <th>Domain</th>
                    <th>Vault Status</th>
                    <th>Last Updated</th>
                    <th className="align-right">Actions</th>
                  </tr>
                </thead>
                <tbody>
                  {VAULT_PROVIDERS.map((def) => {
                    const cred = vaultCredentialMap.get(def.provider);
                    const configured = Boolean(cred?.configured);
                    const busyRow = syncingProvider === def.provider;
                    return (
                      <tr key={def.provider} data-testid={`vault-row-${def.provider}`}>
                        <td className="cell-focal">{def.label}</td>
                        <td className="cell-secondary">{def.category}</td>
                        <td>
                          <span className={`status-signal ${configured ? "ok" : "neutral"}`}>
                            <span className={`dot${configured ? "" : " hollow"}`} />
                            <span>{configured ? "Configured" : "Not configured"}</span>
                          </span>
                        </td>
                        <td className="mono cell-muted" style={{ fontSize: "12px" }}>
                          {cred?.updated_at ?? "—"}
                        </td>
                        <td className="r">
                          <RowActionMenu
                            primary={
                              configured
                                ? {
                                    label: busyRow ? "Syncing…" : "Sync Now",
                                    disabled: !isLiveServerConnected || !canManageIntegrations || busyRow,
                                    onClick: () => void handleSyncProvider(def),
                                    testId: `vault-sync-${def.provider}`,
                                  }
                                : {
                                    label: "Configure",
                                    disabled: !isLiveServerConnected || !canManageIntegrations || busyRow,
                                    onClick: () => openCredentialDrawer(def),
                                    testId: `vault-configure-${def.provider}`,
                                  }
                            }
                            overflow={
                              configured
                                ? [
                                    {
                                      label: "Update Keys",
                                      disabled: !isLiveServerConnected || !canManageIntegrations || busyRow,
                                      onClick: () => openCredentialDrawer(def),
                                      testId: `vault-configure-${def.provider}`,
                                    },
                                    {
                                      label: "Remove Credentials",
                                      tone: "danger",
                                      dividerBefore: true,
                                      disabled: !isLiveServerConnected || !canManageIntegrations || busyRow,
                                      onClick: () => void handleDeleteCredential(def),
                                      testId: `vault-delete-${def.provider}`,
                                    },
                                  ]
                                : []
                            }
                            menuLabel={`Actions for ${def.label} credentials`}
                          />
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            </div>
          </div>
        </div>
      )}

      {showHanaTab && activeTab === "hana" && (
        <div style={{ display: "flex", flexDirection: "column", gap: "var(--gap-md)" }}>
          {/* Empty setup state when no HANA snapshot has been imported yet */}
          {isLiveServerConnected && !coverageSummary ? (
            <div className="card" data-testid="hana-setup-empty-card">
              <div className="card-header">
                <h2 className="card-title">
                  <Database size={14} />
                  <span>Connect SAP HANA Read-Only Production Source</span>
                </h2>
                <span className="badge badge-neutral">No Snapshot Imported Yet</span>
              </div>
              <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 12 }}>
                {hanaCoverageQuery.isLoading ? (
                  <div style={{ color: "var(--text-secondary)" }}>
                    Checking SAP HANA snapshot coverage for <span className="mono">{activeTenant}</span>…
                  </div>
                ) : hanaCoverageQuery.error && !isCoverage404 ? (
                  <div className="banner banner-error">
                    <AlertTriangle size={15} />
                    <span>
                      {formatApiError(hanaCoverageQuery.error).title}: {formatApiError(hanaCoverageQuery.error).message}
                    </span>
                  </div>
                ) : (
                  <p style={{ margin: 0, fontSize: "var(--text-sm)", color: "var(--text-secondary)" }}>
                    Import a read-only SAP HANA snapshot via HTTPS SQL Gateway, PostgreSQL HANA Mirror, SQLite Mirror, CSV export directory, or inline CSV tables. Changes stay isolated in this workspace without writing back to SAP.
                  </p>
                )}
                <div>
                  <button
                    type="button"
                    className="btn btn-primary"
                    onClick={() => setHanaConnectOpen(true)}
                  >
                    <Plug size={13} />
                    <span>Connect & Import HANA Source</span>
                  </button>
                </div>
              </div>
            </div>
          ) : (
            coverageSummary && (
              <>
                {/* Read-Only Sandbox Isolation Banner */}
                <div
                  className="banner banner-info"
                  style={{ justifyContent: "space-between", alignItems: "center", flexWrap: "wrap" }}
                >
                  <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                    <ShieldCheck size={16} style={{ color: "var(--accent)" }} />
                    <strong>
                      SANDBOX ISOLATED · HANA {coverageSummary.sid} READ-ONLY ({coverageSummary.readOnlyUser})
                    </strong>
                    <span className="badge badge-teal mono">MANDT={coverageSummary.mandt}</span>
                    {coverageSummary.piiMasked && (
                      <span className="badge badge-green" data-testid="hana-pii-masked-badge">
                        PII MASKED
                      </span>
                    )}
                    <span className="badge badge-green mono">
                      {coverageSummary.columnsSilentlyDropped} Silent Drops
                    </span>
                  </div>
                  <span className="mono num" style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                    Schema {coverageSummary.schema}
                    {coverageSummary.asOfDate ? ` · As Of ${coverageSummary.asOfDate}` : ""}
                  </span>
                </div>

                {/* 1. Coverage Scorecard KPIs */}
                <div className="kpi-grid" data-testid="hana-coverage-scorecard">
                  <div
                    className="kpi-card"
                    onClick={() =>
                      inspect({
                        id: `${coverageSummary.sid}-COVERAGE`,
                        kind: "HANA Coverage Scorecard",
                        area: "operations",
                        title: `${coverageSummary.tablesMapped}/${coverageSummary.tablesDiscovered} Mapped · ${coverageSummary.tablesPreservedRaw}/${coverageSummary.tablesDiscovered} Preserved Raw · ${coverageSummary.columnsSilentlyDropped} Silent Drops`,
                        status: { label: `${coverageSummary.columnCoveragePct} Column Representation`, tone: "green" },
                        deepLink: `bomcad://${activeTenant}/operations/integrations/hana-coverage`,
                        sapLineage: {
                          sourceTable: "SYS.TABLE_COLUMNS / T000 / T001",
                          sapKey: `${coverageSummary.schema} / ${coverageSummary.sid} / MANDT ${coverageSummary.mandt}`,
                          mandt: coverageSummary.mandt,
                          scalingNote: coverageSummary.tcurxNote,
                          rawColumnCount: coverageSummary.columnsTotal,
                        },
                        sections: [
                          {
                            title: "Ingestion Completeness",
                            items: [
                              { label: "Tables Mapped", value: `${coverageSummary.tablesMapped}/${coverageSummary.tablesDiscovered}`, mono: true },
                              { label: "Preserved Raw / Z*", value: `${coverageSummary.tablesPreservedRaw}/${coverageSummary.tablesDiscovered}`, mono: true },
                              { label: "Silent Column Drops", value: String(coverageSummary.columnsSilentlyDropped), mono: true, tone: "green" },
                              { label: "PII Masking", value: coverageSummary.piiMasked ? "PII Anonymized" : "Off", tone: coverageSummary.piiMasked ? "green" : "orange" },
                            ],
                          },
                        ],
                      })
                    }
                  >
                    <span className="kpi-label">Coverage Scorecard</span>
                    <span className="kpi-value mono num">
                      {coverageSummary.tablesMapped}/{coverageSummary.tablesDiscovered} Mapped
                    </span>
                    <span className="kpi-sub">
                      {coverageSummary.tablesPreservedRaw}/{coverageSummary.tablesDiscovered} Preserved Raw · {coverageSummary.columnsSilentlyDropped} Silent Drops
                    </span>
                  </div>

                  <div className="kpi-card">
                    <span className="kpi-label">Column Representation</span>
                    <span className="kpi-value mono num" style={{ color: "var(--status-green)" }}>
                      {isLiveServerConnected ? coverageSummary.columnCoveragePct : "100%"}
                    </span>
                    <span className="kpi-sub mono num">
                      {coverageSummary.columnsMappedFirstClass} first-class + {coverageSummary.columnsPreservedExtensions}{" "}
                      {profileConfig.showHanaTabs ? "ZZ_* / ext" : "extensions"}
                    </span>
                  </div>

                  <div className="kpi-card">
                    <span className="kpi-label">Client Isolation</span>
                    <span className="kpi-value mono num">MANDT={coverageSummary.mandt}</span>
                    <span className="kpi-sub">
                      {!isLiveServerConnected
                        ? "000 (999 EA) & 200 (€500k) excluded"
                        : coverageSummary.excludedClients.length > 0
                          ? `Excluded clients: ${coverageSummary.excludedClients.join(", ")} (${coverageSummary.decoyRowsFiltered} rows filtered)`
                          : "Strict MANDT SQL filter active"}
                    </span>
                  </div>

                  <div className="kpi-card">
                    <span className="kpi-label">Basis Currency & FX</span>
                    <span className="kpi-value mono num" style={{ color: "var(--accent)" }}>
                      {!isLiveServerConnected ? "TCURX JPY ×100" : coverageSummary.jpyTcurxVerified ? "TCURX Verified" : "TCURX Active"}
                    </span>
                    <span className="kpi-sub mono num">
                      {!isLiveServerConnected
                        ? "TCURR 79739384 → 2026-06-15"
                        : coverageSummary.asOfDate
                          ? `TCURR FX As Of ${coverageSummary.asOfDate}`
                          : "TCURR / TCURF Loaded"}
                    </span>
                  </div>
                </div>

                {/* Basis Verification Details */}
                <div className="card">
                  <div className="card-header">
                    <h2 className="card-title">
                      <ShieldCheck size={14} />
                      <span>Basis Correctness Verification (TCURX · TCURR · BUT000 Dual-Role · PII Mask)</span>
                    </h2>
                    <span className="badge badge-green">
                      {coverageSummary.acdoca0lBalanced && coverageSummary.acdoca2lBalanced
                        ? "All Basis Checks Verified"
                        : "Check Tie-Out Diagnostics"}
                    </span>
                  </div>
                  <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 8, fontSize: "var(--text-sm)" }}>
                    <div className="inspector-zz-row">
                      <span className="inspector-zz-key">TCURX Currency Scaling</span>
                      <span className="inspector-zz-val">{coverageSummary.tcurxNote}</span>
                    </div>
                    <div className="inspector-zz-row">
                      <span className="inspector-zz-key">TCURR / TCURF FX Table</span>
                      <span className="inspector-zz-val">{coverageSummary.tcurrNote}</span>
                    </div>
                    <div className="inspector-zz-row">
                      <span className="inspector-zz-key">BUT000 Unified BP & PII Mask</span>
                      <span className="inspector-zz-val">{coverageSummary.bpDualRoleNote}</span>
                    </div>
                    {coverageSummary.tieOutNotes.map((note, idx) => (
                      <div key={idx} className="inspector-zz-row">
                        <span className="inspector-zz-key">Tie-Out Note {idx + 1}</span>
                        <span className="inspector-zz-val">{note}</span>
                      </div>
                    ))}
                  </div>
                </div>

                {/* 2. Custom field and extension table search */}
                <div className="card" data-testid="hana-extension-search">
                  <div className="card-header">
                    <h2 className="card-title">
                      <Search size={14} />
                      <span>
                        Custom Field &amp; Extension Table Search
                        {profileConfig.showHanaTabs ? " (ZZ_* / Z*)" : ""}
                      </span>
                    </h2>
                    {extensionQuickChips.length > 0 && (
                      <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
                        {extensionQuickChips.map((chip) => (
                          <button
                            key={chip}
                            type="button"
                            className={`btn mono${submittedExtQuery === chip ? " btn-primary" : ""}`}
                            style={{ fontSize: "var(--text-xs)", padding: "3px 8px" }}
                            onClick={() => handleRunExtensionSearch(chip)}
                          >
                            {chip}
                          </button>
                        ))}
                      </div>
                    )}
                  </div>
                  <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 10 }}>
                    <div style={{ display: "flex", gap: 8 }}>
                      <input
                        type="text"
                        className="input mono"
                        aria-label={
                          profileConfig.showHanaTabs
                            ? "Search custom fields (ZZ_*) and extension tables (Z*)"
                            : "Search custom fields and extension tables"
                        }
                        data-testid="hana-ext-search-input"
                        placeholder={
                          profileConfig.showHanaTabs
                            ? "Search custom fields (ZZ_*) or extension tables (Z*)…"
                            : "Search custom fields or extension table values…"
                        }
                        value={extQueryInput}
                        onChange={(e) => setExtQueryInput(e.target.value)}
                        onKeyDown={(e) => {
                          if (e.key === "Enter") handleRunExtensionSearch();
                        }}
                      />
                      <button
                        type="button"
                        className="btn btn-primary"
                        data-testid="hana-ext-search-btn"
                        onClick={() => handleRunExtensionSearch()}
                      >
                        <Search size={13} />
                        <span>Search Extensions</span>
                      </button>
                    </div>

                    <div className="table-wrap">
                      <table className="data-table">
                        <thead>
                          <tr>
                            <th>SAP Table.Column</th>
                            <th>Matched Value</th>
                            <th>Target Entity</th>
                            <th>Summary</th>
                          </tr>
                        </thead>
                        <tbody>
                          {extensionMatches.length === 0 ? (
                            <tr>
                              <td colSpan={4} style={{ textAlign: "center", color: "var(--text-muted)", padding: 14 }}>
                                {hanaSearchQuery.isLoading
                                  ? "Searching custom fields and extension tables…"
                                  : `No custom fields or extension table rows match "${submittedExtQuery}".`}
                              </td>
                            </tr>
                          ) : (
                            extensionMatches.map((m) => (
                              <tr
                                key={m.id}
                                onClick={() =>
                                  inspect({
                                    id: m.entityId,
                                    kind: `SAP ${m.entityKind}`,
                                    area: "operations",
                                    title: `${m.table}.${m.column} = ${m.value}`,
                                    status: { label: "Stored in Workspace", tone: "teal" },
                                    deepLink: `bomcad://${activeTenant}/operations/integrations/lineage/${encodeURIComponent(m.entityId)}`,
                                    hanaLineageRef: {
                                      entity: m.entityKind === "Custom Z* Table" ? "table" : m.entityKind,
                                      id: m.entityId,
                                    },
                                    sapLineage: {
                                      sourceTable: m.table,
                                      sapKey: m.sapKey,
                                      mandt: coverageSummary.mandt,
                                      zzExtensions: m.zzExtensions,
                                    },
                                    sections: [
                                      {
                                        title: "Search Match",
                                        items: [
                                          { label: "Field", value: `${m.table}.${m.column}`, mono: true },
                                          { label: "Value", value: m.value, mono: true, tone: "green" },
                                          { label: "Target Record", value: m.entityId, mono: true },
                                          { label: "Description", value: m.summary },
                                        ],
                                      },
                                    ],
                                  })
                                }
                              >
                                <td className="mono" style={{ fontWeight: 650 }}>
                                  {m.table}.{m.column}
                                </td>
                                <td className="mono" style={{ color: "var(--accent)", fontWeight: 700 }}>
                                  {m.value}
                                </td>
                                <td>
                                  <span className="badge badge-teal mono">{m.entityId}</span>
                                </td>
                                <td style={{ color: "var(--text-secondary)" }}>{m.summary}</td>
                              </tr>
                            ))
                          )}
                        </tbody>
                      </table>
                    </div>
                  </div>
                </div>

                {/* 3. Compare vs. HANA Source Parity & Local Sandbox Deltas (C4) */}
                <div className="card" data-testid="hana-compare-source">
                  <div className="card-header">
                    <h2 className="card-title">
                      <GitCompare size={14} />
                      <span>Compare vs. HANA Source Parity Checksums & Local Sandbox Deltas</span>
                    </h2>
                    <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                      <span
                        className={`badge mono ${compareVarianceLabel === "0.00" ? "badge-green" : "badge-orange"}`}
                      >
                        Ingestion Variance: {compareVarianceLabel}
                      </span>
                      <span
                        className={`badge mono num ${localDeltaCount > 0 ? "badge-orange" : "badge-teal"}`}
                        data-testid="hana-local-delta-count"
                      >
                        {localDeltaCount} Local Sandbox {localDeltaCount === 1 ? "Delta" : "Deltas"}
                      </span>
                    </div>
                  </div>

                  <div className="table-wrap">
                    <table className="data-table">
                      <thead>
                        <tr>
                          <th>Company Scope</th>
                          <th>Table Group</th>
                          <th className="align-right">HANA Source Total</th>
                          <th className="align-right">Sandbox Total</th>
                          <th className="align-right">Variance</th>
                          <th>Basis / FX Verification</th>
                        </tr>
                      </thead>
                      <tbody>
                        {parityChecksums.length === 0 ? (
                          <tr>
                            <td colSpan={6} style={{ textAlign: "center", color: "var(--text-muted)", padding: 14 }}>
                              {hanaCompareQuery.isLoading
                                ? "Comparing sandbox totals against source snapshot…"
                                : `Source parity verified (variance=${compareVarianceLabel}).`}
                            </td>
                          </tr>
                        ) : (
                          parityChecksums.map((row) => (
                            <tr
                              key={row.id}
                              onClick={() =>
                                inspect({
                                  id: row.id.toUpperCase(),
                                  kind: "HANA Source Parity Checksum",
                                  area: "operations",
                                  title: `${row.scope} · ${row.tableGroup}`,
                                  status: {
                                    label: `Variance ${row.variance}`,
                                    tone: row.passed ? "green" : "red",
                                  },
                                  deepLink: `bomcad://${activeTenant}/operations/integrations/compare/${row.id}`,
                                  sapLineage: {
                                    sourceTable: row.tableGroup,
                                    sapKey: `${coverageSummary.sid} / ${row.company || "GROUP"} / ${row.currency || "LOCAL"}`,
                                    mandt: coverageSummary.mandt,
                                    scalingNote: row.scalingNote,
                                  },
                                  sections: [
                                    {
                                      title: "Tie-Out Totals",
                                      items: [
                                        { label: "HANA Source", value: row.sourceTotal, mono: true },
                                        { label: "Bomcad Sandbox", value: row.sandboxTotal, mono: true },
                                        {
                                          label: "Variance",
                                          value: row.variance,
                                          mono: true,
                                          tone: row.passed ? "green" : "red",
                                        },
                                      ],
                                    },
                                  ],
                                })
                              }
                            >
                              <td className="mono" style={{ fontWeight: 650 }}>{row.scope}</td>
                              <td>{row.tableGroup}</td>
                              <td className="align-right money">{row.sourceTotal}</td>
                              <td className="align-right money" style={{ fontWeight: 700 }}>{row.sandboxTotal}</td>
                              <td
                                className={`align-right money ${row.passed ? "money-pos" : "money-neg"}`}
                                style={{ fontWeight: 700 }}
                              >
                                {row.variance}
                              </td>
                              <td className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                                {row.scalingNote}
                              </td>
                            </tr>
                          ))
                        )}
                      </tbody>
                    </table>
                  </div>

                  {activeDeltas.length > 0 && (
                    <div className="card-body" style={{ borderTop: "1px solid var(--border-hairline)" }}>
                      <div style={{ fontWeight: 650, fontSize: "var(--text-sm)", marginBottom: 8 }}>
                        Active Local Sandbox Deltas (Read-Only vs. HANA {coverageSummary.sid})
                      </div>
                      <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                        {activeDeltas.map((delta) => (
                          <div
                            key={delta.id}
                            className="banner banner-warn"
                            style={{ justifyContent: "space-between", alignItems: "center" }}
                          >
                            <span>
                              <strong className="mono">{delta.entity} {delta.recordId}</strong> — {delta.detail}
                            </span>
                            <span className="mono" style={{ fontSize: "var(--text-xs)" }}>
                              {delta.timestamp}
                            </span>
                          </div>
                        ))}
                      </div>
                    </div>
                  )}
                </div>

                {/* 4. Transparent Table Coverage Explorer (100% Live + Custom Z* Pagination Drawer) */}
                <div className="card">
                  <div className="card-header">
                    <h2 className="card-title">
                      <Database size={14} />
                      <span>{coverageSummary.schema} Table & Column Coverage Explorer</span>
                    </h2>
                    <div className="segmented" role="group" aria-label="Filter table coverage">
                      {(
                        [
                          ["all", `All Buckets (${tableCoverageRows.length})`],
                          ["mapped", `Mapped (${isLiveServerConnected ? bucketCounts.mapped : coverageSummary.tablesMapped})`],
                          [
                            "raw_custom",
                            `Preserved Raw / Z* (${isLiveServerConnected ? bucketCounts.rawCustom : coverageSummary.tablesPreservedRaw})`,
                          ],
                          ["unmapped", "Explicitly Excluded"],
                        ] as const
                      ).map(([key, label]) => (
                        <button
                          key={key}
                          type="button"
                          className={coverageFilter === key ? "active" : ""}
                          onClick={() => setCoverageFilter(key)}
                        >
                          {label}
                        </button>
                      ))}
                    </div>
                  </div>
                  <div className="table-wrap">
                    <table className="data-table">
                      <thead>
                        <tr>
                          <th>SAP Table(s)</th>
                          <th>Domain</th>
                          <th>Bucket</th>
                          <th className="align-right">Rows</th>
                          <th className="align-right">Columns</th>
                          <th>App Representation / Business-Need Reason</th>
                          <th className="align-right" style={{ width: 112 }}>Explore</th>
                        </tr>
                      </thead>
                      <tbody>
                        {filteredTableCoverage.length === 0 ? (
                          <tr>
                            <td colSpan={7} style={{ textAlign: "center", color: "var(--text-muted)", padding: 16 }}>
                              No tables in this coverage bucket.
                            </td>
                          </tr>
                        ) : (
                          filteredTableCoverage.map((row) => (
                            <tr
                              key={row.table}
                              onClick={() =>
                                inspect({
                                  id: row.table,
                                  kind: `HANA Table · ${row.domain}`,
                                  area: "operations",
                                  title: row.table,
                                  status: {
                                    label:
                                      row.bucket === "mapped"
                                        ? "First-Class Mapped"
                                        : row.bucket === "raw_custom"
                                          ? "Preserved Raw / Z*"
                                          : "Explicitly Excluded",
                                    tone:
                                      row.bucket === "mapped"
                                        ? "green"
                                        : row.bucket === "raw_custom"
                                          ? "blue"
                                          : "orange",
                                  },
                                  deepLink: `bomcad://${activeTenant}/operations/integrations/table/${encodeURIComponent(row.table)}`,
                                  hanaLineageRef: { entity: "table", id: row.table },
                                  sapLineage: {
                                    sourceTable: row.table,
                                    sapKey: `${coverageSummary.schema} / MANDT ${coverageSummary.mandt}`,
                                    mandt: coverageSummary.mandt,
                                    rawColumnCount: row.columnsTotal,
                                  },
                                  sections: [
                                    {
                                      title: "Coverage Metrics",
                                      items: [
                                        { label: "Rows Synced", value: String(row.rows), mono: true },
                                        { label: "Mapped Columns", value: String(row.columnsMapped), mono: true },
                                        { label: "Extension Columns", value: String(row.columnsExtension), mono: true },
                                        { label: "Destination / Note", value: row.reason ?? row.destination },
                                      ],
                                    },
                                  ],
                                })
                              }
                            >
                              <td className="mono" style={{ fontWeight: 650 }}>{row.table}</td>
                              <td>{row.domain}</td>
                              <td>
                                <span
                                  className={`badge ${
                                    row.bucket === "mapped"
                                      ? "badge-green"
                                      : row.bucket === "raw_custom"
                                        ? "badge-blue"
                                        : "badge-orange"
                                  }`}
                                >
                                  {row.bucket === "mapped"
                                    ? "Mapped"
                                    : row.bucket === "raw_custom"
                                      ? "Preserved Raw"
                                      : "Unmapped (Explicit)"}
                                </span>
                              </td>
                              <td className="align-right mono num">{row.rows}</td>
                              <td className="align-right mono num">{row.columnsTotal}</td>
                              <td style={{ color: "var(--text-secondary)", fontSize: "var(--text-xs)" }}>
                                {row.reason ?? row.destination}
                              </td>
                              <td className="align-right" onClick={(e) => e.stopPropagation()}>
                                {row.bucket === "raw_custom" && (
                                  <button
                                    type="button"
                                    className="btn"
                                    onClick={() => openCustomTableDrawer(row.table)}
                                    data-testid={`inspect-custom-table-${row.table}`}
                                  >
                                    <Table2 size={12} />
                                    <span>Rows</span>
                                  </button>
                                )}
                              </td>
                            </tr>
                          ))
                        )}
                      </tbody>
                    </table>
                  </div>
                </div>
              </>
            )
          )}
        </div>
      )}

      {/* Credential Vault Configuration Drawer */}
      <DrawerModal
        open={credDrawerProvider !== null}
        onClose={() => setCredDrawerProvider(null)}
        title={`Configure ${credDrawerProvider?.label ?? ""} Credentials`}
        subtitle="Encrypted at rest in tenant credential vault. Secret values are write-only and never returned to the browser."
        variant="drawer"
        width="sm"
        testId="credential-vault-drawer"
        footer={
          <>
            <button type="button" className="btn" onClick={() => setCredDrawerProvider(null)}>
              Cancel
            </button>
            <button
              type="button"
              className="btn btn-primary"
              disabled={savingCred || (!credApiKey.trim() && !credApiSecret.trim() && !credWebhookSecret.trim() && !credExtraValue.trim())}
              onClick={() => void handleSaveCredential()}
              data-testid="save-credential-btn"
            >
              <KeyRound size={13} />
              <span>{savingCred ? "Encrypting & Saving…" : "Save Encrypted Credentials"}</span>
            </button>
          </>
        }
      >
        <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
          <div className="field">
            <label htmlFor="cred-api-key">API Key / Client ID</label>
            <input
              id="cred-api-key"
              type="password"
              autoComplete="new-password"
              className="input mono"
              placeholder="Enter key (write-only)"
              value={credApiKey}
              onChange={(e) => setCredApiKey(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="cred-api-secret">API Secret / Access Token (optional)</label>
            <input
              id="cred-api-secret"
              type="password"
              autoComplete="new-password"
              className="input mono"
              placeholder="Enter secret (write-only)"
              value={credApiSecret}
              onChange={(e) => setCredApiSecret(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="cred-webhook-secret">Webhook Signing Secret (optional)</label>
            <input
              id="cred-webhook-secret"
              type="password"
              autoComplete="new-password"
              className="input mono"
              placeholder="whsec_..."
              value={credWebhookSecret}
              onChange={(e) => setCredWebhookSecret(e.target.value)}
            />
          </div>
          {credDrawerProvider?.extraField && (
            <div className="field">
              <label htmlFor="cred-extra-field">{credDrawerProvider.extraField.label}</label>
              <input
                id="cred-extra-field"
                type="text"
                className="input mono"
                placeholder={credDrawerProvider.extraField.placeholder}
                value={credExtraValue}
                onChange={(e) => setCredExtraValue(e.target.value)}
              />
            </div>
          )}
        </div>
      </DrawerModal>

      {/* HANA source connection and import form drawer */}
      <DrawerModal
        open={hanaConnectOpen}
        onClose={() => setHanaConnectOpen(false)}
        title="Connect & Sync SAP HANA Sandbox Source"
        subtitle="Read-only SQL/CSV mirror ingestion into this workspace with PII masking and MANDT isolation."
        variant="drawer"
        width="md"
        testId="hana-connect-drawer"
        footer={
          <>
            <button type="button" className="btn" onClick={() => setHanaConnectOpen(false)}>
              Cancel
            </button>
            <button
              type="button"
              className="btn"
              disabled={syncingHana}
              onClick={() => void handleHanaConnectSubmit(false)}
              data-testid="hana-dry-run-btn"
            >
              <span>Dry-Run Preview</span>
            </button>
            <button
              type="button"
              className="btn btn-primary"
              disabled={syncingHana}
              onClick={() => void handleHanaConnectSubmit(true)}
              data-testid="hana-commit-sync-btn"
            >
              <RefreshCw size={13} />
              <span>{syncingHana ? "Syncing…" : "Sync & Commit Sandbox"}</span>
            </button>
          </>
        }
      >
        <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
          <div className="field">
            <label htmlFor="hana-source-kind">HANA Source Kind</label>
            <select
              id="hana-source-kind"
              className="select"
              value={hanaSourceKind}
              onChange={(e) => setHanaSourceKind(e.target.value as HanaSourceKind)}
              data-testid="hana-source-kind-select"
            >
              {HANA_SOURCE_KIND_OPTIONS.map((opt) => (
                <option key={opt.value} value={opt.value}>
                  {opt.label}
                </option>
              ))}
            </select>
          </div>

          {(hanaSourceKind === "http_sql" || hanaSourceKind === "postgres") && (
            <div className="field">
              <label htmlFor="hana-conn-url">
                {hanaSourceKind === "http_sql"
                  ? "HTTPS SQL Gateway URL"
                  : "PostgreSQL Mirror DSN (postgresql://...)"}
              </label>
              <input
                id="hana-conn-url"
                type="text"
                className="input mono"
                placeholder={
                  hanaSourceKind === "http_sql"
                    ? "https://hana-gateway.corp.internal/sql/query"
                    : "postgresql://readonly@mirror.internal:5432/saphanadb"
                }
                value={hanaConnectionUrl}
                onChange={(e) => setHanaConnectionUrl(e.target.value)}
                data-testid="hana-connection-url-input"
              />
            </div>
          )}

          {hanaSourceKind === "http_sql" && (
            <div className="form-grid">
              <div className="field">
                <label htmlFor="hana-bearer-tok">Bearer Token (optional)</label>
                <input
                  id="hana-bearer-tok"
                  type="password"
                  autoComplete="new-password"
                  className="input mono"
                  value={hanaBearerToken}
                  onChange={(e) => setHanaBearerToken(e.target.value)}
                />
              </div>
              <div className="field">
                <label htmlFor="hana-basic-user">Basic Auth User (optional)</label>
                <input
                  id="hana-basic-user"
                  type="text"
                  className="input mono"
                  value={hanaBasicUser}
                  onChange={(e) => setHanaBasicUser(e.target.value)}
                />
              </div>
              <div className="field">
                <label htmlFor="hana-basic-pass">Basic Auth Password</label>
                <input
                  id="hana-basic-pass"
                  type="password"
                  autoComplete="new-password"
                  className="input mono"
                  value={hanaBasicPass}
                  onChange={(e) => setHanaBasicPass(e.target.value)}
                />
              </div>
            </div>
          )}

          {(hanaSourceKind === "sqlite" || hanaSourceKind === "csv_dir") && (
            <div className="field">
              <label htmlFor="hana-source-path">
                {hanaSourceKind === "sqlite"
                  ? "SQLite Mirror Path (tenant-confined or allowlisted)"
                  : "CSV Export Directory Path"}
              </label>
              <input
                id="hana-source-path"
                type="text"
                className="input mono"
                placeholder={hanaSourceKind === "sqlite" ? "hana_mirror.sqlite" : "hana_exports/"}
                value={hanaSourcePath}
                onChange={(e) => setHanaSourcePath(e.target.value)}
                data-testid="hana-source-path-input"
              />
            </div>
          )}

          {hanaSourceKind === "csv_tables" && (
            <div className="field">
              <label>Upload SAP CSV Tables (T001.csv, MARA.csv, ACDOCA.csv, ...)</label>
              <label className="btn" style={{ cursor: "pointer", width: "fit-content" }}>
                <Upload size={13} />
                <span>Select CSV Files ({Object.keys(hanaCsvTables).length} staged)</span>
                <input
                  type="file"
                  accept=".csv"
                  multiple
                  hidden
                  onChange={(e) => void handleHanaCsvUpload(e.target.files)}
                />
              </label>
            </div>
          )}

          <div className="form-grid">
            <div className="field">
              <label htmlFor="hana-schema-input">Schema</label>
              <input
                id="hana-schema-input"
                type="text"
                className="input mono"
                value={hanaSchema}
                onChange={(e) => setHanaSchema(e.target.value)}
              />
            </div>
            <div className="field">
              <label htmlFor="hana-mandt-input">SAP Client (MANDT)</label>
              <input
                id="hana-mandt-input"
                type="text"
                className="input mono"
                value={hanaMandt}
                onChange={(e) => setHanaMandt(e.target.value)}
                data-testid="hana-mandt-input"
              />
            </div>
            <div className="field">
              <label htmlFor="hana-asof-input">As-Of Valuation Date</label>
              <input
                id="hana-asof-input"
                type="date"
                className="input mono"
                value={hanaAsOfDate}
                onChange={(e) => setHanaAsOfDate(e.target.value)}
              />
            </div>
            <div className="field">
              <label htmlFor="hana-fy-from">Fiscal Year From (optional)</label>
              <input
                id="hana-fy-from"
                type="number"
                className="input mono"
                placeholder="e.g. 2025"
                value={hanaFiscalYearFrom}
                onChange={(e) => setHanaFiscalYearFrom(e.target.value)}
              />
            </div>
          </div>

          <div className="field">
            <label htmlFor="hana-exclude-tables">Exclude Tables Denylist (comma-separated)</label>
            <input
              id="hana-exclude-tables"
              type="text"
              className="input mono"
              value={hanaExcludeTables}
              onChange={(e) => setHanaExcludeTables(e.target.value)}
            />
          </div>

          <label style={{ display: "inline-flex", alignItems: "center", gap: 6, fontSize: "var(--text-sm)" }}>
            <input
              type="checkbox"
              checked={hanaMaskPii}
              onChange={(e) => setHanaMaskPii(e.target.checked)}
            />
            <span>Anonymize sensitive fields (IBAN, VAT, email, phone) during import</span>
          </label>

          {hanaDryRunReport && (
            <div className="banner banner-ok" style={{ flexDirection: "column", gap: 4, fontSize: "var(--text-xs)" }}>
              <strong>Dry-Run Scorecard Summary:</strong>
              <span className="mono">
                MANDT {String(hanaDryRunReport.mandt ?? hanaMandt)} · Tables Discovered:{" "}
                {String(((hanaDryRunReport.scorecard ?? {}) as Record<string, unknown>).tables_discovered ?? "—")} ·
                Mapped:{" "}
                {String(((hanaDryRunReport.scorecard ?? {}) as Record<string, unknown>).tables_imported ?? "—")}
              </span>
            </div>
          )}
        </div>
      </DrawerModal>

      {/* Paginated Custom Z* Table Rows Drawer (T3: GET /hana/custom-tables/{table}?limit=50&offset=0) */}
      <DrawerModal
        open={customTableDrawer !== null}
        onClose={() => setCustomTableDrawer(null)}
        title={`Custom SAP Table Explorer · ${customTableDrawer ?? ""}`}
        subtitle="Preserved raw rows stored in this workspace (paginated 50 rows/page)."
        variant="drawer"
        width="xl"
        testId="hana-custom-table-drawer"
        footer={
          isLiveServerConnected && customTableRowsQuery.data ? (
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", width: "100%" }}>
              <span className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                Showing {customTableRowsQuery.data.rows.length > 0 ? customTableOffset + 1 : 0}–
                {customTableOffset + customTableRowsQuery.data.rows.length} of{" "}
                {customTableRowsQuery.data.total_rows} rows
              </span>
              <div style={{ display: "flex", gap: 6 }}>
                <button
                  type="button"
                  className="btn"
                  disabled={customTableOffset === 0}
                  onClick={() => setCustomTableOffset((o) => Math.max(0, o - CUSTOM_TABLE_LIMIT))}
                >
                  Previous
                </button>
                <button
                  type="button"
                  className="btn"
                  disabled={
                    customTableOffset + CUSTOM_TABLE_LIMIT >= customTableRowsQuery.data.total_rows
                  }
                  onClick={() => setCustomTableOffset((o) => o + CUSTOM_TABLE_LIMIT)}
                >
                  Next
                </button>
              </div>
            </div>
          ) : undefined
        }
      >
        {!isLiveServerConnected ? (
          <div className="banner banner-info">
            Preview table metadata for <strong className="mono">{customTableDrawer}</strong>. Connect to your workspace to browse paginated custom table rows.
          </div>
        ) : customTableRowsQuery.isLoading ? (
          <div style={{ color: "var(--text-secondary)" }}>
            Loading rows from <span className="mono">{customTableDrawer}</span>…
          </div>
        ) : customTableRowsQuery.error ? (
          <div className="banner banner-error">
            {formatApiError(customTableRowsQuery.error).title}:{" "}
            {formatApiError(customTableRowsQuery.error).message}
          </div>
        ) : !customTableRowsQuery.data || customTableRowsQuery.data.rows.length === 0 ? (
          <div style={{ color: "var(--text-muted)" }}>
            No preserved raw rows returned for <span className="mono">{customTableDrawer}</span>.
          </div>
        ) : (() => {
          const rows = customTableRowsQuery.data.rows;
          const colKeys = Array.from(
            new Set(
              rows.flatMap((r) => {
                const nested =
                  r.columns && typeof r.columns === "object" && !Array.isArray(r.columns)
                    ? (r.columns as Record<string, unknown>)
                    : r;
                return Object.keys(nested);
              }),
            ),
          );
          return (
            <div className="table-wrap">
              <table className="data-table">
                <thead>
                  <tr>
                    {colKeys.map((col) => (
                      <th key={col} className="mono">{col}</th>
                    ))}
                  </tr>
                </thead>
                <tbody>
                  {rows.map((r, rowIdx) => {
                    const cells =
                      r.columns && typeof r.columns === "object" && !Array.isArray(r.columns)
                        ? (r.columns as Record<string, unknown>)
                        : r;
                    return (
                      <tr key={rowIdx}>
                        {colKeys.map((col) => (
                          <td key={col} className="mono" style={{ fontSize: "var(--text-xs)" }}>
                            {cells[col] !== undefined && cells[col] !== null ? String(cells[col]) : ""}
                          </td>
                        ))}
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            </div>
          );
        })()}
      </DrawerModal>
    </>
  );
}
