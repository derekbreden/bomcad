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
import { readCustomerDocument, type CustomerDocument, type WorkspaceSalesCustomer } from "./workspaceSalesCopy";
import { WorkspaceServiceSale } from "../operations/WorkspaceServiceSale";
import { SalesQuoteEditor } from "../operations/SalesQuoteEditor";
import type { SalesItem } from "../operations/SalesQuoteModel";
import { billsAsService, invoiceForQuote, type QuoteToBill } from "./quoteInvoice";
import { useCatalog } from "../operations/useMaterialRecords";
import { DrawerModal } from "../../components/DrawerModal";
import { newGuestSale, type GuestSalesRecord } from "../operations/guest/guestSalesRecord";
import { savedServiceSalePdf } from "../operations/guest/guestSalesCopy";
import type { CustomerRecord } from "../../types/domain";
import "../operations/SalesQuotes.css";
import { useCallback, useEffect, useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import type { ColumnDef } from "@tanstack/react-table";
import {
  CheckCheck,
  FileText,
  FileUp,
  Plus,
  Sprout,
  Truck,
  Users,
} from "lucide-react";
import { DataTable } from "../../components/DataTable";
import { useOpenRecord } from "../../components/RecordLink";
import { openReceiver } from "../../receive/opening";
import { useCompany } from "../../state/useCompany";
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
  CreateInvoiceModal,
  CreditMemoRmaModal,
  CustomerDepositModal,
  type InvoiceModalInvoiceSummary,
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
  /** The return in Sales whose goods this credit covers. */
  rmaId?: string;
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

/** A quote as Money In lists it among the customer's estimates. */
interface EstimateRow {
  id: string;
  date: string;
  validUntil: string;
  customerId: string;
  customerName: string;
  job: string;
  total: number;
  status: string;
  approvedAt?: string;
  revision: number;
  orderId?: string;
  invoiceId?: string;
  document?: CustomerDocument;
  /** Work and materials billed straight from the estimate: no part the shop makes or stocks. */
  service: boolean;
  bill: QuoteToBill;
}

const text = (value: unknown) => typeof value === "string" && value.trim() ? value.trim() : undefined;

function estimateRows(quotes: Array<Record<string, unknown>>, kinds: ReadonlyMap<string, string | undefined>): EstimateRow[] {
  const today = todayIsoDate();
  return quotes.map(quote => {
    const lines = Array.isArray(quote.lines) ? quote.lines as Array<Record<string, unknown>> : [];
    const subtotal = lines.reduce((sum, line) => sum + parseDecimal(String(line.line_total ?? "0")), 0);
    const document = readCustomerDocument(quote.customer_document);
    const bill: QuoteToBill = {
      customerName: text(quote.offer_buyer) ?? String(quote.customer_id ?? ""),
      title: text(quote.title) ?? "",
      notes: text(quote.notes),
      tax: String(quote.tax_amount ?? "0"),
      lines: lines.map(line => ({
        description: String(line.description ?? ""), qty: String(line.qty ?? "1"), unit: String(line.unit ?? "ea"),
        unit_price: String(line.unit_price ?? "0"), item_id: text(line.item_id),
        is_configured_mto: Boolean(line.is_configured_mto), configured_sku: text(line.configured_sku),
      })),
      qtyOptions: Array.isArray(quote.qty_options) ? quote.qty_options : [],
      document,
    };
    const validUntil = text(quote.valid_until) ?? "";
    const lifecycle = text(quote.lifecycle_status) ?? text(quote.status) ?? "draft";
    const invoiceIds = Array.isArray(quote.converted_invoice_ids) ? quote.converted_invoice_ids as string[] : [];
    return {
      id: String(quote.id),
      date: text(quote.quote_date) ?? "",
      validUntil,
      customerId: String(quote.customer_id ?? ""),
      customerName: bill.customerName,
      job: bill.title,
      total: subtotal + parseDecimal(String(quote.tax_amount ?? "0")),
      status: lifecycle !== "converted" && validUntil && validUntil < today ? "expired" : lifecycle,
      approvedAt: text(quote.approved_at),
      revision: Number(quote.revision ?? 1),
      orderId: text(quote.converted_so_id),
      invoiceId: invoiceIds[0],
      document,
      service: billsAsService(bill, kinds),
      bill,
    };
  }).sort((a, b) => b.date.localeCompare(a.date) || b.id.localeCompare(a.id, undefined, { numeric: true }));
}

function estimateState(row: EstimateRow) {
  if (row.orderId) return { label: "Ordered", tone: "ok" };
  if (row.invoiceId) return { label: "Invoiced", tone: "ok" };
  if (row.status === "accepted") return { label: "Accepted", tone: "ok" };
  if (row.status === "declined") return { label: "Declined", tone: "err" };
  if (row.status === "expired") return { label: "Expired", tone: "warn" };
  return { label: formatStatusLabel(row.status), tone: "neutral" };
}

function formatInvoiceSource(inv: Record<string, unknown>, invoiceId: string): string {
  if (inv.counter_sale) return "Counter sale";
  if (inv.visit_id) return "Job " + inv.visit_id;
  if (inv.estimate_id) return "Estimate";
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
      paid: inv.amount_paid != null ? String(inv.amount_paid) : undefined,
      credited: inv.amount_credited != null ? String(inv.amount_credited) : undefined,
      lines: Array.isArray(inv.lines) ? inv.lines : undefined,
      activity: Array.isArray(inv.activity) ? inv.activity : undefined,
      payments: inBrowserSample && Array.isArray(inv.payments) ? inv.payments : undefined,
      paymentLinkUrl:
        typeof inv.payment_link_url === "string" ? inv.payment_link_url : undefined,
      rmaId: typeof inv.rma_id === "string" ? inv.rma_id : undefined,
    };
  });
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
  const canRecordAcceptance = caps.can_write_sales || caps.can_manage_finance_master || caps.is_admin;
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
  const [focusedEstimateId, setFocusedEstimateId] = useState<string>();
  const [acceptingEstimate, setAcceptingEstimate] = useState<EstimateRow | null>(null);
  const [acceptDate, setAcceptDate] = useState(todayIsoDate);
  const [acceptNote, setAcceptNote] = useState("");
  const [acceptBusy, setAcceptBusy] = useState(false);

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
    const estimate = consumeNavHint("bomcad.books.focusEstimateId");
    if (estimate) { setFocusedEstimateId(estimate); setSubtab("invoices"); }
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
    quote?: string;
    estimate?: boolean;
  }>();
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
    queryKey: ["sales-quotes", activeTenant, company],
    queryFn: () => bomcadApi.listSalesQuotes(activeTenant, { company }),
    enabled: liveAuthenticated,
    retry: false,
  });
  const catalog = useCatalog<SalesItem>(activeTenant, "items", liveAuthenticated);
  const quoteCustomers = useQuery({
    queryKey: ["master", activeTenant, "customers", company],
    queryFn: () => bomcadApi.listMaster<CustomerRecord>(activeTenant, "customers", { company, limit: 500 }),
    enabled: liveAuthenticated && createEstimateOpen,
    retry: false,
    select: data => data.items.filter(row => !row.archived).map(row => ({ ...row.data, id: row.id })),
  });

  const resolvedCompanyMeta = useCompany();

  const service = moneyInTabs.includes("visits");
  const serviceInvoiceEntry = liveAuthenticated && !resolvedCompanyMeta.pending && service && resolvedCompanyMeta.currency === "USD";
  const workspace = activeTenant + ":" + resolvedCompanyMeta.code;
  const openServiceInvoice = (estimate?: EstimateRow) => {
    const record = estimate ? invoiceForQuote(estimate.bill, resolvedCompanyMeta.name) : newGuestSale("invoice");
    if (!estimate) record.draft.seller = resolvedCompanyMeta.name;
    setServiceInvoice({
      workspace, record, quote: estimate?.id,
      customer: estimate && { id: estimate.customerId, name: estimate.customerName },
    });
  };
  const reviseEstimate = (estimate: EstimateRow) => {
    const copy = estimate.document?.editable_copy;
    if (!copy) return;
    setServiceInvoice({
      workspace, estimate: true,
      record: { ...copy, draft: { ...copy.draft, customer: estimate.customerName, dueDate: estimate.validUntil || copy.draft.dueDate } },
      customer: { id: estimate.customerId, name: estimate.customerName },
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
  const estimates = useMemo(() => {
    const kinds = new Map((catalog.data ?? []).map(item => [item.id, item.kind]));
    return estimateRows(estimatesQuery.data?.quotes ?? [], kinds);
  }, [estimatesQuery.data, catalog.data]);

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
      const editable = inv.customerDocument?.editable_copy;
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
    const cash = inv.counterSale?.cash_tendered && cashChange(
      inv.counterSale.payment === "split" ? (inv.counterSale.cash_amount ?? inv.paid ?? "") : (inv.paid ?? ""),
      inv.counterSale.cash_tendered,
      inv.counterSale.currency,
    );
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
            ] : undefined,
          items: [
            { label: "Issued", value: formatShortDate(inv.issueDate, true) },
            ...(inv.rmaId ? [{ label: "Return", value: inv.rmaId, mono: true }] : []),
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

  const handleDownloadEstimatePdf = async (estimate: EstimateRow) => {
    try {
      const pdf = await (savedServiceSalePdf(estimate.document?.editable_copy) ??
        bomcadApi.downloadSalesQuotePdf(activeTenant, estimate.id, { company: resolvedCompanyMeta.code }));
      triggerBlobDownload(pdf.blob, pdf.filename || `${estimate.id}.pdf`);
    } catch (err) {
      reportApiError(`Download estimate ${estimate.id}`, err);
    }
  };

  const openAcceptEstimate = (estimate: EstimateRow) => {
    setAcceptingEstimate(estimate);
    setAcceptDate(todayIsoDate());
    setAcceptNote("");
    setAcceptBusy(false);
  };

  const recordEstimateSent = async (estimate: EstimateRow) => {
    try {
      await bomcadApi.sendQuote(activeTenant, estimate.id, { company: resolvedCompanyMeta.code });
      await Promise.all(["sales-quotes", "sales-customer-360", "quote-revisions"].map(key =>
        queryClient.invalidateQueries({ queryKey: [key, activeTenant] })));
      pushToast({ tone: "ok", title: `Marked estimate ${estimate.id} as sent` });
    } catch (err) {
      reportApiError(`Mark estimate ${estimate.id} sent`, err);
    }
  };

  const recordEstimateAccepted = async (event: React.FormEvent) => {
    event.preventDefault();
    if (!acceptingEstimate || acceptBusy) return;
    setAcceptBusy(true);
    try {
      if (acceptingEstimate.status === "draft") {
        await bomcadApi.sendQuote(activeTenant, acceptingEstimate.id, { company: resolvedCompanyMeta.code });
      }
      await bomcadApi.acceptQuote(activeTenant, acceptingEstimate.id, {
        company: resolvedCompanyMeta.code,
        accepted_on: acceptDate && acceptDate !== todayIsoDate() ? acceptDate : undefined,
        notes: acceptNote.trim() || undefined,
      });
      await Promise.all(["sales-quotes", "sales-customer-360", "quote-revisions"].map(key =>
        queryClient.invalidateQueries({ queryKey: [key, activeTenant] })));
      pushToast({ tone: "ok", title: `Estimate ${acceptingEstimate.id} marked accepted` });
      setFocusedEstimateId(acceptingEstimate.id);
      setAcceptingEstimate(null);
    } catch (err) {
      reportApiError(`Accept estimate ${acceptingEstimate.id}`, err);
    } finally {
      setAcceptBusy(false);
    }
  };

  /** Bills the estimate's work: reviewed as the customer's invoice where it can be, else posted from the quote. */
  const makeInvoice = async (estimate: EstimateRow) => {
    if (resolvedCompanyMeta.currency === "USD") {
      openServiceInvoice(estimate);
      return;
    }
    const invoiceId = `INV-${todayIsoDate().replace(/-/g, "")}-${estimate.id.replace(/[^A-Z0-9]/gi, "").slice(-6)}`;
    try {
      await bomcadApi.invoiceSalesQuote(activeTenant, estimate.id, { company: resolvedCompanyMeta.code, invoice_id: invoiceId });
      await Promise.all(["books-invoices", "sales-quotes", "statements", "overview"].map(key =>
        queryClient.invalidateQueries({ queryKey: [key, activeTenant] })));
      showPosting(todayIsoDate(), invoiceId);
    } catch (err) {
      reportApiError(`Invoice estimate ${estimate.id}`, err);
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
                      setCreateInvoiceOpen(true);
                    }}
                    data-testid="new-invoice-btn"
                  >
                    <Plus size={13} />
                    <span>New invoice</span>
                  </button>
                )}
                {liveAuthenticated && canWriteEstimates && (
                  <button
                    type="button"
                    className="btn"
                    onClick={openReceiver}
                    data-testid="bring-in-sales-btn"
                  >
                    <FileUp size={13} />
                    <span>Bring in an estimate or invoice</span>
                  </button>
                )}
                <RowActionMenu
                  menuLabel="More ways to bring money in"
                  overflow={[
                    ...(canPostAr && serviceInvoiceEntry ? [{
                      label: "Invoice with catalog or posting details",
                      onClick: () => setCreateInvoiceOpen(true),
                    }] : []),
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

          {!counter && estimates.length > 0 && (
            <div className="card">
              <div className="card-header">
                <h2 className="card-title">Customer Estimates ({estimates.length})</h2>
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
                    {estimates.map((est) => {
                      const { label, tone } = estimateState(est);
                      const open = !est.orderId && !est.invoiceId && est.status !== "declined";
                      const view = { label: "View estimate", onClick: () => openRecord("quote", est.id) };
                      const canAccept = liveAuthenticated && canRecordAcceptance && open && est.status !== "accepted"
                        && est.status !== "expired" && (est.bill.qtyOptions?.length ?? 0) === 0;
                      const acceptAction = canAccept ? {
                        label: "Mark accepted",
                        testId: `estimate-accept-${est.id}`,
                        onClick: () => openAcceptEstimate(est),
                      } : undefined;
                      const primary = est.invoiceId ? {
                        label: "View invoice", onClick: () => showPosting(todayIsoDate(), est.invoiceId!),
                      } : est.orderId ? {
                        label: "Open order", onClick: () => openRecord("sales_order", est.orderId!),
                      } : open && est.service ? {
                        label: "Make invoice", disabled: !canPostAr, onClick: () => void makeInvoice(est),
                        testId: `estimate-invoice-${est.id}`,
                      } : view;
                      const secondary = acceptAction ?? (primary === view ? undefined : view);
                      return (
                        <tr key={est.id} className={est.id === focusedEstimateId ? "selected" : undefined}
                          ref={est.id === focusedEstimateId ? row => row?.scrollIntoView?.({ block: "nearest" }) : undefined}>
                          <td className="mono" style={{ fontWeight: 700 }}>{est.id}
                            {est.revision > 1 && <div className="cell-muted">Revision {est.revision}</div>}</td>
                          <td data-label="Customer">{est.customerName}
                            {est.job && <div className="cell-muted">{est.job}</div>}
                          </td>
                          <td data-label="Date" className="mono date-cell">{est.date}</td>
                          <td data-label="Valid Until" className="mono date-cell">{est.validUntil}</td>
                          <td data-label="Total" className="align-right money">{formatMoney(est.total, resolvedCompanyMeta.currency)}</td>
                          <td data-label="Status">
                            <span className={`status-signal ${tone}`} data-testid={`estimate-status-${est.id}`}>
                              <span className="dot" />
                              <span>{label}</span>
                            </span>
                            {est.status === "accepted" && est.approvedAt && (
                              <div className="cell-muted">{formatShortDate(est.approvedAt.slice(0, 10), true)}</div>
                            )}
                          </td>
                          <td className="align-right">
                            <RowActionMenu
                              menuLabel={`Actions for estimate ${est.id}`}
                              primary={primary}
                              secondary={secondary}
                              overflow={[
                                ...(acceptAction && primary !== view ? [view] : []),
                                ...(liveAuthenticated && canRecordAcceptance && open && est.status === "draft"
                                  ? [{ label: "Mark sent", onClick: () => void recordEstimateSent(est) }] : []),
                                {
                                  label: "Download PDF",
                                  testId: `estimate-pdf-${est.id}`,
                                  onClick: () => void handleDownloadEstimatePdf(est),
                                },
                                ...(open && est.status !== "accepted" && est.document?.editable_copy?.kind === "estimate" && canWriteEstimates
                                  ? [{ label: "Revise estimate", onClick: () => reviseEstimate(est) }] : []),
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
        onClose={() => setCreateInvoiceOpen(false)}
        onPosted={includePosting}
        onCreatedPreview={(inv) =>
          setPreviewInvoices((prev) => [{ ...inv, status: "Open" }, ...prev])
        }
      />}

      {serviceInvoice && serviceInvoice.workspace === workspace && (serviceInvoice.estimate ? canWriteEstimates : canPostAr) && <WorkspaceServiceSale
        key={serviceInvoice.record.id}
        tenant={activeTenant} company={resolvedCompanyMeta.code}
        record={serviceInvoice.record} customer={serviceInvoice.customer} quote={serviceInvoice.quote}
        onClose={() => setServiceInvoice(undefined)}
        onSaved={record => record.kind === "estimate" ? setFocusedEstimateId(record.id) : showPosting(record.draft.date, record.id)}
      />}
      <DrawerModal open={createEstimateOpen && canWriteEstimates && liveAuthenticated} onClose={() => setCreateEstimateOpen(false)}
        title="New estimate" width="xl" testId="create-estimate-drawer">
        {createEstimateOpen && <SalesQuoteEditor
          tenant={activeTenant} company={resolvedCompanyMeta.code} source="blank" live
          service={service} canAddItems={caps.can_write_sales || caps.is_admin}
          customers={quoteCustomers.data ?? []} items={catalog.data ?? []}
          saveLabel="Save estimate"
          onCancel={() => setCreateEstimateOpen(false)}
          onConfigure={() => navigate("ops.quotes")}
          onSaved={id => {
            setCreateEstimateOpen(false);
            setFocusedEstimateId(id);
          }}
        />}
      </DrawerModal>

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

      {acceptingEstimate && (
        <DrawerModal
          open
          variant="modal"
          width="sm"
          title="Mark estimate accepted"
          subtitle={`${acceptingEstimate.id} · ${acceptingEstimate.customerName}`}
          testId="accept-estimate-modal"
          onClose={() => { if (!acceptBusy) setAcceptingEstimate(null); }}
          footer={
            <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
              <button type="button" className="btn" disabled={acceptBusy} onClick={() => setAcceptingEstimate(null)}>
                Cancel
              </button>
              <button type="submit" form="accept-estimate-form" className="btn btn-primary" disabled={acceptBusy || !acceptDate}>
                {acceptBusy ? "Saving…" : "Mark accepted"}
              </button>
            </div>
          }
        >
          <form id="accept-estimate-form" onSubmit={event => void recordEstimateAccepted(event)} style={{ display: "flex", flexDirection: "column", gap: 12 }}>
            <div className="field">
              <label htmlFor="accept-estimate-date">Accepted on</label>
              <input
                id="accept-estimate-date"
                type="date"
                className="input mono"
                required
                min={acceptingEstimate.date || undefined}
                max={todayIsoDate()}
                value={acceptDate}
                onChange={event => setAcceptDate(event.target.value)}
              />
            </div>
            <div className="field">
              <label htmlFor="accept-estimate-note">Note or customer PO (optional)</label>
              <input
                id="accept-estimate-note"
                className="input"
                placeholder="e.g. Confirmed by phone, PO-104"
                value={acceptNote}
                onChange={event => setAcceptNote(event.target.value)}
              />
            </div>
          </form>
        </DrawerModal>
      )}
    </>
  );
}
