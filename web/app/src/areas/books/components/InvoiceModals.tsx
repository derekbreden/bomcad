import { PostingAccountSelect, usePostingAccounts, depositRoles } from "./PostingAccountSelect";
import { creditNumber, moneyString } from "../receiptAmounts";
import React, { useEffect, useMemo, useRef, useState } from "react";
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
import { WorkspaceServiceSale } from "../../operations/WorkspaceServiceSale";
import { newGuestSale, type GuestSalesRecord } from "../../operations/guest/guestSalesRecord";
import { ContactPickerField, contactIdForName, useMasterContacts } from "./ContactsBookPanel";
import { SearchSelect, pickDefaultAccount, type SearchSelectOption } from "./SearchSelect";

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
            shipmentId: typeof inv.shipment_id === "string" ? inv.shipment_id : undefined,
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
  shipmentId?: string;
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

export interface InvoicePrefillFromEstimate extends InvoicePrefill {
  estimateId: string;
  order?: undefined;
}

export interface DeliveryInvoice extends InvoicePrefill {
  estimateId?: undefined;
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
  prefill?: InvoicePrefillFromEstimate | DeliveryInvoice | null;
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
    activeTenantProfile,
    isLiveServerConnected,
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
  const [estimateId, setEstimateId] = useState("");
  const [revenueAccount, setRevenueAccount] = useState(booksDefaults.revenueAccounts[0] ?? "");
  const [revenueAccountTouched, setRevenueAccountTouched] = useState(false);
  const [enterpriseTag, setEnterpriseTag] = useState("");
  const [shipToState, setShipToState] = useState("NE");
  const [shipToCity, setShipToCity] = useState("");
  const [shipToPostal, setShipToPostal] = useState("");
  const [localPresetId, setLocalPresetId] = useState("");
  const [taxAmount, setTaxAmount] = useState("0.00");
  const [taxNote, setTaxNote] = useState("");
  const [depositCreditApplied, setDepositCreditApplied] = useState("0.00");
  const [lines, setLines] = useState<DraftInvoiceLine[]>([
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
  ]);
  const [quotingTax, setQuotingTax] = useState(false);
  const [submitting, setSubmitting] = useState(false);

  useEffect(() => {
    if (!open) return;
    const nowIso = todayIsoDate();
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
      setEstimateId(prefill.estimateId ?? "");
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
    } else {
      setEstimateId("");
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
  const depositAppliedNum = Math.max(0, parseDecimal(depositCreditApplied));
  const netBalanceDue = Math.max(0, grandTotal - depositAppliedNum);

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
      customer_id: customerId.trim() || contactIdForName("customers", customerName),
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
      ...(estimateId.trim() ? { estimate_id: estimateId.trim() } : {}),
      ...(depositAppliedNum > 0
        ? {
            deposit_credit_applied: depositAppliedNum.toFixed(decimals),
            deferred_revenue_account: "2400",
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
          queryClient.invalidateQueries({ queryKey: ["books-estimates", activeTenant] }),
          queryClient.invalidateQueries({ queryKey: ["books-deposits", activeTenant] }),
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
      source: estimateId.trim()
        ? `Estimate ${estimateId.trim()}`
        : isAgFarm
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
            disabled={submitting}
            data-testid="submit-create-invoice-btn"
          >
            {submitting ? "Posting Invoice…" : `Post Invoice (${money(grandTotal)})`}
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
                    is_service: booksDefaults.invoiceLineIsService,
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
            <label htmlFor="inv-deposit-apply">Apply deposit credit</label>
            <input
              id="inv-deposit-apply"
              className="input mono num"
              value={depositCreditApplied}
              onChange={(e) => setDepositCreditApplied(e.target.value)}
            />
          </div>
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

export interface CreateEstimateModalProps {
  open: boolean;
  onClose: () => void;
  currency?: string;
  company?: string;
  seller?: string;
  onSaved?: (record: GuestSalesRecord) => void;
}

type EstimateLine = Pick<DraftInvoiceLine, "id" | "description" | "quantity" | "unit_price">;

function hasUnitPrice(text: string) {
  const amount = text.replace(/[$,\s]/g, "");
  return amount !== "" && Number.isFinite(Number(amount));
}

function estimateDecimal(text: string) {
  const [coefficient, exponent = "0"] = text.split("e");
  const [whole, fraction = ""] = coefficient.split(".");
  return { value: BigInt(whole + fraction), places: fraction.length - Number(exponent) };
}

function estimateMinorUnits(quantity: string, price: string, digits: number) {
  const units = estimateDecimal(quantity);
  const rate = estimateDecimal(price);
  const product = units.value * rate.value;
  const places = units.places + rate.places - digits;
  if (places <= 0) return product * 10n ** BigInt(-places);

  // Books rounds each line to the nearest minor unit, with ties to even.
  const divisor = 10n ** BigInt(places);
  const amount = product / divisor;
  const remainder = product % divisor;
  const twiceRemainder = 2n * (remainder < 0n ? -remainder : remainder);
  if (twiceRemainder > divisor || (twiceRemainder === divisor && amount % 2n !== 0n)) {
    return amount + (product < 0n ? -1n : 1n);
  }
  return amount;
}

export function CreateEstimateModal({ open, onClose, currency = "USD", company, seller, onSaved }: CreateEstimateModalProps) {
  const { activeTenant, activeTenantObj, liveAuthenticated } = useAppState();
  const [draftKey, setDraftKey] = useState(0);
  const [quantityQuote, setQuantityQuote] = useState(false);
  const service = currency === "USD" && liveAuthenticated;
  const companyCode = company ?? activeTenantObj?.companies?.[0] ?? "US01";
  const businessName = seller ?? activeTenantObj?.legal_name ?? "";
  const closeOptions = () => { if (quantityQuote) setQuantityQuote(false); else onClose(); };
  return <>
    {service && <NewServiceEstimate key={activeTenant + ":" + companyCode + ":" + draftKey} open={open && !quantityQuote} tenant={activeTenant}
      company={companyCode} seller={businessName} onClose={onClose} onQuantityQuote={() => setQuantityQuote(true)}
      onSaved={record => {
        setDraftKey(key => key + 1);
        onSaved?.(record);
      }}/>}
    {(!service || quantityQuote) && <EstimateDraft key={draftKey} open={open} onClose={closeOptions} currency={currency}
      company={company} optionsOnly={service}
      onSaved={() => {
        setDraftKey(key => key + 1);
        setQuantityQuote(false);
        onClose();
      }} />}
  </>;
}

function NewServiceEstimate({ seller, ...props }: Pick<
  React.ComponentProps<typeof WorkspaceServiceSale>,
  "open" | "tenant" | "company" | "onSaved" | "onClose" | "onQuantityQuote"
> & { seller: string }) {
  const [record] = useState(() => {
    const blank = newGuestSale("estimate");
    return { ...blank, draft: { ...blank.draft, seller } };
  });
  return <WorkspaceServiceSale {...props} record={record}/>;
}

function EstimateDraft({ open, onClose, onSaved, currency, company, optionsOnly }: {
  open: boolean;
  onClose: () => void;
  onSaved: () => void;
  currency: string;
  company?: string;
  optionsOnly: boolean;
}) {
  const { activeTenant, isLiveServerConnected, pushToast, reportApiError } = useAppState();
  const queryClient = useQueryClient();
  const today = useMemo(() => todayIsoDate(), []);
  const [defaultId] = useState(() => {
    const suffix = Array.from(crypto.getRandomValues(new Uint32Array(2)),
      (value) => value.toString(16).toUpperCase().padStart(8, "0")).join("");
    return `EST-${today.replace(/-/g, "")}-${suffix}`;
  });
  const [estimateId, setEstimateId] = useState(defaultId);
  const [date, setDate] = useState(today);
  const [validUntil, setValidUntil] = useState(() => addDaysIso(today, 30));
  const [customerId, setCustomerId] = useState("");
  const [customerName, setCustomerName] = useState("");
  const [mode, setMode] = useState<"standard" | "qty_breaks">(optionsOnly ? "qty_breaks" : "standard");
  const [lines, setLines] = useState<EstimateLine[]>([
    { id: "1", description: "", quantity: "1", unit_price: "" },
  ]);
  const [estimatedTax, setEstimatedTax] = useState("0.00");
  const [submitting, setSubmitting] = useState(false);
  const submitLocked = useRef(false);
  const nextLineId = useRef(2);
  const hasMultipleLines = lines.length > 1;
  const unpricedLine = lines.find((line) => !hasUnitPrice(line.unit_price));
  const digits = currencyMinorUnits(currency);
  const currencyLabel = currency === "USD" ? "$" : currency;
  const pricedLines = lines.filter((line) => hasUnitPrice(line.unit_price)).map((line) => ({
    part_id: "",
    description: line.description.trim() || "Quoted Scope",
    quantity: parseDecimal(line.quantity).toString(),
    unit_price: parseDecimal(line.unit_price).toFixed(digits),
    is_service: true,
  }));
  const tax = mode === "standard" ? estimateMinorUnits("1", parseDecimal(estimatedTax).toString(), digits) : 0n;
  const subtotal = pricedLines.reduce((sum, line) => sum + estimateMinorUnits(line.quantity, line.unit_price, digits), 0n);
  const totalLabel = mode === "qty_breaks" ? "Option total"
    : unpricedLine && pricedLines.length > 0 ? "Priced lines subtotal" : "Estimate total";
  const displayedTotal = unpricedLine ? subtotal : subtotal + tax;
  const closeDraft = () => {
    if (!submitLocked.current) onClose();
  };

  const addLine = () => {
    const id = String(nextLineId.current++);
    setLines((current) => [...current, { id, description: "", quantity: "1", unit_price: "" }]);
  };
  const updateLine = (id: string, field: Exclude<keyof EstimateLine, "id">, value: string) => {
    setLines((current) => current.map((line) => line.id === id ? { ...line, [field]: value } : line));
  };

  const handleSubmit = async (e: React.FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    if (submitLocked.current) return;
    if (unpricedLine) {
      const input = e.currentTarget.querySelector<HTMLInputElement>(`#est-price-${unpricedLine.id}`);
      input?.setCustomValidity("Enter a unit price.");
      input?.reportValidity();
      return;
    }

    const payload = {
      ...(company && { company }),
      estimate_id: estimateId.trim() || defaultId,
      date,
      valid_until: validUntil || undefined,
      customer_id: customerId.trim() || contactIdForName("customers", customerName),
      customer_name: customerName.trim() || "Customer",
      mode,
      lines: pricedLines,
      estimated_tax: moneyString(tax, digits),
    };

    if (isLiveServerConnected) {
      submitLocked.current = true;
      setSubmitting(true);
      try {
        await bomcadApi.booksOp(activeTenant, "books.estimates.create", payload);
        await queryClient.invalidateQueries({ queryKey: ["books-estimates", activeTenant] });
        pushToast({
          tone: "ok",
          title: `Saved Estimate ${payload.estimate_id}`,
          detail: "Non-posting estimate ready to convert into a customer invoice.",
        });
        onSaved();
      } catch (err) {
        reportApiError(`Create estimate ${payload.estimate_id}`, err);
      } finally {
        submitLocked.current = false;
        setSubmitting(false);
      }
      return;
    }

    pushToast({ tone: "info", title: "Not saved", detail: "Bomcad isn't connected to your company." });
  };

  return (
    <DrawerModal
      open={open}
      onClose={closeDraft}
      title={optionsOnly ? "Quote quantity options" : "New estimate"}
      subtitle="Nothing posts until the customer accepts and it becomes an invoice."
      width="md"
      testId="create-estimate-drawer"
      footer={
        <>
          <div role="status" style={{ marginRight: "auto" }}>
            <span className="cell-muted">{totalLabel}</span>{" "}
            <strong className="money">{pricedLines.length > 0 ? formatMoney(moneyString(displayedTotal, digits), currency) : "—"}</strong>
          </div>
          <button type="button" className="btn" onClick={closeDraft} disabled={submitting}>
            Cancel
          </button>
          <button
            type="submit"
            form="create-estimate-form"
            className="btn btn-primary"
            disabled={submitting}
          >
            {submitting ? "Saving…" : "Save Estimate"}
          </button>
        </>
      }
    >
      <form
        id="create-estimate-form"
        onSubmit={(e) => void handleSubmit(e)}
        style={{ display: "flex", flexDirection: "column", gap: 10 }}
      >
        <div className="form-grid">
          <div className="field">
            <label htmlFor="est-id">Estimate #</label>
            <input
              id="est-id"
              className="input mono"
              value={estimateId}
              onChange={(e) => setEstimateId(e.target.value)}
              required
            />
          </div>
          {!optionsOnly && <div className="field">
            <label htmlFor="est-mode">Pricing Mode</label>
            <select
              id="est-mode"
              className="select"
              value={mode}
              onChange={(e) =>
                setMode(e.target.value === "qty_breaks" && !hasMultipleLines ? "qty_breaks" : "standard")
              }
            >
              <option value="standard">Standard Line Items</option>
              <option value="qty_breaks" disabled={hasMultipleLines}>Mutually Exclusive Qty Breaks</option>
            </select>
            {hasMultipleLines && <small className="cell-muted">Remove extra lines to use quantity breaks.</small>}
          </div>}
          <div className="field">
            <label htmlFor="est-date">Date</label>
            <input
              id="est-date"
              type="date"
              className="input mono"
              value={date}
              onChange={(e) => setDate(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="est-valid">Valid Until</label>
            <input
              id="est-valid"
              type="date"
              className="input mono"
              value={validUntil}
              onChange={(e) => setValidUntil(e.target.value)}
            />
          </div>
        </div>
        <ContactPickerField
          kind="customers"
          label="Saved Customer (Optional)"
          selectedId={customerId}
          selectedName={customerName}
          testId="estimate-customer-picker"
          onSelect={(cust) => {
            setCustomerId(cust.id);
            setCustomerName(cust.name);
          }}
        />
        <div className="field">
          <label htmlFor="est-cust-name">Customer Name</label>
          <input
            id="est-cust-name"
            className="input"
            value={customerName}
            onChange={(e) => setCustomerName(e.target.value)}
            required
          />
        </div>
        <div className="card" style={{ margin: 0 }}>
          <div className="card-header">
            <span className="card-title">Estimate line items</span>
            {mode === "standard" && <button type="button" className="btn" onClick={addLine}>
              <Plus size={12} /> Add line
            </button>}
          </div>
          <div className="card-body" style={{ display: "grid", gap: 10 }}>
            {lines.map((line, index) => (
              <div key={line.id} role="group" aria-label={`Estimate line ${index + 1}`}
                style={{ display: "flex", flexWrap: "wrap", gap: 6, alignItems: "end" }}>
                <div className="field" style={{ flex: "2 1 190px" }}>
                  <label htmlFor={`est-desc-${line.id}`}>Description</label>
                  <input id={`est-desc-${line.id}`} className="input" required
                    value={line.description} onChange={(e) => updateLine(line.id, "description", e.target.value)} />
                </div>
                <div className="field" style={{ flex: "1 1 70px" }}>
                  <label htmlFor={`est-qty-${line.id}`}>Quantity</label>
                  <input id={`est-qty-${line.id}`} className="input mono num" inputMode="decimal"
                    value={line.quantity} onChange={(e) => updateLine(line.id, "quantity", e.target.value)} />
                </div>
                <div className="field" style={{ flex: "1 1 105px" }}>
                  <label htmlFor={`est-price-${line.id}`}>Unit Price ({currencyLabel})</label>
                  <input id={`est-price-${line.id}`} className="input mono num" inputMode="decimal" required
                    value={line.unit_price} onChange={(e) => {
                      const input = e.currentTarget;
                      input.setCustomValidity("");
                      updateLine(line.id, "unit_price", input.value);
                    }} />
                </div>
                {hasMultipleLines && <button type="button" className="btn btn-icon btn-ghost"
                  aria-label={`Remove estimate line ${index + 1}`} onClick={() => setLines((current) => current.filter((row) => row.id !== line.id))}>
                  <Trash2 size={13} />
                </button>}
              </div>
            ))}
          </div>
        </div>
        {mode === "standard" && <div className="field">
          <label htmlFor="est-tax">Estimated Tax ({currencyLabel})</label>
          <input id="est-tax" className="input mono num" inputMode="decimal"
            value={estimatedTax} onChange={(e) => setEstimatedTax(e.target.value)} />
        </div>}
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
    liveAuthenticated,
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

  const depositsQuery = useQuery({
    queryKey: ["books-deposits", activeTenant],
    queryFn: () => bomcadApi.booksOp<unknown>(activeTenant, "books.deposits.list", {}),
    enabled: liveAuthenticated && open && mode === "recognize",
    retry: false,
  });
  const openDeposits = useMemo(() => {
    const raw: unknown = depositsQuery.data;
    const list = Array.isArray(raw)
      ? raw
      : raw && typeof raw === "object" && Array.isArray((raw as { deposits?: unknown }).deposits)
        ? (raw as { deposits: unknown[] }).deposits
        : [];
    return (list as Array<Record<string, unknown>>)
      .filter((d) => parseDecimal(String(d.remaining_amount ?? "0")) > 0.004)
      .map((d) => ({
        id: String(d.deposit_id ?? ""),
        customerName: String(d.customer_name ?? "Customer"),
        remaining: String(d.remaining_amount ?? "0"),
        option: {
          value: String(d.deposit_id ?? ""),
          label: String(d.customer_name ?? "Customer"),
          detail: `Deposit of ${formatShortDate(String(d.date ?? ""), true)}`,
          aside: `${formatMoney(String(d.remaining_amount ?? "0"))} left`,
        } satisfies SearchSelectOption,
      }));
  }, [depositsQuery.data]);
  const chosenDeposit = openDeposits.find((d) => d.id === depositId);
  const depositCustomer =
    mode === "record" ? customerName.trim() || "customer" : chosenDeposit?.customerName ?? "customer";

  const switchMode = (next: "record" | "recognize") => {
    setMode(next);
    setDepositId(next === "record" ? newDepositId() : "");
  };

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    const amtNum = parseDecimal(amount);
    if (amtNum <= 0) {
      pushToast({ tone: "warn", title: "Deposit amount must be positive" });
      return;
    }

    if (mode === "recognize" && !depositId.trim()) {
      pushToast({ tone: "warn", title: "Choose the deposit to recognize" });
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
          ...(invoiceId.trim() ? { apply_to_invoice_id: invoiceId.trim() } : {}),
          revenue_account: revenueAccount.trim() || booksDefaults.revenueAccounts[0],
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
            : `Recognized ${formatMoney(amtNum)} of the ${depositCustomer} deposit`,
        detail:
          mode === "record"
            ? "Held as a customer deposit until it's earned."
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
            disabled={submitting}
          >
            {submitting
              ? "Posting…"
              : mode === "record"
                ? "Record deposit"
                : "Count it as earned"}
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
                const picked = openDeposits.find((d) => d.id === next);
                if (picked) setAmount(parseDecimal(picked.remaining).toFixed(2));
              }}
              options={openDeposits.map((d) => d.option)}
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
              onChange={(e) => setDate(e.target.value)}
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
          ) : (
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
                onChange={(e) => setCustomerName(e.target.value)}
                required
              />
            </div>
          </>
        ) : (
          <div className="field">
            <label htmlFor="dep-inv-id">Apply to invoice (optional)</label>
            <OpenInvoiceSelect
              id="dep-inv-id"
              value={invoiceId}
              onChange={setInvoiceId}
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
}

type CreditAction = "account" | "apply" | "refund" | "exchange";

interface ReturnShelf {
  part_id: string;
  plant: string;
  storage_location: string;
  bucket: string | { kind: string };
  unit_cost: string;
}

function shelfLabel(shelf: ReturnShelf) {
  return [shelf.plant, shelf.storage_location].join(" · ");
}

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

function CreditForm({ defaultInvoice, onClose, onPosted }: CreditMemoRmaModalProps) {
  const { activeTenant, activeTenantObj, liveAuthenticated, isLiveServerConnected, pushToast } = useAppState();
  const queryClient = useQueryClient();
  const [creditId, setCreditId] = useState(creditNumber);
  const [date, setDate] = useState(() => [todayIsoDate(), defaultInvoice?.issueDate ?? ""].sort()[1]);
  const [invoice, setInvoice] = useState(defaultInvoice);
  const [action, setAction] = useState<CreditAction>(parseDecimal(invoice?.balanceDue) > 0 ? "apply" : "account");
  const [customerId, setCustomerId] = useState(invoice?.customerId ?? "");
  const [customerName, setCustomerName] = useState(invoice?.customer ?? "");
  const [amount, setAmount] = useState(creditFor(invoice).amount);
  const [tax, setTax] = useState(creditFor(invoice).tax);
  const [description, setDescription] = useState("");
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
  const restock = exchange || returned;
  const target = applying ? invoice : null;
  const total = exchange ? 0 : parseDecimal(amount);
  const included = exchange ? 0 : parseDecimal(tax);
  const stock = useQuery({
    queryKey: ["ledger-stock", activeTenant],
    queryFn: () => bomcadApi.getStockLedger(activeTenant, { company: activeTenantObj?.companies?.[0] }),
    enabled: liveAuthenticated && restock,
    retry: false,
  });
  const catalog = useQuery({
    queryKey: ["master", activeTenant, "items"],
    queryFn: () => bomcadApi.listMaster<ItemRecord>(activeTenant, "items", { include_archived: false }),
    enabled: liveAuthenticated && restock,
    retry: false,
  });
  const items = catalog.data?.items ?? [];
  const positions = Array.isArray(stock.data?.positions) ? stock.data.positions as ReturnShelf[] : [];
  const shelves = positions.filter(p => p.part_id === part.trim()
    && (typeof p.bucket === "string" ? p.bucket : p.bucket.kind).toLowerCase() === "unrestricted");
  const locations = [...new Set(shelves.map(shelfLabel))];
  const shelf = locations.length === 1 ? shelves[0] : shelves.find(p => shelfLabel(p) === location);
  const stockCost = new Set(shelves.filter(p => shelf && shelfLabel(p) === shelfLabel(shelf))
    .map(p => parseDecimal(p.unit_cost)).filter(n => n > 0));
  const item = items.find(i => i.id === part.trim());
  const knownCost = stockCost.size === 1 ? [...stockCost][0] : parseDecimal(item?.data.standard_unit_cost_6dp);
  const shipment = target?.shipmentId;
  const unitCost = cost ?? (!shipment && knownCost > 0 ? String(knownCost) : "");
  const remaining = parseDecimal(target?.balanceDue) - total;
  const needShelf = locations.length > 1 && !shelf;
  const valid = creditId.trim() && customerName.trim() && date && (exchange || (total > 0 && included >= 0 && included <= total))
    && (!refund || refundAccounts.some(a => a.code === refundAccount))
    && (!applying || (target && remaining >= 0))
    && (!restock || (part.trim() && parseDecimal(qty) > 0 && !needShelf && (parseDecimal(unitCost) > 0 || (!unitCost && shipment))))
    && (!exchange || replacement.trim());
  const button = exchange ? "Record exchange" : refund ? "Record refund" : applying ? "Issue and apply credit" : "Issue credit";
  const useInvoice = (_id: string, summary?: InvoiceModalInvoiceSummary) => {
    setInvoice(summary);
    if (!summary) return;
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
    try {
      await bomcadApi.booksOp(activeTenant, "books.invoices.credit", {
        credit_id: id,
        date,
        customer_id: customerId || contactIdForName("customers", customerName),
        customer_name: customerName.trim(),
        amount: (total - included).toFixed(2),
        tax_amount: included.toFixed(2),
        description: description.trim(),
        ...(target && { apply_to_invoice_id: target.id }),
        ...(refund && { refund_from_account: refundAccount }),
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
      ].map(key => queryClient.invalidateQueries({ queryKey: [key, activeTenant] })));
      const title = exchange ? `Exchanged ${part} for ${replacement}`
        : target ? `Applied ${formatMoney(total)} to ${target.id}`
        : refund ? `Recorded a ${formatMoney(total)} refund`
        : `${customerName} has ${formatMoney(total)} in credit`;
      pushToast({ tone: "ok", title, detail: restock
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
      title={exchange ? "Warranty exchange" : "Credit memo or return"} width="md" testId="credit-memo-rma-drawer"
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
            <option value="exchange">Exchange under warranty at no charge</option>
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
              onChange={useInvoice} testId="credit-apply-invoice" />
          </div>
          {target && <div>{target.customer} · {formatMoney(target.balanceDue)} due on {target.id}</div>}
        </> : <div className="form-grid">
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
        {!exchange && <label style={{ display: "flex", alignItems: "center", gap: 8 }}>
          <input type="checkbox" checked={returned} onChange={e => setReturned(e.target.checked)} />
          Return an item to inventory
        </label>}
        {restock && <>
          <datalist id="return-items">
            {items.map(item => <option key={item.id} value={item.id}>{item.data.name}</option>)}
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
                required={!shipment} value={unitCost} onChange={e => setCost(e.target.value)} />
              <small>{shipment && !unitCost ? "From shipment " + shipment
                : cost == null && knownCost > 0 ? stockCost.size === 1 ? "Stock cost · " + shelfLabel(shelf!) : "Catalog cost"
                  : "What the item cost you"}</small>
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
