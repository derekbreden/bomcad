import { useMemo, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { bomcadApi } from "../../../api/client";
import { countOf, formatMoney, parseDecimal, todayIsoDate } from "../../../lib/format";
import {
  LOCAL_JURISDICTION_PRESETS,
  US_STATES_TAX_TABLE,
  getUsStateInfo,
  type UsStateTaxInfo,
} from "../../../lib/states";
import { useAppState } from "../../../state/AppStateContext";

function nexusThreshold(info: UsStateTaxInfo): string {
  if (info.economicThresholdSales === null) return "No statewide sales tax";
  const sales = `$${info.economicThresholdSales.toLocaleString("en-US")} in sales`;
  if (info.economicThresholdTx === null) return sales;
  return `${sales} ${info.code === "NY" ? "and" : "or"} ${info.economicThresholdTx} sales`;
}

/** Sales tax on a sale shipped to any state, and where this year's sales cross a state's nexus line. */
export function SalesTaxPanel() {
  const { activeTenant, activeTenantObj, isLiveServerConnected, liveAuthenticated, reportApiError } = useAppState();
  const year = new Date().getFullYear();
  const [stateCode, setStateCode] = useState("IA");
  const [localId, setLocalId] = useState("");
  const [amount, setAmount] = useState("");
  const [checkResult, setCheckResult] = useState<string | null>(null);
  const [checking, setChecking] = useState(false);

  const summaryQuery = useQuery({
    queryKey: ["nexus-summary", activeTenant, year],
    queryFn: () => bomcadApi.getNexusSummary(activeTenant, { year, company: activeTenantObj?.companies?.[0] }),
    enabled: liveAuthenticated,
    retry: false,
  });
  const stateRows = Array.isArray(summaryQuery.data?.states) ? summaryQuery.data.states : [];

  const info = getUsStateInfo(stateCode) ?? US_STATES_TAX_TABLE[0];
  const locals = useMemo(() => LOCAL_JURISDICTION_PRESETS.filter((p) => p.state === info.code), [info.code]);
  const local = locals.find((p) => p.id === localId) ?? null;
  const ratePct = local ? local.combinedRatePct : info.typicalCombinedRatePct;
  const tax = parseDecimal(amount) * (ratePct / 100);

  const handleCheckNexus = async () => {
    if (!isLiveServerConnected) return;
    setChecking(true);
    try {
      const report = await bomcadApi.evaluateNexus(activeTenant, {
        as_of: todayIsoDate(),
        sales: [{ state: info.code, date: todayIsoDate(), amount: amount || "0", transaction_count: 1 }],
      });
      const over = Array.isArray(report.exceeded_states) ? report.exceeded_states.map(String).filter(Boolean) : [];
      setCheckResult(over.length > 0 ? `Over the nexus line in ${over.join(", ")}` : "Under the nexus line in every state");
    } catch (err) {
      reportApiError("Check economic nexus", err);
    } finally {
      setChecking(false);
    }
  };

  return (
    <section className="card" data-testid="sales-tax-nexus-card">
      <div className="card-header">
        <h2 className="card-title">Sales tax</h2>
      </div>
      <div className="card-body books-drawer-form">
        <div className="form-grid">
          <div className="field">
            <label htmlFor="tax-state">Ship-to state</label>
            <select
              id="tax-state"
              className="select"
              data-testid="tax-state-select"
              value={stateCode}
              onChange={(e) => {
                setStateCode(e.target.value);
                setLocalId("");
              }}
            >
              {US_STATES_TAX_TABLE.map((s) => (
                <option key={s.code} value={s.code}>
                  {s.name} ({s.typicalCombinedRatePct.toFixed(2)}% average)
                </option>
              ))}
            </select>
          </div>
          {locals.length > 0 && (
            <div className="field">
              <label htmlFor="tax-local-preset">City or county</label>
              <select id="tax-local-preset" className="select" value={localId} onChange={(e) => setLocalId(e.target.value)}>
                <option value="">Statewide average ({info.typicalCombinedRatePct.toFixed(3)}%)</option>
                {locals.map((p) => (
                  <option key={p.id} value={p.id}>
                    {p.city}
                    {p.county ? ` (${p.county} County)` : ""} — {p.combinedRatePct.toFixed(3)}%
                  </option>
                ))}
              </select>
            </div>
          )}
          <div className="field">
            <label htmlFor="tax-amt">Taxable amount</label>
            <input
              id="tax-amt"
              className="input num"
              inputMode="decimal"
              placeholder="0.00"
              value={amount}
              onChange={(e) => setAmount(e.target.value)}
            />
          </div>
        </div>
        <dl className="books-figures books-figures-flush">
          <div>
            <dt>Rate{local ? ` in ${local.city}` : ` in ${info.name}`}</dt>
            <dd className="num">{ratePct.toFixed(3)}%</dd>
          </div>
          <div>
            <dt>State rate</dt>
            <dd className="num">{info.defaultRatePct.toFixed(3)}%</dd>
          </div>
          <div>
            <dt>Economic nexus at</dt>
            <dd>{nexusThreshold(info)}</dd>
          </div>
          <div className="is-total">
            <dt>Sales tax</dt>
            <dd className="money">{formatMoney(tax)}</dd>
          </div>
        </dl>
        {(local?.notes ?? info.notes) && <div className="cell-muted">{local?.notes ?? info.notes}</div>}
        {isLiveServerConnected && (
          <div className="books-inline-result">
            <button type="button" className="btn" disabled={checking} onClick={() => void handleCheckNexus()}>
              {checking ? "Checking…" : "Check economic nexus"}
            </button>
            {checkResult && <span className="cell-muted">{checkResult}</span>}
          </div>
        )}
      </div>
      {stateRows.length > 0 && (
        <div className="table-wrap" data-testid="live-nexus-summary-table">
          <table className="data-table stack-on-phone">
            <thead>
              <tr>
                <th>State</th>
                <th className="align-right">Sales this year</th>
                <th className="align-right">Sales count</th>
                <th>Nexus</th>
              </tr>
            </thead>
            <tbody>
              {stateRows.map((row) => (
                <tr key={row.state}>
                  <td className="lead-on-phone">{getUsStateInfo(row.state)?.name ?? row.state}</td>
                  <td data-label="Sales this year" className="align-right money">{formatMoney(row.gross_sales)}</td>
                  <td data-label="Sales count" className="align-right num">{countOf(Number(row.tx_count ?? 0), "sale")}</td>
                  <td data-label="Nexus">
                    <span className={`status-signal ${row.nexus_triggered ? "err" : "neutral"}`}>
                      <span className="dot" />
                      <span>{row.nexus_triggered ? "Over the line" : "Under the line"}</span>
                    </span>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
    </section>
  );
}
