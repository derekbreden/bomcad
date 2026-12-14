import React, { useEffect, useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  CreditCard,
  ExternalLink,
  Link2,
  Plus,
  RotateCcw,
  Sprout,
  Trash2,
} from "lucide-react";
import { DrawerModal } from "../../../components/DrawerModal";
import { bomcadApi } from "../../../api/client";
import { formatMoney, parseDecimal, todayIsoDate } from "../../../lib/format";
import {
  LOCAL_JURISDICTION_PRESETS,
  US_STATES_TAX_TABLE,
  getUsStateInfo,
} from "../../../lib/states";
import { useAppState } from "../../../state/AppStateContext";
import { ContactPickerField } from "./ContactsBookPanel";

export interface InvoiceModalInvoiceSummary {
  id: string;
  customerId?: string;
  customer: string;
  total: string;
  balanceDue: string;
  paymentLinkUrl?: string;
}

export interface InvoicePrefillFromEstimate {
  estimateId: string;
  customerId: string;
  customerName: string;
  lines: Array<{
    part_id?: string;
    description: string;
    quantity: string;
    unit_price: string;
    is_service?: boolean;
    revenue_account?: string;
  }>;
  estimatedTax?: string;
}

interface DraftInvoiceLine {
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
  prefill?: InvoicePrefillFromEstimate | null;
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
}: CreateInvoiceModalProps) {
  const {
    activeTenant,
    activeTenantProfile,
    isLiveServerConnected,
    liveAuthenticated,
    pushToast,
    reportApiError,
  } = useAppState();
  const queryClient = useQueryClient();
  const isAgFarm = activeTenantProfile === "ag_farm";

  const coaQuery = useQuery({
    queryKey: ["books-accounts", activeTenant],
    queryFn: () => bomcadApi.booksOp<unknown>(activeTenant, "books.accounts.list", {}),
    enabled: liveAuthenticated && open,
    retry: false,
  });

  const liveRevenueAccounts = useMemo<Array<{ code: string; name: string }>>(() => {
    const raw = coaQuery.data;
    const list = Array.isArray(raw)
      ? raw
      : raw && typeof raw === "object" && Array.isArray((raw as Record<string, unknown>).accounts)
        ? ((raw as Record<string, unknown>).accounts as unknown[])
        : [];
    return (list as Array<Record<string, unknown>>)
      .filter((a) => {
        if (!a || typeof a.code !== "string" || a.active === false) return false;
        const type = String(a.account_type ?? "").toLowerCase();
        const role = String(a.role ?? "").toLowerCase();
        return type.includes("revenue") || role === "revenue" || a.code.startsWith("4");
      })
      .map((a) => ({ code: String(a.code), name: String(a.name ?? `GL ${String(a.code)}`) }));
  }, [coaQuery.data]);

  const resolvedDefaultRevenueAccount = useMemo(() => {
    const preferred = isAgFarm ? ["4120", "4000", "4125"] : ["4000", "4010", "4120"];
    if (liveRevenueAccounts.length > 0) {
      for (const code of preferred) {
        if (liveRevenueAccounts.some((a) => a.code === code)) return code;
      }
      return liveRevenueAccounts[0].code;
    }
    return isAgFarm ? "4120" : "4000";
  }, [liveRevenueAccounts, isAgFarm]);

  const today = useMemo(() => todayIsoDate(), []);
  const [invoiceId, setInvoiceId] = useState(() => `INV-${today.replace(/-/g, "")}-01`);
  const [date, setDate] = useState(today);
  const [dueDate, setDueDate] = useState(() => addDaysIso(today, 30));
  const [customerId, setCustomerId] = useState("CUST-001");
  const [customerName, setCustomerName] = useState("");
  const [customerPo, setCustomerPo] = useState("");
  const [estimateId, setEstimateId] = useState("");
  const [revenueAccount, setRevenueAccount] = useState(() => (isAgFarm ? "4120" : "4000"));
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
      is_service: activeTenantProfile === "local_service",
      revenue_account: "",
      deduction_expense_account: "",
    },
  ]);
  const [quotingTax, setQuotingTax] = useState(false);
  const [submitting, setSubmitting] = useState(false);

  useEffect(() => {
    if (!open) return;
    const nowIso = todayIsoDate();
    setInvoiceId(`INV-${nowIso.replace(/-/g, "")}-${Math.floor(10 + Math.random() * 89)}`);
    setDate(nowIso);
    setDueDate(addDaysIso(nowIso, 30));
    setRevenueAccountTouched(false);
    setRevenueAccount(resolvedDefaultRevenueAccount);
    if (prefill) {
      setEstimateId(prefill.estimateId);
      setCustomerId(prefill.customerId || "CUST-001");
      setCustomerName(prefill.customerName || "");
      setTaxAmount(prefill.estimatedTax ?? "0.00");
      setLines(
        prefill.lines.length > 0
          ? prefill.lines.map((l, idx) => ({
              id: `prefill-${idx + 1}`,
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
                is_service: false,
                revenue_account: "",
                deduction_expense_account: "",
              },
            ],
      );
    } else {
      setEstimateId("");
    }
  }, [open, prefill]);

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
          ship_to_state: stateInfo.code,
          ship_to_city: shipToCity.trim() || preset?.city || "",
          ship_to_postal_code: shipToPostal.trim() || preset?.zipPrefix || "",
          ship_to_country: "US",
          subtotal: Math.max(0, subtotal).toFixed(2),
          item_category:
            activeTenantProfile === "local_service"
              ? "lawn_care_maintenance"
              : activeTenantProfile === "ag_farm"
                ? "agricultural_input"
                : "tangible_goods",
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
        title: `Quoted ${stateInfo.code} tax: ${formatMoney(liveTax)}`,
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
          part_id: l.part_id.trim(),
          description: l.description.trim(),
          quantity: qtyNum.toString(),
          unit_price: unitPriceNum.toFixed(2),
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
      invoice_id: invoiceId.trim() || `INV-${Date.now().toString().slice(-6)}`,
      date,
      due_date: dueDate || undefined,
      customer_id: customerId.trim() || "CUST-001",
      customer_name: customerName.trim() || customerId.trim() || "Customer",
      revenue_account: revenueAccount.trim() || resolvedDefaultRevenueAccount,
      lines: cleanedLines,
      tax_amount: isAgFarm ? "0.00" : parseDecimal(taxAmount).toFixed(2),
      tax_note: taxNote.trim(),
      ...(!isAgFarm
        ? {
            ship_to_state: stateInfo.code,
            ship_to_city: shipToCity.trim() || undefined,
            ship_to_postal_code: shipToPostal.trim() || undefined,
            ship_to_country: "US",
          }
        : {}),
      ...(customerPo.trim() ? { customer_po: customerPo.trim() } : {}),
      ...(estimateId.trim() ? { estimate_id: estimateId.trim() } : {}),
      ...(depositAppliedNum > 0
        ? {
            deposit_credit_applied: depositAppliedNum.toFixed(2),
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
        await bomcadApi.booksOp(activeTenant, "books.invoices.create", payload);
        await Promise.all([
          queryClient.invalidateQueries({ queryKey: ["books-invoices", activeTenant] }),
          queryClient.invalidateQueries({ queryKey: ["books-estimates", activeTenant] }),
          queryClient.invalidateQueries({ queryKey: ["books-deposits", activeTenant] }),
          queryClient.invalidateQueries({ queryKey: ["statements", activeTenant] }),
          queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] }),
        ]);
        pushToast({
          tone: "ok",
          title: `Posted Invoice ${String(payload.invoice_id)} (${formatMoney(grandTotal)})`,
          detail: isAgFarm
            ? `Dr 1200 AR${taxNote.trim() ? ` · ${taxNote.trim()}` : ""}`
            : `Dr 1200 AR · Ship-to ${stateInfo.code}${taxNote.trim() ? ` · ${taxNote.trim()}` : ""}`,
        });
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
    pushToast({
      tone: "ok",
      title: `Created Invoice ${String(payload.invoice_id)} (${formatMoney(grandTotal)})`,
      detail: "Recorded in Local Studio Preview.",
    });
    onClose();
  };

  return (
    <DrawerModal
      open={open}
      onClose={onClose}
      title="New Customer Invoice"
      subtitle={
        isAgFarm
          ? "Multi-line farm sales invoice with grain deductions, enterprise tags, and 2400 deposit application"
          : "Multi-line AR invoice with 50-state destination tax, grain deductions, and 2400 deposit application"
      }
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
            {submitting ? "Posting Invoice…" : `Post Invoice (${formatMoney(grandTotal)})`}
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
              onChange={(e) => setDueDate(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="inv-rev-acct">Default Revenue GL</label>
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
        </div>

        <ContactPickerField
          kind="customers"
          label="Saved Customer (Optional)"
          selectedId={customerId}
          selectedName={customerName}
          testId="invoice-customer-picker"
          onSelect={(cust) => {
            setCustomerId(cust.id);
            setCustomerName(cust.name);
          }}
        />

        <div className="form-grid">
          <div className="field">
            <label htmlFor="inv-cust-id">Customer ID</label>
            <input
              id="inv-cust-id"
              className="input mono"
              value={customerId}
              onChange={(e) => setCustomerId(e.target.value)}
              required
            />
          </div>
          <div className="field">
            <label htmlFor="inv-cust-name">Customer Name</label>
            <input
              id="inv-cust-name"
              className="input"
              placeholder="e.g. Cargill Grain Elevator / Acme Robotics"
              value={customerName}
              onChange={(e) => setCustomerName(e.target.value)}
              required
            />
          </div>
          <div className="field">
            <label htmlFor="inv-po">Customer PO (Optional)</label>
            <input
              id="inv-po"
              className="input mono"
              value={customerPo}
              onChange={(e) => setCustomerPo(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="inv-enterprise">Enterprise / Class Tag</label>
            <input
              id="inv-enterprise"
              className="input"
              placeholder="e.g. corn-north-40 / job-8821"
              value={enterpriseTag}
              onChange={(e) => setEnterpriseTag(e.target.value)}
            />
          </div>
        </div>

        <div className="card" style={{ margin: 0 }}>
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
                    is_service: false,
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
                    placeholder={
                      activeTenantProfile === "ag_farm"
                        ? "No. 2 Yellow Corn or Drying Deduction"
                        : "Line item description"
                    }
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
                <div className="field">
                  <label htmlFor={`inv-line-rev-${idx}`}>Rev GL</label>
                  <input
                    id={`inv-line-rev-${idx}`}
                    className="input mono"
                    placeholder="Auto"
                    value={line.revenue_account}
                    onChange={(e) =>
                      setLines((prev) =>
                        prev.map((r) =>
                          r.id === line.id ? { ...r, revenue_account: e.target.value } : r,
                        ),
                      )
                    }
                  />
                </div>
                <div className="field">
                  <label htmlFor={`inv-line-ded-${idx}`}>Deduct GL</label>
                  <input
                    id={`inv-line-ded-${idx}`}
                    className="input mono"
                    placeholder="e.g. 6135"
                    title="Optional expense account for negative grain settlement deductions"
                    value={line.deduction_expense_account}
                    onChange={(e) =>
                      setLines((prev) =>
                        prev.map((r) =>
                          r.id === line.id
                            ? { ...r, deduction_expense_account: e.target.value }
                            : r,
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
              </div>
            ))}
          </div>
        </div>

        {/* Ship-To Destination & 50-State Sales Tax (hidden on ag_farm) */}
        {!isAgFarm && (
          <div className="form-grid" data-testid="invoice-ship-to-tax-section">
            <div className="field">
              <label htmlFor="inv-ship-state">Ship-To State (50 States + DC)</label>
              <select
                id="inv-ship-state"
                className="select"
                value={shipToState}
                onChange={(e) => {
                  setShipToState(e.target.value);
                  setLocalPresetId("");
                }}
              >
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
        )}

        <div className="form-grid">
          {!isAgFarm && (
            <div className="field">
              <label htmlFor="inv-tax-amt">Sales Tax Amount ($)</label>
              <div style={{ display: "flex", gap: 6 }}>
                <input
                  id="inv-tax-amt"
                  className="input mono num"
                  value={taxAmount}
                  onChange={(e) => setTaxAmount(e.target.value)}
                />
                <button
                  type="button"
                  className="btn"
                  disabled={quotingTax}
                  onClick={() => void handleQuoteDestinationTax()}
                >
                  {quotingTax ? "Quoting…" : "Quote Tax"}
                </button>
              </div>
            </div>
          )}
          <div className="field">
            <label htmlFor="inv-deposit-apply">Apply Deposit Credit (GL 2400)</label>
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

        <div className="banner banner-info" style={{ justifyContent: "space-between" }}>
          <span>
            Subtotal <strong>{formatMoney(subtotal)}</strong> + Tax{" "}
            <strong>{formatMoney(taxAmount)}</strong>
            {depositAppliedNum > 0
              ? ` − Deposit (2400) ${formatMoney(depositAppliedNum)}`
              : ""}
          </span>
          <span className="money" style={{ fontWeight: 700 }}>
            Grand Total {formatMoney(grandTotal)} · Net Due {formatMoney(netBalanceDue)}
          </span>
        </div>
      </form>
    </DrawerModal>
  );
}

export interface CreateEstimateModalProps {
  open: boolean;
  onClose: () => void;
}

export function CreateEstimateModal({ open, onClose }: CreateEstimateModalProps) {
  const { activeTenant, isLiveServerConnected, pushToast, reportApiError } = useAppState();
  const queryClient = useQueryClient();
  const today = useMemo(() => todayIsoDate(), []);
  const [estimateId, setEstimateId] = useState(() => `EST-${today.replace(/-/g, "")}-01`);
  const [date, setDate] = useState(today);
  const [validUntil, setValidUntil] = useState(() => addDaysIso(today, 30));
  const [customerId, setCustomerId] = useState("CUST-001");
  const [customerName, setCustomerName] = useState("");
  const [mode, setMode] = useState<"standard" | "qty_breaks">("standard");
  const [description, setDescription] = useState("");
  const [qty, setQty] = useState("1");
  const [unitPrice, setUnitPrice] = useState("500.00");
  const [estimatedTax, setEstimatedTax] = useState("0.00");
  const [submitting, setSubmitting] = useState(false);

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    const payload = {
      estimate_id: estimateId.trim() || `EST-${Date.now().toString().slice(-5)}`,
      date,
      valid_until: validUntil || undefined,
      customer_id: customerId.trim() || "CUST-001",
      customer_name: customerName.trim() || "Customer",
      mode,
      lines: [
        {
          part_id: "",
          description: description.trim() || "Quoted Scope",
          quantity: parseDecimal(qty).toString(),
          unit_price: parseDecimal(unitPrice).toFixed(2),
          is_service: true,
        },
      ],
      estimated_tax: parseDecimal(estimatedTax).toFixed(2),
    };

    if (isLiveServerConnected) {
      setSubmitting(true);
      try {
        await bomcadApi.booksOp(activeTenant, "books.estimates.create", payload);
        await queryClient.invalidateQueries({ queryKey: ["books-estimates", activeTenant] });
        pushToast({
          tone: "ok",
          title: `Saved Estimate ${payload.estimate_id}`,
          detail: "Non-posting estimate ready to convert into a customer invoice.",
        });
        onClose();
      } catch (err) {
        reportApiError(`Create estimate ${payload.estimate_id}`, err);
      } finally {
        setSubmitting(false);
      }
      return;
    }

    pushToast({
      tone: "ok",
      title: `Prepared Estimate ${payload.estimate_id}`,
      detail: "Local Studio Preview — connect live server to persist.",
    });
    onClose();
  };

  return (
    <DrawerModal
      open={open}
      onClose={onClose}
      title="New Customer Estimate / Proposal"
      subtitle="Non-posting customer quote (converts cleanly to an invoice when accepted)"
      width="md"
      testId="create-estimate-drawer"
      footer={
        <>
          <button type="button" className="btn" onClick={onClose}>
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
          <div className="field">
            <label htmlFor="est-mode">Pricing Mode</label>
            <select
              id="est-mode"
              className="select"
              value={mode}
              onChange={(e) =>
                setMode(e.target.value === "qty_breaks" ? "qty_breaks" : "standard")
              }
            >
              <option value="standard">Standard Line Items</option>
              <option value="qty_breaks">Mutually Exclusive Qty Breaks</option>
            </select>
          </div>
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
        <div className="form-grid">
          <div className="field">
            <label htmlFor="est-cust-id">Customer ID</label>
            <input
              id="est-cust-id"
              className="input mono"
              value={customerId}
              onChange={(e) => setCustomerId(e.target.value)}
            />
          </div>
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
        </div>
        <div className="field">
          <label htmlFor="est-desc">Scope Description</label>
          <input
            id="est-desc"
            className="input"
            placeholder="e.g. Spring Mulch & Bed Edging Package"
            value={description}
            onChange={(e) => setDescription(e.target.value)}
            required
          />
        </div>
        <div className="form-grid">
          <div className="field">
            <label htmlFor="est-qty">Quantity</label>
            <input
              id="est-qty"
              className="input mono num"
              value={qty}
              onChange={(e) => setQty(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="est-price">Unit Price ($)</label>
            <input
              id="est-price"
              className="input mono num"
              value={unitPrice}
              onChange={(e) => setUnitPrice(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="est-tax">Estimated Tax ($)</label>
            <input
              id="est-tax"
              className="input mono num"
              value={estimatedTax}
              onChange={(e) => setEstimatedTax(e.target.value)}
            />
          </div>
        </div>
      </form>
    </DrawerModal>
  );
}

export interface RecordPaymentModalProps {
  open: boolean;
  onClose: () => void;
  invoice: InvoiceModalInvoiceSummary | null;
  onPaidPreview?: (invoiceId: string, paidAmount: number) => void;
}

export function RecordPaymentModal({
  open,
  onClose,
  invoice,
  onPaidPreview,
}: RecordPaymentModalProps) {
  const {
    activeTenant,
    activeTenantObj,
    isLiveServerConnected,
    pushToast,
    reportApiError,
  } = useAppState();
  const queryClient = useQueryClient();

  const [paymentId, setPaymentId] = useState("");
  const [date, setDate] = useState(todayIsoDate);
  const [amount, setAmount] = useState("0.00");
  const [depositAccount, setDepositAccount] = useState("1100");
  const [tipAmount, setTipAmount] = useState("0.00");
  const [reference, setReference] = useState("");
  const [submitting, setSubmitting] = useState(false);

  // Payment Link (Stripe / Square)
  const [provider, setProvider] = useState<"stripe" | "square">("stripe");
  const [customerEmail, setCustomerEmail] = useState("");
  const [generatedLink, setGeneratedLink] = useState<string | null>(null);
  const [generatingLink, setGeneratingLink] = useState(false);

  useEffect(() => {
    if (!open || !invoice) return;
    setPaymentId(`PAY-${invoice.id}-${Date.now().toString().slice(-4)}`);
    setDate(todayIsoDate());
    setAmount(parseDecimal(invoice.balanceDue || invoice.total).toFixed(2));
    setTipAmount("0.00");
    setReference(`Payment for ${invoice.id}`);
    setGeneratedLink(invoice.paymentLinkUrl ?? null);
  }, [open, invoice]);

  const handleRecordPayment = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!invoice) return;
    const amtNum = parseDecimal(amount);
    if (amtNum <= 0) {
      pushToast({ tone: "warn", title: "Payment amount must be positive" });
      return;
    }

    const payload: Record<string, unknown> = {
      payment_id: paymentId.trim() || `PAY-${Date.now().toString().slice(-6)}`,
      invoice_id: invoice.id,
      date,
      amount: amtNum.toFixed(2),
      deposit_account: depositAccount,
      reference: reference.trim(),
      ...(parseDecimal(tipAmount) > 0
        ? { tip_amount: parseDecimal(tipAmount).toFixed(2) }
        : {}),
    };

    if (isLiveServerConnected) {
      setSubmitting(true);
      try {
        await bomcadApi.booksOp(activeTenant, "books.payments.collect", payload);
        await Promise.all([
          queryClient.invalidateQueries({ queryKey: ["books-invoices", activeTenant] }),
          queryClient.invalidateQueries({ queryKey: ["books-undeposited", activeTenant] }),
          queryClient.invalidateQueries({ queryKey: ["statements", activeTenant] }),
          queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] }),
        ]);
        pushToast({
          tone: "ok",
          title: `Recorded Payment ${formatMoney(amtNum)} on ${invoice.id}`,
          detail: `Deposited to account ${depositAccount}.`,
        });
        onClose();
      } catch (err) {
        reportApiError(`Record payment on ${invoice.id}`, err);
      } finally {
        setSubmitting(false);
      }
      return;
    }

    onPaidPreview?.(invoice.id, amtNum);
    pushToast({
      tone: "ok",
      title: `Recorded Payment ${formatMoney(amtNum)} on ${invoice.id}`,
      detail: `Credited AR 1200 / Debited GL ${depositAccount} in Local Studio Preview.`,
    });
    onClose();
  };

  const handleGeneratePaymentLink = async () => {
    if (!invoice) return;
    if (!isLiveServerConnected) {
      pushToast({
        tone: "warn",
        title: "Live server & Stripe/Square credentials required",
        detail: "Bomcad refuses to fabricate placeholder checkout URLs in offline preview.",
      });
      return;
    }

    setGeneratingLink(true);
    try {
      const origin =
        typeof window !== "undefined" && window.location.origin !== "null"
          ? window.location.origin
          : "https://app.bomcad.local";
      const linkRes = await bomcadApi.createPaymentLink(activeTenant, {
        company: activeTenantObj?.companies?.[0],
        provider,
        invoice_id: invoice.id,
        description: `Invoice ${invoice.id} — ${invoice.customer}`,
        amount: parseDecimal(amount || invoice.balanceDue).toFixed(2),
        currency: "USD",
        ...(customerEmail.trim() ? { customer_email: customerEmail.trim() } : {}),
        success_url: `${origin}/#/books/money-in?paid=${encodeURIComponent(invoice.id)}`,
        cancel_url: `${origin}/#/books/money-in?cancelled=${encodeURIComponent(invoice.id)}`,
      });
      const checkoutUrl = String(
        linkRes.checkout_url ?? linkRes.url ?? linkRes.payment_link_url ?? "",
      ).trim();
      if (checkoutUrl) {
        await bomcadApi.booksOp(activeTenant, "books.payments.link", {
          invoice_id: invoice.id,
          provider,
          provider_checkout_url: checkoutUrl,
        });
        await queryClient.invalidateQueries({ queryKey: ["books-invoices", activeTenant] });
        setGeneratedLink(checkoutUrl);
        pushToast({
          tone: "ok",
          title: `Generated & persisted ${provider.toUpperCase()} payment link`,
          detail: checkoutUrl,
        });
      }
    } catch (err) {
      reportApiError(`Create ${provider} payment link`, err);
    } finally {
      setGeneratingLink(false);
    }
  };

  return (
    <DrawerModal
      open={open && Boolean(invoice)}
      onClose={onClose}
      title="Record Customer Payment & Payment Link"
      subtitle={
        invoice
          ? `${invoice.id} · ${invoice.customer} · Open ${formatMoney(invoice.balanceDue)}`
          : undefined
      }
      width="md"
      testId="record-payment-drawer"
      footer={
        <>
          <button type="button" className="btn" onClick={onClose}>
            Cancel
          </button>
          <button
            type="submit"
            form="record-payment-form"
            className="btn btn-primary"
            disabled={submitting}
            data-testid="submit-record-payment-btn"
          >
            {submitting ? "Posting Payment…" : `Record Payment (${formatMoney(amount)})`}
          </button>
        </>
      }
    >
      {invoice && (
        <div style={{ display: "flex", flexDirection: "column", gap: 14 }}>
          <form
            id="record-payment-form"
            onSubmit={(e) => void handleRecordPayment(e)}
            style={{ display: "flex", flexDirection: "column", gap: 10 }}
          >
            <div className="form-grid">
              <div className="field">
                <label htmlFor="pay-id">Payment ID</label>
                <input
                  id="pay-id"
                  className="input mono"
                  value={paymentId}
                  onChange={(e) => setPaymentId(e.target.value)}
                  required
                />
              </div>
              <div className="field">
                <label htmlFor="pay-date">Payment Date</label>
                <input
                  id="pay-date"
                  type="date"
                  className="input mono"
                  value={date}
                  onChange={(e) => setDate(e.target.value)}
                  required
                />
              </div>
              <div className="field">
                <label htmlFor="pay-amt">Amount Received ($)</label>
                <input
                  id="pay-amt"
                  className="input mono num"
                  value={amount}
                  onChange={(e) => setAmount(e.target.value)}
                  required
                />
              </div>
              <div className="field">
                <label htmlFor="pay-acct">Deposit To GL</label>
                <select
                  id="pay-acct"
                  className="select mono"
                  value={depositAccount}
                  onChange={(e) => setDepositAccount(e.target.value)}
                >
                  <option value="1100">1100 — Operating Checking</option>
                  <option value="1120">1120 — Undeposited Funds (Batch)</option>
                  <option value="1150">1150 — Processor Clearing (Stripe/Square)</option>
                </select>
              </div>
              <div className="field">
                <label htmlFor="pay-tip">Crew Tip (GL 2250, Optional)</label>
                <input
                  id="pay-tip"
                  className="input mono num"
                  value={tipAmount}
                  onChange={(e) => setTipAmount(e.target.value)}
                />
              </div>
              <div className="field">
                <label htmlFor="pay-ref">Reference / Check #</label>
                <input
                  id="pay-ref"
                  className="input"
                  value={reference}
                  onChange={(e) => setReference(e.target.value)}
                />
              </div>
            </div>
          </form>

          <div className="card" style={{ margin: 0 }}>
            <div className="card-header">
              <span className="card-title">
                <Link2 size={13} />
                <span>Hosted Checkout Payment Link (Stripe / Square)</span>
              </span>
            </div>
            <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 8 }}>
              <div className="form-grid">
                <div className="field">
                  <label htmlFor="pay-link-provider">Provider</label>
                  <select
                    id="pay-link-provider"
                    className="select"
                    value={provider}
                    onChange={(e) =>
                      setProvider(e.target.value === "square" ? "square" : "stripe")
                    }
                  >
                    <option value="stripe">Stripe Checkout</option>
                    <option value="square">Square Payment Link</option>
                  </select>
                </div>
                <div className="field">
                  <label htmlFor="pay-link-email">Customer Email (Optional)</label>
                  <input
                    id="pay-link-email"
                    type="email"
                    className="input"
                    placeholder="billing@customer.com"
                    value={customerEmail}
                    onChange={(e) => setCustomerEmail(e.target.value)}
                  />
                </div>
              </div>
              <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                <button
                  type="button"
                  className="btn"
                  disabled={generatingLink}
                  onClick={() => void handleGeneratePaymentLink()}
                  data-testid="generate-payment-link-btn"
                >
                  <CreditCard size={13} />
                  <span>
                    {generatingLink ? "Generating Link…" : "Generate & Persist Payment Link"}
                  </span>
                </button>
                {generatedLink && (
                  <a
                    href={generatedLink}
                    target="_blank"
                    rel="noreferrer"
                    className="btn btn-ghost mono"
                    style={{ fontSize: "var(--text-xs)" }}
                  >
                    <ExternalLink size={12} />
                    <span>Open Persisted Link</span>
                  </a>
                )}
              </div>
            </div>
          </div>
        </div>
      )}
    </DrawerModal>
  );
}

export interface CustomerDepositModalProps {
  open: boolean;
  onClose: () => void;
}

export function CustomerDepositModal({ open, onClose }: CustomerDepositModalProps) {
  const { activeTenant, isLiveServerConnected, pushToast, reportApiError } = useAppState();
  const queryClient = useQueryClient();
  const [mode, setMode] = useState<"record" | "recognize">("record");
  const [depositId, setDepositId] = useState(() => `DEP-${todayIsoDate().replace(/-/g, "")}-01`);
  const [date, setDate] = useState(todayIsoDate);
  const [customerId, setCustomerId] = useState("CUST-001");
  const [customerName, setCustomerName] = useState("");
  const [amount, setAmount] = useState("1500.00");
  const [depositAccount, setDepositAccount] = useState("1100");
  const [invoiceId, setInvoiceId] = useState("");
  const [revenueAccount, setRevenueAccount] = useState("4000");
  const [memo, setMemo] = useState("Customer progress retainer / seasonal prepay");
  const [submitting, setSubmitting] = useState(false);

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    const amtNum = parseDecimal(amount);
    if (amtNum <= 0) {
      pushToast({ tone: "warn", title: "Deposit amount must be positive" });
      return;
    }

    if (!isLiveServerConnected) {
      pushToast({
        tone: "ok",
        title:
          mode === "record"
            ? `Recorded Deposit ${depositId} (${formatMoney(amtNum)} -> Cr 2400)`
            : `Recognized Deposit ${depositId} (${formatMoney(amtNum)} -> Dr 2400 / Cr ${revenueAccount})`,
        detail: "Local Studio Preview.",
      });
      onClose();
      return;
    }

    setSubmitting(true);
    try {
      if (mode === "record") {
        await bomcadApi.booksOp(activeTenant, "books.deposits.record", {
          deposit_id: depositId.trim(),
          date,
          customer_id: customerId.trim() || "CUST-001",
          customer_name: customerName.trim() || customerId.trim(),
          amount: amtNum.toFixed(2),
          deposit_account: depositAccount,
          deferred_revenue_account: "2400",
          description: memo.trim() || `Customer deposit ${depositId.trim()}`,
        });
      } else {
        const recognitionId = `REC-${depositId.trim()}-${date.replace(/-/g, "")}-${Date.now().toString().slice(-4)}`;
        const recognizePayload = {
          recognition_id: recognitionId,
          deposit_id: depositId.trim(),
          date,
          amount: amtNum.toFixed(2),
          ...(invoiceId.trim() ? { apply_to_invoice_id: invoiceId.trim() } : {}),
          revenue_account: revenueAccount.trim() || "4000",
          memo: memo.trim(),
        };
        try {
          await bomcadApi.booksOp(activeTenant, "books.deposits.recognize", recognizePayload);
        } catch (primaryErr) {
          const is404 =
            primaryErr instanceof Error &&
            "status" in primaryErr &&
            (primaryErr as { status?: number }).status === 404;
          if (!is404) throw primaryErr;
          await bomcadApi.booksOp(activeTenant, "books.deposits.apply", recognizePayload);
        }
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
            ? `Posted Unearned Deposit ${depositId} (${formatMoney(amtNum)})`
            : `Recognized Deposit ${depositId} (${formatMoney(amtNum)})`,
        detail:
          mode === "record"
            ? `Dr ${depositAccount} / Cr 2400 Customer Deposits.`
            : `Dr 2400 Customer Deposits / Cr ${revenueAccount}.`,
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
      title="Customer Progress Deposits & Retainers (GL 2400)"
      subtitle="Collect prepaid retainers / D2C pre-orders to GL 2400 Unearned Revenue and recognize upon delivery"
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
                ? "Record Deposit (Cr 2400)"
                : "Recognize Deposit (Dr 2400)"}
          </button>
        </>
      }
    >
      <div className="subtabs" style={{ marginBottom: 12 }}>
        <button
          type="button"
          className={`subtab${mode === "record" ? " active" : ""}`}
          onClick={() => setMode("record")}
        >
          Collect Deposit (Cr 2400)
        </button>
        <button
          type="button"
          className={`subtab${mode === "recognize" ? " active" : ""}`}
          onClick={() => setMode("recognize")}
        >
          Recognize / Apply Deposit (Dr 2400)
        </button>
      </div>
      <form
        id="customer-deposit-form"
        onSubmit={(e) => void handleSubmit(e)}
        style={{ display: "flex", flexDirection: "column", gap: 10 }}
      >
        <div className="form-grid">
          <div className="field">
            <label htmlFor="dep-id">Deposit ID</label>
            <input
              id="dep-id"
              className="input mono"
              value={depositId}
              onChange={(e) => setDepositId(e.target.value)}
              required
            />
          </div>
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
              <label htmlFor="dep-bank">Cash / Clearing GL</label>
              <select
                id="dep-bank"
                className="select mono"
                value={depositAccount}
                onChange={(e) => setDepositAccount(e.target.value)}
              >
                <option value="1100">1100 — Operating Checking</option>
                <option value="1150">1150 — Processor Clearing</option>
                <option value="1120">1120 — Undeposited Funds</option>
              </select>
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
            <div className="form-grid">
              <div className="field">
                <label htmlFor="dep-cust-id">Customer ID</label>
                <input
                  id="dep-cust-id"
                  className="input mono"
                  value={customerId}
                  onChange={(e) => setCustomerId(e.target.value)}
                />
              </div>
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
            </div>
          </>
        ) : (
          <div className="field">
            <label htmlFor="dep-inv-id">Apply to Invoice ID (Optional)</label>
            <input
              id="dep-inv-id"
              className="input mono"
              placeholder="e.g. INV-2026-042"
              value={invoiceId}
              onChange={(e) => setInvoiceId(e.target.value)}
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
  defaultInvoice?: InvoiceModalInvoiceSummary | null;
}

export function CreditMemoRmaModal({
  open,
  onClose,
  defaultInvoice,
}: CreditMemoRmaModalProps) {
  const { activeTenant, isLiveServerConnected, pushToast, reportApiError } = useAppState();
  const queryClient = useQueryClient();

  const [creditId, setCreditId] = useState(() => `CM-${todayIsoDate().replace(/-/g, "")}-01`);
  const [date, setDate] = useState(todayIsoDate);
  const [customerId, setCustomerId] = useState("CUST-001");
  const [customerName, setCustomerName] = useState("");
  const [applyToInvoiceId, setApplyToInvoiceId] = useState("");
  const [isWarrantyExchange, setIsWarrantyExchange] = useState(false);
  const [amount, setAmount] = useState("150.00");
  const [taxAmount, setTaxAmount] = useState("0.00");
  const [description, setDescription] = useState("");
  const [refundFromAccount, setRefundFromAccount] = useState("");

  // Optional RMA restock (1340 Quarantine or 1320 FG)
  const [includeRmaRestock, setIncludeRmaRestock] = useState(false);
  const [rmaPartId, setRmaPartId] = useState("");
  const [rmaQty, setRmaQty] = useState("1");
  const [rmaDestination, setRmaDestination] = useState<"quarantine" | "fg">("quarantine");
  const [rmaSerialNo, setRmaSerialNo] = useState("");
  const [submitting, setSubmitting] = useState(false);

  useEffect(() => {
    if (!open) return;
    setCreditId(`CM-${todayIsoDate().replace(/-/g, "")}-${Math.floor(10 + Math.random() * 89)}`);
    if (defaultInvoice) {
      setCustomerId(defaultInvoice.customerId || "CUST-001");
      setCustomerName(defaultInvoice.customer);
      setApplyToInvoiceId(defaultInvoice.id);
    }
  }, [open, defaultInvoice]);

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    const effectiveAmount = isWarrantyExchange ? "0.00" : parseDecimal(amount).toFixed(2);
    const payload: Record<string, unknown> = {
      credit_id: creditId.trim(),
      date,
      customer_id: customerId.trim() || "CUST-001",
      customer_name: customerName.trim() || customerId.trim(),
      amount: effectiveAmount,
      tax_amount: isWarrantyExchange ? "0.00" : parseDecimal(taxAmount).toFixed(2),
      description:
        description.trim() ||
        (isWarrantyExchange ? "$0 Warranty Exchange RMA" : "Customer Credit Memo"),
      is_warranty_exchange: isWarrantyExchange,
      ...(applyToInvoiceId.trim() ? { apply_to_invoice_id: applyToInvoiceId.trim() } : {}),
      ...(!isWarrantyExchange && refundFromAccount.trim()
        ? { refund_from_account: refundFromAccount.trim() }
        : {}),
      ...(includeRmaRestock || isWarrantyExchange
        ? {
            rma_restock: {
              part_id: rmaPartId.trim() || "FG-UNIT",
              quantity: Math.max(1, parseDecimal(rmaQty)).toString(),
              destination: rmaDestination,
              ...(rmaSerialNo.trim() ? { serial_no: rmaSerialNo.trim() } : {}),
            },
          }
        : {}),
    };

    if (!isLiveServerConnected) {
      pushToast({
        tone: "ok",
        title: isWarrantyExchange
          ? `Logged $0 Warranty RMA ${creditId} -> GL ${rmaDestination === "quarantine" ? "1340 Quarantine" : "1320 FG"}`
          : `Issued Credit Memo ${creditId} (${formatMoney(effectiveAmount)})`,
        detail: "Local Studio Preview.",
      });
      onClose();
      return;
    }

    setSubmitting(true);
    try {
      try {
        await bomcadApi.booksOp(activeTenant, "books.invoices.credit", payload);
      } catch (primaryErr) {
        const is404 =
          primaryErr instanceof Error &&
          "status" in primaryErr &&
          (primaryErr as { status?: number }).status === 404;
        if (!is404) throw primaryErr;
        await bomcadApi.booksOp(activeTenant, "books.credits.record", payload);
      }
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["books-invoices", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["ledger-stock", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["statements", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] }),
      ]);
      pushToast({
        tone: "ok",
        title: isWarrantyExchange
          ? `Posted $0 Warranty Exchange RMA ${creditId}`
          : `Posted Credit Memo ${creditId} (${formatMoney(effectiveAmount)})`,
        detail:
          includeRmaRestock || isWarrantyExchange
            ? `Returned unit to ${rmaDestination === "quarantine" ? "1340 Quarantine" : "1320 Finished Goods"}.`
            : "Applied cleanly to customer receivable subledger.",
      });
      onClose();
    } catch (err) {
      reportApiError(`Post credit memo ${creditId}`, err);
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <DrawerModal
      open={open}
      onClose={onClose}
      title="Credit Memo & $0 Warranty Exchange RMA"
      subtitle="Issue customer credits, direct refunds, or $0 warranty exchanges into 1340 Quarantine"
      width="md"
      testId="credit-memo-rma-drawer"
      footer={
        <>
          <button type="button" className="btn" onClick={onClose}>
            Cancel
          </button>
          <button
            type="submit"
            form="credit-memo-form"
            className="btn btn-primary"
            disabled={submitting}
          >
            <RotateCcw size={13} />
            <span>
              {submitting
                ? "Posting…"
                : isWarrantyExchange
                  ? "Post $0 Warranty RMA"
                  : `Issue Credit (${formatMoney(amount)})`}
            </span>
          </button>
        </>
      }
    >
      <form
        id="credit-memo-form"
        onSubmit={(e) => void handleSubmit(e)}
        style={{ display: "flex", flexDirection: "column", gap: 10 }}
      >
        <label
          style={{
            display: "flex",
            alignItems: "center",
            gap: 8,
            padding: "8px 10px",
            borderRadius: "var(--radius-sm)",
            border: "1px solid var(--border-hairline)",
            background: isWarrantyExchange ? "var(--accent-subtle)" : "var(--bg-card)",
            cursor: "pointer",
          }}
        >
          <input
            type="checkbox"
            checked={isWarrantyExchange}
            onChange={(e) => {
              setIsWarrantyExchange(e.target.checked);
              if (e.target.checked) {
                setAmount("0.00");
                setTaxAmount("0.00");
                setIncludeRmaRestock(true);
                setRmaDestination("quarantine");
              }
            }}
          />
          <span>
            <strong>$0 Warranty Exchange RMA</strong> — restocks defective return into 1340
            Quarantine with $0.00 revenue reversal
          </span>
        </label>

        <div className="form-grid">
          <div className="field">
            <label htmlFor="cm-id">Credit / RMA ID</label>
            <input
              id="cm-id"
              className="input mono"
              value={creditId}
              onChange={(e) => setCreditId(e.target.value)}
              required
            />
          </div>
          <div className="field">
            <label htmlFor="cm-date">Date</label>
            <input
              id="cm-date"
              type="date"
              className="input mono"
              value={date}
              onChange={(e) => setDate(e.target.value)}
              required
            />
          </div>
          <div className="field">
            <label htmlFor="cm-cust-id">Customer ID</label>
            <input
              id="cm-cust-id"
              className="input mono"
              value={customerId}
              onChange={(e) => setCustomerId(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="cm-cust-name">Customer Name</label>
            <input
              id="cm-cust-name"
              className="input"
              value={customerName}
              onChange={(e) => setCustomerName(e.target.value)}
              required
            />
          </div>
        </div>

        <div className="form-grid">
          <div className="field">
            <label htmlFor="cm-amt">Credit Amount ($)</label>
            <input
              id="cm-amt"
              className="input mono num"
              value={isWarrantyExchange ? "0.00" : amount}
              disabled={isWarrantyExchange}
              onChange={(e) => setAmount(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="cm-tax">Tax Credit ($)</label>
            <input
              id="cm-tax"
              className="input mono num"
              value={isWarrantyExchange ? "0.00" : taxAmount}
              disabled={isWarrantyExchange}
              onChange={(e) => setTaxAmount(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="cm-apply-inv">Apply to Invoice ID</label>
            <input
              id="cm-apply-inv"
              className="input mono"
              placeholder="Optional"
              value={applyToInvoiceId}
              onChange={(e) => setApplyToInvoiceId(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="cm-refund-acct">Direct Refund GL (Optional)</label>
            <select
              id="cm-refund-acct"
              className="select mono"
              disabled={isWarrantyExchange}
              value={refundFromAccount}
              onChange={(e) => setRefundFromAccount(e.target.value)}
            >
              <option value="">Credit AR (1200) Only</option>
              <option value="1100">1100 — Refund from Checking</option>
              <option value="1150">1150 — Refund via Processor</option>
            </select>
          </div>
        </div>

        <div className="field">
          <label htmlFor="cm-desc">Reason / Description</label>
          <input
            id="cm-desc"
            className="input"
            placeholder="e.g. Defective PCB sensor swap under 12-month warranty"
            value={description}
            onChange={(e) => setDescription(e.target.value)}
          />
        </div>

        {!isWarrantyExchange && (
          <label style={{ display: "flex", alignItems: "center", gap: 6, cursor: "pointer" }}>
            <input
              type="checkbox"
              checked={includeRmaRestock}
              onChange={(e) => setIncludeRmaRestock(e.target.checked)}
            />
            <span>Include Inventory RMA Restock (1340 Quarantine / 1320 FG)</span>
          </label>
        )}

        {(includeRmaRestock || isWarrantyExchange) && (
          <div className="form-grid">
            <div className="field">
              <label htmlFor="cm-rma-part">Returned Part ID</label>
              <input
                id="cm-rma-part"
                className="input mono"
                placeholder="e.g. DRIFT-PROBE-V2"
                value={rmaPartId}
                onChange={(e) => setRmaPartId(e.target.value)}
              />
            </div>
            <div className="field">
              <label htmlFor="cm-rma-qty">Return Qty</label>
              <input
                id="cm-rma-qty"
                className="input mono num"
                value={rmaQty}
                onChange={(e) => setRmaQty(e.target.value)}
              />
            </div>
            <div className="field">
              <label htmlFor="cm-rma-dest">Restock Bucket</label>
              <select
                id="cm-rma-dest"
                className="select"
                value={rmaDestination}
                onChange={(e) =>
                  setRmaDestination(e.target.value === "fg" ? "fg" : "quarantine")
                }
              >
                <option value="quarantine">1340 — Quarantine / QA Hold</option>
                <option value="fg">1320 — Unrestricted Finished Goods</option>
              </select>
            </div>
            <div className="field">
              <label htmlFor="cm-rma-serial">Serial # (Optional)</label>
              <input
                id="cm-rma-serial"
                className="input mono"
                placeholder="e.g. SN-2026-0041"
                value={rmaSerialNo}
                onChange={(e) => setRmaSerialNo(e.target.value)}
              />
            </div>
          </div>
        )}
      </form>
    </DrawerModal>
  );
}

function addMonthsIsoDate(isoDate: string, months: number): string {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(isoDate);
  if (!m) return isoDate;
  const d = new Date(Number(m[1]), Number(m[2]) - 1 + months, Number(m[3]));
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;
}

/**
 * Agriculture / Schedule F Quick Panel (Grain Scale Ticket, Deferred Contract, 1099-PATR Patronage, CCC Loan).
 * Rendered in MoneyInView when `activeTenantProfile === "ag_farm"`.
 */
export function AgDomainQuickPanel() {
  const { activeTenant, isLiveServerConnected, pushToast, reportApiError } = useAppState();
  const queryClient = useQueryClient();
  const [activeAction, setActiveAction] = useState<
    null | "scale_ticket" | "deferred" | "patronage" | "ccc_loan"
  >(null);
  const [submitting, setSubmitting] = useState(false);

  // Grain Scale Ticket fields
  const [ticketId, setTicketId] = useState(() => `TKT-${todayIsoDate().replace(/-/g, "")}-01`);
  const [contractId, setContractId] = useState(() => `CTR-${todayIsoDate().replace(/-/g, "")}-01`);
  const [date, setDate] = useState(todayIsoDate);
  const [elevatorName, setElevatorName] = useState("Cargill Grain Elevator");
  const [commodity, setCommodity] = useState("corn");
  const [grossBushels, setGrossBushels] = useState("1050.00");
  const [moisturePct, setMoisturePct] = useState("16.5");
  const [shrinkPct, setShrinkPct] = useState("2.1");
  const [pricePerBu, setPricePerBu] = useState("4.45");
  const [dryingCharge, setDryingCharge] = useState("145.00");
  const [checkoffAssessment, setCheckoffAssessment] = useState("10.28");
  const [haulingDeduction, setHaulingDeduction] = useState("0.00");
  const [binId, setBinId] = useState("BIN-SOUTH-01");
  const [enterpriseTag, setEnterpriseTag] = useState("corn-2026");
  const [notes, setNotes] = useState("");

  // Deferred Contract
  const [paymentYear, setPaymentYear] = useState(() => String(new Date().getFullYear() + 1));

  // 1099-PATR Patronage
  const [dividendId, setDividendId] = useState(() => `PATR-${todayIsoDate().replace(/-/g, "")}-01`);
  const [coopName, setCoopName] = useState("Frontier Ag Co-op");
  const [cashPatronage, setCashPatronage] = useState("4200.00");
  const [qualifiedEquity, setQualifiedEquity] = useState("2800.00");
  const [dpad199a, setDpad199a] = useState("650.00");

  // CCC Loan
  const [cccLoanId, setCccLoanId] = useState(() => `CCC-${todayIsoDate().replace(/-/g, "")}`);
  const [cccMaturityDate, setCccMaturityDate] = useState(() => addMonthsIsoDate(todayIsoDate(), 9));
  const [cccPledgedBushels, setCccPledgedBushels] = useState("20000.00");
  const [cccLoanRate, setCccLoanRate] = useState("2.2000");
  const [cccElection, setCccElection] = useState<"loan_liability" | "section77_income">(
    "loan_liability",
  );
  const [cccPrincipal, setCccPrincipal] = useState("44000.00");

  const shrinkBushels = useMemo(() => {
    const gross = parseDecimal(grossBushels);
    const shrink = parseDecimal(shrinkPct);
    return Math.max(0, gross * (shrink / 100));
  }, [grossBushels, shrinkPct]);

  const netBushels = useMemo(() => {
    const gross = parseDecimal(grossBushels);
    return Math.max(0, gross - shrinkBushels);
  }, [grossBushels, shrinkBushels]);

  const grossSettlement = netBushels * parseDecimal(pricePerBu);
  const netSettlement = Math.max(
    0,
    grossSettlement -
      parseDecimal(dryingCharge) -
      parseDecimal(checkoffAssessment) -
      parseDecimal(haulingDeduction),
  );

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!activeAction) return;

    const cropYear = Number(date.slice(0, 4)) || new Date().getFullYear();
    const resolvedPayYear = Number(paymentYear) || cropYear + 1;
    const pledgedBuNum = Math.max(0.01, parseDecimal(cccPledgedBushels));
    const principalNum = parseDecimal(cccPrincipal);
    const rateNum =
      parseDecimal(cccLoanRate) > 0
        ? parseDecimal(cccLoanRate)
        : principalNum > 0
          ? principalNum / pledgedBuNum
          : 2.2;

    const opByAction: Record<NonNullable<typeof activeAction>, string> = {
      scale_ticket: "books.ag.grain.ticket.record",
      deferred: "books.ag.grain.contract.upsert",
      patronage: "books.ag.patronage.record",
      ccc_loan: "books.ag.ccc_loan.record",
    };

    const payloadByAction: Record<NonNullable<typeof activeAction>, Record<string, unknown>> = {
      scale_ticket: {
        ticket_id: ticketId.trim(),
        date,
        elevator_name: elevatorName.trim(),
        commodity,
        crop_year: cropYear,
        gross_bushels: parseDecimal(grossBushels).toFixed(2),
        moisture_pct: parseDecimal(moisturePct).toFixed(2),
        shrink_bushels: shrinkBushels.toFixed(3),
        net_bushels: netBushels.toFixed(3),
        price_per_bushel: parseDecimal(pricePerBu).toFixed(4),
        drying_charge: parseDecimal(dryingCharge).toFixed(2),
        checkoff_assessment: parseDecimal(checkoffAssessment).toFixed(2),
        hauling_deduction: parseDecimal(haulingDeduction).toFixed(2),
        bin_id: binId.trim() || undefined,
        enterprise_tag: enterpriseTag.trim() || undefined,
        notes: notes.trim(),
      },
      deferred: {
        contract_id: contractId.trim(),
        buyer_name: elevatorName.trim(),
        commodity,
        crop_year: cropYear,
        contract_kind: "deferred_payment_sec451d",
        contracted_bushels: parseDecimal(grossBushels).toFixed(2),
        cash_price: parseDecimal(pricePerBu).toFixed(4),
        delivery_start: date,
        delivery_end: date,
        deferred_payment_date: `${resolvedPayYear}-01-15`,
        enterprise_tag: enterpriseTag.trim() || undefined,
        notes: notes.trim(),
      },
      patronage: {
        dividend_id: dividendId.trim() || `PATR-${date.replace(/-/g, "")}`,
        date,
        tax_year: cropYear,
        coop_name: coopName.trim(),
        cash_amount: parseDecimal(cashPatronage).toFixed(2),
        qualified_retained_equity: parseDecimal(qualifiedEquity).toFixed(2),
        section_199a_g_dpad: parseDecimal(dpad199a).toFixed(2),
        notes: notes.trim(),
      },
      ccc_loan: {
        loan_id: cccLoanId.trim(),
        date,
        maturity_date: cccMaturityDate || addMonthsIsoDate(date, 9),
        commodity,
        crop_year: cropYear,
        pledged_bushels: pledgedBuNum.toFixed(2),
        loan_rate_per_bushel: rateNum.toFixed(4),
        principal_amount: (principalNum > 0 ? principalNum : pledgedBuNum * rateNum).toFixed(2),
        tax_election: cccElection === "section77_income" ? "section77_income" : "loan_liability",
        enterprise_tag: enterpriseTag.trim() || undefined,
        notes: notes.trim(),
      },
    };

    if (!isLiveServerConnected) {
      pushToast({
        tone: "ok",
        title: `Recorded Schedule F ${activeAction.replace("_", " ")} entry`,
        detail: "Preview mode — connect your live workspace to post to your ledger.",
      });
      setActiveAction(null);
      return;
    }

    setSubmitting(true);
    try {
      await bomcadApi.booksOp(activeTenant, opByAction[activeAction], payloadByAction[activeAction]);
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["books-invoices", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["finance-journal", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["statements", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["dimension-pnl", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["ag-grain-tickets", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["ag-grain-contracts", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["ag-grain-bins", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["ag-patronage", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["ag-ccc-loans", activeTenant] }),
      ]);
      const labelByAction: Record<NonNullable<typeof activeAction>, string> = {
        scale_ticket: "Grain Scale Ticket",
        deferred: "Deferred Payment Contract",
        patronage: "Co-op Patronage Dividend",
        ccc_loan: "CCC Commodity Loan",
      };
      pushToast({
        tone: "ok",
        title: `Posted ${labelByAction[activeAction]}`,
        detail: "Recorded in your Schedule F books.",
      });
      setActiveAction(null);
    } catch (err) {
      reportApiError(`Schedule F ${activeAction}`, err);
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <>
      <div className="card" data-testid="ag-domain-quick-panel">
        <div className="card-header">
          <h2 className="card-title">
            <Sprout size={14} />
            <span>Schedule F Agriculture — Grain Settlements, Patronage & CCC Loans</span>
          </h2>
          <span className="badge badge-teal">Ag / Schedule F</span>
        </div>
        <div className="card-body" style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
          <button
            type="button"
            className="btn btn-primary"
            onClick={() => setActiveAction("scale_ticket")}
            data-testid="ag-scale-ticket-btn"
          >
            + Grain Scale Ticket
          </button>
          <button
            type="button"
            className="btn"
            onClick={() => setActiveAction("deferred")}
            data-testid="ag-deferred-contract-btn"
          >
            + IRC §451(d) Deferred Contract
          </button>
          <button
            type="button"
            className="btn"
            onClick={() => setActiveAction("patronage")}
            data-testid="ag-patronage-btn"
          >
            + 1099-PATR Co-op Patronage
          </button>
          <button
            type="button"
            className="btn"
            onClick={() => setActiveAction("ccc_loan")}
            data-testid="ag-ccc-loan-btn"
          >
            + USDA CCC Commodity Loan
          </button>
        </div>
      </div>

      <DrawerModal
        open={Boolean(activeAction)}
        onClose={() => setActiveAction(null)}
        title={
          activeAction === "scale_ticket"
            ? "Record Grain Scale Ticket Settlement"
            : activeAction === "deferred"
              ? "Record IRC §451(d) Deferred Grain Contract"
              : activeAction === "patronage"
                ? "Record 1099-PATR Co-op Patronage Dividend"
                : "Record USDA FSA / CCC Commodity Loan"
        }
        width="md"
        testId="ag-domain-drawer"
        footer={
          <>
            <button type="button" className="btn" onClick={() => setActiveAction(null)}>
              Cancel
            </button>
            <button
              type="submit"
              form="ag-domain-form"
              className="btn btn-primary"
              disabled={submitting}
              data-testid="ag-domain-submit-btn"
            >
              {submitting ? "Posting…" : "Post Schedule F Entry"}
            </button>
          </>
        }
      >
        <form
          id="ag-domain-form"
          onSubmit={(e) => void handleSubmit(e)}
          style={{ display: "flex", flexDirection: "column", gap: 10 }}
        >
          {(activeAction === "scale_ticket" || activeAction === "deferred") && (
            <>
              <div className="form-grid">
                <div className="field">
                  <label htmlFor="ag-tkt-id">
                    {activeAction === "deferred" ? "Contract ID" : "Scale Ticket #"}
                  </label>
                  <input
                    id="ag-tkt-id"
                    className="input mono"
                    value={activeAction === "deferred" ? contractId : ticketId}
                    onChange={(e) =>
                      activeAction === "deferred"
                        ? setContractId(e.target.value)
                        : setTicketId(e.target.value)
                    }
                    required
                  />
                </div>
                <div className="field">
                  <label htmlFor="ag-date">Delivery Date</label>
                  <input
                    id="ag-date"
                    type="date"
                    className="input mono"
                    value={date}
                    onChange={(e) => setDate(e.target.value)}
                  />
                </div>
                <div className="field">
                  <label htmlFor="ag-buyer">Elevator / Buyer</label>
                  <input
                    id="ag-buyer"
                    className="input"
                    value={elevatorName}
                    onChange={(e) => setElevatorName(e.target.value)}
                    required
                  />
                </div>
                <div className="field">
                  <label htmlFor="ag-commodity">Commodity</label>
                  <select
                    id="ag-commodity"
                    className="select"
                    value={commodity}
                    onChange={(e) => setCommodity(e.target.value)}
                  >
                    <option value="corn">No. 2 Yellow Corn</option>
                    <option value="soybeans">Soybeans</option>
                    <option value="wheat">Winter Wheat</option>
                    <option value="sorghum">Grain Sorghum</option>
                  </select>
                </div>
              </div>
              <div className="form-grid">
                <div className="field">
                  <label htmlFor="ag-gross-bu">
                    {activeAction === "deferred" ? "Contracted Bushels" : "Gross Bushels"}
                  </label>
                  <input
                    id="ag-gross-bu"
                    className="input mono num"
                    value={grossBushels}
                    onChange={(e) => setGrossBushels(e.target.value)}
                  />
                </div>
                {activeAction === "scale_ticket" && (
                  <>
                    <div className="field">
                      <label htmlFor="ag-moisture">Moisture %</label>
                      <input
                        id="ag-moisture"
                        className="input mono num"
                        value={moisturePct}
                        onChange={(e) => setMoisturePct(e.target.value)}
                      />
                    </div>
                    <div className="field">
                      <label htmlFor="ag-shrink">Shrink %</label>
                      <input
                        id="ag-shrink"
                        className="input mono num"
                        value={shrinkPct}
                        onChange={(e) => setShrinkPct(e.target.value)}
                      />
                    </div>
                  </>
                )}
                <div className="field">
                  <label htmlFor="ag-price">
                    {activeAction === "deferred" ? "Cash Price / Bu ($)" : "Price / Bu ($)"}
                  </label>
                  <input
                    id="ag-price"
                    className="input mono num"
                    value={pricePerBu}
                    onChange={(e) => setPricePerBu(e.target.value)}
                  />
                </div>
              </div>
              {activeAction === "scale_ticket" ? (
                <div className="form-grid">
                  <div className="field">
                    <label htmlFor="ag-dry">Drying Charge ($)</label>
                    <input
                      id="ag-dry"
                      className="input mono num"
                      value={dryingCharge}
                      onChange={(e) => setDryingCharge(e.target.value)}
                    />
                  </div>
                  <div className="field">
                    <label htmlFor="ag-checkoff">Checkoff Assessment ($)</label>
                    <input
                      id="ag-checkoff"
                      className="input mono num"
                      value={checkoffAssessment}
                      onChange={(e) => setCheckoffAssessment(e.target.value)}
                    />
                  </div>
                  <div className="field">
                    <label htmlFor="ag-hauling">Hauling Deduction ($)</label>
                    <input
                      id="ag-hauling"
                      className="input mono num"
                      value={haulingDeduction}
                      onChange={(e) => setHaulingDeduction(e.target.value)}
                    />
                  </div>
                  <div className="field">
                    <label htmlFor="ag-bin">Source Grain Bin</label>
                    <input
                      id="ag-bin"
                      className="input mono"
                      value={binId}
                      onChange={(e) => setBinId(e.target.value)}
                    />
                  </div>
                  <div className="field">
                    <label htmlFor="ag-ent">Enterprise Tag</label>
                    <input
                      id="ag-ent"
                      className="input"
                      value={enterpriseTag}
                      onChange={(e) => setEnterpriseTag(e.target.value)}
                    />
                  </div>
                </div>
              ) : (
                <div className="form-grid">
                  <div className="field">
                    <label htmlFor="ag-pay-year">Deferred Payment Tax Year (IRC §451(d))</label>
                    <input
                      id="ag-pay-year"
                      type="number"
                      className="input mono"
                      value={paymentYear}
                      onChange={(e) => setPaymentYear(e.target.value)}
                    />
                  </div>
                  <div className="field">
                    <label htmlFor="ag-ent">Enterprise Tag</label>
                    <input
                      id="ag-ent"
                      className="input"
                      value={enterpriseTag}
                      onChange={(e) => setEnterpriseTag(e.target.value)}
                    />
                  </div>
                </div>
              )}
              <div className="banner banner-info" style={{ justifyContent: "space-between" }}>
                {activeAction === "scale_ticket" ? (
                  <>
                    <span>
                      Shrink: <strong>{shrinkBushels.toFixed(2)} bu</strong> · Net:{" "}
                      <strong>{netBushels.toFixed(2)} bu</strong> · Gross{" "}
                      {formatMoney(grossSettlement)}
                    </span>
                    <span className="money" style={{ fontWeight: 700 }}>
                      Net Settlement {formatMoney(netSettlement)}
                    </span>
                  </>
                ) : (
                  <>
                    <span>
                      Deferred Payment Date: <strong className="mono">{Number(paymentYear) || new Date().getFullYear() + 1}-01-15</strong>
                    </span>
                    <span className="money" style={{ fontWeight: 700 }}>
                      Contract Value {formatMoney(parseDecimal(grossBushels) * parseDecimal(pricePerBu))}
                    </span>
                  </>
                )}
              </div>
            </>
          )}

          {activeAction === "patronage" && (
            <div className="form-grid">
              <div className="field">
                <label htmlFor="patr-id">Dividend ID</label>
                <input
                  id="patr-id"
                  className="input mono"
                  value={dividendId}
                  onChange={(e) => setDividendId(e.target.value)}
                  required
                />
              </div>
              <div className="field">
                <label htmlFor="patr-coop">Cooperative Name</label>
                <input
                  id="patr-coop"
                  className="input"
                  value={coopName}
                  onChange={(e) => setCoopName(e.target.value)}
                  required
                />
              </div>
              <div className="field">
                <label htmlFor="patr-date">Statement Date</label>
                <input
                  id="patr-date"
                  type="date"
                  className="input mono"
                  value={date}
                  onChange={(e) => setDate(e.target.value)}
                />
              </div>
              <div className="field">
                <label htmlFor="patr-cash">Cash Patronage (Checking 1100)</label>
                <input
                  id="patr-cash"
                  className="input mono num"
                  value={cashPatronage}
                  onChange={(e) => setCashPatronage(e.target.value)}
                />
              </div>
              <div className="field">
                <label htmlFor="patr-eq">Qualified Retained Equity (1820)</label>
                <input
                  id="patr-eq"
                  className="input mono num"
                  value={qualifiedEquity}
                  onChange={(e) => setQualifiedEquity(e.target.value)}
                />
              </div>
              <div className="field">
                <label htmlFor="patr-dpad">§199A(g) DPAD Memo ($)</label>
                <input
                  id="patr-dpad"
                  className="input mono num"
                  value={dpad199a}
                  onChange={(e) => setDpad199a(e.target.value)}
                />
              </div>
            </div>
          )}

          {activeAction === "ccc_loan" && (
            <div className="form-grid">
              <div className="field">
                <label htmlFor="ccc-id">CCC Loan ID</label>
                <input
                  id="ccc-id"
                  className="input mono"
                  value={cccLoanId}
                  onChange={(e) => setCccLoanId(e.target.value)}
                  required
                />
              </div>
              <div className="field">
                <label htmlFor="ccc-commodity">Commodity</label>
                <select
                  id="ccc-commodity"
                  className="select"
                  value={commodity}
                  onChange={(e) => setCommodity(e.target.value)}
                >
                  <option value="corn">No. 2 Yellow Corn</option>
                  <option value="soybeans">Soybeans</option>
                  <option value="wheat">Winter Wheat</option>
                  <option value="sorghum">Grain Sorghum</option>
                </select>
              </div>
              <div className="field">
                <label htmlFor="ccc-date">Origination Date</label>
                <input
                  id="ccc-date"
                  type="date"
                  className="input mono"
                  value={date}
                  onChange={(e) => {
                    setDate(e.target.value);
                    setCccMaturityDate(addMonthsIsoDate(e.target.value, 9));
                  }}
                />
              </div>
              <div className="field">
                <label htmlFor="ccc-maturity">Maturity Date (9 Months)</label>
                <input
                  id="ccc-maturity"
                  type="date"
                  className="input mono"
                  value={cccMaturityDate}
                  onChange={(e) => setCccMaturityDate(e.target.value)}
                  required
                />
              </div>
              <div className="field">
                <label htmlFor="ccc-bu">Pledged Bushels</label>
                <input
                  id="ccc-bu"
                  className="input mono num"
                  value={cccPledgedBushels}
                  onChange={(e) => {
                    setCccPledgedBushels(e.target.value);
                    const nextPrincipal = parseDecimal(e.target.value) * parseDecimal(cccLoanRate);
                    if (nextPrincipal > 0) setCccPrincipal(nextPrincipal.toFixed(2));
                  }}
                />
              </div>
              <div className="field">
                <label htmlFor="ccc-rate">Loan Rate / Bu ($)</label>
                <input
                  id="ccc-rate"
                  className="input mono num"
                  value={cccLoanRate}
                  onChange={(e) => {
                    setCccLoanRate(e.target.value);
                    const nextPrincipal = parseDecimal(cccPledgedBushels) * parseDecimal(e.target.value);
                    if (nextPrincipal > 0) setCccPrincipal(nextPrincipal.toFixed(2));
                  }}
                />
              </div>
              <div className="field">
                <label htmlFor="ccc-amt">Loan Principal ($)</label>
                <input
                  id="ccc-amt"
                  className="input mono num"
                  value={cccPrincipal}
                  onChange={(e) => setCccPrincipal(e.target.value)}
                />
              </div>
              <div className="field">
                <label htmlFor="ccc-election">Tax Election</label>
                <select
                  id="ccc-election"
                  className="select"
                  value={cccElection}
                  onChange={(e) =>
                    setCccElection(
                      e.target.value === "section77_income"
                        ? "section77_income"
                        : "loan_liability",
                    )
                  }
                >
                  <option value="loan_liability">Balance Sheet Loan (2500)</option>
                  <option value="section77_income">IRC §77 Income Election (4150)</option>
                </select>
              </div>
            </div>
          )}

          <div className="field">
            <label htmlFor="ag-notes">Notes (Optional)</label>
            <input
              id="ag-notes"
              className="input"
              placeholder="Optional ticket, contract, or loan note"
              value={notes}
              onChange={(e) => setNotes(e.target.value)}
            />
          </div>
        </form>
      </DrawerModal>
    </>
  );
}
