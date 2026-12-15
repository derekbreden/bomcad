import { inBrowserSample } from "../../lib/browserSample";
import { sampleWork } from "../issues/work";
import { RecordPaymentModal } from "./components/RecordPaymentModal";
import { ServiceDrafts } from "./components/ServiceDrafts";
import React, { useCallback, useEffect, useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import type { ColumnDef } from "@tanstack/react-table";
import {
  Camera,
  CheckCheck,
  CloudOff,
  FileText,
  Plus,
  RefreshCw,
  Sprout,
  Trash2,
  Truck,
  Users,
  X,
} from "lucide-react";
import { DataTable } from "../../components/DataTable";
import { OpenEscalationsChip } from "../../components/OpenEscalationsChip";
import { RowActionMenu } from "../../components/RowActionMenu";
import { bomcadApi } from "../../api/client";
import {
  DEMO_INVOICES,
  DEMO_RECURRING_ROUTES,
  type DemoInvoice,
  type DemoRecurringRoute,
} from "../../data/demoWorkspace";
import { formatStatusLabel } from "../../lib/enumLabels";
import {
  countOf,
  fileToBase64,
  formatMoney,
  formatShortDate,
  parseDecimal,
  todayIsoDate,
  triggerBlobDownload,
} from "../../lib/format";
import { consumeNavHint, useNavHintListener } from "../../lib/navHints";
import { captureReceiptNative, hasNativeReceiptCamera } from "../../lib/nativeBridge";
import { getProfileConfig, type BooksMoneyInTab } from "../../lib/profiles";
import {
  loadOfflineRouteCache,
  saveOfflineRouteCache,
  type OfflineAttachmentKind,
  type OfflinePhotoAttachment,
} from "../../offline/queue";
import type { OfflineSyncState } from "../../offline/useOfflineSync";
import { useAppState, useCapabilities } from "../../state/AppStateContext";
import type { VisitAddOnLine, VisitStatus } from "../../types/domain";
import { ContactsBookPanel } from "./components/ContactsBookPanel";
import { FarmRegistersPanel } from "./components/FarmRegistersPanel";
import {
  CreateEstimateModal,
  CreateInvoiceModal,
  CreditMemoRmaModal,
  CustomerDepositModal,
  type InvoiceModalInvoiceSummary,
  type InvoicePrefillFromEstimate,
} from "./components/InvoiceModals";
import {
  ServiceCrmPanel,
  type LiveRouteVisit,
  type LiveServiceCustomer,
  type LiveServiceRouteRaw,
} from "./components/ServiceCrmPanel";

interface MoneyInViewProps {
  offlineSync: OfflineSyncState;
}

interface RichInvoiceRow extends DemoInvoice {
  payments?: { date: string; amount: string }[];
  customerId?: string;
  taxAmount?: string;
  paymentLinkUrl?: string;
}

interface LiveEstimateRow {
  estimate_id: string;
  date: string;
  valid_until: string;
  expiry_date?: string;
  customer_id: string;
  customer_name: string;
  total: string;
  estimated_tax: string;
  status: string;
  converted_so_id?: string;
  converted_sales_order_id?: string;
  lines: Array<{
    part_id?: string;
    description: string;
    quantity: string;
    unit_price: string;
    is_service?: boolean;
  }>;
}

export interface EstimateConvertCheckInput {
  status?: string | null;
  lifecycle_status?: string | null;
  valid_until?: string | null;
  expiry_date?: string | null;
  converted_so_id?: string | null;
  converted_sales_order_id?: string | null;
}

const TERMINAL_ESTIMATE_STATUSES = new Set(["converted", "declined", "rejected", "superseded", "expired"]);
const pickText = (...vals: unknown[]) =>
  vals.find((v): v is string => typeof v === "string" && v.trim().length > 0)?.trim();
const isIsoDateBefore = (dateStr: string | null | undefined, todayIso: string) =>
  /^\d{4}-\d{2}-\d{2}/.test((dateStr ?? "").trim()) && (dateStr ?? "").trim().slice(0, 10) < todayIso;

export function getEstimateConvertBlockReason(
  est: EstimateConvertCheckInput,
  todayIso = new Date().toISOString().slice(0, 10),
): string | null {
  const statusLower = String(est.lifecycle_status || est.status || "").trim().toLowerCase();
  if (statusLower === "converted" || Boolean(pickText(est.converted_so_id, est.converted_sales_order_id))) {
    return "Already converted to a sales order";
  }
  if (statusLower === "declined" || statusLower === "rejected") return "Declined estimate cannot be converted";
  if (statusLower === "superseded") return "Superseded estimate cannot be converted";
  if (statusLower === "expired" || isIsoDateBefore(est.valid_until, todayIso) || isIsoDateBefore(est.expiry_date, todayIso)) {
    return "Expired estimate cannot be converted";
  }
  return null;
}

function resolveEstimateConversionState(
  est: LiveEstimateRow,
  masterQuoteData: Record<string, unknown> | undefined,
  localConvertedSoId: string | undefined,
  todayIso = new Date().toISOString().slice(0, 10),
) {
  const convertedSoId = pickText(
    localConvertedSoId, est.converted_so_id, est.converted_sales_order_id,
    masterQuoteData?.converted_so_id, masterQuoteData?.converted_sales_order_id,
  );
  const estLower = est.status.trim().toLowerCase();
  const masterLower = (pickText(masterQuoteData?.lifecycle_status, masterQuoteData?.status) ?? "").toLowerCase();
  const effectiveStatus = convertedSoId || estLower === "converted" || masterLower === "converted"
    ? "converted"
    : TERMINAL_ESTIMATE_STATUSES.has(estLower) ? estLower
      : TERMINAL_ESTIMATE_STATUSES.has(masterLower) ? masterLower : est.status.trim() || "open";
  const validUntil = pickText(est.valid_until, masterQuoteData?.valid_until);
  const expiryDate = pickText(est.expiry_date, masterQuoteData?.expiry_date);
  const blockReason = getEstimateConvertBlockReason(
    { status: effectiveStatus, valid_until: validUntil, expiry_date: expiryDate, converted_so_id: convertedSoId },
    todayIso,
  );
  const statusLower = effectiveStatus.toLowerCase();
  const isConverted = statusLower === "converted" || Boolean(convertedSoId);
  const isDeclined = statusLower === "declined" || statusLower === "rejected";
  const isExpired = blockReason === "Expired estimate cannot be converted";
  const statusLabel = isConverted
    ? (convertedSoId ? `Converted (${convertedSoId})` : "Converted")
    : isExpired ? "Expired" : formatStatusLabel(effectiveStatus);
  const tone = isConverted || statusLower === "accepted" || statusLower === "approved"
    ? "ok"
    : isDeclined ? "err" : isExpired ? "warn" : "neutral";
  const displayValidUntil = validUntil || expiryDate || "";
  const validUntilIso = /^\d{4}-\d{2}-\d{2}/.test(displayValidUntil) ? displayValidUntil.slice(0, 10) : "";
  const requestedShipDate = validUntilIso && validUntilIso >= todayIso ? validUntilIso : todayIso;
  return { validUntil: displayValidUntil, requestedShipDate, blockReason, isConverted, statusLabel, tone };
}

interface DraftAddOn {
  id: string;
  description: string;
  quantity: string;
  unit_price: string;
  taxable: boolean;
}

function formatInvoiceSource(inv: Record<string, unknown>, invoiceId: string): string {
  if (inv.visit_id) return "Job " + inv.visit_id;
  if (inv.estimate_id) return "Estimate";
  if (inv.shipment_id) return "Shipment";
  if (invoiceId.toUpperCase().startsWith("BATCH-") || inv.batch_id) return "Batch";
  const revAcct = String(inv.revenue_account ?? "").trim();
  if (revAcct === "4050" || revAcct === "4010") return "Service";
  if (revAcct === "4100") return "Ag Sale";
  if (revAcct === "4000" || /^\d{4}$/.test(revAcct)) return "Sales";
  if (typeof inv.source === "string" && inv.source.trim().length > 0) return inv.source.trim();
  return "Sales";
}

function formatFileSize(bytes: number): string {
  return bytes < 1024 ? `${bytes} B` : `${(bytes / 1024).toFixed(1)} KB`;
}

function extractLiveInvoices(raw: unknown): RichInvoiceRow[] | null {
  if (!raw || typeof raw !== "object") return null;
  const list = Array.isArray(raw)
    ? raw
    : Array.isArray((raw as Record<string, unknown>).invoices)
      ? ((raw as Record<string, unknown>).invoices as unknown[])
      : null;
  if (!list) return null;
  return (list as Array<Record<string, unknown>>).map((inv, idx) => {
    const rawStatus = String(inv.status ?? "open").toLowerCase();
    const status: DemoInvoice["status"] = rawStatus === "paid"
      ? "Paid"
      : rawStatus.includes("overdue")
        ? "Overdue"
        : rawStatus.includes("credit")
          ? "Credit Memo"
          : "Open";
    const id = String(inv.invoice_id ?? inv.id ?? `INV-${idx + 1}`);
    const total = String(inv.grand_total ?? inv.total ?? inv.subtotal ?? "0.00");
    return {
      id,
      customerId: typeof inv.customer_id === "string" ? inv.customer_id : undefined,
      customer: String(inv.customer_name ?? inv.customer_id ?? "Customer"),
      issueDate: String(inv.date ?? inv.issue_date ?? ""),
      dueDate: String(inv.due_date ?? ""),
      total,
      taxAmount: inv.tax_amount != null ? String(inv.tax_amount) : undefined,
      balanceDue: String(
        inv.open_amount ?? inv.balance_due ?? (status === "Paid" ? "0.00" : total),
      ),
      status,
      source: formatInvoiceSource(inv, id),
      payments: inBrowserSample && Array.isArray(inv.payments) ? inv.payments : undefined,
      paymentLinkUrl:
        typeof inv.payment_link_url === "string" ? inv.payment_link_url : undefined,
    };
  });
}

function extractLiveEstimates(raw: unknown): LiveEstimateRow[] {
  const list = Array.isArray(raw)
    ? raw
    : raw && typeof raw === "object" && Array.isArray((raw as Record<string, unknown>).estimates)
      ? ((raw as Record<string, unknown>).estimates as unknown[])
      : [];
  return (list as Array<Record<string, unknown>>).map((e, idx) => ({
    estimate_id: String(e.estimate_id ?? e.id ?? `EST-${idx + 1}`),
    date: String(e.date ?? ""),
    valid_until: String(e.valid_until ?? ""),
    expiry_date: pickText(e.expiry_date),
    customer_id: String(e.customer_id ?? "CUST-001"),
    customer_name: String(e.customer_name ?? e.customer_id ?? "Customer"),
    total: String(e.total ?? e.subtotal ?? "0.00"),
    estimated_tax: String(e.estimated_tax ?? "0.00"),
    status: String(e.status ?? "open"),
    converted_so_id: pickText(e.converted_so_id),
    converted_sales_order_id: pickText(e.converted_sales_order_id),
    lines: Array.isArray(e.lines)
      ? (e.lines as Array<Record<string, unknown>>).map((l) => ({
          part_id: typeof l.part_id === "string" ? l.part_id : "",
          description: String(l.description ?? ""),
          quantity: String(l.quantity ?? "1"),
          unit_price: String(l.unit_price ?? "0.00"),
          is_service: Boolean(l.is_service),
        }))
      : [],
  }));
}

function extractLiveServiceCustomers(raw: unknown): LiveServiceCustomer[] {
  const list = Array.isArray(raw)
    ? raw
    : raw && typeof raw === "object" && Array.isArray((raw as Record<string, unknown>).customers)
      ? ((raw as Record<string, unknown>).customers as unknown[])
      : [];
  return (list as Array<Record<string, unknown>>).map((c, idx) => ({
    customer_id: String(c.customer_id ?? c.id ?? `CUST-${idx + 1}`),
    name: String(c.name ?? "Service Customer"),
    email: typeof c.email === "string" ? c.email : undefined,
    phone: typeof c.phone === "string" ? c.phone : undefined,
    default_tax_zone: typeof c.default_tax_zone === "string" ? c.default_tax_zone : undefined,
    default_revenue_account:
      typeof c.default_revenue_account === "string" ? c.default_revenue_account : undefined,
    properties: Array.isArray(c.properties)
      ? (c.properties as Array<Record<string, unknown>>).map((p, pidx) => ({
          property_id: String(p.property_id ?? `PROP-${pidx + 1}`),
          label: String(p.label ?? "Primary Property"),
          street: typeof p.street === "string" ? p.street : undefined,
          city: typeof p.city === "string" ? p.city : undefined,
          state: typeof p.state === "string" ? p.state : undefined,
          postal_code: typeof p.postal_code === "string" ? p.postal_code : undefined,
          lot_sqft: p.lot_sqft != null ? String(p.lot_sqft) : undefined,
          gate_code: typeof p.gate_code === "string" ? p.gate_code : undefined,
          dog_warning: Boolean(p.dog_warning),
          mowing_height_in: p.mowing_height_in != null ? String(p.mowing_height_in) : undefined,
          tax_zone: typeof p.tax_zone === "string" ? p.tax_zone : undefined,
          notes: typeof p.notes === "string" ? p.notes : undefined,
        }))
      : [],
  }));
}

function extractLiveVisits(raw: unknown): LiveRouteVisit[] {
  const list = Array.isArray(raw)
    ? raw
    : raw && typeof raw === "object" && Array.isArray((raw as Record<string, unknown>).visits)
      ? ((raw as Record<string, unknown>).visits as unknown[])
      : [];
  return (list as Array<Record<string, unknown>>).map((v, idx) => ({
    visit_id: String(v.visit_id ?? v.id ?? `VIS-${idx + 1}`),
    route_id: String(v.route_id ?? ""),
    customer_id: String(v.customer_id ?? ""),
    property_id: String(v.property_id ?? ""),
    visit_date: String(v.visit_date ?? ""),
    status: String(v.status ?? "completed").toLowerCase(),
    crew_id: typeof v.crew_id === "string" ? v.crew_id : undefined,
    duration_minutes: Number(v.duration_minutes ?? 0),
    mileage: String(v.mileage ?? "0"),
    notes: typeof v.notes === "string" ? v.notes : undefined,
    billed_invoice_id:
      typeof v.billed_invoice_id === "string" && v.billed_invoice_id.trim().length > 0
        ? v.billed_invoice_id
        : null,
    add_on_lines: Array.isArray(v.add_on_lines)
      ? (v.add_on_lines as Array<Record<string, unknown>>).map((a) => ({
          description: String(a.description ?? ""),
          quantity: String(a.quantity ?? "1"),
          unit_price: String(a.unit_price ?? "0.00"),
          taxable: Boolean(a.taxable),
        }))
      : [],
  }));
}

function extractRawRoutes(raw: unknown): LiveServiceRouteRaw[] | null {
  if (!raw) return null;
  const list = Array.isArray(raw)
    ? raw
    : typeof raw === "object" && Array.isArray((raw as Record<string, unknown>).routes)
      ? ((raw as Record<string, unknown>).routes as unknown[])
      : null;
  if (!list) return null;
  return (list as Array<Record<string, unknown>>).filter((r) => r.cadence !== "once").map((r, idx) => ({
    route_id: String(r.route_id ?? r.id ?? `RT-${idx + 1}`),
    name: String(r.name ?? r.customer_name ?? r.customer_id ?? "Recurring Customer"),
    customer_id: String(r.customer_id ?? ""),
    property_id: String(r.property_id ?? ""),
    cadence: String(r.cadence ?? "weekly"),
    day_of_week: Number(r.day_of_week ?? 5),
    start_date: String(r.start_date ?? ""),
    next_due_date: String(r.next_due_date ?? ""),
    price: String(r.price ?? r.rate ?? "0.00"),
    taxable: Boolean(r.taxable),
    assigned_crew_id:
      typeof r.assigned_crew_id === "string"
        ? r.assigned_crew_id
        : typeof r.crew_id === "string"
          ? r.crew_id
          : "",
  }));
}

function buildRouteRowsFromLive(
  rawRoutes: LiveServiceRouteRaw[],
  visits: LiveRouteVisit[],
  customers: LiveServiceCustomer[],
): DemoRecurringRoute[] {
  const customerMap = new Map(customers.map((c) => [c.customer_id, c]));
  return rawRoutes.map((r) => {
    const routeVisits = visits.filter((v) => v.route_id === r.route_id);
    const unbilledCount = routeVisits.filter(
      (v) => v.status === "completed" && v.visit_date <= todayIsoDate() && !v.billed_invoice_id,
    ).length;
    const latestVisitDate =
      routeVisits
        .filter((v) => v.status === "completed")
        .map((v) => v.visit_date)
        .filter(Boolean)
        .sort()
        .at(-1) ?? "";
    const cust = customerMap.get(r.customer_id);
    const prop = cust?.properties.find((p) => p.property_id === r.property_id);
    const address = prop
      ? [prop.street, prop.city, prop.state].filter(Boolean).join(", ") || prop.label
      : r.property_id || "—";
    const cadenceLabel =
      r.cadence.toLowerCase() === "biweekly"
        ? "Bi-Weekly"
        : r.cadence.toLowerCase() === "monthly"
          ? "Monthly"
          : "Weekly";
    return {
      routeId: r.route_id,
      customer: cust ? `${cust.name} — ${r.name}` : r.name,
      propertyAddress: address,
      frequency: cadenceLabel as DemoRecurringRoute["frequency"],
      crewId: r.assigned_crew_id || "Unassigned",
      rate: r.price,
      lastVisitDate: latestVisitDate,
      unbilledVisits: unbilledCount,
    };
  });
}

function base64ToBlob(base64: string, mimeType: string): Blob {
  const binary = atob(base64);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i += 1) {
    bytes[i] = binary.charCodeAt(i);
  }
  return new Blob([bytes], { type: mimeType });
}

const sampleTabs: BooksMoneyInTab[] = ["invoices"];

export function MoneyInView({ offlineSync }: MoneyInViewProps) {
  const {
    activeTenant,
    activeTenantObj,
    navigate,
    activeTenantProfile,
    isLiveServerConnected,
    liveAuthenticated,
    inspect,
    pushToast,
    reportApiError,
  } = useAppState();
  const caps = useCapabilities();
  const canPostAr = caps.can_post_invoice || caps.can_post_journal;
  const canPostCashReceipt =
    inBrowserSample || caps.can_post_journal || caps.can_manage_finance_master || caps.is_admin;
  const canIssueCreditNote =
    caps.can_post_journal || caps.can_manage_finance_master || caps.is_admin;
  const canWriteEstimates = caps.can_write_sales || canPostAr;
  const queryClient = useQueryClient();

  const moneyInTabs = inBrowserSample ? sampleTabs : getProfileConfig(activeTenantProfile).books.moneyInTabs;
  const isAgFarm = moneyInTabs.includes("farm");

  const [subtab, setSubtab] = useState<BooksMoneyInTab>(moneyInTabs[0]);
  const [convertingEstId, setConvertingEstId] = useState<string | null>(null);
  const [convertedSoByEstimateId, setConvertedSoByEstimateId] = useState<Record<string, string>>(
    {},
  );
  const [previewInvoices, setPreviewInvoices] = useState<RichInvoiceRow[]>(DEMO_INVOICES);
  const [previewRoutes, setPreviewRoutes] = useState<DemoRecurringRoute[]>(DEMO_RECURRING_ROUTES);
  const [cachedOfflineRoutes, setCachedOfflineRoutes] = useState<LiveServiceRouteRaw[]>([]);
  const [cachedOfflineCustomers, setCachedOfflineCustomers] = useState<LiveServiceCustomer[]>([]);
  const [draftVisitId, setDraftVisitId] = useState("");
  const [postedInvoiceId, setPostedInvoiceId] = useState("");
  const [asOf, setAsOf] = useState(todayIsoDate);
  const includePosting = (date: string) => setAsOf(current => current < date ? date : current);
  const [selectedId, setSelectedId] = useState<string | null>(null);

  useEffect(() => {
    setSubtab(moneyInTabs[0]);
    setAsOf(todayIsoDate());
    setDraftVisitId("");
    setPostedInvoiceId("");
  }, [activeTenant, moneyInTabs]);

  useNavHintListener(() => {
    const requested = consumeNavHint("bomcad.books.moneyInTab");
    const tab = moneyInTabs.find((t) => t === requested);
    if (tab) setSubtab(tab);
    const visit = consumeNavHint("bomcad.books.focusVisitId");
    if (visit) { setDraftVisitId(visit); setSubtab("invoices"); }
    const posted = consumeNavHint("bomcad.books.focusInvoiceId");
    if (posted) {
      const date = consumeNavHint("bomcad.books.invoiceDate");
      if (date) includePosting(date);
      setPostedInvoiceId(posted);
      setSubtab("invoices");
    }
  });

  // Transactional drawers
  const [createInvoiceOpen, setCreateInvoiceOpen] = useState(false);
  const [invoicePrefill, setInvoicePrefill] = useState<InvoicePrefillFromEstimate | null>(null);
  const [createEstimateOpen, setCreateEstimateOpen] = useState(false);
  const [depositDrawerOpen, setDepositDrawerOpen] = useState(false);
  const [creditDrawerOpen, setCreditDrawerOpen] = useState(false);
  const [paymentInvoice, setPaymentInvoice] = useState<InvoiceModalInvoiceSummary | null>(null);
  const [creditInvoice, setCreditInvoice] = useState<InvoiceModalInvoiceSummary | null>(null);

  const invoicesQuery = useQuery({
    queryKey: ["books-invoices", activeTenant, asOf],
    queryFn: async () => sampleWork ? (await sampleWork).invoices() :
      bomcadApi.booksOp<unknown>(activeTenant, "books.invoices.list", {
        as_of: asOf,
      }),
    enabled: inBrowserSample || liveAuthenticated,
    retry: false,
  });

  const estimatesQuery = useQuery({
    queryKey: ["books-estimates", activeTenant],
    queryFn: () => bomcadApi.booksOp<unknown>(activeTenant, "books.estimates.list", {}),
    enabled: liveAuthenticated,
    retry: false,
  });

  const masterPlantsQuery = useQuery({
    queryKey: ["master-plants", activeTenant],
    queryFn: () => bomcadApi.listMaster(activeTenant, "plants", { limit: 50 }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const masterCompaniesQuery = useQuery({
    queryKey: ["master-companies", activeTenant],
    queryFn: () => bomcadApi.listMaster(activeTenant, "companies", { limit: 20 }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const masterQuotesQuery = useQuery({
    queryKey: ["master-quotes", activeTenant],
    queryFn: () => bomcadApi.listMaster(activeTenant, "quotes", { limit: 200 }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const masterQuoteById = useMemo(() => {
    const map = new Map<string, { id: string; version: number; data: Record<string, unknown> }>();
    for (const item of masterQuotesQuery.data?.items ?? []) {
      if (!item.archived) map.set(item.id, item);
    }
    return map;
  }, [masterQuotesQuery.data]);

  const resolvedDefaultPlant = useMemo(() => {
    const active = (masterPlantsQuery.data?.items ?? []).find((p) => !p.archived);
    if (active?.id) return active.id;
    const fromData = active?.data?.id ?? active?.data?.plant_id;
    return typeof fromData === "string" && fromData.trim() ? fromData.trim() : "P100";
  }, [masterPlantsQuery.data]);

  const resolvedCompanyMeta = useMemo(() => {
    const active = (masterCompaniesQuery.data?.items ?? []).find((c) => !c.archived);
    const code =
      (active?.id && active.id.trim()) ||
      activeTenantObj?.companies?.[0] ||
      "US01";
    const rawCcy = active?.data?.currency ?? active?.data?.base_currency;
    const currency =
      typeof rawCcy === "string" && rawCcy.trim() ? rawCcy.trim().toUpperCase() : "USD";
    return { code, currency };
  }, [masterCompaniesQuery.data, activeTenantObj]);

  const routesQuery = useQuery({
    queryKey: ["books-routes", activeTenant],
    queryFn: () => bomcadApi.booksOp<unknown>(activeTenant, "books.service.routes.list", {}),
    enabled: liveAuthenticated,
    retry: false,
  });

  const visitsQuery = useQuery({
    queryKey: ["books-visits", activeTenant],
    queryFn: () => bomcadApi.booksOp<unknown>(activeTenant, "books.service.visits.list", {}),
    enabled: liveAuthenticated,
    retry: false,
  });

  const customersQuery = useQuery({
    queryKey: ["books-service-customers", activeTenant],
    queryFn: () => bomcadApi.booksOp<unknown>(activeTenant, "books.service.customers.list", {}),
    enabled: liveAuthenticated,
    retry: false,
  });

  const liveRawRoutes = useMemo(() => extractRawRoutes(routesQuery.data), [routesQuery.data]);
  const liveVisits = useMemo(() => {
    const recurring = new Set(liveRawRoutes?.map((route) => route.route_id));
    return extractLiveVisits(visitsQuery.data).filter((visit) => recurring.has(visit.route_id));
  }, [visitsQuery.data, liveRawRoutes]);
  const liveCustomers = useMemo(
    () => extractLiveServiceCustomers(customersQuery.data),
    [customersQuery.data],
  );
  const liveEstimates = useMemo(
    () => extractLiveEstimates(estimatesQuery.data),
    [estimatesQuery.data],
  );

  // Persist live service routes/customers into local offline cache for field crews
  useEffect(() => {
    if (!liveAuthenticated || !liveRawRoutes) return;
    void saveOfflineRouteCache(
      activeTenant,
      liveRawRoutes as unknown as Array<Record<string, unknown>>,
      liveCustomers as unknown as Array<Record<string, unknown>>,
    ).catch(() => {});
  }, [activeTenant, liveAuthenticated, liveRawRoutes, liveCustomers]);

  // Hydrate cached offline routes when disconnected
  useEffect(() => {
    if (liveAuthenticated) return;
    void loadOfflineRouteCache(activeTenant).then((snap) => {
      if (!snap) return;
      const parsedRoutes = extractRawRoutes(snap.routes);
      if (parsedRoutes && parsedRoutes.length > 0) {
        setCachedOfflineRoutes(parsedRoutes);
      }
      if (snap.customers.length > 0) {
        setCachedOfflineCustomers(extractLiveServiceCustomers(snap.customers));
      }
    });
  }, [activeTenant, liveAuthenticated]);

  const invoices = useMemo<RichInvoiceRow[]>(() => {
    const live = extractLiveInvoices(invoicesQuery.data);
    if (live) return live;
    return inBrowserSample || liveAuthenticated ? [] : previewInvoices;
  }, [invoicesQuery.data, liveAuthenticated, previewInvoices]);

  const selectInvoice = useCallback((inv: RichInvoiceRow) => {
    setSelectedId(inv.id);
    if (sampleWork) {
      setDraftVisitId(inv.id);
      return;
    }
    inspect({
      id: inv.id,
      kind: inv.status === "Credit Memo" ? "Credit Memo" : "Customer Invoice",
      area: "books",
      title: inv.customer,
      status: {
        label: inv.status,
        tone:
          inv.status === "Paid"
            ? "green"
            : inv.status === "Overdue"
              ? "red"
              : "teal",
      },
      deepLink: `bomcad://${activeTenant}/books/invoices/${inv.id}`,
      sections: [
        {
          title: "Receivable Posting",
          items: [
            { label: "GL Account", value: "1200 Accounts Receivable", mono: true },
            { label: "Grand Total", value: formatMoney(inv.total), mono: true },
            ...(inv.taxAmount
              ? [{ label: "Sales Tax", value: formatMoney(inv.taxAmount), mono: true }]
              : []),
            { label: "Balance Due", value: formatMoney(inv.balanceDue), mono: true },
            { label: "Due Date", value: inv.dueDate || "—", mono: true },
            { label: "Source", value: inv.source },
            ...(inv.paymentLinkUrl
              ? [{ label: "Payment Link", value: inv.paymentLinkUrl }]
              : []),
          ],
        },
      ],
    });
  }, [activeTenant, inspect]);
  useEffect(() => {
    if (!postedInvoiceId || invoicesQuery.isLoading || (!liveAuthenticated && !inBrowserSample)) return;
    const posted = invoices.find((inv) => inv.id === postedInvoiceId);
    if (posted) selectInvoice(posted);
    else pushToast({ tone: "warn", title: "Couldn’t open invoice " + postedInvoiceId });
    setPostedInvoiceId("");
  }, [postedInvoiceId, invoicesQuery.isLoading, liveAuthenticated, invoices, selectInvoice, pushToast]);

  const effectiveRawRoutes = useMemo<LiveServiceRouteRaw[]>(() => {
    if (liveRawRoutes) return liveRawRoutes;
    if (liveAuthenticated) return [];
    return cachedOfflineRoutes;
  }, [liveRawRoutes, liveAuthenticated, cachedOfflineRoutes]);

  const effectiveCustomers = useMemo<LiveServiceCustomer[]>(() => {
    if (liveAuthenticated) return liveCustomers;
    return cachedOfflineCustomers;
  }, [liveAuthenticated, liveCustomers, cachedOfflineCustomers]);

  const routes = useMemo<DemoRecurringRoute[]>(() => {
    if (liveRawRoutes) {
      return buildRouteRowsFromLive(liveRawRoutes, liveVisits, liveCustomers);
    }
    if (liveAuthenticated) return [];
    if (!offlineSync.isOnline && cachedOfflineRoutes.length > 0) {
      return buildRouteRowsFromLive(cachedOfflineRoutes, [], cachedOfflineCustomers);
    }
    return previewRoutes;
  }, [
    liveRawRoutes,
    liveVisits,
    liveCustomers,
    liveAuthenticated,
    offlineSync.isOnline,
    cachedOfflineRoutes,
    cachedOfflineCustomers,
    previewRoutes,
  ]);

  // Friday Batch Invoicing summary confirmation modal
  const [batchConfirmOpen, setBatchConfirmOpen] = useState(false);
  const [batching, setBatching] = useState(false);

  // Offline-first Field Crew Visit Logger
  const [visitRouteId, setVisitRouteId] = useState("");
  const [visitDate, setVisitDate] = useState(todayIsoDate);
  const [visitStatus, setVisitStatus] = useState<VisitStatus>("completed");
  const [visitCrew, setVisitCrew] = useState("");
  const [visitDuration, setVisitDuration] = useState(45);
  const [visitMileage, setVisitMileage] = useState("4.2");
  const [visitNotes, setVisitNotes] = useState("");
  const [addOns, setAddOns] = useState<DraftAddOn[]>([]);
  const [epaProduct, setEpaProduct] = useState("");
  const [epaRegNo, setEpaRegNo] = useState("");
  const [epaRate, setEpaRate] = useState("");
  const [visitPhoto, setVisitPhoto] = useState<OfflinePhotoAttachment | undefined>(undefined);
  const [tagAsVisitProof, setTagAsVisitProof] = useState(false);
  const [savingVisit, setSavingVisit] = useState(false);

  useEffect(() => {
    if (!routes.some((r) => r.routeId === visitRouteId)) setVisitRouteId(routes[0]?.routeId ?? "");
  }, [routes, visitRouteId]);
  useEffect(() => {
    setVisitCrew(effectiveRawRoutes.find((r) => r.route_id === visitRouteId)?.assigned_crew_id ?? "");
  }, [effectiveRawRoutes, visitRouteId]);

  const unbilledCompletedVisits = useMemo(
    () => liveVisits.filter((v) => v.status === "completed" && v.visit_date <= todayIsoDate() && !v.billed_invoice_id),
    [liveVisits],
  );
  const unbilledVisitIds = useMemo(
    () => unbilledCompletedVisits.map((v) => v.visit_id),
    [unbilledCompletedVisits],
  );
  const unbilledRoutes = useMemo(() => routes.filter((r) => r.unbilledVisits > 0), [routes]);

  const batchTotal = useMemo(() => {
    if (liveAuthenticated && unbilledCompletedVisits.length > 0) {
      const rateByRoute = new Map(routes.map((r) => [r.routeId, parseDecimal(r.rate)]));
      return unbilledCompletedVisits.reduce((sum, v) => {
        const base = rateByRoute.get(v.route_id) ?? 0;
        const addOnSum = v.add_on_lines.reduce(
          (s, a) => s + parseDecimal(a.quantity) * parseDecimal(a.unit_price),
          0,
        );
        return sum + base + addOnSum;
      }, 0);
    }
    return unbilledRoutes.reduce((sum, r) => sum + parseDecimal(r.rate) * r.unbilledVisits, 0);
  }, [liveAuthenticated, unbilledCompletedVisits, routes, unbilledRoutes]);

  const batchReadyCount = liveAuthenticated
    ? unbilledVisitIds.length > 0
      ? unbilledVisitIds.length
      : unbilledRoutes.length
    : unbilledRoutes.length;

  const handleConfirmFridayBatch = async () => {
    setBatching(true);
    if (isLiveServerConnected) {
      try {
        const invDate = todayIsoDate();
        const batchId = `BATCH-${invDate.replace(/-/g, "")}-${Date.now().toString().slice(-4)}`;
        const filterIds =
          unbilledVisitIds.length > 0
            ? unbilledVisitIds
            : unbilledRoutes.map((r) => r.routeId);
        await bomcadApi.booksOp(activeTenant, "books.service.batch_invoice", {
          batch_id: batchId,
          invoice_prefix: batchId,
          invoice_date: invDate,
          through_date: invDate,
          mode: unbilledVisitIds.length > 0 ? "completed_visits" : "recurring_due",
          filter_ids: filterIds,
          visit_ids: unbilledVisitIds,
        });
        await Promise.all([
          queryClient.invalidateQueries({ queryKey: ["books-invoices", activeTenant] }),
          queryClient.invalidateQueries({ queryKey: ["books-routes", activeTenant] }),
          queryClient.invalidateQueries({ queryKey: ["books-visits", activeTenant] }),
          queryClient.invalidateQueries({ queryKey: ["service-jobs", activeTenant] }),
          queryClient.invalidateQueries({ queryKey: ["statements", activeTenant] }),
          queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] }),
        ]);
        includePosting(invDate);
        setBatchConfirmOpen(false);
        pushToast({
          tone: "ok",
          title: `Batched ${countOf(filterIds.length, "completed visit")} (${formatMoney(batchTotal)})`,
          detail: `Batch ${batchId} posted to customer invoices.`,
        });
      } catch (err) {
        reportApiError("Friday batch invoicing", err);
      } finally {
        setBatching(false);
      }
      return;
    }

    const count = unbilledRoutes.length;
    const total = batchTotal;
    const newInvoice: RichInvoiceRow = {
      id: `INV-BATCH-${todayIsoDate().replace(/-/g, "")}`,
      customer: `Friday Batch (${countOf(count, "recurring property", "recurring properties")})`,
      issueDate: todayIsoDate(),
      dueDate: todayIsoDate(),
      total: total.toFixed(2),
      balanceDue: total.toFixed(2),
      status: "Open",
      source: `Friday Batch (${countOf(count, "route")})`,
    };
    setPreviewInvoices((prev) => [newInvoice, ...prev]);
    setPreviewRoutes((prev) => prev.map((r) => ({ ...r, unbilledVisits: 0 })));
    setBatchConfirmOpen(false);
    setBatching(false);
    pushToast({ tone: "info", title: "Not saved", detail: "Bomcad isn't connected to your company." });
  };

  const handleDownloadEstimatePdf = async (estimateId: string) => {
    try {
      const pdf = await bomcadApi.downloadBooksEstimatePdf(activeTenant, estimateId, {
        company: activeTenantObj?.companies?.[0],
      });
      triggerBlobDownload(pdf.blob, pdf.filename || `${estimateId}.pdf`);
    } catch (err) {
      reportApiError(`Download estimate ${estimateId}`, err);
    }
  };

  const handleConvertEstimateToSalesOrder = async (est: LiveEstimateRow) => {
    const { blockReason, requestedShipDate } = resolveEstimateConversionState(
      est, masterQuoteById.get(est.estimate_id)?.data, convertedSoByEstimateId[est.estimate_id],
    );
    if (blockReason) {
      pushToast({ tone: "warn", title: `Cannot convert ${est.estimate_id}`, detail: blockReason });
      return;
    }
    if (!canWriteEstimates) return;
    const fallbackSoId = `SO-${est.estimate_id.replace(/^EST-?/i, "") || Date.now().toString().slice(-5)}`;
    const companyCode = resolvedCompanyMeta.code;
    const currency = resolvedCompanyMeta.currency;
    const plantId = resolvedDefaultPlant;
    const conversionLines = (
      est.lines.length > 0
        ? est.lines
        : [
            {
              part_id: undefined,
              description: `From Estimate ${est.estimate_id}`,
              quantity: "1",
              unit_price: est.total,
            },
          ]
    ).map((l, idx) => {
      const rawSku = l.part_id?.trim() ?? "";
      return {
        item_id: rawSku && rawSku.toUpperCase() !== "SERVICE" ? rawSku : undefined,
        description: l.description || `Item ${idx + 1}`,
        qty: l.quantity || "1",
        unit_price: parseDecimal(l.unit_price).toFixed(2),
      };
    });

    if (!isLiveServerConnected) {
      setConvertedSoByEstimateId((prev) => ({ ...prev, [est.estimate_id]: fallbackSoId }));
      pushToast({ tone: "info", title: "Not saved", detail: "Bomcad isn't connected to your company." });
      return;
    }

    setConvertingEstId(est.estimate_id);
    try {
      const res = await bomcadApi.convertBooksEstimateToSalesOrder(activeTenant, est.estimate_id, {
        company: companyCode,
        plant: plantId,
        customer_id: est.customer_id?.trim() || undefined,
        customer_name: est.customer_name?.trim() || undefined,
        currency,
        requested_ship_date: requestedShipDate,
        customer_po: est.estimate_id,
        lines: conversionLines,
      });
      const createdSoId = res.sales_order?.id || fallbackSoId;
      const resolvedPlant = res.sales_order?.plant_id || plantId;
      setConvertedSoByEstimateId((prev) => ({ ...prev, [est.estimate_id]: createdSoId }));
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["master-sales-orders", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["sales-orders-readiness", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["master-quotes", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["sales-quotes", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["books-estimates", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["master-items", activeTenant] }),
      ]);
      pushToast({
        tone: "ok",
        title: `Created Sales Order ${createdSoId}`,
        detail: `Converted ${est.estimate_id} (${countOf(conversionLines.length, "line")}, plant ${resolvedPlant}, ${currency}) to a confirmed Sales Order.`,
      });
    } catch (err) {
      reportApiError(`Convert estimate ${est.estimate_id} to Sales Order`, err);
    } finally {
      setConvertingEstId(null);
    }
  };

  const handleDownloadInvoicePdf = async (inv: RichInvoiceRow) => {
    if (!isLiveServerConnected) {
      pushToast({
        tone: "info",
        title: `Invoice PDF prepared for ${inv.id}`,
        detail: "Connect to your workspace to download the invoice PDF.",
      });
      return;
    }
    try {
      const res = await bomcadApi.booksOp<Record<string, unknown>>(
        activeTenant,
        "books.invoices.pdf",
        { invoice_id: inv.id },
      );
      const b64 = typeof res.pdf_base64 === "string" ? res.pdf_base64 : "";
      if (b64) {
        const blob = base64ToBlob(b64, "application/pdf");
        triggerBlobDownload(blob, String(res.filename ?? `invoice-${inv.id}.pdf`));
        pushToast({ tone: "ok", title: `Downloaded Invoice PDF ${inv.id}` });
      }
    } catch (err) {
      reportApiError(`Download invoice PDF ${inv.id}`, err);
    }
  };

  const handlePhotoUpload = async (file: File | null) => {
    if (!file) return;
    const contentBase64 = await fileToBase64(file);
    setVisitPhoto({
      filename: file.name,
      mimeType: file.type || "image/jpeg",
      sizeBytes: file.size,
      contentBase64,
    });
    pushToast({
      tone: "info",
      title: `Attached photo: ${file.name}`,
      detail: `${formatFileSize(file.size)} — ready to submit with this visit.`,
    });
  };

  const handleNativeVisitCamera = async () => {
    try {
      const captured = await captureReceiptNative({ source: "camera" });
      if (!captured) return;
      setVisitPhoto({
        filename: captured.filename,
        mimeType: captured.mimeType || "image/jpeg",
        sizeBytes: captured.byteLength,
        contentBase64: captured.base64,
      });
      pushToast({
        tone: "ok",
        title: `Captured photo: ${captured.filename}`,
        detail: `${formatFileSize(captured.byteLength)} — ready to submit with this visit.`,
      });
    } catch (err) {
      reportApiError("Capture field visit photo", err);
    }
  };

  const handleRecordVisit = async (e: React.FormEvent) => {
    e.preventDefault();
    const route = routes.find((r) => r.routeId === visitRouteId);
    if (!route) return;
    setSavingVisit(true);
    try {
      // C7: Exact VisitAddOnLine { description, quantity, unit_price, taxable }
      const normalizedAddOns: VisitAddOnLine[] = addOns
        .filter((a) => a.description.trim().length > 0 && parseDecimal(a.unit_price) > 0)
        .map((a) => ({
          description: a.description.trim(),
          quantity: Math.max(1, parseDecimal(a.quantity)).toString(),
          unit_price: parseDecimal(a.unit_price).toFixed(2),
          taxable: a.taxable,
        }));

      const epaSummary =
        epaProduct.trim().length > 0
          ? `EPA Chem: ${epaProduct.trim()}${epaRegNo.trim() ? ` (Reg# ${epaRegNo.trim()})` : ""}${epaRate.trim() ? ` @ ${epaRate.trim()}` : ""}`
          : "";
      const fullNotes = [visitNotes.trim(), epaSummary].filter(Boolean).join(" | ");
      const attachmentKind: OfflineAttachmentKind = tagAsVisitProof ? "visit_proof" : "receipt";

      const res = await offlineSync.recordServiceVisit({
        tenant: activeTenant,
        routeId: route.routeId,
        propertyName: route.customer,
        visitDate,
        status: visitStatus,
        addOnLines: normalizedAddOns,
        crewId: visitCrew,
        durationMinutes: visitDuration,
        mileage: visitMileage,
        notes: fullNotes,
        attachment: visitPhoto,
        attachmentKind: visitPhoto ? attachmentKind : undefined,
      });

      if (res.mode === "online" && isLiveServerConnected) {
        await Promise.all([
          queryClient.invalidateQueries({ queryKey: ["books-visits", activeTenant] }),
          queryClient.invalidateQueries({ queryKey: ["service-jobs", activeTenant] }),
          queryClient.invalidateQueries({ queryKey: ["books-routes", activeTenant] }),
        ]);
      }

      setVisitNotes("");
      setAddOns([]);
      setEpaProduct("");
      setEpaRegNo("");
      setEpaRate("");
      setVisitPhoto(undefined);
      pushToast({
        tone: res.mode === "online" ? "ok" : "warn",
        title:
          res.mode === "online"
            ? `Saved visit ${res.id}`
            : `Saved offline (${res.id})`,
        detail:
          res.mode === "online"
            ? "Recorded and ready for billing."
            : "Saved locally — syncs automatically when back online.",
      });
    } finally {
      setSavingVisit(false);
    }
  };

  const invoiceColumns = useMemo<ColumnDef<RichInvoiceRow, unknown>[]>(
    () => [
      {
        accessorKey: "id",
        header: "Invoice",
        cell: ({ row }) => (
          <div>
            <div className="mono nowrap" style={{ fontWeight: 700 }}>
              {row.original.id}
            </div>
            <div style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
              {row.original.source}
            </div>
          </div>
        ),
      },
      {
        accessorKey: "customer",
        header: "Customer",
        cell: ({ row }) => <span>{row.original.customer}</span>,
      },
      {
        accessorKey: "dueDate",
        header: "Due",
        cell: ({ row }) => (
          <div className="date-cell">
            <div className="mono date-cell">{formatShortDate(row.original.dueDate, true)}</div>
            <div className="mono date-cell" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
              Issued {formatShortDate(row.original.issueDate, true)}
            </div>
          </div>
        ),
      },
      {
        accessorKey: "balanceDue",
        header: "Balance",
        meta: { align: "right" },
        cell: ({ row }) => {
          const bal = parseDecimal(row.original.balanceDue);
          const tot = parseDecimal(row.original.total);
          const showTotal = Math.abs(bal - tot) > 0.005 && row.original.status !== "Credit Memo";
          return (
            <div style={{ whiteSpace: "nowrap" }}>
              <div className="money" style={{ fontWeight: 650 }}>
                {formatMoney(row.original.status === "Credit Memo" ? row.original.total : row.original.balanceDue)}
              </div>
              {showTotal && (
                <div className="money" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                  of {formatMoney(row.original.total)}
                </div>
              )}
            </div>
          );
        },
      },
      {
        accessorKey: "status",
        header: "Status",
        cell: ({ row }) => (
          <span
            className={`status-signal ${
              row.original.status === "Paid" ? "ok" : row.original.status === "Overdue" ? "err" : "neutral"
            }`}
          >
            <span className="dot" />
            <span>{row.original.status === "Overdue" ? "Past due" : row.original.status}</span>
          </span>
        ),
      },
      {
        id: "actions",
        header: "Actions",
        meta: { align: "right" },
        cell: ({ row }) => {
          const inv = row.original;
          const openForPayment = inv.status !== "Paid" && inv.status !== "Credit Memo";
          const openPaymentAction = () => {
            if (!canPostCashReceipt) return;
            setPaymentInvoice({
              id: inv.id,
              issueDate: inv.issueDate,
              customerId: inv.customerId,
              customer: inv.customer,
              total: inv.total,
              balanceDue: inv.balanceDue,
              paymentLinkUrl: inv.paymentLinkUrl,
            });
          };
          const openCreditAction = () => {
            if (!canIssueCreditNote) return;
            setCreditInvoice({
              id: inv.id,
              customerId: inv.customerId,
              customer: inv.customer,
              total: inv.total,
              balanceDue: inv.balanceDue,
            });
            setCreditDrawerOpen(true);
          };

          if (inBrowserSample) return (
            <button type="button" className="btn btn-sm" onClick={event => {
              event.stopPropagation();
              if (openForPayment) openPaymentAction();
              else setDraftVisitId(inv.id);
            }}>{openForPayment ? "Record payment" : "View invoice"}</button>
          );
          if (openForPayment) {
            return (
              <RowActionMenu
                menuLabel={`Actions for invoice ${inv.id}`}
                primary={{
                  label: "Pay",
                  disabled: !canPostCashReceipt,
                  title: !canPostCashReceipt
                    ? "Journal posting permission required to record payments"
                    : undefined,
                  onClick: openPaymentAction,
                }}
                overflow={[
                  {
                    label: "Download Invoice PDF",
                    onClick: () => void handleDownloadInvoicePdf(inv),
                  },
                  {
                    label: isAgFarm ? "Issue Credit Memo" : "Issue Credit / RMA",
                    disabled: !canIssueCreditNote,
                    dividerBefore: true,
                    onClick: openCreditAction,
                  },
                ]}
              />
            );
          }

          return (
            <RowActionMenu
              menuLabel={`Actions for invoice ${inv.id}`}
              primary={{
                label: "PDF",
                onClick: () => void handleDownloadInvoicePdf(inv),
              }}
              overflow={
                inv.status !== "Credit Memo"
                  ? [
                      {
                        label: isAgFarm ? "Issue Credit Memo" : "Issue Credit / RMA",
                        disabled: !canIssueCreditNote,
                        onClick: openCreditAction,
                      },
                    ]
                  : undefined
              }
            />
          );
        },
      },
    ],
    [activeTenant, isLiveServerConnected, isAgFarm, canPostCashReceipt, canIssueCreditNote],
  );

  const routeColumns = useMemo<ColumnDef<DemoRecurringRoute, unknown>[]>(
    () => [
      {
        accessorKey: "customer",
        header: "Customer and property",
        cell: ({ row }) => <span className="cell-focal">{row.original.customer}</span>,
      },
      {
        accessorKey: "unbilledVisits",
        header: "Visits to bill",
        meta: { align: "right" },
        cell: ({ row }) => <span className="num">{row.original.unbilledVisits}</span>,
      },
      {
        accessorKey: "rate",
        header: "Per visit",
        meta: { align: "right" },
        cell: ({ row }) => <span className="money">{formatMoney(row.original.rate)}</span>,
      },
      { accessorKey: "frequency", header: "How often" },
      {
        accessorKey: "lastVisitDate",
        header: "Last visit",
        cell: ({ row }) => (
          <span className="num">{row.original.lastVisitDate ? formatShortDate(row.original.lastVisitDate, true) : "—"}</span>
        ),
      },
      { accessorKey: "crewId", header: "Crew" },
    ],
    [],
  );

  const nativeCameraAvailable = hasNativeReceiptCamera();

  return (
    <>
      <div className="page-header">
        <div className="page-header-left">
          <h1 className="page-title">{inBrowserSample ? "Job invoices" : "Money In"}</h1>
        </div>
        {inBrowserSample ? <button type="button" className="btn" onClick={() => navigate("work.jobs")}>Open jobs</button> :
        <div className="page-actions">
          <OpenEscalationsChip
            departments={["finance", "accounting", "billing", "books"]}
            defaultFilterDepartment="finance"
          />
        </div>}
      </div>

      {moneyInTabs.length > 1 && <div className="subtabs" role="tablist">
        {moneyInTabs.map((tab) => (
          <button
            key={tab}
            type="button"
            className={`subtab${subtab === tab ? " active" : ""}`}
            onClick={() => setSubtab(tab)}
            data-testid={`tab-money-in-${tab}`}
          >
            {tab === "batch" && <CheckCheck size={13} />}
            {tab === "invoices" && <FileText size={13} />}
            {tab === "farm" && <Sprout size={13} />}
            {(tab === "customers" || tab === "crm") && <Users size={13} />}
            {tab === "visits" && <Truck size={13} />}
            <span>
              {tab === "batch"
                ? "Friday billing"
                : tab === "invoices"
                  ? "Invoices"
                  : tab === "farm"
                    ? "Farm registers"
                    : tab === "customers"
                      ? "Customers"
                      : tab === "visits"
                        ? "Field visits"
                        : "Routes and profit"}
            </span>
          </button>
        ))}
      </div>}

      {subtab === "batch" && (
        <div className="card">
          <div className="card-header">
            <h2 className="card-title">Routes ready to bill</h2>
            <div className="card-header-side">
              <span className="cell-muted num">
                {countOf(batchReadyCount, "visit")} · {formatMoney(batchTotal)}
              </span>
              {canPostAr && (
                <button
                  type="button"
                  className="btn btn-primary"
                  disabled={batchReadyCount === 0}
                  onClick={() => setBatchConfirmOpen(true)}
                  data-testid="friday-batch-invoice-btn"
                >
                  <CheckCheck size={14} />
                  <span>Bill {batchReadyCount > 0 ? countOf(batchReadyCount, "visit") : "visits"}</span>
                </button>
              )}
            </div>
          </div>
          <DataTable
            data={routes}
            columns={routeColumns}
            getRowId={(r) => r.routeId}
            selectedId={selectedId}
            onSelectRow={(route) => {
              setSelectedId(route.routeId);
              inspect({
                id: route.routeId,
                kind: "Recurring Route",
                area: "books",
                title: route.customer,
                status: {
                  label: route.unbilledVisits > 0 ? "Ready to Batch" : "Billed",
                  tone: route.unbilledVisits > 0 ? "teal" : "green",
                },
                deepLink: `bomcad://${activeTenant}/books/routes/${route.routeId}`,
                sections: [
                  {
                    title: "Service Schedule",
                    items: [
                      { label: "Address", value: route.propertyAddress },
                      { label: "Frequency", value: route.frequency },
                      { label: "Crew", value: route.crewId, mono: true },
                      { label: "Rate / Visit", value: formatMoney(route.rate), mono: true },
                      {
                        label: "Unbilled Visits",
                        value: String(route.unbilledVisits),
                        mono: true,
                      },
                    ],
                  },
                ],
              });
            }}
            searchPlaceholder="Filter recurring properties…"
          />
        </div>
      )}

      {subtab === "invoices" && (
        <div style={{ display: "flex", flexDirection: "column", gap: 14 }}>
          <ServiceDrafts selected={draftVisitId} onSelect={setDraftVisitId} onPosted={includePosting}
            issued={inBrowserSample ? invoices.find(inv => inv.id === draftVisitId) : undefined} />
          {(!inBrowserSample || invoices.length > 0) && <div className="card">
            <div className="card-header">
              <h2 className="card-title">{inBrowserSample ? "Posted invoices" : "Invoices and credit memos"}</h2>
              {!inBrowserSample && <div className="card-header-side">
                {liveAuthenticated && <label className="invoice-through">
                  Balances on
                  <input type="date" className="input" value={asOf}
                    onChange={e => setAsOf(e.currentTarget.value || todayIsoDate())} />
                  {asOf !== todayIsoDate() && <button type="button" className="btn-link" onClick={() => setAsOf(todayIsoDate())}>Today</button>}
                </label>}
                {canPostAr && (
                  <button
                    type="button"
                    className="btn btn-primary"
                    onClick={() => {
                      setInvoicePrefill(null);
                      setCreateInvoiceOpen(true);
                    }}
                    data-testid="new-invoice-btn"
                  >
                    <Plus size={13} />
                    <span>New invoice</span>
                  </button>
                )}
                <RowActionMenu
                  menuLabel="More ways to bring money in"
                  overflow={[
                    ...(canWriteEstimates
                      ? [{ label: "New estimate", onClick: () => setCreateEstimateOpen(true), testId: "new-estimate-btn" }]
                      : []),
                    ...(canPostCashReceipt
                      ? [{ label: "Customer deposit", onClick: () => setDepositDrawerOpen(true), testId: "record-deposit-btn" }]
                      : []),
                    ...(canIssueCreditNote
                      ? [
                          {
                            label: isAgFarm ? "Credit memo" : "Credit memo or return",
                            onClick: () => {
                              setCreditInvoice(null);
                              setCreditDrawerOpen(true);
                            },
                            testId: "credit-memo-btn",
                          },
                        ]
                      : []),
                  ]}
                />
              </div>}
            </div>
            <DataTable
              data={invoices}
              columns={invoiceColumns}
              getRowId={(r) => r.id}
              selectedId={selectedId}
              onSelectRow={selectInvoice}
              searchPlaceholder="Search invoices by number or customer…"
            />
          </div>}

          {liveEstimates.length > 0 && (
            <div className="card">
              <div className="card-header">
                <h2 className="card-title">Customer Estimates ({liveEstimates.length})</h2>
              </div>
              <div className="table-wrap">
                <table className="data-table stack-on-phone">
                  <thead>
                    <tr>
                      <th>Estimate #</th>
                      <th>Customer</th>
                      <th>Date</th>
                      <th>Valid Until</th>
                      <th className="align-right">Total</th>
                      <th>Status</th>
                      <th className="align-right">Action</th>
                    </tr>
                  </thead>
                  <tbody>
                    {liveEstimates.map((est) => {
                      const { validUntil, blockReason, isConverted, statusLabel, tone } =
                        resolveEstimateConversionState(
                          est, masterQuoteById.get(est.estimate_id)?.data, convertedSoByEstimateId[est.estimate_id],
                        );
                      return (
                        <tr key={est.estimate_id}>
                          <td className="mono" style={{ fontWeight: 700 }}>{est.estimate_id}</td>
                          <td data-label="Customer">{est.customer_name}</td>
                          <td data-label="Date" className="mono date-cell">{est.date}</td>
                          <td data-label="Valid Until" className="mono date-cell">{validUntil}</td>
                          <td data-label="Total" className="align-right money">{formatMoney(est.total)}</td>
                          <td data-label="Status">
                            <span className={`status-signal ${tone}`} data-testid={`estimate-status-${est.estimate_id}`}>
                              <span className="dot" />
                              <span>{statusLabel}</span>
                            </span>
                          </td>
                          <td className="align-right">
                            <RowActionMenu
                              menuLabel={`Actions for estimate ${est.estimate_id}`}
                              primary={{
                                label: convertingEstId === est.estimate_id ? "Creating…" : isConverted ? "Converted" : "Convert → Sales Order",
                                disabled: convertingEstId === est.estimate_id || Boolean(blockReason) || !canWriteEstimates,
                                title: blockReason ?? (!canWriteEstimates ? "Sales or AR write permission required to convert estimates" : undefined),
                                onClick: () => { if (!blockReason && canWriteEstimates) void handleConvertEstimateToSalesOrder(est); },
                                testId: `convert-est-so-${est.estimate_id}`,
                              }}
                              secondary={{
                                label: "Convert → Invoice",
                                disabled: !canPostAr,
                                onClick: () => {
                                  setInvoicePrefill({
                                    estimateId: est.estimate_id,
                                    customerId: est.customer_id,
                                    customerName: est.customer_name,
                                    lines: est.lines,
                                    estimatedTax: est.estimated_tax,
                                  });
                                  setCreateInvoiceOpen(true);
                                },
                                testId: `convert-est-inv-${est.estimate_id}`,
                              }}
                              overflow={[
                                {
                                  label: "Download PDF",
                                  testId: `estimate-pdf-${est.estimate_id}`,
                                  onClick: () => void handleDownloadEstimatePdf(est.estimate_id),
                                },
                              ]}
                            />
                          </td>
                        </tr>
                      );
                    })}
                  </tbody>
                </table>
              </div>
            </div>
          )}
        </div>
      )}

      {subtab === "farm" && <FarmRegistersPanel />}

      {subtab === "customers" && (
        <ContactsBookPanel kind="customers" title="Customers & Buyers" />
      )}

      {subtab === "visits" && (
        <div className="grid-2">
          <form className="card" onSubmit={(e) => void handleRecordVisit(e)}>
            <div className="card-header">
              <h2 className="card-title">
                <Truck size={14} />
                <span>Log Field Service Visit</span>
              </h2>
              {!offlineSync.isOnline && (
                <span className="status-signal warn">
                  <span className="dot" />
                  <span>Offline — visits wait on this device</span>
                </span>
              )}
            </div>
            <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 10 }}>
              <div className="form-grid">
                <div className="field">
                  <label htmlFor="visit-route">Property / Route</label>
                  <select
                    id="visit-route"
                    className="select"
                    value={visitRouteId}
                    onChange={(e) => setVisitRouteId(e.target.value)}
                  >
                    {!routes.length && <option value="">No recurring routes</option>}
                    {routes.map((r) => (
                      <option key={r.routeId} value={r.routeId}>
                        {r.routeId} — {r.customer}
                      </option>
                    ))}
                  </select>
                </div>
                <div className="field">
                  <label htmlFor="visit-date">Visit Date</label>
                  <input
                    id="visit-date"
                    type="date"
                    className="input mono"
                    value={visitDate}
                    onChange={(e) => setVisitDate(e.target.value)}
                  />
                </div>
                <div className="field">
                  <label htmlFor="visit-status">Visit Outcome</label>
                  <select
                    id="visit-status"
                    className="select"
                    value={visitStatus}
                    onChange={(e) => setVisitStatus(e.target.value as VisitStatus)}
                  >
                    <option value="completed">Completed (Billable)</option>
                    <option value="skipped_rain">Rainout / Skipped (Weather)</option>
                    <option value="skipped_locked_gate">Skipped (Locked Gate / Reschedule)</option>
                  </select>
                </div>
                <div className="field">
                  <label htmlFor="visit-crew">Crew</label>
                  <input
                    id="visit-crew"
                    className="input mono"
                    list="money-in-crews"
                    value={visitCrew}
                    onChange={(e) => setVisitCrew(e.target.value)}
                  />
                  <datalist id="money-in-crews">
                    {[...new Set(effectiveRawRoutes.map((r) => r.assigned_crew_id).filter(Boolean))].map((crew) => (
                      <option key={crew} value={crew} />
                    ))}
                  </datalist>
                </div>
                <div className="field">
                  <label htmlFor="visit-mins">Duration (min) / Mileage</label>
                  <div style={{ display: "flex", gap: 6 }}>
                    <input
                      id="visit-mins"
                      type="number"
                      className="input mono num"
                      value={visitDuration}
                      onChange={(e) => setVisitDuration(Number(e.target.value) || 0)}
                    />
                    <input
                      aria-label="Mileage"
                      className="input mono num"
                      value={visitMileage}
                      onChange={(e) => setVisitMileage(e.target.value)}
                    />
                  </div>
                </div>
              </div>

              {/* C7: VisitAddOnLine builder ({ description, quantity, unit_price, taxable }) */}
              <div
                style={{
                  border: "1px solid var(--border-hairline)",
                  borderRadius: "var(--radius-sm)",
                  padding: 8,
                  display: "flex",
                  flexDirection: "column",
                  gap: 6,
                }}
              >
                <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
                  <span style={{ fontSize: "var(--text-xs)", fontWeight: 600 }}>
                    Add-On Charges ({addOns.length})
                  </span>
                  <button
                    type="button"
                    className="btn"
                    onClick={() =>
                      setAddOns((prev) => [
                        ...prev,
                        {
                          id: `addon-${Date.now()}-${prev.length + 1}`,
                          description: "",
                          quantity: "1",
                          unit_price: "25.00",
                          taxable: true,
                        },
                      ])
                    }
                  >
                    <Plus size={11} />
                    <span>Add Charge</span>
                  </button>
                </div>
                {addOns.map((a) => (
                  <div
                    key={a.id}
                    style={{
                      display: "grid",
                      gridTemplateColumns: "repeat(auto-fit, minmax(110px, 1fr))",
                      gap: 6,
                      alignItems: "center",
                    }}
                  >
                    <input
                      aria-label="Add-on description"
                      className="input"
                      placeholder="e.g. Leaf haul-off / Shrub trim"
                      value={a.description}
                      onChange={(e) =>
                        setAddOns((prev) =>
                          prev.map((row) =>
                            row.id === a.id ? { ...row, description: e.target.value } : row,
                          ),
                        )
                      }
                    />
                    <input
                      aria-label="Add-on qty"
                      className="input mono num"
                      value={a.quantity}
                      onChange={(e) =>
                        setAddOns((prev) =>
                          prev.map((row) =>
                            row.id === a.id ? { ...row, quantity: e.target.value } : row,
                          ),
                        )
                      }
                    />
                    <input
                      aria-label="Add-on unit price"
                      className="input mono num"
                      value={a.unit_price}
                      onChange={(e) =>
                        setAddOns((prev) =>
                          prev.map((row) =>
                            row.id === a.id ? { ...row, unit_price: e.target.value } : row,
                          ),
                        )
                      }
                    />
                    <label style={{ display: "inline-flex", alignItems: "center", gap: 4, fontSize: "var(--text-xs)" }}>
                      <input
                        type="checkbox"
                        checked={a.taxable}
                        onChange={(e) =>
                          setAddOns((prev) =>
                            prev.map((row) =>
                              row.id === a.id ? { ...row, taxable: e.target.checked } : row,
                            ),
                          )
                        }
                      />
                      <span>Tax</span>
                    </label>
                    <button
                      type="button"
                      className="btn btn-icon btn-ghost"
                      aria-label="Remove add-on"
                      onClick={() => setAddOns((prev) => prev.filter((row) => row.id !== a.id))}
                    >
                      <Trash2 size={12} />
                    </button>
                  </div>
                ))}
              </div>

              {/* Optional EPA Chemical Application Log */}
              <div className="form-grid">
                <div className="field">
                  <label htmlFor="visit-epa-prod">EPA Chemical Product (Optional)</label>
                  <input
                    id="visit-epa-prod"
                    className="input"
                    placeholder="e.g. Prodiamine 65 WDG"
                    value={epaProduct}
                    onChange={(e) => setEpaProduct(e.target.value)}
                  />
                </div>
                <div className="field">
                  <label htmlFor="visit-epa-reg">EPA Reg # / App Rate</label>
                  <div style={{ display: "flex", gap: 6 }}>
                    <input
                      id="visit-epa-reg"
                      className="input mono"
                      placeholder="100-1139"
                      value={epaRegNo}
                      onChange={(e) => setEpaRegNo(e.target.value)}
                    />
                    <input
                      aria-label="Application rate"
                      className="input"
                      placeholder="0.37 oz/ksf"
                      value={epaRate}
                      onChange={(e) => setEpaRate(e.target.value)}
                    />
                  </div>
                </div>
              </div>

              <div className="field">
                <label htmlFor="visit-notes">Property Notes & Add-On Details</label>
                <textarea
                  id="visit-notes"
                  className="textarea"
                  rows={3}
                  placeholder="Gate code verified, mowed back retention pond, trimmed front hedges…"
                  value={visitNotes}
                  onChange={(e) => setVisitNotes(e.target.value)}
                />
              </div>

              <label style={{ display: "inline-flex", alignItems: "center", gap: 6, fontSize: "var(--text-xs)" }}>
                <input
                  type="checkbox"
                  checked={tagAsVisitProof}
                  onChange={(e) => setTagAsVisitProof(e.target.checked)}
                />
                <span>Route photo as Visit Yard Proof (instead of Expense Receipt Inbox)</span>
              </label>

              <div
                style={{
                  display: "flex",
                  alignItems: "center",
                  justifyContent: "space-between",
                  flexWrap: "wrap",
                  gap: 8,
                }}
              >
                <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
                  <label className="btn" style={{ cursor: "pointer" }}>
                    <Camera size={13} />
                    <span>
                      {visitPhoto ? `Photo: ${visitPhoto.filename}` : "Attach Photo Receipt"}
                    </span>
                    <input
                      type="file"
                      accept="image/*,application/pdf"
                      hidden
                      onChange={(e) => void handlePhotoUpload(e.target.files?.[0] ?? null)}
                    />
                  </label>
                  {nativeCameraAvailable && (
                    <button
                      type="button"
                      className="btn"
                      onClick={() => void handleNativeVisitCamera()}
                    >
                      <Camera size={13} />
                      <span>Native Camera</span>
                    </button>
                  )}
                </div>
                <button type="submit" className="btn btn-primary" disabled={savingVisit || !visitRouteId}>
                  {savingVisit
                    ? "Saving…"
                    : offlineSync.isOnline
                      ? "Record Visit"
                      : "Queue Visit Offline"}
                </button>
              </div>
            </div>
          </form>

          <div className="card">
            <div className="card-header">
              <h2 className="card-title">
                <CloudOff size={14} />
                <span>Offline Visit Queue</span>
              </h2>
              <button
                type="button"
                className="btn"
                disabled={offlineSync.queued.length === 0 || offlineSync.isFlushing}
                onClick={() => void offlineSync.flushNow()}
              >
                <RefreshCw size={12} />
                <span>Flush Now</span>
              </button>
            </div>
            <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 8 }}>
              {offlineSync.queued.length === 0 ? (
                <div style={{ color: "var(--text-muted)", fontSize: "var(--text-sm)" }}>
                  Queue is empty — all field visits have synced.
                </div>
              ) : (
                offlineSync.queued.map((item) => (
                  <div
                    key={item.id}
                    style={{
                      display: "flex",
                      justifyContent: "space-between",
                      alignItems: "center",
                      gap: 8,
                      padding: "8px 10px",
                      borderRadius: "var(--radius-sm)",
                      border: "1px solid var(--border-hairline)",
                    }}
                  >
                    <div>
                      <div style={{ fontWeight: 600, fontSize: "var(--text-sm)" }}>
                        {item.label}
                      </div>
                      <div
                        className="mono"
                        style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}
                      >
                        {item.id} · {item.status}{" "}
                        {item.attachment ? `· ${item.attachment.filename}` : ""}
                      </div>
                    </div>
                    <button
                      type="button"
                      className="btn btn-icon btn-ghost"
                      onClick={() => void offlineSync.discardQueued(item.id)}
                      title="Remove queued item"
                    >
                      <Trash2 size={13} />
                    </button>
                  </div>
                ))
              )}
            </div>
          </div>
        </div>
      )}

      {subtab === "crm" && (
        <ServiceCrmPanel
          customers={effectiveCustomers}
          routes={effectiveRawRoutes}
          visits={liveVisits}
        />
      )}

      {/* Summary confirmation modal for Friday Batch Invoicing */}
      {batchConfirmOpen && (
        <div
          className="modal-backdrop"
          role="dialog"
          aria-modal="true"
          aria-label="Confirm Friday Batch Invoicing"
          onClick={() => setBatchConfirmOpen(false)}
        >
          <div
            className="modal-card"
            style={{ maxWidth: 480 }}
            onClick={(e) => e.stopPropagation()}
          >
            <div className="modal-header">
              <strong>Confirm Friday Batch Invoicing</strong>
              <button
                type="button"
                className="btn btn-icon btn-ghost"
                onClick={() => setBatchConfirmOpen(false)}
              >
                <X size={14} />
              </button>
            </div>
            <div className="modal-body">
              <div className="banner banner-info">
                Generates and posts invoices for all{" "}
                <strong>
                  {countOf(batchReadyCount, "completed recurring property", "completed recurring properties")}
                </strong>{" "}
                in one batch.
              </div>
              <div className="inspector-kv">
                <span className="inspector-k">Properties Selected</span>
                <span className="inspector-v mono num">{countOf(batchReadyCount, "route")}</span>
                <span className="inspector-k">Total Batch Revenue</span>
                <span className="inspector-v money" style={{ fontWeight: 700 }}>
                  {formatMoney(batchTotal)}
                </span>
                <span className="inspector-k">GL Posting</span>
                <span className="inspector-v mono">Dr 1200 AR / Cr Service Revenue</span>
              </div>
            </div>
            <div className="modal-footer">
              <button type="button" className="btn" onClick={() => setBatchConfirmOpen(false)}>
                Cancel
              </button>
              <button
                type="button"
                className="btn btn-primary"
                onClick={() => void handleConfirmFridayBatch()}
                disabled={batching}
                data-testid="confirm-friday-batch-btn"
              >
                {batching
                  ? "Posting Batch…"
                  : batchReadyCount === 1
                    ? "Post 1 Invoice"
                    : `Post All ${countOf(batchReadyCount, "Invoice")}`}
              </button>
            </div>
          </div>
        </div>
      )}

      {/* Transactional Drawers */}
      <CreateInvoiceModal
        open={createInvoiceOpen}
        onClose={() => {
          setCreateInvoiceOpen(false);
          setInvoicePrefill(null);
        }}
        prefill={invoicePrefill}
        onPosted={includePosting}
        onCreatedPreview={(inv) =>
          setPreviewInvoices((prev) => [{ ...inv, status: "Open" }, ...prev])
        }
      />

      <CreateEstimateModal
        open={createEstimateOpen}
        onClose={() => setCreateEstimateOpen(false)}
      />

      <RecordPaymentModal
        open={canPostCashReceipt && Boolean(paymentInvoice)}
        onClose={() => setPaymentInvoice(null)}
        invoice={paymentInvoice}
        onPosted={includePosting}
        onPaidPreview={(invId, paidAmount) =>
          setPreviewInvoices((prev) =>
            prev.map((inv) => {
              if (inv.id !== invId) return inv;
              const rem = Math.max(0, parseDecimal(inv.balanceDue) - paidAmount);
              return {
                ...inv,
                balanceDue: rem.toFixed(2),
                status: rem < 0.01 ? "Paid" : inv.status,
              };
            }),
          )
        }
      />

      <CustomerDepositModal
        open={canPostCashReceipt && depositDrawerOpen}
        onClose={() => setDepositDrawerOpen(false)}
      />

      <CreditMemoRmaModal
        open={creditDrawerOpen}
        onClose={() => {
          setCreditDrawerOpen(false);
          setCreditInvoice(null);
        }}
        defaultInvoice={creditInvoice}
      />
    </>
  );
}
