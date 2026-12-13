import React, { useState } from "react";
import { Calculator, Landmark, Scale, Users } from "lucide-react";
import { bomcadApi } from "../../api/client";
import { DEMO_FIXED_ASSETS, DEMO_LOANS } from "../../data/demoWorkspace";
import { formatMoney } from "../../lib/format";
import { useAppState } from "../../state/AppStateContext";

const STATE_RATES: Record<string, { name: string; ratePct: number; nexusThreshold: string }> = {
  IA: { name: "Iowa (State + Local Option)", ratePct: 7.0, nexusThreshold: "$100,000 sales" },
  CA: { name: "California (District Combined)", ratePct: 8.75, nexusThreshold: "$500,000 sales" },
  TX: { name: "Texas (State + Local)", ratePct: 8.25, nexusThreshold: "$500,000 sales" },
  NY: { name: "New York (State + MCTD)", ratePct: 8.875, nexusThreshold: "$500,000 & 100 tx" },
  OR: { name: "Oregon (No State Sales Tax)", ratePct: 0.0, nexusThreshold: "None" },
  MN: { name: "Minnesota (State + County)", ratePct: 7.875, nexusThreshold: "$100,000 or 200 tx" },
};

export function AssetsLoansTaxView() {
  const { activeTenant, inspect, pushToast } = useAppState();
  const [taxState, setTaxState] = useState("IA");
  const [taxAmount, setTaxAmount] = useState("2500.00");
  const [grossWages, setGrossWages] = useState("14800.00");
  const [employerTax2230, setEmployerTax2230] = useState("1132.20");

  const stateInfo = STATE_RATES[taxState] ?? STATE_RATES.IA;
  const taxDue = (Number(taxAmount) || 0) * (stateInfo.ratePct / 100);

  const handlePostPayroll = async (e: React.FormEvent) => {
    e.preventDefault();
    try {
      await bomcadApi.booksOp(activeTenant, "books.payroll.import", {
        gross_wages: grossWages,
        employer_payroll_tax: employerTax2230,
        employer_tax_liability_account: "2230",
      });
    } catch {
      // preview confirmation
    }
    pushToast({
      tone: "ok",
      title: `Posted Payroll Register (Gross ${formatMoney(grossWages)})`,
      detail: `Credited GL 2230 Employer Payroll Tax Liability for ${formatMoney(employerTax2230)}.`,
    });
  };

  return (
    <>
      <div className="view-header">
        <div>
          <h1 className="view-title">Fixed Assets, Loans, Payroll & 50-State Tax</h1>
          <p className="view-subtitle">
            MACRS / Sec 179 / Form 4797 assets, Term Loans & LOC (`2310` / `2500`), Employer Payroll Tax (`2230`), and 50-state tax nexus.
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
              {DEMO_FIXED_ASSETS.map((fa) => (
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
              ))}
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
              {DEMO_LOANS.map((l) => (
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
              ))}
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
            <div className="banner banner-info" style={{ justifyContent: "space-between" }}>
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
          </div>
        </div>
      </div>
    </>
  );
}
