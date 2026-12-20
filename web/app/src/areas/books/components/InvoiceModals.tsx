import { PostingAccountSelect, usePostingAccounts, depositRoles } from "./PostingAccountSelect";
import { creditNumber } from "../receiptAmounts";
import React, { useEffect, useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  Plus,
  RotateCcw,
  Trash2,
} from "lucide-react";
import { DrawerModal } from "../../../components/DrawerModal";
import { bomcadApi, formatApiError } from "../../../api/client";
import type { CounterSale } from "../../../types/counter";
import type { ItemRecord, PostalAddress } from "../../../types/domain";
import { currencyMinorUnits, formatMoney, formatShortDate, parseDecimal, paymentTermsLabel, todayIsoDate } from "../../../lib/format";
import {
  LOCAL_JURISDICTION_PRESETS,
  US_STATES_TAX_TABLE,
  getUsStateInfo,
} from "../../../lib/states";
import { getProfileConfig } from "../../../lib/profiles";
import { useAppState } from "../../../state/AppStateContext";
import { ContactPickerField, contactIdForName, useMasterContacts } from "./ContactsBookPanel";
import { returnShelf, useReturnStock } from "./returnShelf";
import { SearchSelect, pickDefaultAccount } from "./SearchSelect";

interface CustomerDeposit {
  deposit_id: string;
  customer_id: string;
  customer_name: string;
  reference_order_id?: string;
  deferred_revenue_account: string;
  date: string;
  description: string;
  remaining_amount: string;
}

function depositDetail(d: CustomerDeposit) {
  return [formatShortDate(d.date, true), d.reference_order_id, d.description].filter(Boolean).join(" · ");
}

function useOpenDeposits(enabled: boolean) {
  const { activeTenant, liveAuthenticated } = useAppState();
  const query = useQuery({
    queryKey: ["books-deposits", activeTenant],
    queryFn: () => bomcadApi.booksOp<CustomerDeposit[]>(activeTenant, "books.deposits.list", {}),
    enabled: liveAuthenticated && enabled,
    retry: false,
  });
  const deposits = Array.isArray(query.data) ? query.data.filter(d => parseDecimal(d.remaining_amount) > 0) : [];
  return { deposits, loading: query.isLoading, failed: query.isError };
}

/** Chooses an open invoice by customer, invoice number, due date and balance. */
function OpenInvoiceSelect({
  id,
  value,
  onChange,
  customerId,
  date = todayIsoDate(),
  testId,
}: {
  id: string;
  value: string;
  onChange: (invoiceId: string, invoice?: InvoiceModalInvoiceSummary) => void;
  date?: string;
  /** When set, only this customer's invoices are offered. */
  customerId?: string;
  testId?: string;
}) {
  const { activeTenant, liveAuthenticated } = useAppState();
  const invoicesQuery = useQuery({
    queryKey: ["books-invoices", activeTenant, date],
    queryFn: () =>
      bomcadApi.booksOp<unknown>(activeTenant, "books.invoices.list", { as_of: date }),
    enabled: liveAuthenticated,
    retry: false,
  });
  const options = useMemo(() => {
    const raw: unknown = invoicesQuery.data;
    const list = Array.isArray(raw)
      ? raw
      : raw && typeof raw === "object" && Array.isArray((raw as { invoices?: unknown }).invoices)
        ? (raw as { invoices: unknown[] }).invoices
        : [];
    return (list as Array<Record<string, unknown>>)
      .filter((inv) => parseDecimal(String(inv.open_amount ?? inv.balance_due ?? "0")) > 0.004)
      .filter((inv) => !customerId || inv.customer_id === customerId)
      .map((inv) => {
        const invoiceNumber = String(inv.invoice_id ?? inv.id ?? "");
        const due = typeof inv.due_date === "string" && inv.due_date ? inv.due_date : null;
        return {
          value: invoiceNumber,
          invoice: {
            id: invoiceNumber,
            customerId: String(inv.customer_id ?? ""),
            customer: String(inv.customer_name ?? ""),
            total: String(inv.grand_total ?? "0"),
            balanceDue: String(inv.open_amount ?? inv.balance_due ?? "0"),
            taxAmount: String(inv.tax_amount ?? "0"),
            issueDate: String(inv.date ?? ""),
          },
          label: String(inv.customer_name ?? "Customer"),
          detail: [`Invoice ${invoiceNumber}`, due ? `due ${formatShortDate(due, true)}` : null]
            .filter(Boolean)
            .join(" · "),
          aside: formatMoney(String(inv.open_amount ?? inv.balance_due ?? "0")),
        };
      });
  }, [invoicesQuery.data, customerId]);
  return (
    <SearchSelect
      id={id}
      value={value}
      onChange={key => onChange(key, options.find(o => o.value === key)?.invoice)}
      options={options}
      placeholder="Search by customer, invoice number or amount…"
      emptyText="No open invoices"
      testId={testId}
    />
  );
}

export interface InvoiceModalInvoiceSummary {
  counterSale?: CounterSale;
  taxAmount?: string;
  issueDate?: string;
  id: string;
  customerId?: string;
  customer: string;
  total: string;
  balanceDue: string;
  paymentLinkUrl?: string;
}

interface InvoicePrefill {
  customerId: string;
  customerName: string;
  lines: Array<{
    line_no?: number;
    job?: string;
    part_id?: string;
    description: string;
    quantity: string;
    unit_price: string;
    is_service?: boolean;
    revenue_account?: string;
  }>;
  estimatedTax?: string;
}

export interface DeliveryInvoice extends InvoicePrefill {
  order: {
    id: string;
    invoiceId: string;
    post: (payload: Record<string, unknown>) => Promise<void>;
    company: string;
    termsDays?: number;
    customerPo?: string;
    shipTo?: PostalAddress;
    currency: string;
  };
}

interface DraftInvoiceLine {
  line_no?: number;
  job?: string;
  id: string;
  part_id: string;
  description: string;
  quantity: string;
  unit_price: string;
  is_service: boolean;
  revenue_account: string;
  deduction_expense_account: string;
}

function addDaysIso(baseIso: string, days: number): string {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(baseIso);
  if (!m) return baseIso;
  const dt = new Date(Number(m[1]), Number(m[2]) - 1, Number(m[3]));
  dt.setDate(dt.getDate() + days);
  return `${dt.getFullYear()}-${String(dt.getMonth() + 1).padStart(2, "0")}-${String(dt.getDate()).padStart(2, "0")}`;
}

export interface CreateInvoiceModalProps {
  open: boolean;
  onClose: () => void;
  prefill?: DeliveryInvoice | null;
  onPosted?: (date: string, invoiceId: string) => void;
  onCreatedPreview?: (invoice: {
    id: string;
    customer: string;
    issueDate: string;
    dueDate: string;
    total: string;
    balanceDue: string;
    source: string;
  }) => void;
}

export function CreateInvoiceModal({
  open,
  onClose,
  prefill,
  onCreatedPreview,
  onPosted,
}: CreateInvoiceModalProps) {
  const {
    activeTenant,
    activeCompany,
    activeTenantProfile,
    isLiveServerConnected,
    liveAuthenticated,
    pushToast,
    reportApiError,
  } = useAppState();
  const queryClient = useQueryClient();
  const booksDefaults = getProfileConfig(activeTenantProfile).books;
  const isAgFarm = booksDefaults.scheduleF;
  const order = prefill?.order;
  const currency = order?.currency ?? "USD";
  const money = (amount: string | number) => formatMoney(amount, currency);
  const decimals = currencyMinorUnits(currency);
  const shipCountry = order?.shipTo?.country_iso2 || "US";
  const showStateTax = !isAgFarm && shipCountry === "US";

  const catalogQuery = useQuery({
    queryKey: ["master", activeTenant, "items", activeCompany],
    queryFn: () =>
      bomcadApi.listMaster<ItemRecord>(activeTenant, "items", {
        company: activeCompany || undefined,
        include_archived: false,
        limit: 1000,
      }),
    enabled: liveAuthenticated && open && !order,
    retry: false,
  });
  const catalogItems = useMemo(() => {
    const raw = catalogQuery.data?.items ?? [];
    return raw.map((row) => {
      const data = row.data ?? (row as unknown as ItemRecord);
      const kind = String(data.kind ?? "").toLowerCase();
      const stocked = kind === "purchased" || kind === "manufactured" || kind === "raw_bar_stock";
      const sellPrice = String(data.default_sell_price ?? "");
      return {
        id: row.id || data.id,
        sku: String(data.sku ?? ""),
        name: String(data.name ?? row.id),
        stocked,
        sellPrice: parseDecimal(sellPrice) > 0 ? parseDecimal(sellPrice).toFixed(decimals) : "",
      };
    });
  }, [catalogQuery.data, decimals]);
  const hasStockedCatalog = useMemo(() => catalogItems.some((item) => item.stocked), [catalogItems]);
  const showCatalogPicker = !order && (!isAgFarm || catalogItems.length > 0);
  const catalogOptions = useMemo(
    () => [
      {
        value: "__service__",
        label: "Labor / non-stock service",
        detail: "No inventory check or issue",
        aside: "Service",
      },
      ...catalogItems.map((item) => ({
        value: item.id,
        label: item.name,
        detail: [
          item.sku || item.id,
          item.stocked ? "Stocked · checks & issues inventory" : "Catalog service",
        ]
          .filter(Boolean)
          .join(" · "),
        aside: item.sellPrice ? money(item.sellPrice) : undefined,
      })),
    ],
    [catalogItems, currency],
  );

  const accounts = usePostingAccounts(open);
  const liveRevenueAccounts = useMemo(() => accounts.filter(a =>
    a.accountType === "revenue" || a.role === "revenue" || a.code.startsWith("4"),
  ), [accounts]);

  const resolvedDefaultRevenueAccount = useMemo(
    () => pickDefaultAccount(booksDefaults.revenueAccounts, liveRevenueAccounts, "4"),
    [liveRevenueAccounts, booksDefaults.revenueAccounts],
  );

  const today = useMemo(() => todayIsoDate(), []);
  const [invoiceId, setInvoiceId] = useState(() => `INV-${today.replace(/-/g, "")}-01`);
  const [date, setDate] = useState(today);
  const [dueOverride, setDueOverride] = useState<string>();
  const [customerId, setCustomerId] = useState("");
  const [customerName, setCustomerName] = useState("");
  const [customerPo, setCustomerPo] = useState("");
  const customers = useMasterContacts("customers", open && !order);
  const savedCustomer = customers.data?.find(contact => contact.id === customerId);
  const days = order ? order.termsDays ?? 30 : savedCustomer?.paymentTermsDays ?? 30;
  const dueDate = dueOverride ?? addDaysIso(date, days);
  const [revenueAccount, setRevenueAccount] = useState(booksDefaults.revenueAccounts[0] ?? "");
  const [revenueAccountTouched, setRevenueAccountTouched] = useState(false);
  const [enterpriseTag, setEnterpriseTag] = useState("");
  const [shipToState, setShipToState] = useState("NE");
  const [shipToCity, setShipToCity] = useState("");
  const [shipToPostal, setShipToPostal] = useState("");
  const [localPresetId, setLocalPresetId] = useState("");
  const [taxAmount, setTaxAmount] = useState("0.00");
  const [taxNote, setTaxNote] = useState("");
  const [application, setApplication] = useState<{ id: string; amount: string } | null>();
  const billedCustomer = customerId.trim() || (customerName.trim() && contactIdForName("customers", customerName));
  const { deposits, loading, failed } = useOpenDeposits(open && !!billedCustomer);
  const available = deposits.filter(d => d.customer_id === billedCustomer && d.date <= date &&
    (!order || !d.reference_order_id || d.reference_order_id === order.id));
  const linked = order ? available.filter(d => d.reference_order_id === order.id) : [];
  const selected = application === undefined && linked.length === 1
    ? linked[0]
    : available.find(d => d.deposit_id === application?.id);
  const [lines, setLines] = useState<DraftInvoiceLine[]>([
    {
      id: "line-1",
      part_id: "",
      description: "",
      quantity: "1",
      unit_price: "0.00",
      is_service: true,
      revenue_account: "",
      deduction_expense_account: "",
    },
  ]);
  const [quotingTax, setQuotingTax] = useState(false);
  const [submitting, setSubmitting] = useState(false);

  useEffect(() => {
    if (!open) return;
    const nowIso = todayIsoDate();
    setApplication(undefined);
    setInvoiceId(order?.invoiceId ?? `INV-${nowIso.replace(/-/g, "")}-${Math.floor(10 + Math.random() * 89)}`);
    setDate(nowIso);
    setDueOverride(undefined);
    if (order) {
      setCustomerPo(order.customerPo ?? "");
      setShipToState(order.shipTo?.state ?? "");
      setShipToCity(order.shipTo?.city ?? "");
      setShipToPostal(order.shipTo?.postal_code ?? "");
    }
    setRevenueAccountTouched(false);
    setRevenueAccount(resolvedDefaultRevenueAccount);
    if (prefill) {
      setCustomerId(prefill.customerId || "");
      setCustomerName(prefill.customerName || "");
      setTaxAmount(prefill.estimatedTax ?? "0.00");
      setLines(
        prefill.lines.length > 0
          ? prefill.lines.map((l, idx) => ({
              id: `prefill-${idx + 1}`,
              line_no: l.line_no, job: l.job,
              part_id: l.part_id ?? "",
              description: l.description,
              quantity: l.quantity,
              unit_price: l.unit_price,
              is_service: Boolean(l.is_service),
              revenue_account: l.revenue_account ?? "",
              deduction_expense_account: "",
            }))
          : [
              {
                id: "line-1",
                part_id: "",
                description: "",
                quantity: "1",
                unit_price: "0.00",
                is_service: booksDefaults.invoiceLineIsService,
                revenue_account: "",
                deduction_expense_account: "",
              },
            ],
      );
    }
  }, [open, prefill, order]);

  useEffect(() => {
    if (!open || revenueAccountTouched) return;
    setRevenueAccount(resolvedDefaultRevenueAccount);
  }, [open, revenueAccountTouched, resolvedDefaultRevenueAccount]);

  const subtotal = useMemo(
    () =>
      lines.reduce(
        (sum, l) => sum + parseDecimal(l.quantity) * parseDecimal(l.unit_price),
        0,
      ),
    [lines],
  );
  const grandTotal = subtotal + parseDecimal(taxAmount);
  const limit = (d: CustomerDeposit) => Math.max(0, Math.min(parseDecimal(d.remaining_amount), Number(grandTotal.toFixed(decimals))));
  const applied = application?.amount ?? (selected ? limit(selected).toFixed(decimals) : "");
  const depositAppliedNum = selected ? parseDecimal(applied) : 0;
  const netBalanceDue = grandTotal - depositAppliedNum;
  const depositError = application && !selected ? "This deposit is no longer available for this invoice."
    : selected && (depositAppliedNum <= 0 || depositAppliedNum > limit(selected) || Number(depositAppliedNum.toFixed(decimals)) !== depositAppliedNum)
      ? `Enter a deposit amount up to ${money(limit(selected))} or remove it.`
      : "";

  const stateInfo = getUsStateInfo(shipToState) ?? US_STATES_TAX_TABLE[0];
  const statePresets = useMemo(
    () => LOCAL_JURISDICTION_PRESETS.filter((p) => p.state === stateInfo.code),
    [stateInfo.code],
  );

  const handleQuoteDestinationTax = async () => {
    const preset = statePresets.find((p) => p.id === localPresetId);
    if (!isLiveServerConnected) {
      const ratePct = preset ? preset.combinedRatePct : stateInfo.typicalCombinedRatePct;
      const computed = Math.max(0, subtotal) * (ratePct / 100);
      setTaxAmount(computed.toFixed(2));
      setTaxNote(
        `${stateInfo.code}${preset ? ` ${preset.city}` : ""} estimated ${ratePct.toFixed(3)}%`,
      );
      return;
    }

    setQuotingTax(true);
    try {
      const res = await bomcadApi.booksOp<Record<string, unknown>>(
        activeTenant,
        "books.tax.quote",
        {
          date,
          ...(order && { company: order.company }),
          ship_to_state: stateInfo.code,
          ship_to_city: shipToCity.trim() || preset?.city || "",
          ship_to_postal_code: shipToPostal.trim() || preset?.zipPrefix || "",
          ship_to_country: "US",
          subtotal: Math.max(0, subtotal).toFixed(2),
          item_category: booksDefaults.salesTaxCategory,
        },
      );
      const liveTax = String(res.tax_total ?? "0.00");
      setTaxAmount(parseDecimal(liveTax).toFixed(2));
      const note = String(
        res.exempt_or_unsupported_reason ??
          `${String(res.jurisdiction ?? stateInfo.code)} (${String(res.rate_source ?? "bounded US tax")})`,
      );
      setTaxNote(note);
      pushToast({
        tone: "info",
        title: `Quoted ${stateInfo.code} tax: ${money(liveTax)}`,
        detail: note,
      });
    } catch (err) {
      reportApiError("Quote destination sales tax", err);
    } finally {
      setQuotingTax(false);
    }
  };

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (depositError || (order && loading)) return;
    const cleanedLines = lines
      .filter((l) => l.description.trim().length > 0 && parseDecimal(l.quantity) !== 0)
      .map((l) => {
        const unitPriceNum = parseDecimal(l.unit_price);
        const qtyNum = parseDecimal(l.quantity);
        const lineObj: Record<string, unknown> = {
          ...(order && { line_no: l.line_no }),
          part_id: l.part_id.trim(),
          description: l.description.trim(),
          quantity: order ? l.quantity : qtyNum.toString(),
          unit_price: order ? l.unit_price : unitPriceNum.toFixed(decimals),
          is_service: l.is_service,
        };
        if (l.revenue_account.trim()) {
          lineObj.revenue_account = l.revenue_account.trim();
        }
        if (l.deduction_expense_account.trim()) {
          lineObj.deduction_expense_account = l.deduction_expense_account.trim();
        }
        return lineObj;
      });

    const unlinkedNonService = hasStockedCatalog
      ? cleanedLines.find(
          (l) => !l.is_service && !String(l.part_id ?? "").trim() && parseDecimal(String(l.unit_price ?? "0")) >= 0,
        )
      : undefined;
    if (unlinkedNonService) {
      pushToast({
        tone: "warn",
        title: "Choose a catalog item or mark as service",
        detail: `Select a catalog item for "${String(unlinkedNonService.description)}" so stock is checked, or pick Labor / non-stock service.`,
      });
      return;
    }

    if (cleanedLines.length === 0) {
      pushToast({
        tone: "warn",
        title: "Add at least one invoice line",
        detail: "Provide a description, non-zero quantity, and unit price.",
      });
      return;
    }

    const payload: Record<string, unknown> = {
      ...(order && { company: order.company }),
      invoice_id: invoiceId.trim() || `INV-${Date.now().toString().slice(-6)}`,
      date,
      due_date: dueDate || undefined,
      customer_id: billedCustomer,
      customer_name: customerName.trim() || "Customer",
      revenue_account: revenueAccount.trim() || resolvedDefaultRevenueAccount,
      lines: cleanedLines,
      tax_amount: isAgFarm ? "0.00" : parseDecimal(taxAmount).toFixed(decimals),
      tax_note: taxNote.trim(),
      ...(!isAgFarm
        ? {
            ship_to_state: shipToState || undefined,
            ship_to_street: order?.shipTo?.street || undefined,
            ship_to_city: shipToCity.trim() || undefined,
            ship_to_postal_code: shipToPostal.trim() || undefined,
            ship_to_country: shipCountry,
          }
        : {}),
      ...(customerPo.trim() ? { customer_po: customerPo.trim() } : {}),
      ...(selected
        ? {
            deposit_id: selected.deposit_id,
            deposit_credit_applied: depositAppliedNum.toFixed(decimals),
            deferred_revenue_account: selected.deferred_revenue_account,
          }
        : {}),
      ...(enterpriseTag.trim()
        ? { dimensions: { enterprise: enterpriseTag.trim() } }
        : {}),
    };

    if (isLiveServerConnected) {
      setSubmitting(true);
      try {
        if (order) await order.post(payload);
        else await bomcadApi.booksOp(activeTenant, "books.invoices.create", payload);
        await Promise.all([
          queryClient.invalidateQueries({ queryKey: ["books-invoices", activeTenant] }),
          queryClient.invalidateQueries({ queryKey: ["books-deposits", activeTenant] }),
          queryClient.invalidateQueries({ queryKey: ["books-stock", activeTenant] }),
          queryClient.invalidateQueries({ queryKey: ["ledger-stock", activeTenant] }),
          queryClient.invalidateQueries({ queryKey: ["stock", activeTenant] }),
          queryClient.invalidateQueries({ queryKey: ["statements", activeTenant] }),
          queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] }),
        ]);
        pushToast({
          tone: "ok",
          title: `Posted Invoice ${String(payload.invoice_id)} (${money(grandTotal)})`,
          detail: order ? `Delivery for ${order.id}` : isAgFarm
            ? `Dr 1200 AR${taxNote.trim() ? ` · ${taxNote.trim()}` : ""}`
            : `Dr 1200 AR · Ship-to ${stateInfo.code}${taxNote.trim() ? ` · ${taxNote.trim()}` : ""}`,
        });
        onPosted?.(date, String(payload.invoice_id));
        onClose();
      } catch (err) {
        reportApiError(`Create invoice ${String(payload.invoice_id)}`, err);
      } finally {
        setSubmitting(false);
      }
      return;
    }

    onCreatedPreview?.({
      id: String(payload.invoice_id),
      customer: String(payload.customer_name),
      issueDate: date,
      dueDate: dueDate || date,
      total: grandTotal.toFixed(2),
      balanceDue: netBalanceDue.toFixed(2),
      source: isAgFarm
          ? "Farm Sales Invoice"
          : `Invoice (${stateInfo.code})`,
    });
    pushToast({ tone: "info", title: "Not saved", detail: "Bomcad isn't connected to your company." });
    onClose();
  };

  const revenueField = (
    <div className="field">
      <label htmlFor="inv-rev-acct">Revenue account</label>
      <input
        id="inv-rev-acct"
        list="invoice-revenue-coa-options"
        className="input mono"
        value={revenueAccount}
        onChange={(e) => {
          setRevenueAccountTouched(true);
          setRevenueAccount(e.target.value);
        }}
        placeholder={isAgFarm ? "4120 / 4000" : "4000"}
      />
      <datalist id="invoice-revenue-coa-options">
        {liveRevenueAccounts.map((a) => (
          <option key={a.code} value={a.code}>
            {a.code} — {a.name}
          </option>
        ))}
      </datalist>
    </div>
  );

  const customerReference = (
    <div className="field">
      <label htmlFor="inv-po">Customer purchase order</label>
      <input id="inv-po" className="input mono" value={customerPo} onChange={(e) => setCustomerPo(e.target.value)} />
    </div>
  );

  return (
    <DrawerModal
      open={open}
      onClose={onClose}
      title={order ? `Invoice ${order.id}` : "New invoice"}
      subtitle={order ? `Delivered items · ${paymentTermsLabel(days)}` : undefined}
      width="lg"
      testId="create-invoice-drawer"
      footer={
        <>
          <button type="button" className="btn" onClick={onClose}>
            Cancel
          </button>
          <button
            type="submit"
            form="create-invoice-form"
            className="btn btn-primary"
            disabled={submitting || !!depositError || Boolean(order && loading)}
            data-testid="submit-create-invoice-btn"
          >
            {submitting ? "Posting Invoice…" : selected ? `Post invoice · ${money(netBalanceDue)} due` : `Post Invoice (${money(grandTotal)})`}
          </button>
        </>
      }
    >
      <form
        id="create-invoice-form"
        onSubmit={(e) => void handleSubmit(e)}
        style={{ display: "flex", flexDirection: "column", gap: 12 }}
      >
        <div className="form-grid">
          <div className="field">
            <label htmlFor="inv-id">Invoice #</label>
            <input
              id="inv-id"
              className="input mono"
              value={invoiceId}
              readOnly={Boolean(order)}
              onChange={(e) => setInvoiceId(e.target.value)}
              required
            />
          </div>
          <div className="field">
            <label htmlFor="inv-date">Invoice Date</label>
            <input
              id="inv-date"
              type="date"
              className="input mono"
              value={date}
              onChange={(e) => setDate(e.target.value)}
              required
            />
          </div>
          <div className="field">
            <label htmlFor="inv-due">Due Date</label>
            <input
              id="inv-due"
              type="date"
              className="input mono"
              value={dueDate}
              onChange={(e) => setDueOverride(e.target.value)}
            />
          </div>
        </div>

        {!order && <ContactPickerField
          kind="customers"
          label="Saved Customer (Optional)"
          selectedId={customerId}
          selectedName={customerName}
          testId="invoice-customer-picker"
          onSelect={(cust) => {
            setDueOverride(undefined);
            setApplication(undefined);
            setCustomerId(cust.id);
            setCustomerName(cust.name);
          }}
        />}

        <div className="form-grid">
          <div className="field">
            <label htmlFor="inv-cust-name">Customer Name</label>
            <input
              id="inv-cust-name"
              className="input"
              value={customerName}
              readOnly={Boolean(order && prefill?.customerName)}
              onChange={(e) => {
                setApplication(undefined);
                setCustomerId("");
                setCustomerName(e.target.value);
              }}
              required
            />
          </div>
          {order && customerReference}
        </div>

        {order ? (
          <div className="card" style={{ margin: 0 }}>
            <div className="card-header"><span className="card-title">Delivered items to bill</span></div>
            <div className="card-body">
              {lines.map(line => (
                <div key={line.id} style={{ display: "flex", gap: 12, alignItems: "baseline", justifyContent: "space-between", padding: "6px 0" }}>
                  <div style={{ minWidth: 0, overflowWrap: "anywhere" }}>
                    <strong>{line.description || line.part_id}</strong>
                    {line.job && <div className="cell-muted">Job {line.job} · Order line {line.line_no}</div>}
                    <div>{line.quantity} × {money(line.unit_price)}</div>
                  </div>
                  <strong className="money">{money(parseDecimal(line.quantity) * parseDecimal(line.unit_price))}</strong>
                </div>
              ))}
            </div>
          </div>
        ) : <div className="card" style={{ margin: 0 }}>
          <div className="card-header">
            <span className="card-title">Invoice Line Items</span>
            <button
              type="button"
              className="btn"
              onClick={() =>
                setLines((prev) => [
                  ...prev,
                  {
                    id: `line-${Date.now()}-${prev.length + 1}`,
                    part_id: "",
                    description: "",
                    quantity: "1",
                    unit_price: "0.00",
                    is_service: true,
                    revenue_account: "",
                    deduction_expense_account: "",
                  },
                ])
              }
            >
              <Plus size={12} />
              <span>Add Line</span>
            </button>
          </div>
          <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 8 }}>
            {lines.map((line, idx) => (
              <div
                key={line.id}
                style={{
                  display: "grid",
                  gridTemplateColumns: "repeat(auto-fit, minmax(110px, 1fr))",
                  gap: 6,
                  alignItems: "end",
                }}
              >
                {showCatalogPicker && (
                  <div className="field" style={{ gridColumn: "1 / -1" }}>
                    <label htmlFor={`inv-line-item-${idx}`}>Catalog item or labor / non-stock</label>
                    <SearchSelect
                      id={`inv-line-item-${idx}`}
                      value={line.part_id || (line.is_service ? "__service__" : "")}
                      options={catalogOptions}
                      placeholder="Select a stocked part by SKU/name, or Labor / non-stock service…"
                      emptyText="No matching catalog items"
                      testId={`inv-line-item-${idx}`}
                      onChange={(chosen) => {
                        if (chosen === "__service__" || !chosen) {
                          setLines((prev) =>
                            prev.map((r) =>
                              r.id === line.id ? { ...r, part_id: "", is_service: true } : r,
                            ),
                          );
                          return;
                        }
                        const picked = catalogItems.find((it) => it.id === chosen);
                        if (!picked) return;
                        setLines((prev) =>
                          prev.map((r) => {
                            if (r.id !== line.id) return r;
                            const prevItem = catalogItems.find((it) => it.id === r.part_id);
                            const replaceDesc = !r.description.trim() || (prevItem && r.description.trim() === prevItem.name);
                            const replacePrice = parseDecimal(r.unit_price) === 0 || (prevItem && r.unit_price === prevItem.sellPrice);
                            return {
                              ...r,
                              part_id: picked.id,
                              is_service: !picked.stocked,
                              description: replaceDesc ? picked.name : r.description,
                              unit_price: replacePrice && picked.sellPrice ? picked.sellPrice : r.unit_price,
                            };
                          }),
                        );
                      }}
                    />
                  </div>
                )}
                <div className="field">
                  <label htmlFor={`inv-line-desc-${idx}`}>Description</label>
                  <input
                    id={`inv-line-desc-${idx}`}
                    className="input"
                    placeholder={isAgFarm ? "No. 2 Yellow Corn or Drying Deduction" : "Line item description"}
                    value={line.description}
                    onChange={(e) =>
                      setLines((prev) =>
                        prev.map((r) =>
                          r.id === line.id ? { ...r, description: e.target.value } : r,
                        ),
                      )
                    }
                  />
                </div>
                <div className="field">
                  <label htmlFor={`inv-line-qty-${idx}`}>Qty</label>
                  <input
                    id={`inv-line-qty-${idx}`}
                    className="input mono num"
                    value={line.quantity}
                    onChange={(e) =>
                      setLines((prev) =>
                        prev.map((r) =>
                          r.id === line.id ? { ...r, quantity: e.target.value } : r,
                        ),
                      )
                    }
                  />
                </div>
                <div className="field">
                  <label htmlFor={`inv-line-price-${idx}`}>Unit Price</label>
                  <input
                    id={`inv-line-price-${idx}`}
                    className="input mono num"
                    value={line.unit_price}
                    onChange={(e) =>
                      setLines((prev) =>
                        prev.map((r) =>
                          r.id === line.id ? { ...r, unit_price: e.target.value } : r,
                        ),
                      )
                    }
                  />
                </div>
                <button
                  type="button"
                  className="btn btn-icon btn-ghost"
                  aria-label="Remove invoice line"
                  disabled={lines.length <= 1}
                  onClick={() => setLines((prev) => prev.filter((r) => r.id !== line.id))}
                >
                  <Trash2 size={13} />
                </button>
                <details style={{ gridColumn: "1 / -1" }} open={isAgFarm || undefined}>
                  <summary>Line accounts</summary>
                  <div className="form-grid">
                    <div className="field">
                      <label htmlFor={`inv-line-rev-${idx}`}>Line revenue account</label>
                      <input id={`inv-line-rev-${idx}`} className="input mono" placeholder="Use invoice account"
                        value={line.revenue_account}
                        onChange={(e) => setLines(prev => prev.map(r =>
                          r.id === line.id ? { ...r, revenue_account: e.target.value } : r,
                        ))} />
                    </div>
                    <div className="field">
                      <label htmlFor={`inv-line-ded-${idx}`}>Deduction expense account</label>
                      <input id={`inv-line-ded-${idx}`} className="input mono"
                        value={line.deduction_expense_account}
                        onChange={(e) => setLines(prev => prev.map(r =>
                          r.id === line.id ? { ...r, deduction_expense_account: e.target.value } : r,
                        ))} />
                    </div>
                  </div>
                </details>
              </div>
            ))}
          </div>
        </div>}

        {showStateTax && (
          <details open={Boolean(order) || undefined}>
            <summary>Calculate sales tax by location</summary>
            <div className="form-grid" data-testid="invoice-ship-to-tax-section">
              <div className="field">
                <label htmlFor="inv-ship-state">Ship-to state</label>
                <select
                  id="inv-ship-state"
                  className="select"
                  value={shipToState}
                  onChange={(e) => {
                    setShipToState(e.target.value);
                    setLocalPresetId("");
                  }}
                >
                  {order && <option value="">Choose a state</option>}
                  {US_STATES_TAX_TABLE.map((s) => (
                    <option key={s.code} value={s.code}>
                      {s.code} — {s.name} ({s.defaultRatePct.toFixed(2)}%)
                    </option>
                  ))}
                </select>
              </div>
              <div className="field">
                <label htmlFor="inv-ship-city">Ship-To City</label>
                <input
                  id="inv-ship-city"
                  className="input"
                  placeholder="e.g. Overland Park"
                  value={shipToCity}
                  onChange={(e) => setShipToCity(e.target.value)}
                />
              </div>
              <div className="field">
                <label htmlFor="inv-ship-zip">Ship-To ZIP</label>
                <input
                  id="inv-ship-zip"
                  className="input mono"
                  placeholder="e.g. 66210"
                  value={shipToPostal}
                  onChange={(e) => setShipToPostal(e.target.value)}
                />
              </div>
              {statePresets.length > 0 && (
                <div className="field">
                  <label htmlFor="inv-local-preset">Local Jurisdiction</label>
                  <select
                    id="inv-local-preset"
                    className="select"
                    value={localPresetId}
                    onChange={(e) => {
                      const id = e.target.value;
                      setLocalPresetId(id);
                      const found = statePresets.find((p) => p.id === id);
                      if (found) {
                        setShipToCity(found.city);
                        if (found.zipPrefix) setShipToPostal(found.zipPrefix);
                      }
                    }}
                  >
                    <option value="">Statewide Baseline</option>
                    {statePresets.map((p) => (
                      <option key={p.id} value={p.id}>
                        {p.city} ({p.combinedRatePct.toFixed(3)}%)
                      </option>
                    ))}
                  </select>
                </div>
              )}
            </div>
            <button type="button" className="btn" disabled={quotingTax || !getUsStateInfo(shipToState)}
              onClick={() => void handleQuoteDestinationTax()}>
              {quotingTax ? "Calculating…" : "Calculate sales tax"}
            </button>
          </details>
        )}

        <div className="form-grid">
          {!isAgFarm && (
            <div className="field">
              <label htmlFor="inv-tax-amt">Sales Tax Amount ({currency === "USD" ? "$" : currency})</label>
              <input id="inv-tax-amt" className="input mono num" value={taxAmount}
                onChange={(e) => setTaxAmount(e.target.value)} />
            </div>
          )}
          <div className="field">
            <label htmlFor="inv-tax-note">
              {isAgFarm ? "Settlement Note (Optional)" : "Tax Note / Exemption"}
            </label>
            <input
              id="inv-tax-note"
              className="input"
              placeholder={
                isAgFarm
                  ? "e.g. Direct farm commodity sale — exempt"
                  : "e.g. NE Form 13 Exempt / KS Turf 9.35%"
              }
              value={taxNote}
              onChange={(e) => setTaxNote(e.target.value)}
            />
          </div>
        </div>

        {order ? <details>
          <summary>Revenue account · {revenueAccount}</summary>
          {revenueField}
        </details> : (
          <details open={isAgFarm || undefined}>
            <summary>Invoice details</summary>
            <div className="form-grid">
              {customerReference}
              {revenueField}
              <div className="field">
                <label htmlFor="inv-enterprise">{isAgFarm ? "Enterprise" : "Class tag"}</label>
                <input id="inv-enterprise" className="input" value={enterpriseTag}
                  onChange={(e) => setEnterpriseTag(e.target.value)} />
              </div>
            </div>
          </details>
        )}

        {failed && billedCustomer && <div role="alert">Couldn’t check for customer deposits.</div>}
        {available.map(d => {
          const active = selected?.deposit_id === d.deposit_id;
          return (
            <div className="form-grid" key={d.deposit_id} style={{ alignItems: "center" }}>
              <div style={{ overflowWrap: "anywhere" }}>
                <strong>
                  {active && !depositError
                    ? `${money(d.remaining_amount)} deposit · ${money(parseDecimal(d.remaining_amount) - depositAppliedNum)} left after posting`
                    : `Deposit · ${money(d.remaining_amount)} available`}
                </strong>
                <div className="muted">{depositDetail(d)}</div>
              </div>
              {active ? (
                <div style={{ display: "flex", gap: 8, alignItems: "center" }}>
                  <div className="field" style={{ flex: 1 }}>
                    <label htmlFor="inv-deposit-apply">Amount applied</label>
                    <input id="inv-deposit-apply" className="input mono num" inputMode="decimal"
                      value={applied} aria-invalid={!!depositError}
                      onChange={e => setApplication({ id: d.deposit_id, amount: e.target.value })} />
                  </div>
                  <button type="button" className="btn" onClick={() => setApplication(null)}>Remove</button>
                </div>
              ) : (
                <button type="button" className="btn" style={{ justifySelf: "end" }} disabled={!limit(d)}
                  onClick={() => setApplication({ id: d.deposit_id, amount: limit(d).toFixed(decimals) })}>
                  {selected ? "Switch to" : "Apply"} {money(limit(d))}
                </button>
              )}
            </div>
          );
        })}
        {depositError && <div role="alert">
          {depositError} {!selected && <button type="button" className="btn" onClick={() => setApplication(null)}>Remove</button>}
        </div>}

        <div className="banner banner-info" style={{ justifyContent: "space-between" }}>
          <span>
            Subtotal <strong>{money(subtotal)}</strong> + Tax{" "}
            <strong>{money(taxAmount)}</strong>
            {depositAppliedNum > 0
              ? ` − Deposit ${money(depositAppliedNum)}`
              : ""}
          </span>
          <span className="money" style={{ fontWeight: 700 }}>
            Grand Total {money(grandTotal)} · Net Due {money(netBalanceDue)}
          </span>
        </div>
      </form>
    </DrawerModal>
  );
}

export interface CustomerDepositModalProps {
  open: boolean;
  onClose: () => void;
}

function newDepositId(): string {
  return `DEP-${todayIsoDate().replace(/-/g, "")}-${Date.now().toString().slice(-4)}`;
}

export function CustomerDepositModal({ open, onClose }: CustomerDepositModalProps) {
  const {
    activeTenant,
    activeTenantProfile,
    isLiveServerConnected,
    pushToast,
    reportApiError,
  } = useAppState();
  const queryClient = useQueryClient();
  const booksDefaults = getProfileConfig(activeTenantProfile).books;
  const [mode, setMode] = useState<"record" | "recognize">("record");
  const [depositId, setDepositId] = useState(newDepositId);
  const [date, setDate] = useState(todayIsoDate);
  const [customerId, setCustomerId] = useState("");
  const [customerName, setCustomerName] = useState("");
  const [amount, setAmount] = useState("1500.00");
  const accounts = usePostingAccounts(open && mode === "record");
  const [depositAccount, setDepositAccount] = useState("1100");
  const [invoiceId, setInvoiceId] = useState("");
  const [revenueAccount, setRevenueAccount] = useState(booksDefaults.revenueAccounts[0] ?? "");
  const [memo, setMemo] = useState("Customer progress retainer / seasonal prepay");
  const [submitting, setSubmitting] = useState(false);

  const { deposits } = useOpenDeposits(open && mode === "recognize");
  const chosenDeposit = deposits.find(d => d.deposit_id === depositId);
  const depositCustomer =
    mode === "record" ? customerName.trim() || "customer" : chosenDeposit?.customer_name ?? "customer";

  const switchMode = (next: "record" | "recognize") => {
    if (mode === next) return;
    setMode(next);
    setAmount("");
    setInvoiceId("");
    setDepositId(next === "record" ? newDepositId() : "");
  };

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    const amtNum = parseDecimal(amount);
    if (amtNum <= 0) {
      pushToast({ tone: "warn", title: "Deposit amount must be positive" });
      return;
    }

    if (mode === "recognize" && (!chosenDeposit || chosenDeposit.date > date || amtNum > parseDecimal(chosenDeposit.remaining_amount))) {
      pushToast({ tone: "warn", title: "Check the deposit date and the amount left." });
      return;
    }

    if (!isLiveServerConnected) {
      pushToast({ tone: "info", title: "Not saved", detail: "Bomcad isn't connected to your company." });
      onClose();
      return;
    }

    setSubmitting(true);
    try {
      if (mode === "record") {
        await bomcadApi.booksOp(activeTenant, "books.deposits.record", {
          deposit_id: depositId.trim(),
          date,
          customer_id: customerId.trim() || contactIdForName("customers", customerName),
          customer_name: customerName.trim(),
          amount: amtNum.toFixed(2),
          deposit_account: depositAccount,
          deferred_revenue_account: "2400",
          description: memo.trim() || `Customer deposit from ${depositCustomer}`,
        });
      } else {
        const recognitionId = `REC-${depositId.trim()}-${date.replace(/-/g, "")}-${Date.now().toString().slice(-4)}`;
        const recognizePayload = {
          recognition_id: recognitionId,
          deposit_id: depositId.trim(),
          date,
          amount: amtNum.toFixed(2),
          ...(invoiceId
            ? { apply_to_invoice_id: invoiceId }
            : { revenue_account: revenueAccount.trim() || booksDefaults.revenueAccounts[0] }),
          memo: memo.trim(),
        };
        await bomcadApi.booksOp(activeTenant, "books.deposits.recognize", recognizePayload);
      }
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["books-deposits", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["books-invoices", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["statements", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] }),
      ]);
      pushToast({
        tone: "ok",
        title:
          mode === "record"
            ? `Recorded a ${formatMoney(amtNum)} deposit from ${depositCustomer}`
            : invoiceId ? `Applied ${formatMoney(amtNum)} to ${invoiceId}`
            : `Recognized ${formatMoney(amtNum)} of the ${depositCustomer} deposit`,
        detail:
          mode === "record"
            ? "Held as a customer deposit until it's earned."
            : invoiceId ? `${formatMoney(parseDecimal(chosenDeposit?.remaining_amount) - amtNum)} left on the deposit.`
            : `Counted as income in ${revenueAccount}.`,
      });
      onClose();
    } catch (err) {
      reportApiError(mode === "record" ? "Record customer deposit" : "Recognize deposit", err);
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <DrawerModal
      open={open}
      onClose={onClose}
      title="Customer deposit"
      subtitle="Money a customer pays ahead, held until the work or order is delivered."
      width="md"
      testId="customer-deposit-drawer"
      footer={
        <>
          <button type="button" className="btn" onClick={onClose}>
            Cancel
          </button>
          <button
            type="submit"
            form="customer-deposit-form"
            className="btn btn-primary"
            disabled={submitting || (mode === "recognize" && !chosenDeposit)}
          >
            {submitting
              ? "Posting…"
              : mode === "record"
                ? "Record deposit"
                : invoiceId ? `Apply to ${invoiceId}` : "Count it as earned"}
          </button>
        </>
      }
    >
      <div className="subtabs" style={{ marginBottom: 12 }}>
        <button
          type="button"
          className={`subtab${mode === "record" ? " active" : ""}`}
          onClick={() => switchMode("record")}
        >
          Take a deposit
        </button>
        <button
          type="button"
          className={`subtab${mode === "recognize" ? " active" : ""}`}
          onClick={() => switchMode("recognize")}
        >
          Recognize / Apply Deposit (Dr 2400)
        </button>
      </div>
      <form
        id="customer-deposit-form"
        onSubmit={(e) => void handleSubmit(e)}
        style={{ display: "flex", flexDirection: "column", gap: 10 }}
      >
        {mode === "recognize" && (
          <div className="field">
            <label htmlFor="dep-id">Deposit to recognize</label>
            <SearchSelect
              id="dep-id"
              value={depositId}
              onChange={(next) => {
                setDepositId(next);
                setInvoiceId("");
                const picked = deposits.find(d => d.deposit_id === next);
                setAmount(picked?.remaining_amount ?? "");
              }}
              options={deposits.filter(d => d.date <= date).map(d => ({
                value: d.deposit_id,
                label: d.customer_name,
                detail: depositDetail(d),
                aside: `${formatMoney(d.remaining_amount)} left`,
              }))}
              placeholder="Search by customer, date or amount…"
              emptyText="No deposits are waiting to be recognized"
              required
              testId="deposit-recognize-choice"
            />
          </div>
        )}
        <div className="form-grid">
          <div className="field">
            <label htmlFor="dep-date">Date</label>
            <input
              id="dep-date"
              type="date"
              className="input mono"
              value={date}
              onChange={e => {
                setDate(e.target.value);
                setInvoiceId("");
                if (chosenDeposit && chosenDeposit.date > e.target.value) {
                  setDepositId("");
                  setAmount("");
                }
              }}
              required
            />
          </div>
          <div className="field">
            <label htmlFor="dep-amt">Amount ($)</label>
            <input
              id="dep-amt"
              className="input mono num"
              value={amount}
              onChange={(e) => setAmount(e.target.value)}
              required
            />
          </div>
          {mode === "record" ? (
            <div className="field">
              <label htmlFor="dep-bank">Deposit into</label>
              <PostingAccountSelect id="dep-bank" accounts={accounts} roles={depositRoles}
                value={depositAccount} onChange={(e) => setDepositAccount(e.target.value)} />
            </div>
          ) : !invoiceId && (
            <div className="field">
              <label htmlFor="dep-rev">Recognize To Revenue GL</label>
              <input
                id="dep-rev"
                className="input mono"
                value={revenueAccount}
                onChange={(e) => setRevenueAccount(e.target.value)}
              />
            </div>
          )}
        </div>

        {mode === "record" ? (
          <>
            <ContactPickerField
              kind="customers"
              label="Saved Customer (Optional)"
              selectedId={customerId}
              selectedName={customerName}
              testId="deposit-customer-picker"
              onSelect={(cust) => {
                setCustomerId(cust.id);
                setCustomerName(cust.name);
              }}
            />
            <div className="field">
              <label htmlFor="dep-cust-name">Customer Name</label>
              <input
                id="dep-cust-name"
                className="input"
                value={customerName}
                onChange={e => {
                  setCustomerId("");
                  setCustomerName(e.target.value);
                }}
                required
              />
            </div>
          </>
        ) : chosenDeposit && (
          <div className="field">
            <label htmlFor="dep-inv-id">Apply to invoice (optional)</label>
            <OpenInvoiceSelect
              id="dep-inv-id"
              customerId={chosenDeposit?.customer_id}
              date={date}
              value={invoiceId}
              onChange={(id, invoice) => {
                setInvoiceId(id);
                if (invoice && parseDecimal(invoice.balanceDue) < parseDecimal(amount)) setAmount(invoice.balanceDue);
              }}
              testId="deposit-apply-invoice"
            />
          </div>
        )}

        <div className="field">
          <label htmlFor="dep-memo">Memo</label>
          <input
            id="dep-memo"
            className="input"
            value={memo}
            onChange={(e) => setMemo(e.target.value)}
          />
        </div>
      </form>
    </DrawerModal>
  );
}

export interface CreditMemoRmaModalProps {
  open: boolean;
  onClose: () => void;
  onPosted?: (date: string, id: string) => void;
  defaultInvoice?: InvoiceModalInvoiceSummary | null;
  /** A return from Sales whose goods are back: the credit covers them and restocks nothing. */
  rma?: ReturnToCredit;
}

/** A return authorized in Sales, with its goods received. */
export interface ReturnToCredit {
  id: string;
  company: string;
  customerId: string;
  customer: string;
  reason: string;
  receivedTotal: string;
  goods: string;
}

type CreditAction = "account" | "apply" | "refund" | "exchange";

function creditFor(invoice?: InvoiceModalInvoiceSummary | null) {
  const balance = parseDecimal(invoice?.balanceDue);
  const total = parseDecimal(invoice?.total);
  return {
    amount: balance > 0 ? balance.toFixed(2) : "",
    tax: balance === total && balance > 0 ? parseDecimal(invoice?.taxAmount).toFixed(2) : "0.00",
  };
}

export function CreditMemoRmaModal(props: CreditMemoRmaModalProps) {
  return props.open ? <CreditForm {...props} /> : null;
}

function CreditForm({ defaultInvoice, rma, onClose, onPosted }: CreditMemoRmaModalProps) {
  const { activeTenant, isLiveServerConnected, pushToast } = useAppState();
  const queryClient = useQueryClient();
  const [creditId, setCreditId] = useState(creditNumber);
  const [date, setDate] = useState(() => [todayIsoDate(), defaultInvoice?.issueDate ?? ""].sort()[1]);
  const [invoice, setInvoice] = useState(defaultInvoice);
  const [action, setAction] = useState<CreditAction>(parseDecimal(invoice?.balanceDue) > 0 ? "apply" : "account");
  const [customerId, setCustomerId] = useState(rma?.customerId ?? invoice?.customerId ?? "");
  const [customerName, setCustomerName] = useState(rma?.customer ?? invoice?.customer ?? "");
  const [amount, setAmount] = useState(rma ? parseDecimal(rma.receivedTotal).toFixed(2) : creditFor(invoice).amount);
  const [tax, setTax] = useState(rma ? "0.00" : creditFor(invoice).tax);
  const [description, setDescription] = useState(rma ? `Return ${rma.id} · ${rma.reason}` : "");
  const [returned, setReturned] = useState(false);
  const [part, setPart] = useState("");
  const [qty, setQty] = useState("1");
  const [cost, setCost] = useState<string>();
  const [location, setLocation] = useState("");
  const [destination, setDestination] = useState("quarantine");
  const [serial, setSerial] = useState("");
  const [replacement, setReplacement] = useState("");
  const [replacementSerial, setReplacementSerial] = useState("");
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState("");
  const exchange = action === "exchange";
  const refund = action === "refund";
  const [refundAccount, setRefundAccount] = useState("");
  const refundAccounts = usePostingAccounts(refund)
    .filter(a => a.role === "bank" || a.role === "processor_clearing");
  const applying = action === "apply";
  const restock = !rma && (exchange || returned);
  const target = applying ? invoice : null;
  const total = exchange ? 0 : parseDecimal(amount);
  const included = exchange ? 0 : parseDecimal(tax);
  const stock = useReturnStock(restock);
  const { item, locations, shelf, knownCost, costSource, needShelf } = returnShelf(stock, part, location);
  const unitCost = cost ?? (knownCost > 0 ? String(knownCost) : "");
  const remaining = parseDecimal(target?.balanceDue) - total;
  const valid = creditId.trim() && customerName.trim() && date && (exchange || (total > 0 && included >= 0 && included <= total))
    && (!refund || refundAccounts.some(a => a.code === refundAccount))
    && (!applying || (target && remaining >= 0))
    && (!restock || (part.trim() && parseDecimal(qty) > 0 && !needShelf && parseDecimal(unitCost) > 0))
    && (!exchange || replacement.trim());
  const button = exchange ? "Record exchange" : refund ? "Record refund" : applying ? "Issue and apply credit" : "Issue credit";
  const useInvoice = (_id: string, summary?: InvoiceModalInvoiceSummary) => {
    setInvoice(summary);
    if (!summary || rma) return;
    setCustomerId(summary.customerId ?? "");
    setCustomerName(summary.customer);
    setAmount(creditFor(summary).amount);
    setTax(creditFor(summary).tax);
    setCost(undefined);
  };

  const submit = async (event: React.FormEvent) => {
    event.preventDefault();
    if (submitting || !valid) return;
    if (!isLiveServerConnected) {
      setError("Connect to your company to record a return or credit.");
      return;
    }
    setSubmitting(true);
    setError("");
    const id = creditId.trim();
    const destinationCode = exchange ? "quarantine" : destination;
    const settle = {
      ...(target && { apply_to_invoice_id: target.id }),
      ...(refund && { refund_from_account: refundAccount }),
    };
    try {
      if (rma) await bomcadApi.creditCrmRma(activeTenant, rma.id, {
        company: rma.company,
        credit_id: id,
        date,
        amount: (total - included).toFixed(2),
        tax_amount: included.toFixed(2),
        description: description.trim(),
        ...settle,
      });
      else await bomcadApi.booksOp(activeTenant, "books.invoices.credit", {
        credit_id: id,
        date,
        customer_id: customerId || contactIdForName("customers", customerName),
        customer_name: customerName.trim(),
        amount: (total - included).toFixed(2),
        tax_amount: included.toFixed(2),
        description: description.trim(),
        ...settle,
        ...(restock && {
          rma_restock: {
            part_id: part.trim(),
            quantity: qty,
            destination: destinationCode,
            ...(serial.trim() && { serial_no: serial.trim() }),
            ...(unitCost && { unit_cost: unitCost }),
          },
          ...(shelf && { return_location: { plant: shelf.plant, storage_location: shelf.storage_location } }),
        }),
        ...(exchange && {
          is_warranty_exchange: true,
          replacement_part_id: replacement.trim(),
          replacement_quantity: qty,
          ...(replacementSerial.trim() && { replacement_serial_no: replacementSerial.trim() }),
        }),
      });
      await Promise.all([
        "books-invoices", "statements", "overview",
        ...(restock ? ["ledger-stock", "ledger-movements", "ledger-reconcile", "ops-multi-plant-stock"] : []),
        ...(rma ? ["crm-rmas", "sales-customer-360"] : []),
      ].map(key => queryClient.invalidateQueries({ queryKey: [key, activeTenant] })));
      const title = exchange ? `Exchanged ${part} for ${replacement}`
        : target ? `Applied ${formatMoney(total)} to ${target.id}`
        : refund ? `Recorded a ${formatMoney(total)} refund`
        : `${customerName} has ${formatMoney(total)} in credit`;
      pushToast({ tone: "ok", title, detail: rma ? `${id} · ${rma.goods}` : restock
        ? `${qty} × ${part} ${destinationCode === "fg" ? "returned to stock" : "held for inspection"}.`
        : id });
      onPosted?.(date, id);
      onClose();
    } catch (err) {
      setError(formatApiError(err).message);
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <DrawerModal open onClose={() => { if (!submitting) onClose(); }}
      title={rma ? `Credit return ${rma.id}` : exchange ? "Warranty exchange" : "Credit memo or return"}
      width="md" testId="credit-memo-rma-drawer"
      footer={<>
        <button type="button" className="btn" disabled={submitting} onClick={onClose}>Cancel</button>
        <button type="submit" form="credit-memo-form" className="btn btn-primary" disabled={submitting || !valid}>
          <RotateCcw size={13} />
          {submitting ? "Recording…" : button + (total > 0 ? " · " + formatMoney(total) : "")}
        </button>
      </>}>
      <form id="credit-memo-form" onSubmit={e => void submit(e)} onChange={() => setError("")}
        style={{ display: "flex", flexDirection: "column", gap: 12 }}>
        <div className="form-grid">
          <div className="field">
            <label htmlFor="cm-id">{exchange ? "Exchange number" : "Credit memo number"}</label>
            <input id="cm-id" className="input mono" value={creditId} onChange={e => setCreditId(e.target.value)} required />
          </div>
          <div className="field">
            <label htmlFor="cm-date">Date</label>
            <input id="cm-date" type="date" className="input mono" min={target?.issueDate}
              value={date} onChange={e => setDate(e.target.value)} required />
          </div>
        </div>
        <div className="field">
          <label htmlFor="cm-action">How should this be recorded?</label>
          <select id="cm-action" className="select" value={action}
            onChange={e => setAction(e.target.value as CreditAction)}>
            <option value="account">Leave a credit on the customer’s account</option>
            <option value="apply">Issue a new credit against an invoice</option>
            <option value="refund">Record a refund</option>
            {!rma && <option value="exchange">Exchange under warranty at no charge</option>}
          </select>
        </div>
        {refund && <div className="field">
          <label htmlFor="cm-refund-account">Refund from</label>
          <PostingAccountSelect id="cm-refund-account" accounts={refundAccounts} value={refundAccount}
            onChange={e => setRefundAccount(e.target.value)} />
        </div>}
        {applying ? <>
          <div className="field">
            <label htmlFor="cm-apply-inv">Invoice</label>
            <OpenInvoiceSelect id="cm-apply-inv" value={invoice?.id ?? ""} date={date}
              customerId={rma?.customerId} onChange={useInvoice} testId="credit-apply-invoice" />
          </div>
          {target && <div>{target.customer} · {formatMoney(target.balanceDue)} due on {target.id}</div>}
        </> : rma ? <div>{rma.customer}</div> : <div className="form-grid">
          <ContactPickerField kind="customers" label="Saved customer" selectedId={customerId}
            selectedName={customerName} testId="credit-customer-picker"
            onSelect={cust => { setCustomerId(cust.id); setCustomerName(cust.name); setInvoice(null); }} />
          <div className="field">
            <label htmlFor="cm-cust-name">Customer name</label>
            <input id="cm-cust-name" className="input" value={customerName} required
              onChange={e => { setCustomerName(e.target.value); setCustomerId(""); setInvoice(null); }} />
          </div>
        </div>}
        {!exchange && <div className="form-grid">
          <div className="field">
            <label htmlFor="cm-amt">{refund ? "Refund amount" : "Credit amount"}</label>
            <input id="cm-amt" className="input mono num" type="number" min="0.01" step="0.01" required
              value={amount} onChange={e => setAmount(e.target.value)} />
          </div>
          <div className="field">
            <label htmlFor="cm-tax">Tax included</label>
            <input id="cm-tax" className="input mono num" type="number" min="0" step="0.01" max={total}
              value={tax} onChange={e => setTax(e.target.value)} />
          </div>
        </div>}
        {target && <div role="status">{remaining < 0 ? "The credit exceeds the invoice balance." :
          "Balance after credit · " + formatMoney(remaining)}</div>}
        {included > total && <div role="alert">Tax can’t exceed the total amount.</div>}
        <div className="field">
          <label htmlFor="cm-desc">Reason or receipt number</label>
          <input id="cm-desc" className="input" value={description} onChange={e => setDescription(e.target.value)} />
        </div>
        {rma ? <div className="cell-muted">Returned · {rma.goods}</div>
          : !exchange && <label style={{ display: "flex", alignItems: "center", gap: 8 }}>
          <input type="checkbox" checked={returned} onChange={e => setReturned(e.target.checked)} />
          Return an item to inventory
        </label>}
        {restock && <>
          <datalist id="return-items">
            {stock.items.map(item => <option key={item.id} value={item.id}>{item.data.name}</option>)}
          </datalist>
          <div className="form-grid">
            <div className="field">
              <label htmlFor="cm-rma-part">Returned item</label>
              <input id="cm-rma-part" list="return-items" className="input" required value={part}
                onChange={e => { setPart(e.target.value); setLocation(""); setCost(undefined); }} />
              {item && <small>{item.data.name}</small>}
            </div>
            <div className="field">
              <label htmlFor="cm-rma-qty">Quantity</label>
              <input id="cm-rma-qty" className="input mono num" type="number" min="0.000001" step="any" required
                value={qty} onChange={e => setQty(e.target.value)} />
            </div>
            {locations.length > 1 && <div className="field">
              <label htmlFor="cm-location">Stock location</label>
              <select id="cm-location" className="select" value={location} required
                onChange={e => { setLocation(e.target.value); setCost(undefined); }}>
                <option value="">Choose location</option>
                {locations.map(loc => <option key={loc}>{loc}</option>)}
              </select>
            </div>}
            <div className="field">
              <label htmlFor="cm-rma-cost">Cost per item</label>
              <input id="cm-rma-cost" className="input mono num" type="number" min="0.000001" step="0.000001"
                required value={unitCost} onChange={e => setCost(e.target.value)} />
              <small>{cost == null && costSource ? costSource : "What the item cost you"}</small>
            </div>
            <div className="field">
              <label htmlFor="cm-rma-dest">Where does it go?</label>
              <select id="cm-rma-dest" className="select" disabled={exchange} value={exchange ? "quarantine" : destination}
                onChange={e => setDestination(e.target.value)}>
                <option value="quarantine">Hold for inspection</option>
                <option value="fg">Back on the shelf</option>
              </select>
            </div>
            <div className="field">
              <label htmlFor="cm-rma-serial">Returned serial number (optional)</label>
              <input id="cm-rma-serial" className="input mono" value={serial} onChange={e => setSerial(e.target.value)} />
            </div>
            {exchange && <>
              <div className="field">
                <label htmlFor="cm-replacement">Replacement item</label>
                <input id="cm-replacement" list="return-items" className="input" required
                  value={replacement} onChange={e => setReplacement(e.target.value)} />
              </div>
              <div className="field">
                <label htmlFor="cm-repl-serial">Replacement serial number (optional)</label>
                <input id="cm-repl-serial" className="input mono" value={replacementSerial} onChange={e => setReplacementSerial(e.target.value)} />
              </div>
            </>}
          </div>
        </>}
        {error && <div role="alert" style={{ color: "var(--err)" }}>{error}</div>}
      </form>
    </DrawerModal>
  );
}
