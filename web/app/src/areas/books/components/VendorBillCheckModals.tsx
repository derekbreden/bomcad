import { PostingAccountSelect, usePostingAccounts, accountLabel, paymentRoles } from "./PostingAccountSelect";
import React, { useEffect, useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Download, Plus, Trash2 } from "lucide-react";
import { DrawerModal } from "../../../components/DrawerModal";
import { bomcadApi } from "../../../api/client";
import {
  countOf,
  formatMoney,
  formatShortDate,
  parseDecimal,
  todayIsoDate,
  triggerBlobDownload,
} from "../../../lib/format";
import { getProfileConfig } from "../../../lib/profiles";
import { useAppState } from "../../../state/AppStateContext";
import { goodsReceipts, receiptItems, receiptValue } from "../goodsReceipts";
import { billReference, extractLiveBills, vendorBillQuery } from "../vendorBills";
import { ContactPickerField, contactIdForName, useMasterContacts } from "./ContactsBookPanel";
import { AccountSearchSelect, SearchSelect, pickDefaultAccount, type SearchSelectOption } from "./SearchSelect";
import { encodeVendorInvoice, VendorInvoiceFileField } from "./VendorInvoiceSource";

interface BillDraftLine {
  id: string;
  account_code: string;
  amount: string;
  memo: string;
  enterprise: string;
}

function addDaysIso(baseIso: string, days: number): string {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(baseIso);
  if (!m) return baseIso;
  const dt = new Date(Number(m[1]), Number(m[2]) - 1, Number(m[3]));
  dt.setDate(dt.getDate() + days);
  return `${dt.getFullYear()}-${String(dt.getMonth() + 1).padStart(2, "0")}-${String(dt.getDate()).padStart(2, "0")}`;
}

export interface NewVendorBillModalProps {
  open: boolean;
  onClose: () => void;
  coaAccounts: Array<{ code: string; name: string }>;
  defaultPayeePlaceholder: string;
}

export function NewVendorBillModal({
  open,
  onClose,
  coaAccounts,
  defaultPayeePlaceholder,
}: NewVendorBillModalProps) {
  const {
    activeTenant,
    activeTenantProfile,
    authUser,
    isLiveServerConnected,
    liveAuthenticated,
    pushToast,
    reportApiError,
  } = useAppState();
  const queryClient = useQueryClient();
  const booksDefaults = getProfileConfig(activeTenantProfile).books;
  const isAgFarm = booksDefaults.scheduleF;
  const today = useMemo(() => todayIsoDate(), []);

  const matchesReceipts = liveAuthenticated && open && !isAgFarm;
  const receiptsQuery = useQuery({ ...goodsReceipts(activeTenant), enabled: matchesReceipts });
  const billsQuery = useQuery({
    ...vendorBillQuery(activeTenant, authUser?.email, today),
    enabled: matchesReceipts,
    select: extractLiveBills,
  });
  const { data: savedVendors = [] } = useMasterContacts("vendors", matchesReceipts);
  const receipts = useMemo(() => receiptsQuery.data ?? [], [receiptsQuery.data]);
  const goodsReceiptOptions = useMemo<SearchSelectOption[]>(() => {
    const billedOn = new Map<string, string>();
    for (const bill of billsQuery.data ?? []) {
      if (bill.receiptId) billedOn.set(bill.receiptId, billReference(bill));
    }
    const newestFirst = [...receipts].sort((a, b) => b.receipt_date.localeCompare(a.receipt_date));
    return [
      ...newestFirst.filter((receipt) => !billedOn.has(receipt.gr_id)),
      ...newestFirst.filter((receipt) => billedOn.has(receipt.gr_id)),
    ].map((receipt) => {
      const { amount, currency } = receiptValue(receipt);
      const bill = billedOn.get(receipt.gr_id);
      return {
        value: receipt.gr_id,
        label: receiptItems(receipt).join(", "),
        detail: [receipt.po_id, formatShortDate(receipt.receipt_date, true), bill && `on bill ${bill}`]
          .filter(Boolean)
          .join(" · "),
        aside: formatMoney(amount, currency),
      };
    });
  }, [receipts, billsQuery.data]);

  const defaultExpenseAccount = useMemo(
    () => pickDefaultAccount(booksDefaults.expenseAccounts, coaAccounts, "6"),
    [coaAccounts, booksDefaults.expenseAccounts],
  );

  const [billId, setBillId] = useState(() => `BILL-${today.replace(/-/g, "")}-01`);
  const [date, setDate] = useState(today);
  const [dueDate, setDueDate] = useState(() => addDaysIso(today, 30));
  const [vendorId, setVendorId] = useState("");
  const [vendorName, setVendorName] = useState("");
  const [printedRef, setPrintedRef] = useState("");
  const [receiptId, setReceiptId] = useState("");
  const [receiptLine, setReceiptLine] = useState<{ account_code: string; amount: string } | null>(null);
  const [receiptVendor, setReceiptVendor] = useState("");
  const [description, setDescription] = useState("");
  const [billCurrency, setBillCurrency] = useState("USD");
  const [fxRate, setFxRate] = useState("1");
  const [finalReceiptMatch, setFinalReceiptMatch] = useState(false);
  const [invoiceFile, setInvoiceFile] = useState<File | null>(null);
  const [datesEdited, setDatesEdited] = useState({date: false, due: false});
  const [lines, setLines] = useState<BillDraftLine[]>([
    { id: "bl-1", account_code: defaultExpenseAccount, amount: "0.00", memo: "", enterprise: "" },
  ]);
  const [submitting, setSubmitting] = useState(false);

  useEffect(() => {
    if (!open) return;
    const nowIso = todayIsoDate();
    setBillId(`BILL-${nowIso.replace(/-/g, "")}-${Math.floor(10 + Math.random() * 89)}`);
    setDate(nowIso);
    setDueDate(addDaysIso(nowIso, 30));
    setDatesEdited({date: false, due: false});
  }, [open]);

  useEffect(() => {
    if (!open) return;
    setLines((prev) =>
      prev.length === 1 && parseDecimal(prev[0].amount) === 0
        ? [{ ...prev[0], account_code: defaultExpenseAccount }]
        : prev,
    );
  }, [open, defaultExpenseAccount]);

  const totalAmount = useMemo(
    () => lines.reduce((sum, l) => sum + parseDecimal(l.amount), 0),
    [lines],
  );

  const closeBill = () => {
    if (invoiceFile) {
      setInvoiceFile(null);
      setVendorId("");
      setVendorName("");
      setPrintedRef("");
      setReceiptId("");
      setReceiptLine(null);
      setReceiptVendor("");
      setDescription("");
      setBillCurrency("USD");
      setFxRate("1");
      setFinalReceiptMatch(false);
      setLines([{id: "bl-1", account_code: defaultExpenseAccount, amount: "0.00", memo: "", enterprise: ""}]);
    }
    onClose();
  };

  const chooseReceipt = (id: string) => {
    setReceiptId(id);
    const receipt = receipts.find((r) => r.gr_id === id);
    const vendor = receipt && savedVendors.find((v) => v.id === receipt.vendor_id);
    if (vendor && (!vendorName.trim() || (receiptVendor && vendorId === receiptVendor))) {
      setVendorId(vendor.id);
      setVendorName(vendor.name);
      setReceiptVendor(vendor.id);
    }
    const fill = receipt ? { account_code: "2110", amount: receiptValue(receipt).amount.toFixed(2) } : null;
    const [line] = lines;
    const untouched = parseDecimal(line.amount) === 0 && !line.memo.trim() && !line.enterprise.trim();
    const filledBefore = receiptLine && line.account_code === receiptLine.account_code && line.amount === receiptLine.amount;
    const replace = lines.length === 1 && (filledBefore || (fill && untouched));
    if (replace) setLines([{ ...line, ...(fill ?? { account_code: defaultExpenseAccount, amount: "0.00" }) }]);
    setReceiptLine(replace ? fill : null);
  };

  const chooseInvoice = (file: File | null) => {
    if (file && !invoiceFile) {
      if (!datesEdited.date) setDate("");
      if (!datesEdited.due) setDueDate("");
    } else if (!file) {
      const defaultDate = todayIsoDate();
      if (!datesEdited.date) setDate(defaultDate);
      if (!datesEdited.due) setDueDate(addDaysIso(datesEdited.date ? date : defaultDate, 30));
    }
    setInvoiceFile(file);
  };

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (submitting) return;
    const cleanedLines = lines
      .filter((l) => l.account_code.trim() && parseDecimal(l.amount) !== 0)
      .map((l) => ({
        account_code: l.account_code.trim(),
        amount: parseDecimal(l.amount).toFixed(2),
        memo: l.memo.trim(),
        ...(l.enterprise.trim() ? { dimensions: { enterprise: l.enterprise.trim() } } : {}),
      }));

    if (cleanedLines.length === 0) {
      pushToast({
        tone: "warn",
        title: "Add at least one bill distribution line",
        detail: "Provide a GL account code and non-zero amount.",
      });
      return;
    }

    const payload: Record<string, unknown> = {
      bill_id: billId.trim(),
      date,
      due_date: dueDate || undefined,
      vendor_id: vendorId.trim() || contactIdForName("vendors", vendorName),
      vendor_name: vendorName.trim(),
      printed_reference: printedRef.trim() || billId.trim(),
      ...(receiptId.trim() ? { receipt_id: receiptId.trim() } : {}),
      description: description.trim() || `Vendor bill from ${vendorName.trim() || "vendor"}`,
      ...(billCurrency !== "USD"
        ? { currency: billCurrency, fx_rate_to_functional: fxRate.trim() }
        : {}),
      lines: cleanedLines,
      final_receipt_match: finalReceiptMatch,
    };

    if (!isLiveServerConnected) {
      pushToast({ tone: "info", title: "Not saved", detail: "Bomcad isn't connected to your company." });
      closeBill();
      return;
    }

    setSubmitting(true);
    try {
      if (invoiceFile) payload.original_invoice = await encodeVendorInvoice(invoiceFile, payload);
      await bomcadApi.booksOp(activeTenant, "books.bills.record", payload);
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["books-bills", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["statements", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] }),
      ]);
      pushToast({
        tone: "ok",
        title: `Posted the ${vendorName.trim() || "vendor"} bill (${formatMoney(totalAmount)})`,
        detail: countOf(cleanedLines.length, "line"),
      });
      closeBill();
    } catch (err) {
      reportApiError(`Record the ${vendorName.trim() || "vendor"} bill`, err);
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <DrawerModal
      open={open}
      onClose={() => { if (!submitting) closeBill(); }}
      title="New bill"
      subtitle={
        isAgFarm
          ? "Multi-line farm supplier bill supporting Schedule F categories and enterprise tags"
          : "Multi-line supplier bill supporting GR/IR 2110 clearing, rebates, and enterprise tags"
      }
      width={invoiceFile ? "wide" : "lg"}
      testId="new-vendor-bill-drawer"
      footer={
        <>
          <button type="button" className="btn" onClick={closeBill} disabled={submitting}>
            Cancel
          </button>
          <button
            type="submit"
            form="new-vendor-bill-form"
            className="btn btn-primary"
            disabled={submitting}
            data-testid="submit-vendor-bill-btn"
          >
            {submitting ? "Posting Bill…" : `Post Bill (${formatMoney(totalAmount, billCurrency)})`}
          </button>
        </>
      }
    >
      <form
        id="new-vendor-bill-form"
        onSubmit={(e) => void handleSubmit(e)}
        className={`vendor-bill-entry${invoiceFile ? " has-original" : ""}`}
      >
        <VendorInvoiceFileField file={invoiceFile} disabled={submitting} onChange={chooseInvoice}/>
        <fieldset className="vendor-bill-fields" disabled={submitting}>
          <div className="form-grid">
            <div className="field">
              <label htmlFor="vb-ref">Vendor Invoice #</label>
              <input
                id="vb-ref"
                className="input mono"
                placeholder="e.g. INV-88412"
                value={printedRef}
                onChange={(e) => setPrintedRef(e.target.value)}
              />
            </div>
            <div className="field">
              <label htmlFor="vb-date">Bill Date</label>
              <input
                id="vb-date"
                type="date"
                className="input mono"
                value={date}
                onChange={(e) => {
                  setDate(e.target.value);
                  setDatesEdited(previous => ({...previous, date: true}));
                }}
                required
              />
            </div>
            <div className="field">
              <label htmlFor="vb-due">Due Date</label>
              <input
                id="vb-due"
                type="date"
                className="input mono"
                value={dueDate}
                onChange={(e) => {
                  setDueDate(e.target.value);
                  setDatesEdited(previous => ({...previous, due: true}));
                }}
              />
            </div>
            <div className="field">
              <label htmlFor="vb-currency">Currency</label>
              <select
                id="vb-currency"
                className="input mono"
                value={billCurrency}
                onChange={(e) => {
                  setBillCurrency(e.target.value);
                  if (e.target.value === "USD") setFxRate("1");
                }}
              >
                <option value="USD">USD</option>
                <option value="EUR">EUR</option>
                <option value="GBP">GBP</option>
                <option value="CAD">CAD</option>
                <option value="MXN">MXN</option>
                <option value="JPY">JPY</option>
                <option value="CHF">CHF</option>
              </select>
            </div>
            {billCurrency !== "USD" && (
              <div className="field">
                <label htmlFor="vb-fx-rate">FX Rate to USD</label>
                <input
                  id="vb-fx-rate"
                  type="text"
                  inputMode="decimal"
                  className="input mono"
                  placeholder="e.g. 1.10"
                  value={fxRate}
                  onChange={(e) => setFxRate(e.target.value)}
                  required
                />
              </div>
            )}
          </div>

          <ContactPickerField
            kind="vendors"
            label="Saved Vendor (Optional)"
            selectedId={vendorId}
            selectedName={vendorName}
            testId="bill-vendor-picker"
            onSelect={(vendor) => {
              setVendorId(vendor.id);
              setVendorName(vendor.name);
              if (vendor.defaultExpenseAccount && lines.length === 1) {
                setLines((prev) =>
                  prev.map((row, idx) =>
                    idx === 0 ? { ...row, account_code: vendor.defaultExpenseAccount! } : row,
                  ),
                );
              }
            }}
          />

          <div className="form-grid">
            <div className="field">
              <label htmlFor="vb-vendor-name">Vendor Name</label>
              <input
                id="vb-vendor-name"
                className="input"
                placeholder={defaultPayeePlaceholder}
                value={vendorName}
                onChange={(e) => setVendorName(e.target.value)}
                required
              />
            </div>
            {!isAgFarm && (
              <div className="field">
                <label htmlFor="vb-gr-id">Goods received on this bill (optional)</label>
                <SearchSelect
                  id="vb-gr-id"
                  value={receiptId}
                  onChange={chooseReceipt}
                  options={goodsReceiptOptions}
                  placeholder="Search by PO, part or date…"
                  emptyText="No goods receipts waiting for a bill"
                  testId="vendor-bill-goods-receipt"
                />
              </div>
            )}
            <div className="field">
              <label htmlFor="vb-desc">Summary Memo</label>
              <input
                id="vb-desc"
                className="input"
                value={description}
                onChange={(e) => setDescription(e.target.value)}
              />
            </div>
          </div>

          {!isAgFarm && receiptId.trim() && (
            <label style={{ display: "flex", alignItems: "center", gap: 6 }}>
              <input
                type="checkbox"
                checked={finalReceiptMatch}
                onChange={(e) => setFinalReceiptMatch(e.target.checked)}
              />
              <span>Final Receipt Match (sweep remaining 2110 GR/IR residual to 5100 PPV)</span>
            </label>
          )}

          <div className="card" style={{ margin: 0 }}>
            <div className="card-header">
              <span className="card-title">GL Distribution Lines</span>
              <button
                type="button"
                className="btn"
                onClick={() =>
                  setLines((prev) => [
                    ...prev,
                    {
                      id: `bl-${Date.now()}-${prev.length + 1}`,
                      account_code: defaultExpenseAccount,
                      amount: "0.00",
                      memo: "",
                      enterprise: "",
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
                  className="vendor-bill-distribution"
                >
                  <div className="field">
                    <label htmlFor={`vb-acct-${idx}`}>GL Account</label>
                    <AccountSearchSelect
                      id={`vb-acct-${idx}`}
                      accounts={coaAccounts}
                      value={line.account_code}
                      required={parseDecimal(line.amount) !== 0}
                      onChange={(code) =>
                        setLines((prev) =>
                          prev.map((r) =>
                            r.id === line.id ? { ...r, account_code: code } : r,
                          ),
                        )
                      }
                    />
                  </div>
                  <div className="field">
                    <label htmlFor={`vb-amt-${idx}`}>Amount ({billCurrency})</label>
                    <input
                      id={`vb-amt-${idx}`}
                      className="input mono num"
                      value={line.amount}
                      onChange={(e) =>
                        setLines((prev) =>
                          prev.map((r) => (r.id === line.id ? { ...r, amount: e.target.value } : r)),
                        )
                      }
                    />
                  </div>
                  <div className="field vendor-bill-distribution-memo">
                    <label htmlFor={`vb-memo-${idx}`}>Line Memo</label>
                    <input
                      id={`vb-memo-${idx}`}
                      className="input"
                      value={line.memo}
                      onChange={(e) =>
                        setLines((prev) =>
                          prev.map((r) => (r.id === line.id ? { ...r, memo: e.target.value } : r)),
                        )
                      }
                    />
                  </div>
                  <div className="field">
                    <label htmlFor={`vb-ent-${idx}`}>Enterprise</label>
                    <input
                      id={`vb-ent-${idx}`}
                      className="input"
                      placeholder="Optional"
                      value={line.enterprise}
                      onChange={(e) =>
                        setLines((prev) =>
                          prev.map((r) =>
                            r.id === line.id ? { ...r, enterprise: e.target.value } : r,
                          ),
                        )
                      }
                    />
                  </div>
                  <button
                    type="button"
                    className="btn btn-icon btn-ghost"
                    aria-label="Remove bill line"
                    disabled={lines.length <= 1}
                    onClick={() => setLines((prev) => prev.filter((r) => r.id !== line.id))}
                  >
                    <Trash2 size={13} />
                  </button>
                </div>
              ))}
            </div>
          </div>
        </fieldset>
      </form>
    </DrawerModal>
  );
}

export interface PayBillModalProps {
  open: boolean;
  onClose: () => void;
  bill: {
    id: string;
    vendor: string;
    vendorId?: string;
    amount: string;
    currency?: string;
    fxRateToFunctional?: string;
  } | null;
}

export function PayBillModal({ open, onClose, bill }: PayBillModalProps) {
  const { activeTenant, isLiveServerConnected, pushToast, reportApiError } = useAppState();
  const queryClient = useQueryClient();
  const [paymentId, setPaymentId] = useState("");
  const [date, setDate] = useState(todayIsoDate);
  const [amount, setAmount] = useState("0.00");
  const [fxRate, setFxRate] = useState("1");
  const accounts = usePostingAccounts(open);
  const [payFromAccount, setPayFromAccount] = useState("1100");
  const [reference, setReference] = useState("");
  const [submitting, setSubmitting] = useState(false);

  const billCurrency = (bill?.currency || "USD").toUpperCase();
  const isForeignBill = billCurrency !== "USD";

  useEffect(() => {
    if (!open || !bill) return;
    setPaymentId(`APPAY-${bill.id}-${Date.now().toString().slice(-4)}`);
    setDate(todayIsoDate());
    setAmount(parseDecimal(bill.amount).toFixed(2));
    setFxRate(bill.fxRateToFunctional && parseDecimal(bill.fxRateToFunctional) > 0 ? bill.fxRateToFunctional : "1");
    setReference(`Bill payment ${bill.vendor}`);
  }, [open, bill]);

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!bill) return;
    const payment = accounts.find(a => a.code === payFromAccount && paymentRoles.includes(a.role));
    if (isLiveServerConnected && !payment) return;
    const amtNum = parseDecimal(amount);
    if (amtNum <= 0) {
      pushToast({ tone: "warn", title: "Payment amount must be positive" });
      return;
    }

    if (isForeignBill && parseDecimal(fxRate) <= 0) {
      pushToast({ tone: "warn", title: `FX rate to USD must be positive for ${billCurrency} payments` });
      return;
    }

    if (!isLiveServerConnected) {
      pushToast({ tone: "info", title: "Not saved", detail: "Bomcad isn't connected to your company." });
      onClose();
      return;
    }

    setSubmitting(true);
    try {
      await bomcadApi.booksOp(activeTenant, "books.bills.pay", {
        payment_id: paymentId.trim(),
        bill_id: bill.id,
        ...(bill.vendorId ? { vendor_id: bill.vendorId } : {}),
        date,
        amount: amtNum.toFixed(2),
        ...(isForeignBill ? { currency: billCurrency, fx_rate_to_functional: fxRate.trim() } : {}),
        pay_from_account: payFromAccount,
        reference: reference.trim(),
      });
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["books-bills", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["books-checks", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["statements", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] }),
      ]);
      pushToast({
        tone: "ok",
        title: `Paid the ${bill.vendor} bill (${formatMoney(amtNum)})`,
        detail: payment && `Paid from ${accountLabel(payment)}.`,
      });
      onClose();
    } catch (err) {
      reportApiError(`Pay the ${bill.vendor} bill`, err);
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <DrawerModal
      open={open && Boolean(bill)}
      onClose={onClose}
      title="Pay bill"
      subtitle={bill ? `${bill.vendor} · ${formatMoney(bill.amount, billCurrency)}` : undefined}
      width="sm"
      testId="pay-bill-drawer"
      footer={
        <>
          <button type="button" className="btn" onClick={onClose}>
            Cancel
          </button>
          <button
            type="submit"
            form="pay-bill-form"
            className="btn btn-primary"
            disabled={submitting}
          >
            {submitting ? "Posting Payment…" : `Pay ${formatMoney(amount, billCurrency)}`}
          </button>
        </>
      }
    >
      <form
        id="pay-bill-form"
        onSubmit={(e) => void handleSubmit(e)}
        style={{ display: "flex", flexDirection: "column", gap: 10 }}
      >
        <div className="field">
          <label htmlFor="pb-date">Payment Date</label>
          <input
            id="pb-date"
            type="date"
            className="input mono"
            value={date}
            onChange={(e) => setDate(e.target.value)}
            required
          />
        </div>
        <div className="field">
          <label htmlFor="pb-amt">Amount ({billCurrency})</label>
          <input
            id="pb-amt"
            className="input mono num"
            value={amount}
            onChange={(e) => setAmount(e.target.value)}
            required
          />
        </div>
        {isForeignBill && (
          <div className="field">
            <label htmlFor="pb-fx-rate">Settlement FX Rate ({billCurrency} → USD)</label>
            <input
              id="pb-fx-rate"
              type="text"
              inputMode="decimal"
              className="input mono"
              placeholder="e.g. 1.12"
              value={fxRate}
              onChange={(e) => setFxRate(e.target.value)}
              required
            />
          </div>
        )}
        <div className="field">
          <label htmlFor="pb-acct">Pay from</label>
          <PostingAccountSelect id="pb-acct" accounts={accounts} roles={paymentRoles}
            value={payFromAccount} onChange={(e) => setPayFromAccount(e.target.value)} />
        </div>
        <div className="field">
          <label htmlFor="pb-ref">Reference / ACH / Check #</label>
          <input
            id="pb-ref"
            className="input"
            value={reference}
            onChange={(e) => setReference(e.target.value)}
          />
        </div>
      </form>
    </DrawerModal>
  );
}

export interface VendorTaxProfileModalProps {
  open: boolean;
  onClose: () => void;
}

export function VendorTaxProfileModal({ open, onClose }: VendorTaxProfileModalProps) {
  const { activeTenant, isLiveServerConnected, pushToast, reportApiError } = useAppState();
  const queryClient = useQueryClient();

  const [vendorId, setVendorId] = useState("");
  const [legalName, setLegalName] = useState("");
  const [tinOrEin, setTinOrEin] = useState("");
  const [entityType, setEntityType] = useState("sole_prop");
  const [formType, setFormType] = useState<"nec" | "misc_rent">("nec");
  const [isAttorneyOrMedical, setIsAttorneyOrMedical] = useState(false);
  const [w9OnFile, setW9OnFile] = useState(true);
  const [address, setAddress] = useState("");
  const [submitting, setSubmitting] = useState(false);

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    const payload = {
      vendor_id: vendorId.trim() || contactIdForName("vendors", legalName),
      legal_name: legalName.trim(),
      tin_or_ein: tinOrEin.trim(),
      entity_type: entityType,
      track_1099: true,
      form_1099_type: formType,
      is_attorney_or_medical: isAttorneyOrMedical,
      address: address.trim() || undefined,
      w9_on_file: w9OnFile,
    };

    if (!isLiveServerConnected) {
      pushToast({ tone: "info", title: "Not saved", detail: "Bomcad isn't connected to your company." });
      onClose();
      return;
    }

    setSubmitting(true);
    try {
      await bomcadApi.booksOp(activeTenant, "books.vendors.tax_profile.upsert", payload);
      await queryClient.invalidateQueries({ queryKey: ["books-1099", activeTenant] });
      pushToast({
        tone: "ok",
        title: `Saved 1099 W-9 Tax Profile for ${payload.legal_name}`,
        detail: `Entity: ${entityType} · Form: ${formType === "misc_rent" ? "1099-MISC Box 1" : "1099-NEC Box 1"}.`,
      });
      onClose();
    } catch (err) {
      reportApiError("Save vendor W-9 profile", err);
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <DrawerModal
      open={open}
      onClose={onClose}
      title="Vendor W-9 & 1099 Tax Profile"
      subtitle="Tracks TIN/EIN, entity exemption rules (S/C-Corp vs attorney/medical), and 1099-NEC / MISC Box 1"
      width="md"
      testId="vendor-w9-drawer"
      footer={
        <>
          <button type="button" className="btn" onClick={onClose}>
            Cancel
          </button>
          <button
            type="submit"
            form="vendor-w9-form"
            className="btn btn-primary"
            disabled={submitting}
          >
            {submitting ? "Saving…" : "Save W-9 Tax Profile"}
          </button>
        </>
      }
    >
      <form
        id="vendor-w9-form"
        onSubmit={(e) => void handleSubmit(e)}
        style={{ display: "flex", flexDirection: "column", gap: 10 }}
      >
        <ContactPickerField
          kind="vendors"
          label="Saved Vendor (Optional)"
          selectedId={vendorId}
          selectedName={legalName}
          testId="w9-vendor-picker"
          onSelect={(vendor) => {
            setVendorId(vendor.id);
            setLegalName(vendor.name);
            if (vendor.taxIdTin) setTinOrEin(vendor.taxIdTin);
            if (vendor.form1099Type === "misc_rent" || vendor.form1099Type === "nec") {
              setFormType(vendor.form1099Type);
            }
          }}
        />
        <div className="form-grid">
          <div className="field">
            <label htmlFor="w9-name">Legal Name (per W-9)</label>
            <input
              id="w9-name"
              className="input"
              value={legalName}
              onChange={(e) => setLegalName(e.target.value)}
              required
            />
          </div>
          <div className="field">
            <label htmlFor="w9-tin">TIN / EIN</label>
            <input
              id="w9-tin"
              className="input mono"
              placeholder="XX-XXXXXXX"
              value={tinOrEin}
              onChange={(e) => setTinOrEin(e.target.value)}
              required
            />
          </div>
          <div className="field">
            <label htmlFor="w9-entity">Entity Type</label>
            <select
              id="w9-entity"
              className="select"
              value={entityType}
              onChange={(e) => setEntityType(e.target.value)}
            >
              <option value="individual">Individual</option>
              <option value="sole_prop">Sole Proprietorship</option>
              <option value="partnership">Partnership</option>
              <option value="llc">LLC (Non-Corporate)</option>
              <option value="s_corp">S-Corporation (Exempt unless Attorney/Medical)</option>
              <option value="c_corp">C-Corporation (Exempt unless Attorney/Medical)</option>
            </select>
          </div>
          <div className="field">
            <label htmlFor="w9-form">IRS 1099 Form</label>
            <select
              id="w9-form"
              className="select"
              value={formType}
              onChange={(e) => setFormType(e.target.value === "misc_rent" ? "misc_rent" : "nec")}
            >
              <option value="nec">Form 1099-NEC Box 1 (Contractors)</option>
              <option value="misc_rent">Form 1099-MISC Box 1 (Cash Rent)</option>
            </select>
          </div>
        </div>
        <div className="field">
          <label htmlFor="w9-addr">Mailing Address</label>
          <input
            id="w9-addr"
            className="input"
            placeholder="Street, City, ST ZIP"
            value={address}
            onChange={(e) => setAddress(e.target.value)}
          />
        </div>
        <label style={{ display: "flex", alignItems: "center", gap: 6 }}>
          <input
            type="checkbox"
            checked={w9OnFile}
            onChange={(e) => setW9OnFile(e.target.checked)}
          />
          <span>Signed Form W-9 on file</span>
        </label>
        <label style={{ display: "flex", alignItems: "center", gap: 6 }}>
          <input
            type="checkbox"
            checked={isAttorneyOrMedical}
            onChange={(e) => setIsAttorneyOrMedical(e.target.checked)}
          />
          <span>Attorney / Medical Provider (Reportable even if S-Corp/C-Corp)</span>
        </label>
      </form>
    </DrawerModal>
  );
}

export interface NachaAchModalProps {
  open: boolean;
  onClose: () => void;
}

export function NachaAchModal({ open, onClose }: NachaAchModalProps) {
  const { activeTenant, activeTenantObj, isLiveServerConnected, pushToast, reportApiError } =
    useAppState();
  const [destRouting, setDestRouting] = useState("021000021");
  const [originId, setOriginId] = useState("123456789");
  const [bankName, setBankName] = useState("FIRST NATIONAL BANK");
  const [companyName, setCompanyName] = useState(
    () => (activeTenantObj?.legal_name || "BOMCAD PAYER").slice(0, 16).toUpperCase(),
  );
  const [vendorName, setVendorName] = useState("VENDOR ACH PAYEE");
  const [vendorRouting, setVendorRouting] = useState("021000021");
  const [vendorAccount, setVendorAccount] = useState("000123456789");
  const [amount, setAmount] = useState("1250.00");
  const [effectiveDate, setEffectiveDate] = useState(todayIsoDate);
  const [downloading, setDownloading] = useState(false);

  const handleGenerateNacha = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!isLiveServerConnected) {
      pushToast({
        tone: "info",
        title: "NACHA ACH payment file prepared",
        detail: "Connect to your workspace to generate a NACHA ACH payment file.",
      });
      onClose();
      return;
    }

    setDownloading(true);
    try {
      const nowIso = `${effectiveDate}T12:00:00`;
      const payload = {
        immediate_destination: destRouting.trim(),
        immediate_origin: originId.trim(),
        immediate_destination_name: bankName.trim(),
        immediate_origin_name: companyName.trim(),
        file_creation_datetime: nowIso,
        batches: [
          {
            sec_code: "CCD",
            company_name: companyName.trim().slice(0, 16),
            company_id: originId.trim().slice(0, 10),
            company_entry_description: "VENDORPAY",
            effective_entry_date: effectiveDate,
            originating_dfi_id: destRouting.trim(),
            entries: [
              {
                transaction_code: "checking_credit",
                receiving_dfi_routing: vendorRouting.trim(),
                dfi_account_number: vendorAccount.trim(),
                amount: parseDecimal(amount).toFixed(2),
                individual_id: "V-ACH-01",
                individual_name: vendorName.trim().slice(0, 22),
              },
            ],
          },
        ],
      };
      const file = await bomcadApi.downloadNacha(activeTenant, payload, {
        company: activeTenantObj?.companies?.[0],
      });
      triggerBlobDownload(file.blob, file.filename);
      pushToast({
        tone: "ok",
        title: `Downloaded NACHA ACH file ${file.filename}`,
        detail: "Ready to upload to your bank's ACH portal.",
      });
      onClose();
    } catch (err) {
      reportApiError("Generate NACHA ACH file", err);
    } finally {
      setDownloading(false);
    }
  };

  return (
    <DrawerModal
      open={open}
      onClose={onClose}
      title="Download NACHA ACH Vendor Payment File"
      subtitle="Standard NACHA ACH payment file with ABA routing validation"
      width="md"
      testId="nacha-ach-drawer"
      footer={
        <>
          <button type="button" className="btn" onClick={onClose}>
            Cancel
          </button>
          <button
            type="submit"
            form="nacha-ach-form"
            className="btn btn-primary"
            disabled={downloading}
          >
            <Download size={13} />
            <span>{downloading ? "Generating…" : "Download NACHA .ach"}</span>
          </button>
        </>
      }
    >
      <form
        id="nacha-ach-form"
        onSubmit={(e) => void handleGenerateNacha(e)}
        style={{ display: "flex", flexDirection: "column", gap: 10 }}
      >
        <div className="form-grid">
          <div className="field">
            <label htmlFor="ach-dest-aba">Originating Bank ABA (9 digits)</label>
            <input
              id="ach-dest-aba"
              className="input mono"
              value={destRouting}
              onChange={(e) => setDestRouting(e.target.value)}
              required
            />
          </div>
          <div className="field">
            <label htmlFor="ach-origin-id">Company EIN / Origin ID</label>
            <input
              id="ach-origin-id"
              className="input mono"
              value={originId}
              onChange={(e) => setOriginId(e.target.value)}
              required
            />
          </div>
          <div className="field">
            <label htmlFor="ach-bank-name">Originating Bank Name</label>
            <input
              id="ach-bank-name"
              className="input"
              value={bankName}
              onChange={(e) => setBankName(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="ach-co-name">Company Name</label>
            <input
              id="ach-co-name"
              className="input"
              value={companyName}
              onChange={(e) => setCompanyName(e.target.value)}
            />
          </div>
        </div>
        <div className="form-grid">
          <div className="field">
            <label htmlFor="ach-v-name">Payee / Vendor Name</label>
            <input
              id="ach-v-name"
              className="input"
              value={vendorName}
              onChange={(e) => setVendorName(e.target.value)}
              required
            />
          </div>
          <div className="field">
            <label htmlFor="ach-v-aba">Payee ABA Routing (9 digits)</label>
            <input
              id="ach-v-aba"
              className="input mono"
              value={vendorRouting}
              onChange={(e) => setVendorRouting(e.target.value)}
              required
            />
          </div>
          <div className="field">
            <label htmlFor="ach-v-acct">Payee Checking Account #</label>
            <input
              id="ach-v-acct"
              className="input mono"
              value={vendorAccount}
              onChange={(e) => setVendorAccount(e.target.value)}
              required
            />
          </div>
          <div className="field">
            <label htmlFor="ach-amt">ACH Credit Amount ($)</label>
            <input
              id="ach-amt"
              className="input mono num"
              value={amount}
              onChange={(e) => setAmount(e.target.value)}
              required
            />
          </div>
          <div className="field">
            <label htmlFor="ach-eff-date">Effective Entry Date</label>
            <input
              id="ach-eff-date"
              type="date"
              className="input mono"
              value={effectiveDate}
              onChange={(e) => setEffectiveDate(e.target.value)}
            />
          </div>
        </div>
      </form>
    </DrawerModal>
  );
}
