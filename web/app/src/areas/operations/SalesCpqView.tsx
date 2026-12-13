import { useState } from "react";
import { Calculator, Download, ShoppingCart } from "lucide-react";
import { bomcadApi } from "../../api/client";
import { formatMoney, triggerBlobDownload } from "../../lib/format";
import { useAppState } from "../../state/AppStateContext";

interface QuoteTier {
  qty: number;
  setupAlloc: number;
  materialUnit: number;
  machiningUnit: number;
  unitPrice: number;
  extPrice: number;
  leadDays: number;
}

export function SalesCpqView() {
  const { activeTenant, isLiveServerConnected, inspect, pushToast, reportApiError } = useAppState();
  const [partId, setPartId] = useState("PRT-MNT-401");
  const [customer, setCustomer] = useState("AeroDynamics Systems");
  const [setupCost, setSetupCost] = useState(420);
  const [marginPct, setMarginPct] = useState(32);

  const tiers: QuoteTier[] = [10, 25, 50, 100].map((qty) => {
    const setupAlloc = setupCost / qty;
    const materialUnit = 24.5;
    const machiningUnit = 42.0 * (qty >= 50 ? 0.88 : qty >= 25 ? 0.94 : 1);
    const unitCost = setupAlloc + materialUnit + machiningUnit;
    const unitPrice = unitCost / (1 - marginPct / 100);
    return {
      qty,
      setupAlloc,
      materialUnit,
      machiningUnit,
      unitPrice,
      extPrice: unitPrice * qty,
      leadDays: qty >= 100 ? 18 : qty >= 50 ? 12 : 7,
    };
  });

  const handleDownloadQuotePdf = async () => {
    try {
      const res = await bomcadApi.downloadQuotePdf(activeTenant, {
        quote_number: "QTE-2026-088",
        customer_name: customer,
        part_id: partId,
        mutually_exclusive_tiers: tiers.map((t) => ({
          qty: String(t.qty),
          unit_price: t.unitPrice.toFixed(2),
          extended_price: t.extPrice.toFixed(2),
          lead_time_days: t.leadDays,
        })),
      });
      triggerBlobDownload(res.blob, res.filename);
      pushToast({ tone: "ok", title: `Downloaded white-label Quote PDF (${res.filename})` });
    } catch (err) {
      if (isLiveServerConnected) {
        reportApiError("Quote PDF export", err);
      } else {
        pushToast({
          tone: "info",
          title: "White-label CNC Quantity-Break Quote PDF ready",
          detail: "Local Studio Preview — connect live server to stream binary PDF.",
        });
      }
    }
  };

  return (
    <>
      <div className="view-header">
        <div>
          <h1 className="view-title">Sales & CNC Quantity-Break CPQ</h1>
          <p className="view-subtitle">
            Amortized setup costing, mutually exclusive quantity-break tiers, and white-label PDF quote streaming.
          </p>
        </div>
        <div className="view-actions">
          <button type="button" className="btn btn-primary" onClick={handleDownloadQuotePdf}>
            <Download size={13} />
            <span>Download Quote PDF</span>
          </button>
        </div>
      </div>

      <div className="card">
        <div className="card-header">
          <h2 className="card-title">
            <Calculator size={14} />
            <span>Quote Parameters</span>
          </h2>
          <span className="badge badge-teal mono">QTE-2026-088</span>
        </div>
        <div className="card-body form-grid">
          <div className="field">
            <label htmlFor="cpq-customer">Customer</label>
            <input id="cpq-customer" className="input" value={customer} onChange={(e) => setCustomer(e.target.value)} />
          </div>
          <div className="field">
            <label htmlFor="cpq-part">Part ID</label>
            <input id="cpq-part" className="input mono" value={partId} onChange={(e) => setPartId(e.target.value)} />
          </div>
          <div className="field">
            <label htmlFor="cpq-setup">Setup & Programming ($)</label>
            <input
              id="cpq-setup"
              type="number"
              className="input mono num"
              value={setupCost}
              onChange={(e) => setSetupCost(Number(e.target.value) || 0)}
            />
          </div>
          <div className="field">
            <label htmlFor="cpq-margin">Target Gross Margin (%)</label>
            <input
              id="cpq-margin"
              type="number"
              min={5}
              max={75}
              className="input mono num"
              value={marginPct}
              onChange={(e) => setMarginPct(Math.min(75, Math.max(5, Number(e.target.value) || 30)))}
            />
          </div>
        </div>
      </div>

      <div className="card">
        <div className="card-header">
          <h2 className="card-title">
            <ShoppingCart size={14} />
            <span>Mutually Exclusive Quantity-Break Matrix</span>
          </h2>
          <span className="badge badge-neutral">Never summed across tiers</span>
        </div>
        <div className="table-wrap">
          <table className="data-table">
            <thead>
              <tr>
                <th className="align-right">Break Qty</th>
                <th className="align-right">Setup / pc</th>
                <th className="align-right">Material / pc</th>
                <th className="align-right">Machining / pc</th>
                <th className="align-right">Quoted Unit Price</th>
                <th className="align-right">Extended Option Total</th>
                <th className="align-right">Lead Time</th>
              </tr>
            </thead>
            <tbody>
              {tiers.map((tier) => (
                <tr
                  key={tier.qty}
                  onClick={() =>
                    inspect({
                      id: `QTE-2026-088@QTY-${tier.qty}`,
                      kind: "CPQ Quantity Break",
                      area: "operations",
                      title: `${partId} · ${tier.qty} pcs for ${customer}`,
                      status: { label: `${marginPct}% GM`, tone: "teal" },
                      deepLink: `bomcad://${activeTenant}/operations/sales/QTE-2026-088?qty=${tier.qty}`,
                      sections: [
                        {
                          title: "Pricing Breakdown",
                          items: [
                            { label: "Unit Price", value: formatMoney(tier.unitPrice), mono: true },
                            { label: "Option Total", value: formatMoney(tier.extPrice), mono: true },
                            { label: "Setup Amortized", value: formatMoney(tier.setupAlloc), mono: true },
                            { label: "Lead Time", value: `${tier.leadDays} business days`, mono: true },
                          ],
                        },
                      ],
                    })
                  }
                >
                  <td className="align-right mono num" style={{ fontWeight: 700 }}>{tier.qty} EA</td>
                  <td className="align-right money">{formatMoney(tier.setupAlloc)}</td>
                  <td className="align-right money">{formatMoney(tier.materialUnit)}</td>
                  <td className="align-right money">{formatMoney(tier.machiningUnit)}</td>
                  <td className="align-right money" style={{ fontWeight: 700, color: "var(--accent)" }}>
                    {formatMoney(tier.unitPrice)}
                  </td>
                  <td className="align-right money" style={{ fontWeight: 650 }}>{formatMoney(tier.extPrice)}</td>
                  <td className="align-right mono">{tier.leadDays}d</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </div>
    </>
  );
}
