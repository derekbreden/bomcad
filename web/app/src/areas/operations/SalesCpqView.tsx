import { useEffect, useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  AlertTriangle,
  Calculator,
  CheckCircle2,
  Download,
  GitBranch,
  Layers,
  ShieldAlert,
  ShoppingCart,
  Sliders,
  Unlock,
  Users,
} from "lucide-react";
import { bomcadApi } from "../../api/client";
import { useQueryErrorToast } from "../../api/useQueryErrorToast";
import {
  BKQ_SALES_ORDERS,
  isHanaSandboxTenant,
  type HanaSalesOrder,
  type HanaVbfaHop,
} from "../../data/hanaSandboxData";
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
  const {
    activeTenant,
    isLiveServerConnected,
    inspect,
    pushToast,
    reportApiError,
    hanaCreditReleasedOrders,
    simulateHanaOrderReleasePreview,
  } = useAppState();
  const queryClient = useQueryClient();

  const isBkqTenant = isHanaSandboxTenant(activeTenant);
  const [subtab, setSubtab] = useState<"cpq" | "hana-sd">(isBkqTenant ? "hana-sd" : "cpq");
  const [selectedOrderId, setSelectedOrderId] = useState<string>(BKQ_SALES_ORDERS[0].vbeln);
  const [selectedVbfaDoc, setSelectedVbfaDoc] = useState<string | null>(null);
  const [releasingId, setReleasingId] = useState<string | null>(null);

  // CNC CPQ state (existing customers)
  const [partId, setPartId] = useState("PRT-MNT-401");
  const [customer, setCustomer] = useState("AeroDynamics Systems");
  const [setupCost, setSetupCost] = useState(420);
  const [marginPct, setMarginPct] = useState(32);

  useEffect(() => {
    setSubtab(isHanaSandboxTenant(activeTenant) ? "hana-sd" : "cpq");
  }, [activeTenant]);

  const hanaSalesQuery = useQuery({
    queryKey: ["hana-sales-orders", activeTenant],
    queryFn: () => bomcadApi.getHanaSalesOrders(activeTenant),
    enabled: isLiveServerConnected && subtab === "hana-sd",
    retry: false,
  });

  useQueryErrorToast("HANA sales orders query", hanaSalesQuery.error, isLiveServerConnected && subtab === "hana-sd");

  const hanaOrders = useMemo<HanaSalesOrder[]>(() => {
    const live = hanaSalesQuery.data;
    if (isLiveServerConnected && live && Array.isArray(live.orders) && live.orders.length > 0) {
      const releasedByLive = new Set<string>();
      for (const rawOrder of live.orders as Array<Record<string, unknown>>) {
        const id = String(rawOrder.vbeln ?? rawOrder.order_id ?? "");
        if (rawOrder.credit_released === true || String(rawOrder.cmgst ?? "") === "A") {
          releasedByLive.add(id);
        }
      }
      return BKQ_SALES_ORDERS.map((order) =>
        releasedByLive.has(order.vbeln) ? { ...order, cmgst: "A" } : order,
      );
    }
    return BKQ_SALES_ORDERS;
  }, [hanaSalesQuery.data, isLiveServerConnected]);

  const selectedOrder =
    hanaOrders.find((o) => o.vbeln === selectedOrderId) ?? hanaOrders[0];

  const isCreditReleased = (order: HanaSalesOrder): boolean =>
    order.cmgst === "A" || hanaCreditReleasedOrders.includes(order.vbeln);

  const handleSimulateRelease = async (order: HanaSalesOrder) => {
    setReleasingId(order.vbeln);
    try {
      if (isLiveServerConnected) {
        await bomcadApi.simulateHanaCreditRelease(activeTenant, order.vbeln, {
          release: true,
          note: `Sandbox credit hold release for SO ${order.vbeln}`,
        });
        simulateHanaOrderReleasePreview(
          order.vbeln,
          `Simulated UKM Credit Hold release on SO ${order.vbeln} (${order.customerName})`,
        );
        await queryClient.invalidateQueries({ queryKey: ["hana-sales-orders", activeTenant] });
        await queryClient.invalidateQueries({ queryKey: ["hana-compare-source", activeTenant] });
        pushToast({
          tone: "ok",
          title: `Credit Hold released in sandbox for SO ${order.vbeln}`,
          detail: "ATP/Delivery eligibility flipped green · 1 Local Sandbox Delta recorded (0 HANA writes).",
        });
      } else {
        simulateHanaOrderReleasePreview(
          order.vbeln,
          `Simulated UKM Credit Hold release on SO ${order.vbeln} (${order.customerName})`,
        );
        pushToast({
          tone: "ok",
          title: `Credit Hold released in sandbox for SO ${order.vbeln}`,
          detail: "ATP/Delivery eligibility flipped green · 1 Local Sandbox Delta recorded (0 HANA writes).",
        });
      }
    } catch (err) {
      reportApiError(`Simulate credit release on SO ${order.vbeln}`, err);
    } finally {
      setReleasingId(null);
    }
  };

  const inspectOrderLine = (order: HanaSalesOrder, posnr: string) => {
    const line = order.lines.find((l) => l.posnr === posnr) ?? order.lines[0];
    const zzExtensions: Record<string, string> = {};
    if (order.zzEndUseProject) zzExtensions.ZZ_END_USE_PROJECT = order.zzEndUseProject;
    if (line.zzTagNo) zzExtensions.ZZ_TAG_NO = line.zzTagNo;
    if (line.cuobj) zzExtensions.CUOBJ = line.cuobj;
    if (line.rejectionCode) zzExtensions.VBAP_ABGRU = line.rejectionCode;

    inspect({
      id: `${order.vbeln}/${line.posnr}`,
      kind: `SAP SD · ${order.auart === "RE" ? "Return Order" : "Sales Order"} Line`,
      area: "operations",
      title: `${line.matnr} — ${line.description}`,
      status: {
        label: line.rejectionCode
          ? `Rejected (${line.rejectionCode})`
          : isCreditReleased(order)
            ? "Credit Released (Sandbox)"
            : order.cmgst === "B"
              ? "Credit Blocked"
              : order.auart === "RE"
                ? "Return (651)"
                : "Open",
        tone: line.rejectionCode
          ? "neutral"
          : isCreditReleased(order)
            ? "green"
            : order.cmgst === "B"
              ? "red"
              : "teal",
      },
      deepLink: `bomcad://${activeTenant}/operations/sales/hana/${order.vbeln}/${line.posnr}`,
      sapLineage: {
        sourceTable: "VBAK / VBAP / PRCD_ELEMENTS",
        sapKey: `${order.vbeln}/${line.posnr} · KNUMV ${order.knumv}`,
        mandt: "100",
        scalingNote: order.vprsCost
          ? `Net ${order.orderNetTotal} · VPRS ${order.vprsCost} · Margin ${order.marginPct}`
          : `VKORG ${order.vkorg} · ${order.currency}`,
        rawColumnCount: 148,
        zzExtensions: Object.keys(zzExtensions).length > 0 ? zzExtensions : { KNUMV: order.knumv, VKORG: order.vkorg },
      },
      sections: [
        {
          title: "PRCD_ELEMENTS Waterfall & Margin",
          items: [
            ...order.pricingWaterfall.map((step) => ({
              label: `${step.kschl} · ${step.label}`,
              value: step.amount,
              mono: true,
              tone: step.isTotal ? ("green" as const) : step.statistical ? ("orange" as const) : undefined,
            })),
            ...(order.marginPct
              ? [
                  {
                    label: "Contribution Margin",
                    value: `${order.marginAmount} (${order.marginPct})`,
                    mono: true,
                    tone: "green" as const,
                  },
                ]
              : []),
          ],
        },
        {
          title: "Delivery, Credit & Schedule Status",
          items: [
            { label: "Ordered / Shipped / Open", value: `${line.orderedQty} / ${line.shippedQty} / ${line.openQty} ${line.unit}`, mono: true },
            ...(order.creditOverLimit
              ? [
                  {
                    label: "UKMBP_CMS_SGM",
                    value: isCreditReleased(order)
                      ? "Released in Sandbox (0 HANA writes)"
                      : `${order.creditOverLimit} over ${order.creditLimit}`,
                    mono: true,
                    tone: isCreditReleased(order) ? ("green" as const) : ("red" as const),
                  },
                ]
              : []),
            ...(order.lifsk ? [{ label: "Delivery Block (LIFSK)", value: order.lifsk, mono: true }] : []),
            ...(order.faksk ? [{ label: "Billing Block (FAKSK)", value: order.faksk, mono: true }] : []),
          ],
        },
      ],
    });
  };

  const inspectVbfaNode = (order: HanaSalesOrder, hop: HanaVbfaHop) => {
    setSelectedVbfaDoc(hop.docNumber);
    inspect({
      id: hop.docNumber,
      kind: `VBFA Hop ${hop.seq} · ${hop.docType}`,
      area: "operations",
      title: `${hop.docType} ${hop.docNumber} (VBTYP ${hop.vbtyp})`,
      status: { label: hop.status, tone: hop.status.toLowerCase().includes("block") ? "red" : "teal" },
      deepLink: `bomcad://${activeTenant}/operations/sales/vbfa/${order.vbeln}/${hop.docNumber}`,
      sapLineage: {
        sourceTable: `VBFA / ${hop.table}`,
        sapKey: `${order.vbeln} → ${hop.docNumber} (VBTYP ${hop.vbtyp})`,
        mandt: "100",
        zzExtensions: {
          ...(order.zzEndUseProject ? { ZZ_END_USE_PROJECT: order.zzEndUseProject } : {}),
          ...(order.kmatConfig?.zzTagNo ? { ZZ_TAG_NO: order.kmatConfig.zzTagNo } : {}),
          VBFA_HOP: `${hop.seq} of ${order.vbfaFlow.length}`,
        },
      },
      sections: [
        {
          title: "Document Flow Node",
          items: [
            { label: "Document Number", value: hop.docNumber, mono: true },
            { label: "VBTYP Category", value: hop.vbtyp, mono: true },
            { label: "SAP Table", value: hop.table, mono: true },
            { label: "Status", value: hop.status },
            { label: "Detail", value: hop.detail },
          ],
        },
      ],
    });
  };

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
            Amortized setup quoting, SAP HANA SD orders, PRCD_ELEMENTS pricing waterfalls, 4-party VBPA, VBFA flow, KMAT & returns.
          </p>
        </div>
        <div className="view-actions">
          {subtab === "cpq" && (
            <button type="button" className="btn btn-primary" onClick={handleDownloadQuotePdf}>
              <Download size={13} />
              <span>Download Quote PDF</span>
            </button>
          )}
        </div>
      </div>

      <div className="subtabs" role="tablist" aria-label="Sales sections">
        <button
          type="button"
          role="tab"
          aria-selected={subtab === "cpq"}
          className={`subtab${subtab === "cpq" ? " active" : ""}`}
          onClick={() => setSubtab("cpq")}
        >
          <Calculator size={13} />
          <span>CNC Quantity-Break CPQ</span>
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={subtab === "hana-sd"}
          className={`subtab${subtab === "hana-sd" ? " active" : ""}`}
          onClick={() => setSubtab("hana-sd")}
          data-testid="hana-sales-tab"
        >
          <ShoppingCart size={13} />
          <span>SAP HANA Orders, Pricing & Returns</span>
        </button>
      </div>

      {subtab === "cpq" && (
        <>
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
      )}

      {subtab === "hana-sd" && (
        <div data-testid="hana-sales-panel" style={{ display: "flex", flexDirection: "column", gap: "var(--gap-md)" }}>
          {/* Order Selector Cards */}
          <div className="grid-3">
            {hanaOrders.map((order) => {
              const active = order.vbeln === selectedOrder.vbeln;
              const released = isCreditReleased(order);
              return (
                <div
                  key={order.vbeln}
                  className={`kpi-card${active ? " selected" : ""}`}
                  data-testid={`hana-so-card-${order.vbeln}`}
                  onClick={() => {
                    setSelectedOrderId(order.vbeln);
                    inspectOrderLine(order, order.lines[0].posnr);
                  }}
                >
                  <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 6 }}>
                    <span className="mono" style={{ fontWeight: 700, fontSize: "var(--text-md)" }}>
                      {order.auart === "RE" ? `RE ${order.vbeln}` : `SO ${order.vbeln}`}
                    </span>
                    <span className={`badge ${order.auart === "RE" ? "badge-orange" : "badge-teal"} mono`}>
                      {order.auart === "RE" ? "RETURN (RE)" : `${order.company} · ${order.currency}`}
                    </span>
                  </div>
                  <div style={{ fontSize: "var(--text-sm)", fontWeight: 600 }}>{order.customerName}</div>
                  <div className="mono num" style={{ fontSize: "var(--text-lg)", fontWeight: 700 }}>
                    {order.orderNetTotal}
                  </div>
                  <div style={{ display: "flex", gap: 4, flexWrap: "wrap", marginTop: 2 }}>
                    {order.cmgst === "B" && !released && (
                      <span className="badge badge-red">Credit {order.creditOverLimit}</span>
                    )}
                    {order.cmgst && released && (
                      <span className="badge badge-green">Credit Released (Sandbox)</span>
                    )}
                    {order.lifsk && <span className="badge badge-orange">LIFSK {order.lifsk}</span>}
                    {order.faksk && <span className="badge badge-amber">FAKSK {order.faksk}</span>}
                    {order.kmatConfig && <span className="badge badge-blue">KMAT · 4-Party VBPA</span>}
                    {order.returnInfo && <span className="badge badge-orange">BWART 651 · ABGRU 04</span>}
                  </div>
                </div>
              );
            })}
          </div>

          {/* Selected Order Header + Hold Badges + Simulate Release */}
          <div className="card">
            <div className="card-header">
              <div>
                <h2 className="card-title">
                  <ShoppingCart size={14} />
                  <span>
                    {selectedOrder.auart === "RE" ? `Return Order ${selectedOrder.vbeln}` : `Sales Order ${selectedOrder.vbeln}`} — {selectedOrder.customerName}
                  </span>
                </h2>
                <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)", marginTop: 2 }}>
                  VKORG {selectedOrder.vkorg} · KNUMV {selectedOrder.knumv}
                  {selectedOrder.vgbel ? ` · Ref Doc ${selectedOrder.vgbel}` : ""}
                  {selectedOrder.zzEndUseProject ? ` · ZZ_END_USE_PROJECT=${selectedOrder.zzEndUseProject}` : ""}
                </div>
              </div>
              <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                {selectedOrder.cmgst && (
                  isCreditReleased(selectedOrder) ? (
                    <span className="badge badge-green" data-testid="hana-credit-status-badge">
                      <CheckCircle2 size={12} />
                      <span>CREDIT RELEASED (SANDBOX)</span>
                    </span>
                  ) : (
                    <span className="badge badge-red" data-testid="hana-credit-status-badge">
                      <ShieldAlert size={12} />
                      <span>CREDIT BLOCKED ({selectedOrder.creditOverLimit} over {selectedOrder.creditLimit})</span>
                    </span>
                  )
                )}
                {selectedOrder.lifsk && (
                  <span className="badge badge-orange">DELIVERY BLOCK {selectedOrder.lifsk}</span>
                )}
                {selectedOrder.faksk && (
                  <span className="badge badge-amber">BILLING BLOCK {selectedOrder.faksk}</span>
                )}
                {selectedOrder.cmgst && (
                  <button
                    type="button"
                    className="btn btn-primary"
                    data-testid={`simulate-credit-release-${selectedOrder.vbeln}`}
                    disabled={isCreditReleased(selectedOrder) || releasingId === selectedOrder.vbeln}
                    onClick={() => void handleSimulateRelease(selectedOrder)}
                  >
                    <Unlock size={13} />
                    <span>
                      {isCreditReleased(selectedOrder)
                        ? "Credit Released"
                        : releasingId === selectedOrder.vbeln
                          ? "Releasing…"
                          : "Simulate Release"}
                    </span>
                  </button>
                )}
              </div>
            </div>

            {/* Order Lines Table (with struck-through ABGRU rejected line!) */}
            <div className="table-wrap">
              <table className="data-table">
                <thead>
                  <tr>
                    <th>Line</th>
                    <th>Material</th>
                    <th>Description</th>
                    <th className="align-right">Ordered</th>
                    <th className="align-right">Shipped</th>
                    <th className="align-right">Open</th>
                    <th className="align-right">Net Value</th>
                    <th>Status / Tags</th>
                  </tr>
                </thead>
                <tbody>
                  {selectedOrder.lines.map((line) => (
                    <tr
                      key={line.posnr}
                      className={line.rejectionCode ? "row-rejected" : undefined}
                      data-testid={`hana-so-line-${selectedOrder.vbeln}-${line.posnr}`}
                      onClick={() => inspectOrderLine(selectedOrder, line.posnr)}
                    >
                      <td className="mono">{line.posnr}</td>
                      <td className="mono" style={{ fontWeight: 700 }}>{line.matnr}</td>
                      <td>{line.description}</td>
                      <td className="align-right mono num">{line.orderedQty} {line.unit}</td>
                      <td className="align-right mono num">{line.shippedQty} {line.unit}</td>
                      <td className="align-right mono num" style={{ fontWeight: 700 }}>{line.openQty} {line.unit}</td>
                      <td className="align-right money" style={{ fontWeight: 700 }}>{line.netValue}</td>
                      <td>
                        <div className="no-strike" style={{ gap: 4, flexWrap: "wrap" }}>
                          {line.rejectionCode && (
                            <span className="badge badge-red mono">{line.rejectionLabel}</span>
                          )}
                          {line.deliveryBlock && (
                            <span className="badge badge-orange mono">{line.deliveryBlock}</span>
                          )}
                          {line.zzTagNo && (
                            <span className="badge badge-teal mono">ZZ_TAG_NO={line.zzTagNo}</span>
                          )}
                          {!line.rejectionCode && !line.deliveryBlock && !line.zzTagNo && (
                            <span className="badge badge-green">Click for Waterfall</span>
                          )}
                        </div>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          </div>

          {/* Return & Credit Memo Dispute Card (P2-S3) */}
          {selectedOrder.returnInfo && (
            <div className="card" data-testid="hana-return-dispute-card">
              <div className="card-header">
                <h2 className="card-title">
                  <AlertTriangle size={14} style={{ color: "var(--status-orange)" }} />
                  <span>Return Disposition (BWART 651) & Disputed Credit Memo ({selectedOrder.returnInfo.creditMemoId})</span>
                </h2>
                <span className="badge badge-green mono">
                  Outbound MRP Demand: {selectedOrder.returnInfo.mrpOutboundDemand}
                </span>
              </div>
              <div className="card-body grid-3">
                <div className="kpi-card">
                  <span className="kpi-label">Returns Stock Bucket</span>
                  <span className="kpi-value" style={{ fontSize: "var(--text-md)" }}>
                    {selectedOrder.returnInfo.stockBucket}
                  </span>
                  <span className="kpi-sub mono">
                    Return Delivery {selectedOrder.returnInfo.returnDelivery} · Ref Invoice {selectedOrder.returnInfo.originalInvoice}
                  </span>
                </div>
                <div className="kpi-card">
                  <span className="kpi-label">Claimed vs Approved Net</span>
                  <span className="kpi-value mono num">
                    {selectedOrder.returnInfo.claimedAmount} → {selectedOrder.returnInfo.netAfterRestock}
                  </span>
                  <span className="kpi-sub mono">{selectedOrder.returnInfo.restockCondition}</span>
                </div>
                <div className="kpi-card">
                  <span className="kpi-label">Active ZRSK Dispute ({selectedOrder.returnInfo.creditMemoFaksk})</span>
                  <span className="kpi-value mono num" style={{ color: "var(--status-red)" }}>
                    {selectedOrder.returnInfo.disputeAmount}
                  </span>
                  <span className="kpi-sub mono">Pending QA verdict → VBRK {selectedOrder.returnInfo.pendingVbrk}</span>
                </div>
              </div>
            </div>
          )}

          {/* PRCD_ELEMENTS Pricing Waterfall + Statistical VPRS Contribution Margin */}
          <div className="grid-2">
            <div className="card" data-testid="hana-pricing-waterfall">
              <div className="card-header">
                <h2 className="card-title">
                  <Layers size={14} />
                  <span>PRCD_ELEMENTS Pricing Waterfall (KNUMV {selectedOrder.knumv})</span>
                </h2>
                {selectedOrder.marginPct && (
                  <span className="badge badge-green mono num">
                    VPRS Margin {selectedOrder.marginPct} ({selectedOrder.marginAmount})
                  </span>
                )}
              </div>
              <div className="table-wrap">
                <table className="data-table">
                  <thead>
                    <tr>
                      <th>Step</th>
                      <th>Cond</th>
                      <th>Condition Description</th>
                      <th className="align-right">Rate</th>
                      <th className="align-right">Amount</th>
                    </tr>
                  </thead>
                  <tbody>
                    {selectedOrder.pricingWaterfall.map((step) => (
                      <tr
                        key={`${step.step}-${step.kschl}`}
                        className={step.isTotal ? "stmt-grand-row" : undefined}
                        onClick={() => inspectOrderLine(selectedOrder, selectedOrder.lines[0].posnr)}
                      >
                        <td className="mono num">{step.step}</td>
                        <td className="mono" style={{ fontWeight: 700 }}>
                          {step.kschl}
                          {step.statistical && (
                            <span className="badge badge-neutral" style={{ marginLeft: 5 }}>
                              KSTAT=X
                            </span>
                          )}
                        </td>
                        <td>{step.label}</td>
                        <td className="align-right mono num">{step.rate}</td>
                        <td
                          className={`align-right money ${
                            step.amount.startsWith("-") ? "money-neg" : step.isTotal ? "money-pos" : ""
                          }`}
                          style={{ fontWeight: step.isTotal ? 750 : 600 }}
                        >
                          {step.amount}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            </div>

            {/* 4-Party VBPA Partner Strip */}
            <div className="card" data-testid="hana-vbpa-strip">
              <div className="card-header">
                <h2 className="card-title">
                  <Users size={14} />
                  <span>4-Party VBPA Partner Functions (AG / WE / RE / RG)</span>
                </h2>
                <span className="badge badge-teal mono">{selectedOrder.partners.length} roles</span>
              </div>
              <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 8 }}>
                {selectedOrder.partners.map((p) => (
                  <div
                    key={p.parvw}
                    onClick={() =>
                      inspect({
                        id: `${selectedOrder.vbeln}:${p.parvw}:${p.partnerId}`,
                        kind: `VBPA Partner · ${p.role}`,
                        area: "operations",
                        title: `${p.parvw} ${p.role} — ${p.name}`,
                        status: { label: p.city, tone: "teal" },
                        deepLink: `bomcad://${activeTenant}/operations/sales/vbpa/${selectedOrder.vbeln}/${p.parvw}`,
                        sapLineage: {
                          sourceTable: "VBPA / BUT000 / KNA1",
                          sapKey: `${selectedOrder.vbeln} / ${p.parvw} / ${p.partnerId}`,
                          mandt: "100",
                          zzExtensions: {
                            PARVW: p.parvw,
                            KUNNR: p.partnerId,
                          },
                        },
                        sections: [
                          {
                            title: "Partner Provenance",
                            items: [
                              { label: "Function", value: `${p.parvw} (${p.role})`, mono: true },
                              { label: "Partner ID", value: p.partnerId, mono: true },
                              { label: "Location", value: p.city },
                              { label: "Tax / AR Impact", value: p.provenance },
                            ],
                          },
                        ],
                      })
                    }
                    style={{
                      display: "flex",
                      justifyContent: "space-between",
                      alignItems: "center",
                      gap: 10,
                      padding: "8px 10px",
                      borderRadius: "var(--radius-sm)",
                      border: "1px solid var(--border-hairline)",
                      cursor: "pointer",
                    }}
                  >
                    <div>
                      <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                        <span className="badge badge-teal mono">{p.parvw}</span>
                        <strong>{p.role}</strong>
                        <span className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                          {p.partnerId}
                        </span>
                      </div>
                      <div style={{ fontWeight: 600, marginTop: 2 }}>{p.name}</div>
                      <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                        {p.city} · {p.provenance}
                      </div>
                    </div>
                  </div>
                ))}
              </div>
            </div>
          </div>

          {/* KMAT Variant Configuration (CUOBJ / AUSP) */}
          {selectedOrder.kmatConfig && (
            <div className="card" data-testid="hana-kmat-config">
              <div className="card-header">
                <h2 className="card-title">
                  <Sliders size={14} />
                  <span>
                    CUOBJ / AUSP Variant Configuration — {selectedOrder.kmatConfig.material}
                  </span>
                </h2>
                <div style={{ display: "flex", gap: 6 }}>
                  <span className="badge badge-blue mono">CUOBJ {selectedOrder.kmatConfig.cuobj}</span>
                  <span className="badge badge-teal mono">ZZ_TAG_NO={selectedOrder.kmatConfig.zzTagNo}</span>
                </div>
              </div>
              <div className="card-body kpi-grid">
                {selectedOrder.kmatConfig.characteristics.map((ch) => (
                  <div
                    key={ch.name}
                    className="kpi-card"
                    onClick={() =>
                      inspect({
                        id: `${selectedOrder.kmatConfig!.cuobj}:${ch.name}`,
                        kind: "KMAT Characteristic (AUSP)",
                        area: "operations",
                        title: `${ch.name} = ${ch.value}`,
                        status: { label: ch.surcharge ?? "Standard Spec", tone: ch.surcharge ? "orange" : "teal" },
                        deepLink: `bomcad://${activeTenant}/operations/sales/kmat/${selectedOrder.kmatConfig!.cuobj}/${ch.name}`,
                        sapLineage: {
                          sourceTable: "CABN / AUSP / INOB",
                          sapKey: `CUOBJ ${selectedOrder.kmatConfig!.cuobj} · ${ch.name}`,
                          mandt: "100",
                          zzExtensions: {
                            ZZ_TAG_NO: selectedOrder.kmatConfig!.zzTagNo,
                            ZZ_END_USE_PROJECT: selectedOrder.zzEndUseProject ?? "",
                            [ch.name]: ch.value,
                          },
                        },
                        sections: [
                          {
                            title: "Variant Pricing & Config",
                            items: [
                              { label: "Characteristic", value: ch.name, mono: true },
                              { label: "Assigned Value", value: ch.value, mono: true },
                              { label: "VA00 Surcharge", value: ch.surcharge ?? "None", mono: true },
                            ],
                          },
                        ],
                      })
                    }
                  >
                    <span className="kpi-label mono">{ch.name}</span>
                    <span className="kpi-value mono" style={{ fontSize: "var(--text-md)" }}>
                      {ch.value}
                    </span>
                    <span className="kpi-sub mono">{ch.surcharge ?? "Included in base spec"}</span>
                  </div>
                ))}
              </div>
            </div>
          )}

          {/* Clickable VBFA Document Flow Graph */}
          <div className="card" data-testid="hana-vbfa-flow">
            <div className="card-header">
              <h2 className="card-title">
                <GitBranch size={14} />
                <span>VBFA Document Flow ({selectedOrder.vbfaFlow.length}-Hop Clickable Chain)</span>
              </h2>
              <span className="badge badge-neutral">Click any node to load SAP Lineage in Inspector</span>
            </div>
            <div className="card-body">
              <div className="vbfa-chain">
                {selectedOrder.vbfaFlow.map((hop, idx) => (
                  <div key={hop.docNumber} style={{ display: "contents" }}>
                    <button
                      type="button"
                      className={`vbfa-node${selectedVbfaDoc === hop.docNumber ? " active" : ""}`}
                      data-testid={`vbfa-node-${hop.docNumber}`}
                      onClick={() => inspectVbfaNode(selectedOrder, hop)}
                    >
                      <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 4 }}>
                        <span className="badge badge-teal mono">#{hop.seq} · {hop.vbtyp}</span>
                        <span className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                          {hop.table}
                        </span>
                      </div>
                      <div className="mono" style={{ fontWeight: 700, fontSize: "var(--text-sm)" }}>
                        {hop.docNumber}
                      </div>
                      <div style={{ fontWeight: 600, fontSize: "var(--text-xs)" }}>{hop.docType}</div>
                      <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                        {hop.detail}
                      </div>
                    </button>
                    {idx < selectedOrder.vbfaFlow.length - 1 && (
                      <span className="vbfa-arrow" aria-hidden="true">→</span>
                    )}
                  </div>
                ))}
              </div>
            </div>
          </div>
        </div>
      )}
    </>
  );
}
