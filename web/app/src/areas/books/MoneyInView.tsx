import { sampleCompanies } from "../../lib/studios";
import { printShopCredit, printShopReceipt, shopInvoices } from "../operations/sampleCounter";
import { inBrowserSample } from "../../lib/browserSample";
import { sampleWork, useJobs, type Job } from "../issues/work";
import { downloadInvoicePdf } from "./invoicePdf";
import type { CounterSale } from "../../types/counter";
import { ReturnSale, remainingOnReceipt } from "./components/ReturnSale";
import { CounterTotals } from "./components/CounterTotals";
import { counterDays, counterDocuments } from "./counterDays";
import { canTakePayment } from "../operations/counterCheckout";
import "./counterRegister.css";
import { itemQuantity, quantitySummary, receiptItems } from "./receiptItems";
import { cashChange } from "./receiptAmounts";
import { creditReference, receiptCreditRows } from "./storeCredit";
import { ApplyCredit, creditAccounts } from "./components/ApplyCredit";
import { RecordPaymentModal } from "./components/RecordPaymentModal";
import { ServiceBilling } from "./components/ServiceBilling";
import { ServiceFieldVisits } from "./components/ServiceFieldVisits";
import { ServiceDrafts } from "./components/ServiceDrafts";
import { WorkspaceSalesImport } from "./components/WorkspaceSalesImport";
import { downloadWorkspaceSalesCopy, readCustomerDocument, type CustomerDocument, type WorkspaceSalesCustomer } from "./workspaceSalesCopy";
import { WorkspaceServiceSale } from "../operations/WorkspaceServiceSale";
import { newGuestSale, type GuestSalesRecord } from "../operations/guest/guestSalesRecord";
import { savedServiceSalePdf } from "../operations/guest/guestSalesCopy";
import { useCallback, useEffect, useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import type { ColumnDef } from "@tanstack/react-table";
import {
  CheckCheck,
  FileText,
  Plus,
  Sprout,
  Truck,
  Users,
} from "lucide-react";
import { DataTable } from "../../components/DataTable";
import { useOpenRecord } from "../../components/RecordLink";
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
  formatMoney,
  formatShortDate,
  parseDecimal,
  todayIsoDate,
  triggerBlobDownload,
} from "../../lib/format";
import { usePageAddress } from "../../lib/usePageAddress";
import { consumeNavHint, emitNavHints, useNavHintListener } from "../../lib/navHints";
import { getProfileConfig, type BooksMoneyInTab } from "../../lib/profiles";
import {
  loadOfflineRouteCache,
  saveOfflineRouteCache,
} from "../../offline/queue";
import type { OfflineSyncState } from "../../offline/useOfflineSync";
import { useAppState, useCapabilities } from "../../state/AppStateContext";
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
  type LiveServiceCustomer,
  type LiveServiceRouteRaw,
} from "./components/ServiceCrmPanel";

interface MoneyInViewProps {
  offlineSync: OfflineSyncState;
}

const invoiceStatuses = {
  open: "Open", overdue: "Overdue", partial: "Partial", paid: "Paid",
  credited: "Credited", settled: "Settled", credit_open: "Credit available",
  applied: "Applied", refunded: "Refunded", warranty_exchange: "Exchanged",
} as const;
const activityLabels = {
  payment: "Payment", credit: "Credit memo", applied_to: "Applied to", refund: "Refund",
};
interface RichInvoiceRow extends Omit<DemoInvoice, "status"> {
  status: DemoInvoice["status"] | (typeof invoiceStatuses)[keyof typeof invoiceStatuses];
  shipmentId?: string;
  counterSale?: CounterSale;
  returnedUnit?: string;
  paid?: string;
  credited?: string;
  lines?: { part_id: string; description: string; quantity: string; unit_price: string; is_service?: boolean }[];
  activity?: { date: string; kind: keyof typeof activityLabels; reference: string; amount: string }[];
  payments?: { date: string; amount: string }[];
  customerId?: string;
  customerDocument?: CustomerDocument;
  taxAmount?: string;
  paymentLinkUrl?: string;
}

function invoiceVisitDates(visits: Job[]) {
  const [first, second, ...otherDates] = [...new Set(visits.map(({visit}) => visit.visit_date))].sort();
  if (!first) return "";
  if (!second) return `Visit ${formatShortDate(first, true)}`;
  if (otherDates.length) return `Visit ${formatShortDate(first, true)} + ${otherDates.length + 1} more dates`;
  const differentYears = first.slice(0, 4) !== second.slice(0, 4);
  return `Visits ${formatShortDate(first, differentYears)} and ${formatShortDate(second, true)}`;
}

function creditMemoActivity(memo: RichInvoiceRow, currency: string) {
  let used = 0;
  let refunded = 0;
  for (const entry of memo.activity ?? []) {
    if (entry.kind === "applied_to") used += parseDecimal(entry.amount);
    if (entry.kind === "refund") refunded += parseDecimal(entry.amount);
  }
  if (!used && !refunded) {
    const amount = parseDecimal(memo.balanceDue) - parseDecimal(memo.total);
    if (memo.status === "Refunded") refunded = amount;
    else used = amount;
  }
  return [
    ...(used > 0 ? [{ label: "Credit used", value: formatMoney(used, currency) }] : []),
    ...(refunded > 0 ? [{ label: "Refunded", value: formatMoney(refunded, currency) }] : []),
  ];
}

interface LiveEstimateRow {
  estimate_id: string;
  date: string;
  valid_until: string;
  expiry_date?: string;
  customer_id: string;
  customer_name: string;
  customerDocument?: CustomerDocument;
  total: string;
  estimated_tax: string;
  status: string;
  converted_invoice_id?: string;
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
  todayIso = todayIsoDate(),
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
  todayIso = todayIsoDate(),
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

function formatInvoiceSource(inv: Record<string, unknown>, invoiceId: string): string {
  if (inv.counter_sale) return "Counter sale";
  if (inv.visit_id) return "Job " + inv.visit_id;
  if (inv.estimate_id) return "Estimate";
  if (inv.shipment_id) return "Shipment";
  if (Array.isArray(inv.lines) && inv.lines.length && inv.lines.every(line => line.is_service)) return "Service";
  if (invoiceId.toUpperCase().startsWith("BATCH-") || inv.batch_id) return "Batch";
  const revAcct = String(inv.revenue_account ?? "").trim();
  if (revAcct === "4050" || revAcct === "4010") return "Service";
  if (revAcct === "4100") return "Ag Sale";
  if (revAcct === "4000" || /^\d{4}$/.test(revAcct)) return "Sales";
  if (typeof inv.source === "string" && inv.source.trim().length > 0) return inv.source.trim();
  return "Sales";
}

export function extractLiveInvoices(raw: unknown): RichInvoiceRow[] | null {
  if (!raw || typeof raw !== "object") return null;
  const list = Array.isArray(raw)
    ? raw
    : Array.isArray((raw as Record<string, unknown>).invoices)
      ? ((raw as Record<string, unknown>).invoices as unknown[])
      : null;
  if (!list) return null;
  return (list as Array<Record<string, unknown>>).map((inv, idx) => {
    const rawStatus = String(inv.status ?? "open").toLowerCase();
    const status = invoiceStatuses[rawStatus as keyof typeof invoiceStatuses] ?? "Open";
    const id = String(inv.invoice_id ?? inv.id ?? `INV-${idx + 1}`);
    const total = String(inv.grand_total ?? inv.total ?? inv.subtotal ?? "0.00");
    return {
      id,
      customerId: typeof inv.customer_id === "string" ? inv.customer_id : undefined,
      customer: String(inv.customer_name ?? inv.customer_id ?? "Customer"),
      customerDocument: readCustomerDocument(inv.customer_document),
      issueDate: String(inv.date ?? inv.issue_date ?? ""),
      dueDate: String(inv.due_date ?? ""),
      total,
      taxAmount: inv.tax_amount != null ? String(inv.tax_amount) : undefined,
      balanceDue: String(
        inv.open_amount ?? inv.balance_due ?? (status === "Paid" ? "0.00" : total),
      ),
      status,
      source: status === "Exchanged" ? "Warranty exchange" : parseDecimal(total) < 0 ? "Credit memo" : formatInvoiceSource(inv, id),
      counterSale: inv.counter_sale as CounterSale | undefined,
      returnedUnit: typeof inv.returned_unit === "string" ? inv.returned_unit : undefined,
      shipmentId: typeof inv.shipment_id === "string" ? inv.shipment_id : undefined,
      paid: inv.amount_paid != null ? String(inv.amount_paid) : undefined,
      credited: inv.amount_credited != null ? String(inv.amount_credited) : undefined,
      lines: Array.isArray(inv.lines) ? inv.lines : undefined,
      activity: Array.isArray(inv.activity) ? inv.activity : undefined,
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
    customerDocument: readCustomerDocument(e.customer_document),
    total: String(e.total ?? e.subtotal ?? "0.00"),
    estimated_tax: String(e.estimated_tax ?? "0.00"),
    status: String(e.status ?? "open"),
    converted_invoice_id: pickText(e.converted_invoice_id),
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

const sampleTabs: BooksMoneyInTab[] = ["invoices"];

export function MoneyInView(props: MoneyInViewProps) {
  const { activeTenant, activeTenantProfile } = useAppState();
  return <CompanyMoneyIn key={JSON.stringify([activeTenant, activeTenantProfile])} {...props} />;
}

function CompanyMoneyIn({ offlineSync }: MoneyInViewProps) {
  const {
    activeTenant,
    activeTenantObj,
    navigate,
    activeTenantProfile,
    isLiveServerConnected,
    liveAuthenticated,
    inspectorOpen,
    inspected,
    inspect,
    clearInspected,
    pushToast,
    reportApiError,
  } = useAppState();
  const openRecord = useOpenRecord();
  const caps = useCapabilities();
  const canPostAr = caps.can_post_invoice || caps.can_post_journal;
  const canPostCashReceipt =
    inBrowserSample || caps.can_post_journal || caps.can_manage_finance_master || caps.is_admin;
  const canIssueCreditNote =
    caps.can_post_journal || caps.can_manage_finance_master || caps.is_admin;
  const canWriteEstimates = caps.can_write_sales || canPostAr;
  const queryClient = useQueryClient();
  const shop = inBrowserSample && activeTenant === sampleCompanies.smb_general.slug;

  const [receiptSearch, setReceiptSearch] = useState<string>();
  const counter = shop || receiptSearch !== undefined;
  const canSell = shop || (liveAuthenticated && canTakePayment(caps));
  const company = activeTenantObj?.companies?.[0] ?? "US01";
  const openShelf = useCallback((memo?: string) => {
    clearInspected();
    emitNavHints({
      "bomcad.inventory.tab": "shelf",
      [`bomcad.inventory.exchange.${activeTenant}.${company}`]: memo || "",
    });
    navigate("ops.inventory");
  }, [activeTenant, company, clearInspected, navigate]);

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
  const [fieldVisitId, setFieldVisitId] = useState("");
  const [draftVisitId, setDraftVisitId] = useState("");
  const [postedInvoiceId, setPostedInvoiceId] = useState("");
  const [asOf, setAsOf] = useState(todayIsoDate);
  const includePosting = (date: string) => setAsOf(current => current < date ? date : current);
  const showPosting = (date: string, id: string) => { includePosting(date); setPostedInvoiceId(id); };
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [createEstimateOpen, setCreateEstimateOpen] = useState(false);
  const [salesImportOpen, setSalesImportOpen] = useState(false);

  useNavHintListener(() => {
    const search = consumeNavHint(`bomcad.books.receipts.${activeTenant}`);
    if (search !== null && canSell) {
      setReceiptSearch(search);
      setSubtab("invoices");
      setAsOf(todayIsoDate());
    }
    const requested = consumeNavHint("bomcad.books.moneyInTab");
    const tab = moneyInTabs.find((t) => t === requested);
    if (tab) setSubtab(tab);
    if (consumeNavHint("bomcad.books.newEstimate") === "1" && !inBrowserSample && canWriteEstimates) {
      setCreateEstimateOpen(true);
    }
    const field = consumeNavHint("bomcad.books.fieldVisitId");
    if (field && moneyInTabs.includes("visits")) { setFieldVisitId(field); setSubtab("visits"); }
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
  const [serviceInvoice, setServiceInvoice] = useState<{
    workspace: string;
    record: GuestSalesRecord;
    customer?: WorkspaceSalesCustomer;
  }>();
  const [invoicePrefill, setInvoicePrefill] = useState<InvoicePrefillFromEstimate | null>(null);
  const [depositDrawerOpen, setDepositDrawerOpen] = useState(false);
  const [creditDrawerOpen, setCreditDrawerOpen] = useState(false);
  const [paymentAction, setPaymentAction] = useState<{ invoice: InvoiceModalInvoiceSummary; linkOnly: boolean } | null>(null);
  const paymentInvoice = paymentAction?.invoice ?? null;
  const [returnId, setReturnId] = useState<string>();
  const [returned, setReturned] = useState<{ id: string; stock: string }>();
  const [useCreditFor, setUseCreditFor] = useState<string>();
  const [creditInvoice, setCreditInvoice] = useState<InvoiceModalInvoiceSummary | null>(null);

  const invoicesQuery = useQuery({
    queryKey: ["books-invoices", activeTenant, asOf],
    queryFn: async () => shop ? shopInvoices(queryClient, activeTenant) : sampleWork ? (await sampleWork).invoices() :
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
    const name = pickText(active?.data?.legal_name, activeTenantObj?.legal_name) ?? code;
    return { code, currency, name };
  }, [masterCompaniesQuery.data, activeTenantObj]);

  const service = moneyInTabs.includes("visits");
  const serviceInvoiceEntry = liveAuthenticated && !masterCompaniesQuery.isPending && service && resolvedCompanyMeta.currency === "USD";
  const workspace = activeTenant + ":" + resolvedCompanyMeta.code;
  const openServiceInvoice = (estimate?: LiveEstimateRow) => {
    const record = newGuestSale("invoice", estimate?.customerDocument?.editable_copy?.record);
    if (!estimate) record.draft.seller = resolvedCompanyMeta.name;
    if (estimate) record.draft.customer = estimate.customer_name;
    setServiceInvoice({
      workspace, record,
      customer: estimate && { id: estimate.customer_id, name: estimate.customer_name },
    });
  };
  const jobs = useJobs((!shop && subtab === "invoices") || (service && (subtab === "batch" || subtab === "visits")));
  const jobsByInvoice = useMemo(() => {
    const linked = new Map<string, Job[]>();
    for (const job of Array.isArray(jobs.data) ? jobs.data : []) {
      const invoiceId = job.visit.billed_invoice_id;
      if (!invoiceId) continue;
      const existing = linked.get(invoiceId);
      if (existing) existing.push(job);
      else linked.set(invoiceId, [job]);
    }
    return linked;
  }, [jobs.data]);
  const invoiceVisits = useCallback((invoice: RichInvoiceRow) => {
    if (!invoice.customerId) return [];
    return jobsByInvoice.get(invoice.id)?.filter(({ visit }) => visit.customer_id === invoice.customerId) ?? [];
  }, [jobsByInvoice]);
  const routesQuery = useQuery({
    queryKey: ["books-routes", activeTenant],
    queryFn: () => bomcadApi.booksOp<LiveServiceRouteRaw[]>(activeTenant, "books.service.routes.list", {}),
    enabled: liveAuthenticated && service,
    retry: false,
  });
  const customersQuery = useQuery({
    queryKey: ["books-service-customers", activeTenant],
    queryFn: () => bomcadApi.booksOp<LiveServiceCustomer[]>(activeTenant, "books.service.customers.list", {}),
    enabled: liveAuthenticated && service,
    retry: false,
  });
  const liveRawRoutes = useMemo(() => Array.isArray(routesQuery.data)
    ? routesQuery.data.filter(route => route.active !== false && route.cadence !== "once") : undefined, [routesQuery.data]);
  const liveCustomers = useMemo(() => Array.isArray(customersQuery.data)
    ? customersQuery.data.filter(c => c.active !== false && c.properties?.length) : [], [customersQuery.data]);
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

  useEffect(() => {
    setCachedOfflineRoutes([]);
    setCachedOfflineCustomers([]);
    if (liveAuthenticated || !service) return;
    let current = true;
    void loadOfflineRouteCache(activeTenant).then(snap => {
      if (!current || !snap) return;
      setCachedOfflineRoutes(snap.routes as unknown as LiveServiceRouteRaw[]);
      setCachedOfflineCustomers(snap.customers as unknown as LiveServiceCustomer[]);
    }).catch(() => {});
    return () => { current = false; };
  }, [activeTenant, liveAuthenticated, service]);

  const invoices = useMemo<RichInvoiceRow[]>(() => {
    const live = extractLiveInvoices(invoicesQuery.data);
    if (live) return live;
    return inBrowserSample || liveAuthenticated ? [] : previewInvoices;
  }, [invoicesQuery.data, liveAuthenticated, previewInvoices]);

  const days = useMemo(() => counterDays(invoices), [invoices]);
  const documents = useMemo(() => counter ? counterDocuments(invoices) : invoices, [counter, invoices]);
  const accounts = useMemo(() => creditAccounts(canIssueCreditNote && liveAuthenticated ? invoices : []),
    [canIssueCreditNote, liveAuthenticated, invoices]);
  const receipt = returnId && invoices.find(i => i.id === returnId);
  const source = useCreditFor ? invoices.find(i => i.id === useCreditFor) : undefined;
  const account = source && accounts.get(source.id);
  const handleDownloadInvoicePdf = useCallback(async (inv: RichInvoiceRow, gift = false) => {
    if (shop) {
      const copy = shopInvoices(queryClient, activeTenant).find(row => row.invoice_id === inv.id);
      if (!copy || !(copy.status === "paid" ? printShopReceipt(copy, gift) : printShopCredit(copy))) {
        pushToast({ tone: "warn", title: "Couldn’t open the receipt", detail: "Allow pop-ups and try again." });
      }
      return;
    }
    if (!isLiveServerConnected) {
      pushToast({
        tone: "info",
        title: `Invoice PDF prepared for ${inv.id}`,
        detail: "Connect to your workspace to download the invoice PDF.",
      });
      return;
    }
    try {
      const editable = inv.customerDocument?.editable_copy?.record;
      if (!gift && editable?.kind === "invoice" && !inv.paymentLinkUrl &&
          parseDecimal(inv.total) === parseDecimal(inv.balanceDue) && !inv.activity?.length) {
        const pdf = await savedServiceSalePdf(editable);
        if (pdf) {
          triggerBlobDownload(pdf.blob, pdf.filename);
          return;
        }
      }
      const kind = gift ? "gift-receipt" : inv.counterSale ? "receipt" : inv.status === "Exchanged"
        ? "exchange" : parseDecimal(inv.total) < 0 ? "credit-memo" : "invoice";
      await downloadInvoicePdf(activeTenant, inv.id, asOf, kind, inv.counterSale?.company);
      pushToast({ tone: "ok", title: `Downloaded PDF for ${inv.id}` });
    } catch (err) {
      reportApiError(`Download PDF for ${inv.id}`, err);
    }
  }, [activeTenant, asOf, isLiveServerConnected, pushToast, queryClient, reportApiError, shop]);

  const receiptActions = useCallback((inv: RichInvoiceRow) => [
    { label: shop ? "Print receipt" : "Receipt PDF", onClick: () => void handleDownloadInvoicePdf(inv) },
    { label: shop ? "Print gift receipt" : "Gift receipt PDF", onClick: () => void handleDownloadInvoicePdf(inv, true) },
  ], [handleDownloadInvoicePdf, shop]);

  const returnAction = useCallback((inv: RichInvoiceRow) => {
    if ((!shop && (!liveAuthenticated || !canIssueCreditNote)) || !inv.counterSale || !remainingOnReceipt(inv)) return;
    return { label: "Return", onClick: () => { clearInspected(); setReturnId(inv.id); } };
  }, [liveAuthenticated, shop, canIssueCreditNote, clearInspected]);

  const selectInvoice = useCallback((inv: RichInvoiceRow) => {
    setSelectedId(inv.id);
    if (sampleWork && !shop && !inv.counterSale) {
      setDraftVisitId(inv.id);
      return;
    }
    if (jobs.isLoading && inv.lines?.some(line => line.is_service)) {
      setPostedInvoiceId(inv.id);
      return;
    }
    const visits = invoiceVisits(inv);
    const memo = parseDecimal(inv.total) < 0;
    const exchange = inv.status === "Exchanged";
    const replacement = canSell && memo && inv.status === "Credit available" && inv.issueDate <= todayIsoDate() &&
      parseDecimal(inv.balanceDue) < 0 && invoices.some(row =>
        row.counterSale?.company === company && row.counterSale.returns?.some(r => r.credit_id === inv.id));
    const activity = inv.activity?.filter(entry => !inv.counterSale || entry.kind !== "payment");
    const currency = inv.counterSale?.currency ?? resolvedCompanyMeta.currency;
    const amount = (value: string) => formatMoney(Math.abs(parseDecimal(value)), currency);
    const credit = inv.counterSale?.credit;
    const issued = credit && invoices.find(row => row.id === credit.credit_id)?.issueDate;
    const cash = inv.counterSale?.cash_tendered && cashChange(inv.paid ?? "", inv.counterSale.cash_tendered, inv.counterSale.currency);
    const takeReturn = returnAction(inv);
    const sold = receiptItems(inv.counterSale, inv.lines);
    const document = inv.customerDocument;
    const kind = exchange ? "Warranty exchange" : memo ? "Credit memo" : inv.counterSale ? "Counter sale" : "Customer invoice";
    inspect({
      id: inv.id,
      kind,
      area: "books",
      title: sold.length > 1 ? quantitySummary(sold) :
        inv.counterSale ? inv.lines?.[0]?.description || "Counter sale" : inv.customer,
      status: {
        label: inv.status,
        tone: inv.status === "Paid" ? "green" : inv.status === "Overdue" ? "red" : "teal",
      },
      deepLink: `bomcad://${activeTenant}/books/invoices/${encodeURIComponent(inv.id)}`,
      sections: [
        {
          title: kind + " " + inv.id,
          actions: (liveAuthenticated || shop) && inv.counterSale ? receiptActions(inv) :
            liveAuthenticated || shop ? [
              ...(replacement ? [{ label: "Choose a replacement", onClick: () => openShelf(inv.id) }] : []),
              { label: shop ? "Print credit memo" : "Download PDF", onClick: () => void handleDownloadInvoicePdf(inv) },
              ...(document?.editable_copy ? [{
                label: "Download editable copy", onClick: () => downloadWorkspaceSalesCopy(document),
              }] : []),
            ] : undefined,
          items: [
            { label: "Issued", value: formatShortDate(inv.issueDate, true) },
            ...(document?.job ? [{ label: "Job", value: document.job }] : []),
            { label: exchange ? "Customer charge" : memo ? "Credit issued" : inv.counterSale ? "Receipt total" : "Invoice total", value: amount(inv.total), mono: true },
            ...(inv.taxAmount && parseDecimal(inv.taxAmount)
              ? [{ label: "Tax included", value: amount(inv.taxAmount), mono: true }] : []),
            ...(inv.counterSale ? [
              ...(credit ? [
                { label: credit.customer_name, value: creditReference(credit.credit_id, issued) },
                ...receiptCreditRows(credit, currency).map(row => ({ ...row, mono: true })),
              ] : []),
              ...(inv.counterSale.payment === "credit" ? [] : [{
                label: inv.counterSale.payment === "cash" ? "Cash received" : "Paid by card",
                value: amount(cash ? cash.received : inv.paid ?? "0"), mono: true,
              }]),
              ...(cash ? [{ label: "Change given", value: amount(cash.change), mono: true }] : []),
              ...(inv.counterSale.pickup ? [
                { label: "Collected by", value: inv.customer },
                { label: "Sales order", value: inv.counterSale.pickup.order_id },
              ] : []),
              { label: "Sold from", value: inv.counterSale.items
                  ? [...new Set(inv.counterSale.items.map(item => item.storage_location))].join(", ")
                  : inv.counterSale.storage_location },
            ] : !memo && !exchange ? [
              { label: "Payments received", value: amount(inv.paid ?? "0"), mono: true },
              { label: "Credits applied", value: amount(inv.credited ?? "0"), mono: true },
              { label: "Due date", value: formatShortDate(inv.dueDate, true) },
              { label: "Source", value: inv.source },
            ] : []),
            ...(memo ? creditMemoActivity(inv, currency).map(row => ({ ...row, mono: true })) : []),
            ...(!exchange ? [{ label: memo ? "Credit available" : "Balance due", value: amount(inv.balanceDue), mono: true }] : []),
            ...(returned?.id === inv.id ? [{ label: "Returned stock", value: returned.stock }] : []),
            ...(inv.paymentLinkUrl ? [{ label: "Payment link", value: inv.paymentLinkUrl }] : []),
            ...(document?.notes ? [{ label: "Notes for the customer", value: document.notes }] : []),
          ],
        },
        ...(inv.counterSale?.returns?.length ? [{
          title: "Returns",
          items: inv.counterSale.returns.map(r => {
            const item = sold[(r.line_no ?? 1) - 1];
            return {
              label: formatShortDate(r.date, true) + " · " + r.credit_id,
              value: item ? itemQuantity(r.quantity, item.unit) + " × " + item.label : r.quantity,
            };
          }),
        }] : []),
        ...visits.map(({ visit, name, location }) => ({
          title: "Visit · " + formatShortDate(visit.visit_date, true) + " · Job " + visit.visit_id,
          items: [
            { label: "Service", value: name },
            ...(location ? [{ label: "Service address", value: location }] : []),
          ],
          actions: [{
            label: "Open job " + visit.visit_id,
            onClick: () => { clearInspected(); openRecord("service_visit", visit.visit_id); },
          }],
        })),
        ...(activity?.length ? [{
          title: "Account activity",
          items: activity.map(entry => ({
            label: formatShortDate(entry.date, true) + " · " + activityLabels[entry.kind] + " " + entry.reference,
            value: amount(entry.amount),
          })),
        }] : []),
        ...(inv.lines?.length ? [{
          title: memo || exchange ? "Details" : inv.counterSale ? "Items" : "Invoice items",
          actions: takeReturn ? [takeReturn] : undefined,
          items: inv.lines.map((line, i) => ({
            label: sold[i]?.label ?? [!line.is_service && line.part_id, line.description].filter(Boolean).join(" · "),
            value: (sold[i]?.quantityLabel ?? (inv.returnedUnit || document?.units[i] ?
              itemQuantity(line.quantity, inv.returnedUnit || document?.units[i] || "ea") : line.quantity)) +
              " × " + amount(line.unit_price),
          })),
        }] : []),
      ],
    });
  }, [activeTenant, clearInspected, inspect, shop, invoiceVisits, jobs.isLoading, liveAuthenticated, openRecord, handleDownloadInvoicePdf, receiptActions, returnAction, invoices, resolvedCompanyMeta.currency, canSell, company, returned, openShelf]);
  useEffect(() => {
    if (!postedInvoiceId || invoicesQuery.isFetching || invoicesQuery.isLoading || jobs.isLoading || (!liveAuthenticated && !inBrowserSample)) return;
    const posted = invoices.find((inv) => inv.id === postedInvoiceId);
    if (posted) selectInvoice(posted);
    else pushToast({ tone: "warn", title: "Couldn’t open invoice " + postedInvoiceId });
    setPostedInvoiceId("");
  }, [postedInvoiceId, invoicesQuery.isFetching, invoicesQuery.isLoading, jobs.isLoading, liveAuthenticated, invoices, selectInvoice, pushToast]);

  const openInvoice = subtab === "invoices" && inspectorOpen && inspected?.id === selectedId;
  usePageAddress(activeTenant, !liveAuthenticated || postedInvoiceId ? undefined
    : openInvoice && selectedId ? "#books/invoices/" + encodeURIComponent(selectedId)
    : "#books/money-in" + (subtab === moneyInTabs[0] ? "" : "?tab=" + subtab));

  const effectiveRawRoutes = useMemo<LiveServiceRouteRaw[]>(() => {
    if (liveRawRoutes) return liveRawRoutes;
    if (liveAuthenticated) return [];
    return cachedOfflineRoutes;
  }, [liveRawRoutes, liveAuthenticated, cachedOfflineRoutes]);

  const effectiveCustomers = useMemo<LiveServiceCustomer[]>(() => {
    if (liveAuthenticated) return liveCustomers;
    return cachedOfflineCustomers;
  }, [liveAuthenticated, liveCustomers, cachedOfflineCustomers]);

  const previewBatch = (ids: string[], total: number) => {
    const count = ids.length;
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
    setPreviewInvoices(prev => [newInvoice, ...prev]);
    setPreviewRoutes(prev => prev.map(r => ids.includes(r.routeId) ? { ...r, unbilledVisits: 0 } : r));
    pushToast({ tone: "info", title: "Not saved", detail: "Bomcad isn't connected to your company." });
  };

  const handleDownloadEstimatePdf = async (estimate: LiveEstimateRow) => {
    const estimateId = estimate.estimate_id;
    try {
      const pdf = await (savedServiceSalePdf(estimate.customerDocument?.editable_copy?.record) ??
        bomcadApi.downloadBooksEstimatePdf(activeTenant, estimateId, { company: resolvedCompanyMeta.code }));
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

  const invoiceColumns = useMemo<ColumnDef<RichInvoiceRow, unknown>[]>(
    () => [
      {
        accessorKey: "id",
        header: "Number",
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
        id: "customer",
        accessorFn: inv => [inv.customer, inv.customerDocument?.job, ...inv.lines?.map(line => line.part_id + " " + line.description) ?? []].join(" "),
        header: counter ? "Item" : "Customer or item",
        cell: ({ row: { original: inv } }) => inv.counterSale ? (
          <div>
            <div>{inv.lines?.slice(0, 2).map(line => line.description).join(", ")}{(inv.lines?.length ?? 0) > 2 && "…"}</div>
            <span className="cell-muted">{inv.counterSale.items ? quantitySummary(receiptItems(inv.counterSale, inv.lines)) : inv.counterSale.part_id} · {inv.customer}</span>
          </div>
        ) : <div>{inv.customer}{inv.customerDocument?.job && <div className="cell-muted">{inv.customerDocument.job}</div>}</div>,
      },
      {
        accessorKey: "dueDate",
        header: "Date",
        cell: ({ row: { original: invoice } }) => {
          const visitDates = invoiceVisitDates(invoiceVisits(invoice));
          return (
            <div className="date-cell">
              {visitDates && <div style={{ whiteSpace: "normal" }}>{visitDates}</div>}
              {!invoice.counterSale && parseDecimal(invoice.total) > 0 &&
                <div className="mono date-cell">Due {formatShortDate(invoice.dueDate, true)}</div>}
              <div className="mono date-cell" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                Issued {formatShortDate(invoice.issueDate, true)}
              </div>
            </div>
          );
        },
      },
      {
        accessorKey: "balanceDue",
        header: counter ? "Total" : "Balance",
        meta: { align: "right" },
        cell: ({ row }) => {
          const bal = parseDecimal(row.original.balanceDue);
          const tot = parseDecimal(row.original.total);
          const currency = row.original.counterSale?.currency ?? resolvedCompanyMeta.currency;
          if (tot < 0) return (
            <div className="money">
              <div>Credit left <strong>{formatMoney(Math.abs(bal), currency)}</strong></div>
              {creditMemoActivity(row.original, currency).map(({ label, value }) =>
                <div key={label} className="cell-muted">{label} {value}</div>)}
            </div>
          );
          if (counter && row.original.counterSale) return (
            <div className="money">{formatMoney(tot, currency)}</div>
          );
          const showTotal = Math.abs(bal - tot) > 0.005;
          return (
            <div style={{ whiteSpace: "nowrap" }}>
              <div className="money" style={{ fontWeight: 650 }}>
                {formatMoney(Math.abs(bal), currency)}
              </div>
              {showTotal && (
                <div className="money" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                  of {formatMoney(Math.abs(tot), currency)}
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
          const openForPayment = parseDecimal(inv.balanceDue) > 0;
          const openPaymentAction = (linkOnly = false) => {
            if (!canPostCashReceipt) return;
            setPaymentAction({
              invoice: {
                id: inv.id,
                issueDate: inv.issueDate,
                customerId: inv.customerId,
                customer: inv.customer,
                total: inv.total,
                balanceDue: inv.balanceDue,
                paymentLinkUrl: inv.paymentLinkUrl,
              },
              linkOnly,
            });
          };
          const openCreditAction = () => {
            if (!canIssueCreditNote) return;
            setCreditInvoice({
              id: inv.id,
              issueDate: inv.issueDate,
              taxAmount: inv.taxAmount,
              shipmentId: inv.shipmentId,
              counterSale: inv.counterSale,
              customerId: inv.customerId,
              customer: inv.customer,
              total: inv.total,
              balanceDue: inv.balanceDue,
            });
            setCreditDrawerOpen(true);
          };

          if (inv.counterSale && (shop || liveAuthenticated)) {
            const [receipt, gift] = receiptActions(inv);
            const takeReturn = returnAction(inv);
            return <RowActionMenu menuLabel={`Actions for receipt ${inv.id}`}
              primary={receipt} secondary={takeReturn ?? gift} overflow={takeReturn ? [gift] : undefined}
            />;
          }
          if (shop) return <button type="button" className="btn btn-sm" onClick={event => {
            event.stopPropagation();
            void handleDownloadInvoicePdf(inv);
          }}>Print credit memo</button>;
          if (inBrowserSample) return (
            <button type="button" className="btn btn-sm" onClick={event => {
              event.stopPropagation();
              if (openForPayment) openPaymentAction();
              else setDraftVisitId(inv.id);
            }}>{openForPayment ? "Record payment" : "View invoice"}</button>
          );
          const useCredit = accounts.has(inv.id)
            ? { label: "Use credit", onClick: () => setUseCreditFor(inv.id) }
            : undefined;
          if (openForPayment) {
            return (
              <RowActionMenu
                menuLabel={`Actions for invoice ${inv.id}`}
                primary={{
                  label: "Record payment",
                  disabled: !canPostCashReceipt,
                  title: !canPostCashReceipt
                    ? "Journal posting permission required to record payments"
                    : undefined,
                  onClick: () => openPaymentAction(),
                }}
                secondary={useCredit}
                overflow={[
                  ...(canPostCashReceipt ? [{label: "Set up payment link", onClick: () => openPaymentAction(true)}] : []),
                  {
                    label: "Download Invoice PDF",
                    onClick: () => void handleDownloadInvoicePdf(inv),
                  },
                  {
                    label: isAgFarm ? "Credit memo" : "Credit memo or return",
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
              primary={{ label: "PDF", onClick: () => void handleDownloadInvoicePdf(inv) }}
              secondary={useCredit}
              overflow={inv.status === "Paid" ? [{
                label: isAgFarm ? "Credit memo" : "Credit memo or return",
                disabled: !canIssueCreditNote,
                onClick: openCreditAction,
              }] : undefined}
            />
          );
        },
      },
    ],
    [handleDownloadInvoicePdf, receiptActions, shop, counter, liveAuthenticated, isAgFarm, canPostCashReceipt, canIssueCreditNote, accounts, returnAction, resolvedCompanyMeta.currency, invoiceVisits],
  );

  return (
    <>
      <div className="page-header">
        <div className="page-header-left">
          <h1 className="page-title">{counter ? "Counter sales" : inBrowserSample ? "Job invoices" : "Money In"}</h1>
        </div>
        {shop ? <button type="button" className="btn" onClick={() => openShelf()}>Sell from the shelf</button>
        : inBrowserSample ? <button type="button" className="btn" onClick={() => navigate("work.jobs")}>Open jobs</button> :
        <div className="page-actions">
          {counter && <button type="button" className="btn btn-ghost" onClick={() => setReceiptSearch(undefined)}>All invoices</button>}
          {canSell && (counter || days.length > 0) &&
            <button type="button" className="btn" onClick={() => openShelf()}>Sell from the shelf</button>}
          <OpenEscalationsChip
            departments={["finance", "accounting", "billing", "books"]}
            defaultFilterDepartment="finance"
          />
        </div>}
      </div>

      {!counter && moneyInTabs.length > 1 && <div className="subtabs" role="tablist">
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

      {service && ["visits", "batch"].includes(subtab) && jobs.isError &&
        <p role="alert">Couldn’t load visits. <button className="btn-link" onClick={() => void jobs.refetch()}>Try again</button></p>}

      {subtab === "batch" && !jobs.isError && (jobs.isLoading ? <p>Loading visits…</p> :
        <ServiceBilling key={activeTenant} jobs={jobs.data ?? []} routes={previewRoutes}
          openDraft={id => { setDraftVisitId(id); setSubtab("invoices"); }}
          onPreviewInvoice={previewBatch} onPosted={date => { includePosting(date); setSubtab("invoices"); }} />
      )}

      {subtab === "invoices" && (
        <div style={{ display: "flex", flexDirection: "column", gap: 14 }}>
          {!counter && <ServiceDrafts selected={draftVisitId} onSelect={setDraftVisitId} onPosted={showPosting}
            issued={inBrowserSample ? invoices.find(inv => inv.id === draftVisitId) : undefined} />}
          {counter && invoicesQuery.isLoading && <p role="status">Loading receipts…</p>}
          {counter && invoicesQuery.isError && <p role="alert">Couldn’t load receipts. <button type="button" className="btn-link"
            onClick={() => void invoicesQuery.refetch()}>Try again</button></p>}
          {counter && !invoicesQuery.isFetching && !invoicesQuery.isError && documents.length === 0 && <p>No sales yet. Pick an item from the shelf to record a walk-in sale.</p>}
          {(counter ? documents.length > 0 : !inBrowserSample || invoices.length > 0) && <div className={counter ? "card counter-register" : "card"}>
            <div className="card-header">
              <h2 className="card-title">{counter ? "Receipts and credits" : inBrowserSample ? "Posted invoices" : "Invoices and credit memos"}</h2>
              <CounterTotals key={activeTenant + asOf} days={days} busy={invoicesQuery.isFetching}
                failed={invoicesQuery.isError} refresh={() => void invoicesQuery.refetch()}
                openDocument={id => {
                  const document = invoices.find(row => row.id === id);
                  if (document) selectInvoice(document);
                }} />
              {!counter && !inBrowserSample && <div className="card-header-side">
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
                      if (serviceInvoiceEntry) {
                        openServiceInvoice();
                        return;
                      }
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
                    ...(canPostAr && serviceInvoiceEntry ? [{
                      label: "Invoice with catalog or posting details",
                      onClick: () => { setInvoicePrefill(null); setCreateInvoiceOpen(true); },
                    }] : []),
                    ...(canWriteEstimates
                      ? [{ label: "New estimate", onClick: () => setCreateEstimateOpen(true), testId: "new-estimate-btn" }]
                      : []),
                    ...(liveAuthenticated && canWriteEstimates
                      ? [{ label: "Open editable copy", onClick: () => setSalesImportOpen(true) }]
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
              key={receiptSearch === undefined ? "all" : "counter:" + receiptSearch}
              initialSearch={receiptSearch}
              data={documents}
              columns={invoiceColumns}
              getRowId={(r) => r.id}
              selectedId={selectedId}
              onSelectRow={selectInvoice}
              searchPlaceholder="Search by number, customer or item…"
            />
          </div>}

          {!counter && liveEstimates.length > 0 && (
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
                      const document = est.customerDocument;
                      const { validUntil, blockReason, isConverted, statusLabel, tone } =
                        resolveEstimateConversionState(
                          est, masterQuoteById.get(est.estimate_id)?.data, convertedSoByEstimateId[est.estimate_id],
                        );
                      const makeInvoice = {
                        label: document ? "Make invoice" : "Convert → Invoice",
                        disabled: !canPostAr,
                        onClick: () => {
                          if (document?.editable_copy?.record.kind === "estimate") {
                            openServiceInvoice(est);
                            return;
                          }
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
                      };
                      const salesOrder = {
                        label: convertingEstId === est.estimate_id ? "Creating…" : isConverted ? "Converted" : "Convert → Sales Order",
                        disabled: convertingEstId === est.estimate_id || Boolean(blockReason) || !canWriteEstimates,
                        title: blockReason ?? (!canWriteEstimates ? "Sales or AR write permission required to convert estimates" : undefined),
                        onClick: () => { if (!blockReason && canWriteEstimates) void handleConvertEstimateToSalesOrder(est); },
                        testId: `convert-est-so-${est.estimate_id}`,
                      };
                      const linkedInvoiceId = est.converted_invoice_id;
                      return (
                        <tr key={est.estimate_id}>
                          <td className="mono" style={{ fontWeight: 700 }}>{est.estimate_id}</td>
                          <td data-label="Customer">{est.customer_name}
                            {document?.job && <div className="cell-muted">{document.job}</div>}
                          </td>
                          <td data-label="Date" className="mono date-cell">{est.date}</td>
                          <td data-label="Valid Until" className="mono date-cell">{validUntil}</td>
                          <td data-label="Total" className="align-right money">{formatMoney(est.total, resolvedCompanyMeta.currency)}</td>
                          <td data-label="Status">
                            <span className={`status-signal ${tone}`} data-testid={`estimate-status-${est.estimate_id}`}>
                              <span className="dot" />
                              <span>{statusLabel}</span>
                            </span>
                          </td>
                          <td className="align-right">
                            <RowActionMenu
                              menuLabel={`Actions for estimate ${est.estimate_id}`}
                              primary={document ? linkedInvoiceId ? {
                                label: "View invoice", onClick: () => showPosting(todayIsoDate(), linkedInvoiceId),
                              } : makeInvoice : salesOrder}
                              secondary={document ? {
                                label: "View estimate", onClick: () => openRecord("quote", est.estimate_id),
                              } : makeInvoice}
                              overflow={[
                                {
                                  label: "Download PDF",
                                  testId: `estimate-pdf-${est.estimate_id}`,
                                  onClick: () => void handleDownloadEstimatePdf(est),
                                },
                                ...(document?.editable_copy ? [{
                                  label: "Download editable copy", onClick: () => downloadWorkspaceSalesCopy(document),
                                }] : []),
                                ...(document ? [salesOrder] : []),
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

      {subtab === "visits" && !jobs.isError && (jobs.isLoading ? <p>Loading visits…</p> :
        <ServiceFieldVisits key={activeTenant + ":" + fieldVisitId} jobs={jobs.data ?? []}
          focus={fieldVisitId} customers={effectiveCustomers} routes={effectiveRawRoutes}
          offlineSync={offlineSync} preview={previewRoutes} onRoutes={() => setSubtab("crm")} />
      )}

      {subtab === "crm" && (
        <ServiceCrmPanel key={activeTenant} customers={effectiveCustomers}
          onVisit={id => { setFieldVisitId(id); setSubtab("visits"); }} />
      )}

      {createInvoiceOpen && <CreateInvoiceModal
        open
        onClose={() => {
          setCreateInvoiceOpen(false);
          setInvoicePrefill(null);
        }}
        prefill={invoicePrefill}
        onPosted={includePosting}
        onCreatedPreview={(inv) =>
          setPreviewInvoices((prev) => [{ ...inv, status: "Open" }, ...prev])
        }
      />}

      {serviceInvoice && serviceInvoice.workspace === workspace && canPostAr && <WorkspaceServiceSale
        key={serviceInvoice.record.id}
        tenant={activeTenant} company={resolvedCompanyMeta.code}
        record={serviceInvoice.record} customer={serviceInvoice.customer}
        onClose={() => setServiceInvoice(undefined)}
        onSaved={record => showPosting(record.draft.date, record.id)}
      />}
      <CreateEstimateModal
        open={createEstimateOpen}
        onClose={() => setCreateEstimateOpen(false)}
        currency={resolvedCompanyMeta.currency}
        company={resolvedCompanyMeta.code}
        seller={resolvedCompanyMeta.name}
        onSaved={record => openRecord("quote", record.id)}
      />
      {liveAuthenticated && !inBrowserSample && !masterCompaniesQuery.isPending && <WorkspaceSalesImport
        open={salesImportOpen}
        onOpenChange={setSalesImportOpen}
        tenant={activeTenant}
        company={resolvedCompanyMeta.code}
        companyName={resolvedCompanyMeta.name}
        currency={resolvedCompanyMeta.currency}
        canSaveEstimate={canWriteEstimates}
        canPostInvoice={canPostAr}
        onSaved={record => {
          if (record.kind === "invoice") {
            setSubtab("invoices");
            showPosting(record.draft.date, record.id);
          } else {
            openRecord("quote", record.id);
          }
        }}
      />}

      {receipt && <ReturnSale receipt={receipt} onClose={() => setReturnId(undefined)}
        onPosted={(day, id, stock) => { setReturned({ id, stock }); showPosting(day, id); }} />}

      {source && account && <ApplyCredit account={account} source={source} currency={resolvedCompanyMeta.currency}
        onPosted={showPosting}
        onClose={() => setUseCreditFor(undefined)} />}

      <RecordPaymentModal
        open={canPostCashReceipt && Boolean(paymentInvoice)}
        onClose={() => setPaymentAction(null)}
        invoice={paymentInvoice}
        linkOnly={paymentAction?.linkOnly}
        useCredit={paymentInvoice && accounts.has(paymentInvoice.id) ? () => {
          setUseCreditFor(paymentInvoice.id);
          setPaymentAction(null);
        } : undefined}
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
        onPosted={showPosting}
      />
    </>
  );
}
