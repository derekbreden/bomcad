import { PostingAccountSelect, usePostingAccounts, accountLabel, depositRoles } from "./PostingAccountSelect";
import React, { useEffect, useRef, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { CreditCard, ExternalLink, Link2 } from "lucide-react";
import { bomcadApi } from "../../../api/client";
import { DrawerModal } from "../../../components/DrawerModal";
import { formatMoney, parseDecimal, todayIsoDate } from "../../../lib/format";
import { useAppState } from "../../../state/AppStateContext";
import { sampleWork } from "../../issues/work";
import type { InvoiceModalInvoiceSummary } from "./InvoiceModals";

export interface RecordPaymentModalProps {
  open: boolean;
  onClose: () => void;
  invoice: InvoiceModalInvoiceSummary | null;
  linkOnly?: boolean;
  onPosted: (date: string) => void;
  useCredit?: () => void;
  onPaidPreview?: (invoiceId: string, paidAmount: number) => void;
}

export function RecordPaymentModal({
  open,
  onClose,
  invoice,
  linkOnly = false,
  useCredit,
  onPaidPreview,
  onPosted,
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
  const [amount, setAmount] = useState("");
  const accounts = usePostingAccounts(open && !sampleWork && !linkOnly);
  const [depositAccount, setDepositAccount] = useState("1100");
  const [tipAmount, setTipAmount] = useState("0.00");
  const [reference, setReference] = useState("");
  const [submitting, setSubmitting] = useState(false);
  const recording = useRef(false);

  // Payment Link (Stripe / Square)
  const [provider, setProvider] = useState<"stripe" | "square">("stripe");
  const [customerEmail, setCustomerEmail] = useState("");
  const [generatedLink, setGeneratedLink] = useState<string | null>(null);
  const [generatingLink, setGeneratingLink] = useState(false);

  useEffect(() => {
    if (!open || !invoice) return;
    setPaymentId(`PAY-${invoice.id}-${Date.now().toString().slice(-4)}`);
    setDate(invoice.issueDate && invoice.issueDate > todayIsoDate() ? invoice.issueDate : todayIsoDate());
    setAmount(linkOnly || sampleWork ? parseDecimal(invoice.balanceDue || invoice.total).toFixed(2) : "");
    setTipAmount("0.00");
    setReference(`Payment for ${invoice.id}`);
    setGeneratedLink(invoice.paymentLinkUrl ?? null);
  }, [open, invoice, linkOnly]);

  const handleRecordPayment = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!invoice || linkOnly || recording.current) return;
    const deposit = accounts.find(a => a.code === depositAccount && depositRoles.includes(a.role));
    if (!sampleWork && isLiveServerConnected && !deposit) return;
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

    if (sampleWork || isLiveServerConnected) {
      recording.current = true;
      setSubmitting(true);
      try {
        if (sampleWork) (await sampleWork).collect(invoice.id, date, amtNum.toFixed(2));
        else await bomcadApi.booksOp(activeTenant, "books.payments.collect", payload);
        await Promise.all([
          queryClient.invalidateQueries({ queryKey: ["books-invoices", activeTenant] }),
          queryClient.invalidateQueries({ queryKey: ["books-undeposited", activeTenant] }),
          queryClient.invalidateQueries({ queryKey: ["statements", activeTenant] }),
          queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] }),
        ]);
        pushToast({
          tone: "ok",
          title: `Recorded ${formatMoney(amtNum)} on ${invoice.id}`,
          detail: deposit ? `Deposited into ${accountLabel(deposit)}.` : "Sample payment",
        });
        onPosted(date);
        onClose();
      } catch (err) {
        reportApiError(`Record payment on ${invoice.id}`, err);
      } finally {
        recording.current = false;
        setSubmitting(false);
      }
      return;
    }

    onPaidPreview?.(invoice.id, amtNum);
    pushToast({ tone: "info", title: "Not saved", detail: "Bomcad isn't connected to your company." });
    onClose();
  };

  const handleGeneratePaymentLink = async () => {
    if (!invoice || !linkOnly || generatingLink) return;
    if (!isLiveServerConnected) {
      pushToast({
        tone: "warn",
        title: "Connect to your workspace to create payment links",
        detail: "Payment links require a connected workspace with Stripe or Square configured.",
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
          title: `Created ${provider.toUpperCase()} payment link`,
          detail: checkoutUrl,
        });
      }
    } catch (err) {
      reportApiError(`Create ${provider} payment link`, err);
    } finally {
      setGeneratingLink(false);
    }
  };

  const busy = submitting || generatingLink;
  const dismiss = () => {
    if (!busy && !recording.current) onClose();
  };

  return (
    <DrawerModal
      open={open && Boolean(invoice)}
      onClose={dismiss}
      title={linkOnly ? "Payment link" : sampleWork ? "Record sample payment" : "Record payment"}
      subtitle={
        invoice
          ? `${invoice.id} · ${invoice.customer} · Open ${formatMoney(invoice.balanceDue)}`
          : undefined
      }
      width="md"
      testId="record-payment-drawer"
      footer={
        <>
          <button type="button" className="btn" onClick={dismiss} disabled={busy}>
            Cancel
          </button>
          {!linkOnly && <button
            type="submit"
            form="record-payment-form"
            className="btn btn-primary"
            disabled={submitting || parseDecimal(amount) <= 0}
            data-testid="submit-record-payment-btn"
          >
            {submitting ? "Posting payment…" : amount.trim() ? `Record payment (${formatMoney(amount)})` : "Record payment"}
          </button>}
        </>
      }
    >
      {invoice && (
        <div style={{ display: "flex", flexDirection: "column", gap: 14 }}>
          {useCredit && !linkOnly && <button type="button" className="btn-link" onClick={useCredit} disabled={submitting}>
            Use {invoice.customer}’s available credit
          </button>}
          {!linkOnly && <form
            id="record-payment-form"
            onSubmit={(e) => void handleRecordPayment(e)}
            style={{ display: "flex", flexDirection: "column", gap: 10 }}
          >
            <div className="form-grid">
              <div className="field">
                <label htmlFor="pay-date">Payment Date</label>
                <input
                  id="pay-date"
                  min={sampleWork ? invoice.issueDate : undefined}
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
                  inputMode="decimal"
                  className="input mono num"
                  value={amount}
                  onChange={(e) => setAmount(e.target.value)}
                  required
                />
              </div>
              {!sampleWork && <>
              <div className="field">
                <label htmlFor="pay-acct">Deposit into</label>
                <PostingAccountSelect id="pay-acct" accounts={accounts} roles={depositRoles}
                  value={depositAccount} onChange={(e) => setDepositAccount(e.target.value)} />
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
              </>}
            </div>
          </form>}

          {linkOnly && !sampleWork && <div className="card" style={{ margin: 0 }}>
            <div className="card-header">
              <span className="card-title">
                <Link2 size={13} />
                <span>Hosted Checkout Payment Link (Stripe / Square)</span>
              </span>
            </div>
            <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 8 }}>
              <div className="form-grid">
                <div className="field">
                  <label htmlFor="pay-link-amount">Amount to request ($)</label>
                  <input id="pay-link-amount" inputMode="decimal" className="input mono num" value={amount}
                    onChange={e => setAmount(e.target.value)} />
                </div>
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
                    {generatingLink ? "Creating Link…" : "Create Payment Link"}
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
                    <span>Open Payment Link</span>
                  </a>
                )}
              </div>
            </div>
          </div>}
        </div>
      )}
    </DrawerModal>
  );
}
