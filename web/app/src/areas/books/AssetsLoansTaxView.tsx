import React, { useMemo, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { Calculator, Landmark, Scale, Users } from "lucide-react";
import { bomcadApi } from "../../api/client";
import {
  DEMO_FIXED_ASSETS,
  DEMO_LOANS,
  type DemoFixedAsset,
  type DemoLoan,
} from "../../data/demoWorkspace";
import { formatMoney, todayIsoDate } from "../../lib/format";
import { useAppState } from "../../state/AppStateContext";

const STATE_RATES: Record<string, { name: string; ratePct: number; nexusThreshold: string }> = {
  IA: { name: "Iowa (State + Local Option)", ratePct: 7.0, nexusThreshold: "$100,000 sales" },
  CA: { name: "California (District Combined)", ratePct: 8.75, nexusThreshold: "$500,000 sales" },
  TX: { name: "Texas (State + Local)", ratePct: 8.25, nexusThreshold: "$500,000 sales" },
  NY: { name: "New York (State + MCTD)", ratePct: 8.875, nexusThreshold: "$500,000 & 100 tx" },
  OR: { name: "Oregon (No State Sales Tax)", ratePct: 0.0, nexusThreshold: "None" },
  MN: { name: "Minnesota (State + County)", ratePct: 7.875, nexusThreshold: "$100,000 or 200 tx" },
};

function extractLiveAssets(raw: unknown): DemoFixedAsset[] | null {
  const list = Array.isArray(raw)
    ? raw
    : raw && typeof raw === "object" && Array.isArray((raw as Record<string, unknown>).assets)
      ? ((raw as Record<string, unknown>).assets as unknown[])
      : null;
  if (!list) return null;
  return (list as Array<Record<string, unknown>>).map((a, idx) => ({
    id: String(a.asset_id ?? a.id ?? `FA-${idx + 1}`),
    name: String(a.name ?? "Fixed Asset"),
    inServiceDate: String(a.in_service_date ?? ""),
    macrsClass: String(a.method ?? a.category ?? "MACRS"),
    costBasis: String(a.cost_basis ?? "0.00"),
    sec179Taken: String(a.section_179_election ?? "0.00"),
    accumDepr: String(a.accumulated_depreciation ?? "0.00"),
    netBookValue: String(a.net_book_value ?? a.cost_basis ?? "0.00"),
    status: String(a.status ?? "Active") as DemoFixedAsset["status"],
  }));
}

function extractLiveLoans(raw: unknown): DemoLoan[] | null {
  const list = Array.isArray(raw)
    ? raw
    : raw && typeof raw === "object" && Array.isArray((raw as Record<string, unknown>).loans)
      ? ((raw as Record<string, unknown>).loans as unknown[])
      : null;
  if (!list) return null;
  return (list as Array<Record<string, unknown>>).map((l, idx) => {
    const rawKind = String(l.loan_kind ?? "Term Loan").toLowerCase();
    const kind: DemoLoan["kind"] = rawKind.includes("line") || rawKind.includes("loc")
      ? "Line of Credit"
      : "Term Loan";
    return {
      id: String(l.loan_id ?? l.id ?? `LN-${idx + 1}`),
      lender: String(l.lender_name ?? "Lender"),
      glAccount: String(l.liability_account ?? "2500"),
      kind,
      principalRemaining: String(l.current_principal ?? l.original_principal ?? "0.00"),
      aprPct: String(l.apr_percent ?? "0.00"),
      monthlyPayment: String(l.monthly_payment ?? "0.00"),
      nextDueDate: String(l.maturity_date ?? ""),
    };
  });
}

export function AssetsLoansTaxView() {
  const { activeTenant, isLiveServerConnected, authUser, inspect, pushToast, reportApiError } =
    useAppState();
  const [taxState, setTaxState] = useState("IA");
  const [taxAmount, setTaxAmount] = useState("2500.00");
  const [grossWages, setGrossWages] = useState("14800.00");
  const [employerTax2230, setEmployerTax2230] = useState("1132.20");
  const [nexusSummary, setNexusSummary] = useState<string | null>(null);

  const liveAuthed = isLiveServerConnected && Boolean(authUser);

  const assetsQuery = useQuery({
    queryKey: ["books-assets", activeTenant],
    queryFn: () => bomcadApi.booksOp<unknown>(activeTenant, "books.assets.list", {}),
    enabled: liveAuthed,
    retry: false,
  });

  const loansQuery = useQuery({
    queryKey: ["books-loans", activeTenant],
    queryFn: () => bomcadApi.booksOp<unknown>(activeTenant, "books.loans.list", {}),
    enabled: liveAuthed,
    retry: false,
  });

  const assets = useMemo<DemoFixedAsset[]>(() => {
    const live = extractLiveAssets(assetsQuery.data);
    if (live) return live;
    return liveAuthed ? [] : DEMO_FIXED_ASSETS;
  }, [assetsQuery.data, liveAuthed]);

  const loans = useMemo<DemoLoan[]>(() => {
    const live = extractLiveLoans(loansQuery.data);
    if (live) return live;
    return liveAuthed ? [] : DEMO_LOANS;
  }, [loansQuery.data, liveAuthed]);

  const stateInfo = STATE_RATES[taxState] ?? STATE_RATES.IA;
  const taxDue = (Number(taxAmount) || 0) * (stateInfo.ratePct / 100);

  const handlePostPayroll = async (e: React.FormEvent) => {
    e.preventDefault();
    if (isLiveServerConnected) {
      try {
        await bomcadApi.booksOp(activeTenant, "books.payroll.import", {
          gross_wages: grossWages,
          employer_payroll_tax: employerTax2230,
          employer_tax_liability_account: "2230",
        });
        pushToast({
          tone: "ok",
          title: `Posted Payroll Register (Gross ${formatMoney(grossWages)})`,
          detail: `Credited GL 2230 Employer Payroll Tax Liability for ${formatMoney(employerTax2230)}.`,
        });
      } catch (err) {
        reportApiError("Payroll register import", err);
      }
      return;
    }

    pushToast({
      tone: "ok",
      title: `Posted Payroll Register (Gross ${formatMoney(grossWages)})`,
      detail: `Credited GL 2230 Employer Payroll Tax Liability for ${formatMoney(employerTax2230)}.`,
    });
  };

  const handleEvaluateNexus = async () => {
    if (!isLiveServerConnected) {
      setNexusSummary(`${taxState} economic nexus threshold: ${stateInfo.nexusThreshold} (Local Studio Preview).`);
      return;
    }
    try {
      const report = await bomcadApi.evaluateNexus(activeTenant, {
        as_of: todayIsoDate(),
        sales: [
          {
            state: taxState,
            date: todayIsoDate(),
            amount: taxAmount,
            transaction_count: 1,
          },
        ],
      });
      const evaluated = Number(report.states_evaluated ?? 51);
      const exceeded = Array.isArray(report.exceeded_states) ? report.exceeded_states.join(", ") : "None";
      setNexusSummary(`Evaluated ${evaluated} jurisdictions — Exceeded: ${exceeded || "None"}`);
      pushToast({ tone: "ok", title: `Evaluated 50-state economic nexus (${evaluated} jurisdictions)` });
    } catch (err) {
      reportApiError("Evaluate economic nexus", err);
    }
  };

  return (
    <>
      <div className="view-header">
        <div>
          <h1 className="view-title">Fixed Assets, Loans, Payroll & 50-State Tax</h1>
          <p className="view-subtitle">
            MACRS / Sec 179 / Form 4797 assets, Term Loans & LOC (2310 / 2500), Employer Payroll Tax (2230), and 50-state tax nexus.
          </p>
        </div>
      </div>

      {/* Fixed Assets Table */}
      <div className="card">
        <div className="card-header">
          <h2 className="card-title">
            <Scale size={14} />
            <span>Fixed Assets Register (MACRS / Section 179 / Form 4797)</span>
          </h2>
          <span className="badge badge-teal mono">GL 1510 / 1520 / 1590</span>
        </div>
        <div className="table-wrap">
          <table className="data-table">
            <thead>
              <tr>
                <th>Asset ID</th>
                <th>Description</th>
                <th>In Service</th>
                <th>MACRS</th>
                <th className="align-right">Cost Basis</th>
                <th className="align-right">Accum Depr</th>
                <th className="align-right">Net Book Value</th>
              </tr>
            </thead>
            <tbody>
              {assets.length === 0 ? (
                <tr>
                  <td colSpan={7} style={{ textAlign: "center", color: "var(--text-muted)", padding: 16 }}>
                    No fixed assets registered yet.
                  </td>
                </tr>
              ) : (
                assets.map((fa) => (
                  <tr
                    key={fa.id}
                    onClick={() =>
                      inspect({
                        id: fa.id,
                        kind: "Fixed Asset (MACRS)",
                        area: "books",
                        title: fa.name,
                        status: { label: fa.status, tone: "green" },
                        deepLink: `bomcad://${activeTenant}/books/assets/${fa.id}`,
                        sections: [
                          {
                            title: "Depreciation Basis",
                            items: [
                              { label: "In Service", value: fa.inServiceDate, mono: true },
                              { label: "MACRS Class", value: fa.macrsClass },
                              { label: "Cost Basis", value: formatMoney(fa.costBasis), mono: true },
                              { label: "Sec. 179 Taken", value: formatMoney(fa.sec179Taken), mono: true },
                              { label: "Accum Depr (1590)", value: formatMoney(fa.accumDepr), mono: true },
                              { label: "Net Book Value", value: formatMoney(fa.netBookValue), mono: true },
                            ],
                          },
                        ],
                      })
                    }
                  >
                    <td className="mono" style={{ fontWeight: 700 }}>{fa.id}</td>
                    <td>{fa.name}</td>
                    <td className="mono">{fa.inServiceDate}</td>
                    <td><span className="badge badge-neutral">{fa.macrsClass}</span></td>
                    <td className="align-right money">{formatMoney(fa.costBasis)}</td>
                    <td className="align-right money money-neg">-{formatMoney(fa.accumDepr)}</td>
                    <td className="align-right money" style={{ fontWeight: 700 }}>{formatMoney(fa.netBookValue)}</td>
                  </tr>
                ))
              )}
            </tbody>
          </table>
        </div>
      </div>

      {/* Loans & LOC */}
      <div className="card">
        <div className="card-header">
          <h2 className="card-title">
            <Landmark size={14} />
            <span>Equipment Loans & Revolving Line of Credit (2310 / 2500)</span>
          </h2>
        </div>
        <div className="table-wrap">
          <table className="data-table">
            <thead>
              <tr>
                <th>Loan ID</th>
                <th>Lender</th>
                <th>GL</th>
                <th>Type</th>
                <th className="align-right">APR</th>
                <th className="align-right">Principal Bal</th>
                <th className="align-right">Monthly Pmt</th>
              </tr>
            </thead>
            <tbody>
              {loans.length === 0 ? (
                <tr>
                  <td colSpan={7} style={{ textAlign: "center", color: "var(--text-muted)", padding: 16 }}>
                    No loans or lines of credit registered yet.
                  </td>
                </tr>
              ) : (
                loans.map((l) => (
                  <tr
                    key={l.id}
                    onClick={() =>
                      inspect({
                        id: l.id,
                        kind: l.kind,
                        area: "books",
                        title: l.lender,
                        status: { label: `${l.aprPct}% APR`, tone: "teal" },
                        deepLink: `bomcad://${activeTenant}/books/loans/${l.id}`,
                        sections: [
                          {
                            title: "Debt Schedule",
                            items: [
                              { label: "GL Liability", value: l.glAccount, mono: true },
                              { label: "Principal Remaining", value: formatMoney(l.principalRemaining), mono: true },
                              { label: "Monthly Payment", value: formatMoney(l.monthlyPayment), mono: true },
                              { label: "Next Due", value: l.nextDueDate, mono: true },
                            ],
                          },
                        ],
                      })
                    }
                  >
                    <td className="mono" style={{ fontWeight: 700 }}>{l.id}</td>
                    <td>{l.lender}</td>
                    <td className="mono">{l.glAccount}</td>
                    <td><span className="badge badge-neutral">{l.kind}</span></td>
                    <td className="align-right mono num">{l.aprPct}%</td>
                    <td className="align-right money" style={{ fontWeight: 700 }}>{formatMoney(l.principalRemaining)}</td>
                    <td className="align-right money">{formatMoney(l.monthlyPayment)}</td>
                  </tr>
                ))
              )}
            </tbody>
          </table>
        </div>
      </div>

      <div className="grid-2">
        {/* Payroll 2230 Import */}
        <form className="card" onSubmit={handlePostPayroll}>
          <div className="card-header">
            <h2 className="card-title">
              <Users size={14} />
              <span>Payroll Register Import (GL 2230)</span>
            </h2>
          </div>
          <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 10 }}>
            <div className="form-grid">
              <div className="field">
                <label htmlFor="pr-gross">Gross Wages (6010)</label>
                <input id="pr-gross" className="input mono num" value={grossWages} onChange={(e) => setGrossWages(e.target.value)} />
              </div>
              <div className="field">
                <label htmlFor="pr-2230">Employer Payroll Tax (2230)</label>
                <input id="pr-2230" className="input mono num" value={employerTax2230} onChange={(e) => setEmployerTax2230(e.target.value)} />
              </div>
            </div>
            <div>
              <button type="submit" className="btn btn-primary">Post Payroll Journal (Cr 2230)</button>
            </div>
          </div>
        </form>

        {/* 50-State Sales Tax & Nexus Quoter */}
        <div className="card">
          <div className="card-header">
            <h2 className="card-title">
              <Calculator size={14} />
              <span>50-State Sales Tax & Economic Nexus Quoter</span>
            </h2>
          </div>
          <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 10 }}>
            <div className="form-grid">
              <div className="field">
                <label htmlFor="tax-state">Destination State</label>
                <select id="tax-state" className="select" value={taxState} onChange={(e) => setTaxState(e.target.value)}>
                  {Object.entries(STATE_RATES).map(([code, info]) => (
                    <option key={code} value={code}>
                      {code} — {info.name}
                    </option>
                  ))}
                </select>
              </div>
              <div className="field">
                <label htmlFor="tax-amt">Taxable Subtotal ($)</label>
                <input id="tax-amt" className="input mono num" value={taxAmount} onChange={(e) => setTaxAmount(e.target.value)} />
              </div>
            </div>
            <div className="banner banner-info" style={{ justifyContent: "space-between", alignItems: "center" }}>
              <div>
                <strong>
                  {taxState} Rate: {stateInfo.ratePct.toFixed(3)}%
                </strong>
                <div style={{ fontSize: "var(--text-xs)" }}>Economic Nexus: {stateInfo.nexusThreshold}</div>
              </div>
              <div className="money" style={{ fontSize: "var(--text-lg)", fontWeight: 700 }}>
                {formatMoney(taxDue)}
              </div>
            </div>
            <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
              <button type="button" className="btn" onClick={() => void handleEvaluateNexus()}>
                Evaluate 50-State Nexus
              </button>
              {nexusSummary && (
                <span style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                  {nexusSummary}
                </span>
              )}
            </div>
          </div>
        </div>
      </div>
    </>
  );
}
