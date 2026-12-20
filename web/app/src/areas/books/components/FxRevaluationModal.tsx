import React, { useEffect, useRef, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { ArrowRightLeft, Plus, Trash2 } from "lucide-react";
import { DrawerModal } from "../../../components/DrawerModal";
import { bomcadApi } from "../../../api/client";
import {
  formatMoney,
  formatShortDate,
  parseStrictDecimalString,
  todayIsoDate,
} from "../../../lib/format";
import { useAppState } from "../../../state/AppStateContext";

export interface FxRevaluationModalProps {
  open: boolean;
  onClose: () => void;
  functionalCurrency?: string;
  suggestedCurrencies?: string[];
  onCompleted?: () => void;
}

interface FxRateRow {
  currency: string;
  rate: string;
}

interface FxRevalResponse {
  period_end?: string;
  functional_currency?: string;
  items?: Array<{
    invoice_id?: string;
    subledger?: string;
    foreign_currency?: string;
    open_foreign_amount?: string;
    carrying_functional_amount?: string;
    revalued_functional_amount?: string;
    unrealized_gain_loss?: string;
  }>;
  net_unrealized_gain_loss?: string;
  revaluation_journal?: { entry?: { id?: string } } | null;
  reversal_journal?: { entry?: { id?: string; posting_date?: string } } | null;
}

function defaultPeriodEndDate(): string {
  const today = new Date();
  const lastOfMonth = new Date(today.getFullYear(), today.getMonth() + 1, 0);
  const yyyy = lastOfMonth.getFullYear();
  const mm = String(lastOfMonth.getMonth() + 1).padStart(2, "0");
  const dd = String(lastOfMonth.getDate()).padStart(2, "0");
  return `${yyyy}-${mm}-${dd}`;
}

export function FxRevaluationModal({
  open,
  onClose,
  functionalCurrency = "USD",
  suggestedCurrencies,
  onCompleted,
}: FxRevaluationModalProps) {
  const { activeTenant, isLiveServerConnected, pushToast, reportApiError } = useAppState();
  const queryClient = useQueryClient();
  const funcCcy = (functionalCurrency || "USD").trim().toUpperCase();

  const [periodEnd, setPeriodEnd] = useState(defaultPeriodEndDate);
  const [rows, setRows] = useState<FxRateRow[]>([{ currency: "EUR", rate: "" }]);
  const [autoReverse, setAutoReverse] = useState(true);
  const [submitting, setSubmitting] = useState(false);
  const [validationError, setValidationError] = useState("");
  const [result, setResult] = useState<FxRevalResponse | null>(null);
  const wasOpenRef = useRef(false);

  useEffect(() => {
    const justOpened = open && !wasOpenRef.current;
    wasOpenRef.current = open;
    if (!justOpened) return;
    setValidationError("");
    setResult(null);
    const foreign = (suggestedCurrencies ?? [])
      .map((c) => c.trim().toUpperCase())
      .filter((c, i, arr) => c.length === 3 && c !== funcCcy && arr.indexOf(c) === i);
    if (foreign.length > 0) {
      setRows(foreign.map((currency) => ({ currency, rate: "" })));
    } else {
      setRows([{ currency: funcCcy === "EUR" ? "USD" : "EUR", rate: "" }]);
    }
  }, [open, funcCcy, suggestedCurrencies]);

  const updateRow = (index: number, patch: Partial<FxRateRow>) => {
    setValidationError("");
    setRows((prev) => prev.map((r, i) => (i === index ? { ...r, ...patch } : r)));
  };

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    setValidationError("");
    if (!/^\d{4}-\d{2}-\d{2}$/.test(periodEnd.trim())) {
      setValidationError("Enter a valid month-end date (YYYY-MM-DD).");
      return;
    }
    const rates: Record<string, string> = {};
    for (const row of rows) {
      const code = row.currency.trim().toUpperCase();
      const rateStr = row.rate.trim();
      if (!code && !rateStr) continue;
      if (!/^[A-Z]{3}$/.test(code)) {
        setValidationError(`Currency code '${row.currency}' must be a 3-letter ISO code (e.g. EUR).`);
        return;
      }
      if (code === funcCcy) {
        setValidationError(`Skip ${funcCcy}; enter only foreign currencies to revalue into ${funcCcy}.`);
        return;
      }
      const parsed = parseStrictDecimalString(rateStr, 6);
      if (!parsed || Number(parsed) <= 0) {
        setValidationError(`Enter a positive closing FX rate for ${code} (1 ${code} = ? ${funcCcy}).`);
        return;
      }
      rates[code] = parsed;
    }
    if (Object.keys(rates).length === 0) {
      setValidationError("Enter at least one foreign currency and closing spot rate.");
      return;
    }

    setSubmitting(true);
    try {
      if (!isLiveServerConnected) {
        pushToast({
          tone: "info",
          title: "Connect to your company to post FX revaluation",
        });
        return;
      }
      const res = await bomcadApi.booksOp<FxRevalResponse>(
        activeTenant,
        "books.fx.revalue",
        {
          period_end: periodEnd.trim(),
          rates,
          auto_reverse_next_period: autoReverse,
          sign_off: { confirmed: true },
        },
      );
      setResult(res);
      for (const key of [
        "statements",
        "books-overview",
        "books-bills",
        "books-invoices",
        "books-journals",
        "overview",
      ]) {
        void queryClient.invalidateQueries({ queryKey: [key, activeTenant] });
      }
      onCompleted?.();
      const count = res.items?.length ?? 0;
      pushToast({
        tone: "ok",
        title: count > 0 ? `Revalued ${count} open foreign balance${count === 1 ? "" : "s"}` : "No unrealized FX difference to post",
        detail: res.revaluation_journal?.entry?.id
          ? `Posted ${res.revaluation_journal.entry.id} as of ${formatShortDate(periodEnd, true)}`
          : `Checked as of ${formatShortDate(periodEnd, true)}`,
      });
    } catch (err) {
      reportApiError("Revalue foreign balances", err);
    } finally {
      setSubmitting(false);
    }
  };

  const netGainLoss = result?.net_unrealized_gain_loss;

  return (
    <DrawerModal
      open={open}
      onClose={onClose}
      width="sm"
      title="Revalue foreign balances (FX)"
      subtitle={`Mark open foreign-currency AP & AR to closing ${funcCcy} spot rates`}
      footer={
        <>
          <button type="button" className="btn" onClick={onClose} disabled={submitting}>
            {result ? "Done" : "Cancel"}
          </button>
          <button
            type="submit"
            form="fx-reval-form"
            className="btn btn-primary"
            disabled={submitting}
            data-testid="submit-fx-reval-btn"
          >
            <ArrowRightLeft size={13} />
            <span>{submitting ? "Revaluing…" : "Post FX revaluation"}</span>
          </button>
        </>
      }
    >
      <form id="fx-reval-form" onSubmit={(e) => void handleSubmit(e)} style={{ display: "flex", flexDirection: "column", gap: 14 }}>
        <div className="field">
          <label htmlFor="fx-period-end">Period-end valuation date</label>
          <input
            id="fx-period-end"
            type="date"
            className="input mono"
            value={periodEnd}
            onChange={(e) => setPeriodEnd(e.target.value)}
            required
          />
          <span className="cell-muted" style={{ fontSize: "var(--text-xs)" }}>
            Open foreign AP bills and AR invoices dated on or before {periodEnd || todayIsoDate()} are revalued.
          </span>
        </div>

        <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
          <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
            <span style={{ fontSize: "var(--text-sm)", fontWeight: 500 }}>
              Closing spot rates (1 foreign unit → {funcCcy})
            </span>
            <button
              type="button"
              className="btn-link"
              onClick={() => setRows((prev) => [...prev, { currency: "", rate: "" }])}
            >
              <Plus size={12} style={{ verticalAlign: "-1px" }} /> Add currency
            </button>
          </div>
          {rows.map((row, idx) => (
            <div key={idx} style={{ display: "grid", gridTemplateColumns: "92px 1fr auto", gap: 8, alignItems: "center" }}>
              <input
                type="text"
                className="input mono"
                maxLength={3}
                aria-label={`Foreign currency ${idx + 1}`}
                placeholder="EUR"
                value={row.currency}
                onChange={(e) => updateRow(idx, { currency: e.target.value.toUpperCase() })}
                required
              />
              <input
                type="text"
                inputMode="decimal"
                className="input mono"
                aria-label={`Closing rate for ${row.currency || "currency"}`}
                placeholder={`1 ${row.currency || "EUR"} = ? ${funcCcy} (e.g. 1.12)`}
                value={row.rate}
                onChange={(e) => updateRow(idx, { rate: e.target.value })}
                required
              />
              {rows.length > 1 && (
                <button
                  type="button"
                  className="btn btn-ghost"
                  aria-label="Remove currency row"
                  onClick={() => setRows((prev) => prev.filter((_, i) => i !== idx))}
                >
                  <Trash2 size={13} />
                </button>
              )}
            </div>
          ))}
        </div>

        <label style={{ display: "inline-flex", alignItems: "flex-start", gap: 8, fontSize: "var(--text-sm)", cursor: "pointer" }}>
          <input
            type="checkbox"
            checked={autoReverse}
            onChange={(e) => setAutoReverse(e.target.checked)}
            style={{ marginTop: 2 }}
          />
          <span>
            Auto-reverse unrealized FX entry on the 1st of the next period
            <span className="cell-muted" style={{ display: "block", fontSize: "var(--text-xs)" }}>
              Standard GAAP month-end practice so settlement posts clean realized FX gain/loss.
            </span>
          </span>
        </label>

        {validationError && (
          <div className="banner banner-err" role="alert">
            <span>{validationError}</span>
          </div>
        )}

        {result && (
          <div className="banner banner-ok" style={{ flexDirection: "column", alignItems: "stretch", gap: 6 }} data-testid="fx-reval-result">
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "baseline" }}>
              <strong>FX revaluation posted</strong>
              {netGainLoss !== undefined && (
                <strong className="mono">{formatMoney(netGainLoss, funcCcy)} net unrealized</strong>
              )}
            </div>
            <div className="mono" style={{ fontSize: "var(--text-xs)" }}>
              {result.revaluation_journal?.entry?.id
                ? `Journal ${result.revaluation_journal.entry.id}`
                : "No adjustment entry needed (balances already at closing rate)"}
              {result.reversal_journal?.entry?.id
                ? ` · Auto-reversal ${result.reversal_journal.entry.id} (${result.reversal_journal.entry.posting_date ?? ""})`
                : ""}
            </div>
            {(result.items?.length ?? 0) > 0 && (
              <div style={{ display: "flex", flexDirection: "column", gap: 4, marginTop: 4 }}>
                {result.items!.map((item, i) => (
                  <div key={i} style={{ display: "flex", justifyContent: "space-between", fontSize: "var(--text-xs)" }}>
                    <span className="mono">
                      {item.invoice_id} ({item.open_foreign_amount} {item.foreign_currency})
                    </span>
                    <span className="mono">
                      {item.unrealized_gain_loss ? formatMoney(item.unrealized_gain_loss, funcCcy) : "—"}
                    </span>
                  </div>
                ))}
              </div>
            )}
          </div>
        )}
      </form>
    </DrawerModal>
  );
}
