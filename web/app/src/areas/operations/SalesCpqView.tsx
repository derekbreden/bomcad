import { useEffect, useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  AlertTriangle,
  Award,
  Calculator,
  Calendar,
  CheckCircle2,
  Download,
  FileText,
  GitBranch,
  Layers,
  Save,
  ShieldAlert,
  ShoppingCart,
  Sliders,
  Truck,
  Unlock,
  Users,
} from "lucide-react";
import { DrawerModal } from "../../components/DrawerModal";
import { bomcadApi } from "../../api/client";
import { useQueryErrorToast } from "../../api/useQueryErrorToast";
import {
  BKQ_SALES_ORDERS,
  isHanaSandboxTenant,
  type HanaSalesOrder,
  type HanaVbfaHop,
} from "../../data/hanaSandboxData";
import { formatMoney, parseDecimal, todayIsoDate, triggerBlobDownload } from "../../lib/format";
import { getProfileConfig } from "../../lib/profiles";
import { useAppState } from "../../state/AppStateContext";
import type { QuotePdfDoc, SalesOrderRecord } from "../../types/domain";

interface QuoteTier {
  qty: number;
  setupAlloc: number;
  materialUnit: number;
  machiningUnit: number;
  outsideUnit: number;
  nreChargeTotal: number;
  unitPrice: number;
  extPrice: number;
  grossMarginPct: number;
  leadDays: number;
}

interface LiveVbfaHop extends HanaVbfaHop {}

interface LiveVbepScheduleLine {
  posnr: string;
  etenr: string;
  edatu: string;
  wmeng: string;
  bmeng: string;
  shippedQty: string;
  deliveryBlock?: string;
}

interface LiveBillingDoc {
  vbeln: string;
  fkart: string;
  fkdat: string;
  netwr: string;
  currency: string;
  status: string;
}

interface LiveMilestonePlan {
  fplnr: string;
  fpltr: string;
  afdat: string;
  description: string;
  pct: string;
  amount: string;
  status: string;
}

interface LiveHanaOrderView {
  vbeln: string;
  auart: string;
  company: string;
  vkorg: string;
  currency: string;
  customerId: string;
  customerName: string;
  knumv: string;
  vgbel?: string;
  zzEndUseProject?: string;
  cmgst?: string;
  creditBlocked: boolean;
  creditReleased: boolean;
  creditLimit?: string;
  creditExposure?: string;
  creditOverLimit?: string;
  lifsk?: string;
  faksk?: string;
  orderNetTotal: string;
  vprsCost?: string;
  marginAmount?: string;
  marginPct?: string;
  lines: Array<{
    posnr: string;
    matnr: string;
    description: string;
    orderedQty: number;
    shippedQty: number;
    openQty: number;
    unit: string;
    netValue: string;
    currency: string;
    deliveryBlock?: string;
    rejectionCode?: string;
    rejectionLabel?: string;
    cuobj?: string;
    zzTagNo?: string;
  }>;
  pricingWaterfall: Array<{
    step: number;
    kschl: string;
    label: string;
    rate: string;
    amount: string;
    currency: string;
    statistical?: boolean;
    isTotal?: boolean;
  }>;
  partners: Array<{
    parvw: string;
    role: string;
    partnerId: string;
    name: string;
    city: string;
    provenance: string;
  }>;
  vbfaFlow: LiveVbfaHop[];
  scheduleLines: LiveVbepScheduleLine[];
  billingDocs: LiveBillingDoc[];
  milestonePlans: LiveMilestonePlan[];
  kmatConfig?: {
    cuobj: string;
    material: string;
    strategy: string;
    zzTagNo: string;
    characteristics: Array<{ name: string; value: string; surcharge?: string }>;
  };
  returnInfo?: {
    originalInvoice: string;
    returnDelivery: string;
    bwart: string;
    stockBucket: string;
    mrpOutboundDemand: number;
    creditMemoId: string;
    creditMemoFaksk: string;
    claimedAmount: string;
    netAfterRestock: string;
    restockCondition: string;
    disputeAmount: string;
    pendingVbrk: string;
  };
}

function addDaysIso(isoDate: string, days: number): string {
  const d = /^\d{4}-\d{2}-\d{2}$/.test(isoDate) ? new Date(`${isoDate}T00:00:00Z`) : new Date();
  d.setUTCDate(d.getUTCDate() + days);
  return d.toISOString().slice(0, 10);
}

function fmtCcy(raw: unknown, ccy: string, showSign = false): string {
  if (raw === null || raw === undefined) return formatMoney(0, ccy || "USD", showSign);
  if (typeof raw === "object") {
    const obj = raw as Record<string, unknown>;
    const amt = obj.amount ?? 0;
    const c = typeof obj.currency === "string" && obj.currency.trim() ? obj.currency : ccy || "USD";
    return formatMoney(String(amt), c, showSign);
  }
  const s = String(raw).trim();
  if (/^[+-]?[€$¥£]/.test(s)) return s;
  return formatMoney(s, ccy || "USD", showSign);
}

function mapOfflineBkqOrders(orders: HanaSalesOrder[]): LiveHanaOrderView[] {
  return orders.map((o) => ({
    ...o,
    creditBlocked: o.cmgst === "B",
    creditReleased: o.cmgst === "A",
    scheduleLines: [],
    billingDocs: [],
    milestonePlans: [],
  }));
}

function partnerRoleName(parvw: string): string {
  switch (parvw.toUpperCase()) {
    case "AG":
    case "SP":
      return "Sold-To";
    case "WE":
    case "SH":
      return "Ship-To";
    case "RE":
    case "BP":
      return "Bill-To";
    case "RG":
    case "PY":
      return "Payer";
    default:
      return parvw;
  }
}

function vbtypMeta(vbtyp: string): { docType: string; table: string } {
  switch (vbtyp.toUpperCase()) {
    case "G":
      return { docType: "Contract", table: "VBAK/VBAP" };
    case "C":
      return { docType: "Sales Order", table: "VBAK/VBAP" };
    case "H":
      return { docType: "Return Order", table: "VBAK/VBAP" };
    case "K":
      return { docType: "Credit Memo Req", table: "VBAK/VBAP" };
    case "J":
      return { docType: "Outbound Delivery", table: "LIKP/LIPS" };
    case "T":
      return { docType: "Returns Delivery", table: "LIKP/LIPS" };
    case "R":
      return { docType: "Goods Movement", table: "MATDOC" };
    case "M":
    case "O":
      return { docType: "Billing Document", table: "VBRK/VBRP" };
    case "+":
      return { docType: "Accounting Doc", table: "ACDOCA" };
    default:
      return { docType: `Doc (${vbtyp})`, table: "VBFA" };
  }
}

function extractLiveHanaSalesOrders(raw: Record<string, unknown> | undefined): LiveHanaOrderView[] {
  if (!raw || typeof raw !== "object" || !Array.isArray(raw.orders)) return [];
  const topBillingDocs = Array.isArray(raw.billing_docs)
    ? (raw.billing_docs as Array<Record<string, unknown>>)
    : [];
  const topBillingPlans = Array.isArray(raw.billing_plans)
    ? (raw.billing_plans as Array<Record<string, unknown>>)
    : [];
  return (raw.orders as Array<Record<string, unknown>>).map((o) => {
    const vbeln = String(o.vbeln ?? o.order_id ?? "");
    const auart = String(o.auart ?? "OR");
    const ccy = String(o.currency ?? "USD");
    const companyCode = String(o.company_code ?? o.company ?? "");
    const vkorg = String(o.vkorg ?? companyCode);
    const cmgst = o.cmgst !== undefined && o.cmgst !== null ? String(o.cmgst) : o.credit_status_cmgst ? String(o.credit_status_cmgst) : undefined;
    const creditBlocked = Boolean(o.credit_blocked ?? cmgst === "B");
    const creditReleased = Boolean(o.credit_released ?? (cmgst === "A" || cmgst === "D"));

    const rawLines = Array.isArray(o.lines) ? (o.lines as Array<Record<string, unknown>>) : [];
    const scheduleLines: LiveVbepScheduleLine[] = [];

    const lines = rawLines.map((l) => {
      const posnr = String(l.posnr ?? "000010");
      const abgru = l.abgru ? String(l.abgru) : undefined;
      const isRejected = Boolean(l.is_rejected || abgru);
      const sls = Array.isArray(l.schedule_lines)
        ? (l.schedule_lines as Array<Record<string, unknown>>)
        : [];
      for (const sl of sls) {
        scheduleLines.push({
          posnr,
          etenr: String(sl.etenr ?? "0001"),
          edatu: String(sl.edatu ?? sl.delivery_date ?? ""),
          wmeng: String(sl.wmeng ?? sl.ordered_qty ?? "0"),
          bmeng: String(sl.bmeng ?? sl.confirmed_qty ?? "0"),
          shippedQty: String(sl.shipped_qty ?? "0"),
          deliveryBlock: sl.delivery_block ? String(sl.delivery_block) : undefined,
        });
      }
      return {
        posnr,
        matnr: String(l.matnr ?? ""),
        description: String(l.description ?? l.matnr ?? ""),
        orderedQty: parseDecimal(String(l.ordered_qty ?? "0")),
        shippedQty: parseDecimal(String(l.shipped_qty ?? "0")),
        openQty: parseDecimal(String(l.open_qty ?? "0")),
        unit: String(l.uom ?? l.unit ?? "EA"),
        netValue: fmtCcy(l.net_value ?? l.pricing_net_total, ccy),
        currency: ccy,
        deliveryBlock: l.delivery_block_lifsk ? `LIFSK ${String(l.delivery_block_lifsk)}` : undefined,
        rejectionCode: isRejected ? abgru ?? "REJ" : undefined,
        rejectionLabel: isRejected
          ? abgru
            ? `ABGRU ${abgru} · Rejected`
            : "Rejected"
          : undefined,
        cuobj: l.cuobj ? String(l.cuobj) : undefined,
        zzTagNo: l.zz_tag_no ? String(l.zz_tag_no) : undefined,
      };
    });

    // Build 7-step PRCD_ELEMENTS waterfall from first line's pricing_waterfall or pricing_conditions
    const primaryLine = rawLines[0];
    const wfObj = (primaryLine?.pricing_waterfall && typeof primaryLine.pricing_waterfall === "object"
      ? primaryLine.pricing_waterfall
      : null) as Record<string, unknown> | null;
    const rawConds: Array<Record<string, unknown>> = Array.isArray(wfObj?.lines)
      ? (wfObj!.lines as Array<Record<string, unknown>>)
      : Array.isArray(wfObj?.conditions)
        ? (wfObj!.conditions as Array<Record<string, unknown>>)
        : Array.isArray(primaryLine?.pricing_conditions)
          ? (primaryLine!.pricing_conditions as Array<Record<string, unknown>>)
          : [];

    const pricingWaterfall: LiveHanaOrderView["pricingWaterfall"] = rawConds.map((c, idx) => {
      const kschl = String(c.kschl ?? c.condition_type ?? `C${idx + 1}`);
      const stat = Boolean(c.is_statistical ?? c.statistical ?? kschl.toUpperCase() === "VPRS");
      const rateVal = c.rate !== undefined ? String(c.rate) : "";
      const rateUnit = String(c.currency_or_unit ?? c.unit ?? "");
      const amtRaw = c.amount ?? c.value ?? 0;
      const amtNum = typeof amtRaw === "object" && amtRaw !== null
        ? parseDecimal(String((amtRaw as Record<string, unknown>).amount ?? "0"))
        : parseDecimal(String(amtRaw));
      return {
        step: Number(c.step ?? (idx + 1) * 10),
        kschl,
        label: String(c.description ?? c.label ?? kschl),
        rate: rateVal ? `${rateVal}${rateUnit ? ` ${rateUnit}` : ""}` : "—",
        amount: fmtCcy(amtRaw, ccy, amtNum > 0 && kschl !== "PR00" && !stat),
        currency: ccy,
        statistical: stat,
        isTotal: kschl.toUpperCase() === "NETWR",
      };
    });

    const netTotalRaw = primaryLine?.pricing_net_total ?? wfObj?.customer_net_value ?? o.active_backlog_total ?? "0";
    if (pricingWaterfall.length > 0 && !pricingWaterfall.some((s) => s.kschl === "NETWR")) {
      const insertAt = pricingWaterfall.findIndex((s) => s.statistical);
      const netStep = {
        step: 70,
        kschl: "NETWR",
        label: "Net Value (VBAP.NETWR)",
        rate: "Active Total",
        amount: fmtCcy(netTotalRaw, ccy),
        currency: ccy,
        isTotal: true,
      };
      if (insertAt >= 0) pricingWaterfall.splice(insertAt, 0, netStep);
      else pricingWaterfall.push(netStep);
    }

    const vprsRaw = primaryLine?.vprs_cost ?? wfObj?.statistical_cost_vprs;
    const marginAmtRaw = primaryLine?.contribution_margin_amount ?? wfObj?.contribution_margin_amount;
    const marginPctRaw = primaryLine?.contribution_margin_pct ?? wfObj?.contribution_margin_pct;

    // VBPA partners
    const rawPartners = Array.isArray(o.partners) ? (o.partners as Array<Record<string, unknown>>) : [];
    const partners = rawPartners.map((p) => {
      const parvw = String(p.parvw ?? p.role ?? "AG");
      return {
        parvw,
        role: String(p.role_label ?? partnerRoleName(parvw)),
        partnerId: String(p.partner_id ?? p.kunnr ?? ""),
        name: String(p.name ?? p.partner_name ?? p.partner_id ?? ""),
        city: String(p.city ?? p.country ?? "—"),
        provenance: String(p.provenance ?? p.address ?? `VBPA ${parvw}`),
      };
    });

    // VBFA document flow
    const vbfaFlow: LiveVbfaHop[] = [];
    const graphObj = (o.document_flow_graph && typeof o.document_flow_graph === "object"
      ? o.document_flow_graph
      : null) as Record<string, unknown> | null;
    if (graphObj && Array.isArray(graphObj.nodes) && (graphObj.nodes as unknown[]).length > 0) {
      (graphObj.nodes as Array<Record<string, unknown>>).forEach((n, idx) => {
        const vbtyp = String(n.vbtyp ?? n.doc_category ?? "C");
        const meta = vbtypMeta(vbtyp);
        vbfaFlow.push({
          seq: idx + 1,
          docNumber: String(n.doc_number ?? n.id ?? ""),
          vbtyp,
          docType: String(n.doc_type ?? meta.docType),
          table: String(n.table ?? meta.table),
          status: String(n.status ?? "Linked"),
          detail: String(n.detail ?? n.label ?? `${meta.docType} ${String(n.doc_number ?? "")}`),
        });
      });
    } else if (Array.isArray(o.document_flow) && (o.document_flow as unknown[]).length > 0) {
      const seen = new Set<string>();
      const pushNode = (doc: string, vbtyp: string, detail: string) => {
        if (!doc || seen.has(doc)) return;
        seen.add(doc);
        const meta = vbtypMeta(vbtyp);
        vbfaFlow.push({
          seq: vbfaFlow.length + 1,
          docNumber: doc,
          vbtyp,
          docType: meta.docType,
          table: meta.table,
          status: "Linked",
          detail,
        });
      };
      for (const edge of o.document_flow as Array<Record<string, unknown>>) {
        const prevDoc = String(edge.preceding_doc ?? edge.vbelv ?? "");
        const prevType = String(edge.preceding_type ?? edge.vbtyp_v ?? "C");
        const nextDoc = String(edge.subsequent_doc ?? edge.vbeln ?? "");
        const nextType = String(edge.subsequent_type ?? edge.vbtyp_n ?? "J");
        const qtyStr = edge.qty !== undefined ? `Qty ${String(edge.qty)}` : "VBFA hop";
        pushNode(prevDoc, prevType, `Preceding ${prevType}`);
        pushNode(nextDoc, nextType, qtyStr);
      }
    }
    if (vbfaFlow.length === 0) {
      vbfaFlow.push({
        seq: 1,
        docNumber: vbeln,
        vbtyp: auart === "RE" ? "H" : "C",
        docType: auart === "RE" ? "Return Order" : "Sales Order",
        table: "VBAK/VBAP",
        status: creditBlocked && !creditReleased ? "Credit Blocked" : "Open",
        detail: `${lines.length} line(s) · ${fmtCcy(o.active_backlog_total ?? netTotalRaw, ccy)}`,
      });
    }

    // KMAT configuration
    let kmatConfig: LiveHanaOrderView["kmatConfig"];
    const kmatLine = rawLines.find(
      (l) =>
        Boolean(l.variant_config) ||
        (l.variant_characteristics &&
          typeof l.variant_characteristics === "object" &&
          Object.keys(l.variant_characteristics as Record<string, unknown>).length > 0),
    );
    if (kmatLine) {
      const vc = (kmatLine.variant_config ?? {}) as Record<string, unknown>;
      const chars: Array<{ name: string; value: string; surcharge?: string }> = [];
      if (Array.isArray(vc.characteristics)) {
        for (const ch of vc.characteristics as Array<Record<string, unknown>>) {
          chars.push({
            name: String(ch.atnam ?? ch.name ?? ""),
            value: String(ch.value ?? ""),
            surcharge: ch.surcharge ? String(ch.surcharge) : undefined,
          });
        }
      } else if (kmatLine.variant_characteristics && typeof kmatLine.variant_characteristics === "object") {
        for (const [k, v] of Object.entries(kmatLine.variant_characteristics as Record<string, unknown>)) {
          chars.push({ name: k, value: String(v ?? "") });
        }
      }
      if (chars.length > 0) {
        kmatConfig = {
          cuobj: String(vc.cuobj ?? kmatLine.cuobj ?? "—"),
          material: String(kmatLine.matnr ?? ""),
          strategy: "MTO / KMAT",
          zzTagNo: String(kmatLine.zz_tag_no ?? "—"),
          characteristics: chars,
        };
      }
    }

    // Return disposition
    let returnInfo: LiveHanaOrderView["returnInfo"];
    const retDisp = (o.return_disposition && typeof o.return_disposition === "object"
      ? o.return_disposition
      : null) as Record<string, unknown> | null;
    if (retDisp || Boolean(o.is_return)) {
      const dispute = (retDisp?.credit_memo_dispute ?? retDisp?.dispute ?? {}) as Record<string, unknown>;
      returnInfo = {
        originalInvoice: String(o.reference_doc_vgbel ?? retDisp?.reference_doc ?? "—"),
        returnDelivery: String(retDisp?.return_delivery_id ?? "—"),
        bwart: "651",
        stockBucket: "Customer Returns (MARD.RETME)",
        mrpOutboundDemand: parseDecimal(String(o.outbound_mrp_demand_qty ?? "0")),
        creditMemoId: String(dispute.credit_memo_id ?? dispute.vbeln ?? "Pending CR"),
        creditMemoFaksk: String(dispute.billing_block ?? o.billing_block_faksk ?? "—"),
        claimedAmount: fmtCcy(dispute.claimed_amount ?? o.active_backlog_total, ccy),
        netAfterRestock: fmtCcy(dispute.approved_amount ?? o.active_backlog_total, ccy),
        restockCondition: dispute.restock_pct
          ? `ZRSK Restocking (${String(dispute.restock_pct)}%)`
          : "ZRSK Restocking",
        disputeAmount: fmtCcy(dispute.disputed_amount ?? o.disputed_amount ?? 0, ccy),
        pendingVbrk: String(dispute.pending_vbrk ?? "Pending QA"),
      };
    }

    // VBRK/VBRP billing docs (per-order or joined from top-level raw.billing_docs)
    const orderBillingDocs = Array.isArray(o.billing_docs ?? o.vbrk_billing ?? o.invoices)
      ? ((o.billing_docs ?? o.vbrk_billing ?? o.invoices) as Array<Record<string, unknown>>)
      : [];
    const joinedBillingDocs =
      orderBillingDocs.length > 0
        ? orderBillingDocs
        : topBillingDocs.filter((b) => {
            if (String(b.ref_sales_order ?? b.vgbel ?? b.vbeln_ref ?? "") === vbeln) return true;
            const blines = Array.isArray(b.lines) ? (b.lines as Array<Record<string, unknown>>) : [];
            return blines.some((bl) => String(bl.ref_sales_order ?? bl.aubel ?? bl.vgbel ?? "") === vbeln);
          });
    const billingDocs: LiveBillingDoc[] = joinedBillingDocs.map((b, i) => ({
      vbeln: String(b.vbeln ?? b.billing_doc ?? `VBRK-${i + 1}`),
      fkart: String(b.fkart ?? b.billing_type ?? "F2"),
      fkdat: String(b.fkdat ?? b.billing_date ?? ""),
      netwr: fmtCcy(b.netwr ?? b.net_value ?? b.amount, String(b.waerk ?? b.currency ?? ccy)),
      currency: String(b.waerk ?? b.currency ?? ccy),
      status: String(b.status ?? b.rfbsk ?? "Posted"),
    }));

    // FPLA/FPLT milestone billing plans (per-order or joined from top-level raw.billing_plans)
    const orderMilestones = Array.isArray(o.milestone_billing_plans ?? o.billing_plan ?? o.fplt_milestones)
      ? ((o.milestone_billing_plans ?? o.billing_plan ?? o.fplt_milestones) as Array<Record<string, unknown>>)
      : [];
    const orderPlanIds = new Set(
      [
        o.fplnr,
        o.billing_plan_no,
        ...rawLines.map((l) => l.fplnr ?? l.billing_plan_no),
      ]
        .filter(Boolean)
        .map((x) => String(x)),
    );
    const joinedMilestones: Array<Record<string, unknown>> =
      orderMilestones.length > 0
        ? orderMilestones
        : topBillingPlans
            .filter((p) => {
              const pVbeln = String(p.vbeln ?? p.sales_order ?? p.ref_sales_order ?? "");
              const pId = String(p.fplnr ?? p.plan_id ?? "");
              if (pVbeln && pVbeln === vbeln) return true;
              if (pId && orderPlanIds.has(pId)) return true;
              return !pVbeln && orderPlanIds.size === 0 && topBillingPlans.length > 0;
            })
            .flatMap((p) => {
              const planId = String(p.fplnr ?? p.plan_id ?? "FPLA-1");
              if (Array.isArray(p.milestones)) {
                return (p.milestones as Array<Record<string, unknown>>).map((m) => ({
                  fplnr: planId,
                  ...m,
                }));
              }
              return [p];
            });
    const milestonePlans: LiveMilestonePlan[] = joinedMilestones.map((m, i) => ({
      fplnr: String(m.fplnr ?? m.plan_id ?? `FPLA-${i + 1}`),
      fpltr: String(m.fpltr ?? m.item_no ?? `${i + 1}`),
      afdat: String(m.afdat ?? m.billing_date ?? ""),
      description: String(m.tetxt ?? m.description ?? "Milestone"),
      pct: m.fproz !== undefined ? `${String(m.fproz)}%` : m.pct ? `${String(m.pct)}%` : "—",
      amount: fmtCcy(m.fakwr ?? m.amount, String(m.waers ?? m.currency ?? ccy)),
      status: String(m.faksp ? `Blocked (${String(m.faksp)})` : m.fksta ?? m.status ?? "Scheduled"),
    }));

    const overLimitNum = parseDecimal(String(o.credit_over_limit ?? "0"));

    return {
      vbeln,
      auart,
      company: companyCode,
      vkorg,
      currency: ccy,
      customerId: String(o.sold_to_kunnr ?? ""),
      customerName: String(o.sold_to_name ?? o.sold_to_kunnr ?? "Customer"),
      knumv: String(o.knumv ?? "—"),
      vgbel: o.reference_doc_vgbel ? String(o.reference_doc_vgbel) : undefined,
      zzEndUseProject: o.zz_end_use_project ? String(o.zz_end_use_project) : undefined,
      cmgst,
      creditBlocked,
      creditReleased,
      creditLimit: o.credit_limit !== undefined ? fmtCcy(o.credit_limit, ccy) : undefined,
      creditExposure: o.credit_exposure !== undefined ? fmtCcy(o.credit_exposure, ccy) : undefined,
      creditOverLimit: overLimitNum > 0 ? fmtCcy(overLimitNum, ccy, true) : undefined,
      lifsk: o.delivery_block_lifsk ? String(o.delivery_block_lifsk) : undefined,
      faksk: o.billing_block_faksk ? String(o.billing_block_faksk) : undefined,
      orderNetTotal: fmtCcy(o.active_backlog_total ?? netTotalRaw, ccy),
      vprsCost: vprsRaw !== undefined ? fmtCcy(vprsRaw, ccy) : undefined,
      marginAmount: marginAmtRaw !== undefined ? fmtCcy(marginAmtRaw, ccy) : undefined,
      marginPct: marginPctRaw !== undefined ? `${parseDecimal(String(marginPctRaw)).toFixed(2)}%` : undefined,
      lines,
      pricingWaterfall,
      partners,
      vbfaFlow,
      scheduleLines,
      billingDocs,
      milestonePlans,
      kmatConfig,
      returnInfo,
    };
  });
}

export function SalesCpqView() {
  const {
    activeTenant,
    activeTenantObj,
    activeTenantProfile,
    hanaMeta,
    isLiveServerConnected,
    liveAuthenticated,
    inspect,
    pushToast,
    reportApiError,
    hanaCreditReleasedOrders,
    simulateHanaOrderReleasePreview,
  } = useAppState();
  const queryClient = useQueryClient();

  const activeCompany = activeTenantObj?.companies?.[0] ?? "US01";
  const isOfflineBkq = !isLiveServerConnected && isHanaSandboxTenant(activeTenant);
  const profileConfig = useMemo(
    () =>
      getProfileConfig(activeTenantProfile, {
        isLive: isLiveServerConnected,
        hasHanaSandbox: hanaMeta.active,
        isOfflineHanaTenant: isHanaSandboxTenant(activeTenant),
      }),
    [activeTenantProfile, isLiveServerConnected, hanaMeta.active, activeTenant],
  );
  const shouldDefaultHana = isOfflineBkq || (isLiveServerConnected && hanaMeta.active);

  const [subtab, setSubtab] = useState<"cpq" | "hana-sd">(shouldDefaultHana ? "hana-sd" : "cpq");
  const [selectedOrderId, setSelectedOrderId] = useState<string>(BKQ_SALES_ORDERS[0].vbeln);
  const [selectedVbfaDoc, setSelectedVbfaDoc] = useState<string | null>(null);
  const [releasingId, setReleasingId] = useState<string | null>(null);

  // CNC CPQ state
  const [quoteNumber, setQuoteNumber] = useState("QTE-2026-088");
  const [customerId, setCustomerId] = useState("CUST-AERO-01");
  const [customer, setCustomer] = useState("AeroDynamics Systems");
  const [customerStreet, setCustomerStreet] = useState("4500 Aviation Pkwy");
  const [customerCity, setCustomerCity] = useState("Wichita");
  const [customerState, setCustomerState] = useState("KS");
  const [customerPostal, setCustomerPostal] = useState("67213");
  const [customerCountry, setCustomerCountry] = useState("US");
  const [partId, setPartId] = useState("PRT-MNT-401");
  const [partDescription, setPartDescription] = useState("CNC Machined Housing Bracket");
  const [revision, setRevision] = useState("C");
  const [materialSpec, setMaterialSpec] = useState("6061-T6 Aluminum");
  const [finishSpec, setFinishSpec] = useState("Type III Hard Anodize (MIL-A-8625)");
  const [qtyBreaksInput, setQtyBreaksInput] = useState("10, 25, 50, 100");
  const [setupCost, setSetupCost] = useState(420);
  const [camNreFlat, setCamNreFlat] = useState(150);
  const [materialPerPc, setMaterialPerPc] = useState(24.5);
  const [cycleMinutesPerPc, setCycleMinutesPerPc] = useState(24);
  const [machineRatePerHr, setMachineRatePerHr] = useState(105);
  const [outsideMinLot, setOutsideMinLot] = useState(125);
  const [outsidePerPc, setOutsidePerPc] = useState(4.5);
  const [scrapPct, setScrapPct] = useState(5);
  const [marginPct, setMarginPct] = useState(32);
  const [leadDaysBase, setLeadDaysBase] = useState(7);

  const [liveMatrixTiers, setLiveMatrixTiers] = useState<QuoteTier[] | null>(null);
  const [evaluatingMatrix, setEvaluatingMatrix] = useState(false);
  const [savingQuote, setSavingQuote] = useState(false);

  // Award Quote Drawer
  const [awardQuoteTarget, setAwardQuoteTarget] = useState<{
    id: string;
    title: string;
    options: Array<{ qty: string; unitPrice: string; totalPrice: string }>;
  } | null>(null);
  const [awardSelectedQty, setAwardSelectedQty] = useState("50");
  const [awardCustomerPo, setAwardCustomerPo] = useState("PO-CUST-2026-01");
  const [awardCreateWo, setAwardCreateWo] = useState(true);
  const [awardDepositPct, setAwardDepositPct] = useState("50");
  const [submittingAward, setSubmittingAward] = useState(false);

  // Ship Sales Order Drawer
  const [shipOrderTarget, setShipOrderTarget] = useState<SalesOrderRecord | null>(null);
  const [shipSloc, setShipSloc] = useState("MAIN");
  const [shipDate, setShipDate] = useState(todayIsoDate);
  const [shipLineQtys, setShipLineQtys] = useState<Record<number, string>>({});
  const [submittingShip, setSubmittingShip] = useState(false);

  useEffect(() => {
    const wantHana =
      (!isLiveServerConnected && isHanaSandboxTenant(activeTenant)) ||
      (isLiveServerConnected && hanaMeta.active);
    setSubtab(wantHana ? "hana-sd" : "cpq");
    setLiveMatrixTiers(null);
    if (isLiveServerConnected) {
      setQtyBreaksInput("1, 10, 50, 250");
    } else {
      setQtyBreaksInput("10, 25, 50, 100");
    }
  }, [activeTenant, isLiveServerConnected, hanaMeta.active]);

  useEffect(() => {
    if (subtab === "hana-sd" && !profileConfig.showHanaTabs) {
      setSubtab("cpq");
    }
  }, [subtab, profileConfig.showHanaTabs]);

  // Live CPQ & Sales Queries
  const quotesQuery = useQuery({
    queryKey: ["sales-quotes", activeTenant],
    queryFn: () => bomcadApi.listSalesQuotes(activeTenant, { company: activeCompany }),
    enabled: liveAuthenticated && subtab === "cpq",
    retry: false,
  });

  const salesOrdersQuery = useQuery({
    queryKey: ["master-sales-orders", activeTenant],
    queryFn: () =>
      bomcadApi.listMaster<SalesOrderRecord>(activeTenant, "sales-orders", {
        company: activeCompany,
      }),
    enabled: liveAuthenticated && subtab === "cpq",
    retry: false,
  });

  const customersQuery = useQuery({
    queryKey: ["master-customers-cpq", activeTenant],
    queryFn: () => bomcadApi.listMaster(activeTenant, "customers", { company: activeCompany }),
    enabled: liveAuthenticated && subtab === "cpq",
    retry: false,
  });

  const hanaSalesQuery = useQuery({
    queryKey: ["hana-sales-orders", activeTenant],
    queryFn: () => bomcadApi.getHanaSalesOrders(activeTenant),
    enabled: liveAuthenticated && subtab === "hana-sd",
    retry: false,
  });

  useQueryErrorToast(
    "HANA sales orders query",
    hanaSalesQuery.error,
    liveAuthenticated && subtab === "hana-sd",
  );

  // 100% LIVE HANA SD orders (NEVER discarding onto BKQ_SALES_ORDERS when live!)
  const hanaOrders = useMemo<LiveHanaOrderView[]>(() => {
    if (!isLiveServerConnected) return mapOfflineBkqOrders(BKQ_SALES_ORDERS);
    return extractLiveHanaSalesOrders(hanaSalesQuery.data);
  }, [hanaSalesQuery.data, isLiveServerConnected]);

  const selectedOrder = useMemo<LiveHanaOrderView | undefined>(
    () => hanaOrders.find((o) => o.vbeln === selectedOrderId) ?? hanaOrders[0],
    [hanaOrders, selectedOrderId],
  );

  const isCreditReleased = (order: LiveHanaOrderView): boolean =>
    order.creditReleased || order.cmgst === "A" || order.cmgst === "D" || hanaCreditReleasedOrders.includes(order.vbeln);

  const parsedQuantities = useMemo<number[]>(() => {
    const nums = qtyBreaksInput
      .split(/[,\s]+/)
      .map((s) => Number.parseInt(s.trim(), 10))
      .filter((n) => Number.isFinite(n) && n > 0);
    const unique = Array.from(new Set(nums)).sort((a, b) => a - b);
    return unique.length > 0 ? unique : [10, 25, 50, 100];
  }, [qtyBreaksInput]);

  const localComputedTiers = useMemo<QuoteTier[]>(() => {
    return parsedQuantities.map((qty) => {
      const nreTotal = setupCost + camNreFlat;
      const setupAlloc = nreTotal / qty;
      const machiningUnit = (cycleMinutesPerPc / 60) * machineRatePerHr * (qty >= 50 ? 0.88 : qty >= 25 ? 0.94 : 1);
      const outsideLot = Math.max(outsideMinLot, qty * outsidePerPc);
      const outsideUnit = outsideLot / qty;
      const variableCost = (materialPerPc + machiningUnit + outsideUnit) * (1 + scrapPct / 100);
      const unitCost = setupAlloc + variableCost;
      const unitPrice = unitCost / Math.max(0.05, 1 - marginPct / 100);
      const extPrice = unitPrice * qty;
      return {
        qty,
        setupAlloc,
        materialUnit: materialPerPc,
        machiningUnit,
        outsideUnit,
        nreChargeTotal: nreTotal,
        unitPrice,
        extPrice,
        grossMarginPct: marginPct,
        leadDays: leadDaysBase + (qty >= 100 ? 11 : qty >= 50 ? 5 : 0),
      };
    });
  }, [
    parsedQuantities,
    setupCost,
    camNreFlat,
    cycleMinutesPerPc,
    machineRatePerHr,
    outsideMinLot,
    outsidePerPc,
    materialPerPc,
    scrapPct,
    marginPct,
    leadDaysBase,
  ]);

  const tiers = liveMatrixTiers ?? localComputedTiers;

  const handleEvaluateLiveMatrix = async () => {
    if (!isLiveServerConnected) {
      setLiveMatrixTiers(null);
      pushToast({ tone: "info", title: "Quantity-break matrix recalculated locally" });
      return;
    }
    setEvaluatingMatrix(true);
    try {
      const setupRate = Math.max(1, machineRatePerHr);
      const setupHours = setupCost / setupRate;
      const res = await bomcadApi.postQuoteMatrix(activeTenant, {
        company: activeCompany,
        part_id: partId.trim() || "PART-001",
        revision: revision.trim() || "A",
        material_per_pc_with_kerf: materialPerPc.toFixed(4),
        setup_hours: setupHours.toFixed(4),
        setup_rate_per_hr: setupRate.toFixed(2),
        cam_nre_flat: camNreFlat.toFixed(2),
        cycle_minutes_per_pc: cycleMinutesPerPc.toFixed(2),
        machine_rate_per_hr: machineRatePerHr.toFixed(2),
        outside_process_min_lot: outsideMinLot.toFixed(2),
        outside_process_per_pc: outsidePerPc.toFixed(2),
        scrap_allowance_pct: scrapPct.toFixed(2),
        target_margin_pct: marginPct.toFixed(2),
        lead_days_base: leadDaysBase,
        quantities: parsedQuantities,
      });
      const rawTiers = Array.isArray(res.tiers)
        ? (res.tiers as Array<Record<string, unknown>>)
        : [];
      const mapped: QuoteTier[] = rawTiers.map((t) => ({
        qty: Number(t.qty ?? 1),
        setupAlloc: parseDecimal(String(t.setup_and_nre_cost_per_pc ?? "0")),
        materialUnit: parseDecimal(String(t.material_cost_per_pc ?? "0")),
        machiningUnit: parseDecimal(String(t.machining_cost_per_pc ?? "0")),
        outsideUnit: parseDecimal(String(t.outside_process_cost_per_pc ?? "0")),
        nreChargeTotal: parseDecimal(String(t.nre_charge_total ?? "0")),
        unitPrice: parseDecimal(String(t.unit_price ?? "0")),
        extPrice: parseDecimal(String(t.tier_total ?? "0")),
        grossMarginPct: parseDecimal(String(t.gross_margin_pct ?? marginPct)),
        leadDays: Number(t.lead_days ?? leadDaysBase),
      }));
      setLiveMatrixTiers(mapped);
      pushToast({
        tone: "ok",
        title: `Live Quote Matrix evaluated (${mapped.length} mutually exclusive tiers)`,
        detail: `Part ${partId} Rev ${revision} · Server-verified pricing (never summed across tiers).`,
      });
    } catch (err) {
      reportApiError("Evaluate live quote matrix", err);
    } finally {
      setEvaluatingMatrix(false);
    }
  };

  const handleSaveQuote = async () => {
    if (!isLiveServerConnected) {
      pushToast({
        tone: "info",
        title: `Quote ${quoteNumber} staged in preview`,
        detail: "Connect live server to persist quote & award to Sales Order.",
      });
      return;
    }
    setSavingQuote(true);
    try {
      const today = todayIsoDate();
      const res = await bomcadApi.createSalesQuote(activeTenant, {
        id: quoteNumber.trim() || undefined,
        company: activeCompany,
        customer_id: customerId.trim() || customer.trim() || "CUST-01",
        title: `${partId} Rev ${revision} — ${partDescription}`,
        quote_date: today,
        valid_until: addDaysIso(today, 30),
        mode: "mutually_exclusive_qty_breaks",
        qty_options: tiers.map((t) => ({
          option_id: `QTY-${t.qty}`,
          label: `${t.qty} EA`,
          qty: String(t.qty),
          setup_fee: t.nreChargeTotal.toFixed(2),
          unit_price: t.unitPrice.toFixed(2),
          total_price: t.extPrice.toFixed(2),
          lead_time_days: t.leadDays,
        })),
        notes: `${materialSpec} · ${finishSpec}`,
      });
      await queryClient.invalidateQueries({ queryKey: ["sales-quotes", activeTenant] });
      const savedId = String(
        (res.quote as Record<string, unknown> | undefined)?.id ?? res.id ?? quoteNumber,
      );
      pushToast({
        tone: "ok",
        title: `Saved Quote ${savedId}`,
        detail: `${tiers.length} mutually exclusive quantity breaks persisted.`,
      });
    } catch (err) {
      reportApiError("Save quote", err);
    } finally {
      setSavingQuote(false);
    }
  };

  const handleAwardQuote = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!awardQuoteTarget || !isLiveServerConnected) return;
    setSubmittingAward(true);
    try {
      const res = await bomcadApi.awardSalesQuote(activeTenant, awardQuoteTarget.id, {
        selected_qty: awardSelectedQty,
        part_id: partId.trim() || undefined,
        customer_po: awardCustomerPo.trim() || undefined,
        create_work_order: awardCreateWo,
        deposit_pct: awardDepositPct.trim() || undefined,
      });
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["sales-quotes", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["master-sales-orders", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["master-work-orders", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] }),
      ]);
      const soId = String(res.sales_order_id ?? (res.sales_order as Record<string, unknown> | undefined)?.id ?? "");
      const woId = String(res.work_order_id ?? (res.work_order as Record<string, unknown> | undefined)?.id ?? "");
      pushToast({
        tone: "ok",
        title: `Awarded ${awardQuoteTarget.id} @ ${awardSelectedQty} EA`,
        detail: [soId ? `SO ${soId}` : "", woId ? `WO ${woId}` : "", awardDepositPct ? `${awardDepositPct}% deposit` : ""]
          .filter(Boolean)
          .join(" · "),
      });
      setAwardQuoteTarget(null);
    } catch (err) {
      reportApiError(`Award quote ${awardQuoteTarget.id}`, err);
    } finally {
      setSubmittingAward(false);
    }
  };

  const handleShipSalesOrder = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!shipOrderTarget || !isLiveServerConnected) return;
    const linesToShip = (shipOrderTarget.lines ?? [])
      .map((l) => ({
        line_no: l.line_no,
        quantity_shipped: (shipLineQtys[l.line_no] ?? "0").trim(),
      }))
      .filter((l) => parseDecimal(l.quantity_shipped) > 0);
    if (linesToShip.length === 0) {
      pushToast({ tone: "error", title: "Enter a positive quantity to ship on at least one line" });
      return;
    }
    setSubmittingShip(true);
    try {
      await bomcadApi.shipSalesOrder(activeTenant, shipOrderTarget.id, {
        posting_date: shipDate || todayIsoDate(),
        storage_location: shipSloc.trim() || "MAIN",
        lines: linesToShip,
      });
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["master-sales-orders", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["ledger-stock", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] }),
      ]);
      pushToast({
        tone: "ok",
        title: `Shipped Sales Order ${shipOrderTarget.id}`,
        detail: `${linesToShip.length} line(s) issued via 601 delivery & COGS posted.`,
      });
      setShipOrderTarget(null);
    } catch (err) {
      reportApiError(`Ship order ${shipOrderTarget.id}`, err);
    } finally {
      setSubmittingShip(false);
    }
  };

  // Exact C3 `QuotePdfDoc`, `PartyAddress`, & `QtyBreakTier` (strings, NO `address_lines`, NO `extended_price`)
  const handleDownloadQuotePdf = async () => {
    const today = todayIsoDate();
    const payload: QuotePdfDoc = {
      quote_number: quoteNumber.trim() || "QTE-2026-088",
      quote_date: today,
      valid_until: addDaysIso(today, 30),
      currency: "USD",
      customer: {
        name: customer.trim() || "Customer",
        street: customerStreet.trim() || "100 Industrial Way",
        city: customerCity.trim() || "Wichita",
        state: customerState.trim() || "KS",
        postal_code: customerPostal.trim() || "67213",
        country_iso2: customerCountry.trim().toUpperCase() || "US",
      },
      project_title: `${partId} Rev ${revision} — CNC Quantity-Break Quote`,
      payment_terms: "Net 30",
      pricing: {
        mode: "qty_break_matrix",
        part_number: partId.trim() || "PART-001",
        part_description: partDescription.trim() || partId.trim() || "Machined Part",
        revision: revision.trim() || "A",
        material_spec: materialSpec.trim() || undefined,
        finish_spec: finishSpec.trim() || undefined,
        tiers: tiers.map((t) => ({
          quantity: String(t.qty),
          unit_price: t.unitPrice.toFixed(2),
          setup_nre_fee: t.nreChargeTotal.toFixed(2),
          lead_time: `${t.leadDays} business days`,
        })),
      },
      scope_notes: [
        "Mutually exclusive quantity options — pricing is valid for selecting a single tier.",
      ],
    };

    try {
      const res = await bomcadApi.downloadQuotePdf(activeTenant, payload);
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

  const handleSimulateRelease = async (order: LiveHanaOrderView) => {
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

  const inspectOrderLine = (order: LiveHanaOrderView, posnr: string) => {
    const line = order.lines.find((l) => l.posnr === posnr) ?? order.lines[0];
    if (!line) return;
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
            : order.creditBlocked
              ? "Credit Blocked"
              : order.auart === "RE"
                ? "Return (651)"
                : "Open",
        tone: line.rejectionCode
          ? "neutral"
          : isCreditReleased(order)
            ? "green"
            : order.creditBlocked
              ? "red"
              : "teal",
      },
      deepLink: `bomcad://${activeTenant}/operations/sales/hana/${order.vbeln}/${line.posnr}`,
      hanaLineageRef: isLiveServerConnected ? { entity: "sales_order", id: order.vbeln } : undefined,
      sapLineage: {
        sourceTable: "VBAK / VBAP / PRCD_ELEMENTS",
        sapKey: `${order.vbeln}/${line.posnr} · KNUMV ${order.knumv}`,
        mandt: isLiveServerConnected ? hanaMeta.mandt || "—" : "100",
        scalingNote: order.vprsCost
          ? `Net ${order.orderNetTotal} · VPRS ${order.vprsCost} · Margin ${order.marginPct ?? "—"}`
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
                    value: `${order.marginAmount ?? ""} (${order.marginPct})`,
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
                      : `${order.creditOverLimit} over ${order.creditLimit ?? ""}`,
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

  const inspectVbfaNode = (order: LiveHanaOrderView, hop: LiveVbfaHop) => {
    setSelectedVbfaDoc(hop.docNumber);
    inspect({
      id: hop.docNumber,
      kind: `VBFA Hop ${hop.seq} · ${hop.docType}`,
      area: "operations",
      title: `${hop.docType} ${hop.docNumber} (VBTYP ${hop.vbtyp})`,
      status: { label: hop.status, tone: hop.status.toLowerCase().includes("block") ? "red" : "teal" },
      deepLink: `bomcad://${activeTenant}/operations/sales/vbfa/${order.vbeln}/${hop.docNumber}`,
      hanaLineageRef: isLiveServerConnected ? { entity: "sales_order", id: order.vbeln } : undefined,
      sapLineage: {
        sourceTable: `VBFA / ${hop.table}`,
        sapKey: `${order.vbeln} → ${hop.docNumber} (VBTYP ${hop.vbtyp})`,
        mandt: isLiveServerConnected ? hanaMeta.mandt || "—" : "100",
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

  const persistedQuotes = quotesQuery.data?.quotes ?? [];
  const openSalesOrders = useMemo(
    () => (salesOrdersQuery.data?.items ?? []).map((entry) => entry.data),
    [salesOrdersQuery.data],
  );
  const liveCustomers = customersQuery.data?.items ?? [];

  return (
    <>
      <div className="view-header">
        <div>
          <h1 className="view-title">Sales & CNC Quantity-Break CPQ</h1>
          <p className="view-subtitle">
            Amortized setup &amp; outside-process quoting, persisted quotes with Award-to-SO/WO, order shipping, and live SAP HANA SD.
          </p>
        </div>
        <div className="view-actions" style={{ flexWrap: "wrap" }}>
          {subtab === "cpq" && (
            <>
              {isLiveServerConnected && (
                <>
                  <button
                    type="button"
                    className="btn"
                    data-testid="evaluate-quote-matrix-btn"
                    disabled={evaluatingMatrix}
                    onClick={() => void handleEvaluateLiveMatrix()}
                  >
                    <Calculator size={13} />
                    <span>{evaluatingMatrix ? "Evaluating…" : "Evaluate Live Matrix"}</span>
                  </button>
                  <button
                    type="button"
                    className="btn"
                    data-testid="save-quote-btn"
                    disabled={savingQuote}
                    onClick={() => void handleSaveQuote()}
                  >
                    <Save size={13} />
                    <span>{savingQuote ? "Saving…" : "Save Quote"}</span>
                  </button>
                </>
              )}
              <button
                type="button"
                className="btn btn-primary"
                data-testid="download-quote-pdf-btn"
                onClick={handleDownloadQuotePdf}
              >
                <Download size={13} />
                <span>Download Quote PDF</span>
              </button>
            </>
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
        {profileConfig.showHanaTabs && (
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
        )}
      </div>

      {subtab === "cpq" && (
        <div style={{ display: "flex", flexDirection: "column", gap: "var(--gap-md)" }}>
          <div className="card">
            <div className="card-header">
              <h2 className="card-title">
                <Calculator size={14} />
                <span>Quote Parameters &amp; Job Cost Model</span>
              </h2>
              <span className="badge badge-teal mono">{quoteNumber}</span>
            </div>
            <div className="card-body form-grid">
              <div className="field">
                <label htmlFor="cpq-quote-no">Quote Number</label>
                <input
                  id="cpq-quote-no"
                  className="input mono"
                  value={quoteNumber}
                  onChange={(e) => setQuoteNumber(e.target.value)}
                />
              </div>
              <div className="field">
                <label htmlFor="cpq-customer">Customer</label>
                <input
                  id="cpq-customer"
                  list="cpq-customer-list"
                  className="input"
                  value={customer}
                  onChange={(e) => {
                    const val = e.target.value;
                    setCustomer(val);
                    const match = liveCustomers.find(
                      (c) =>
                        String((c.data as Record<string, unknown>)?.name ?? "") === val ||
                        c.id === val,
                    );
                    if (match) {
                      const d = match.data as Record<string, unknown>;
                      setCustomerId(match.id);
                      const addr = (d.billing_address ?? d.shipping_address) as Record<string, unknown> | undefined;
                      if (addr) {
                        if (addr.street) setCustomerStreet(String(addr.street));
                        if (addr.city) setCustomerCity(String(addr.city));
                        if (addr.state) setCustomerState(String(addr.state));
                        if (addr.postal_code) setCustomerPostal(String(addr.postal_code));
                        if (addr.country_iso2) setCustomerCountry(String(addr.country_iso2));
                      }
                    }
                  }}
                />
                <datalist id="cpq-customer-list">
                  {liveCustomers.map((c) => (
                    <option key={c.id} value={String((c.data as Record<string, unknown>)?.name ?? c.id)} />
                  ))}
                </datalist>
              </div>
              <div className="field">
                <label htmlFor="cpq-part">Part ID</label>
                <input id="cpq-part" className="input mono" value={partId} onChange={(e) => setPartId(e.target.value)} />
              </div>
              <div className="field">
                <label htmlFor="cpq-breaks">Quantity Breaks (comma-separated)</label>
                <input
                  id="cpq-breaks"
                  className="input mono"
                  value={qtyBreaksInput}
                  onChange={(e) => {
                    setQtyBreaksInput(e.target.value);
                    setLiveMatrixTiers(null);
                  }}
                  placeholder="1, 10, 50, 250"
                />
              </div>
              <div className="field">
                <label htmlFor="cpq-setup">Setup & Programming ($)</label>
                <input
                  id="cpq-setup"
                  type="number"
                  className="input mono num"
                  value={setupCost}
                  onChange={(e) => {
                    setSetupCost(Number(e.target.value) || 0);
                    setLiveMatrixTiers(null);
                  }}
                />
              </div>
              <div className="field">
                <label htmlFor="cpq-cam-nre">CAM / Fixturing NRE ($)</label>
                <input
                  id="cpq-cam-nre"
                  type="number"
                  className="input mono num"
                  value={camNreFlat}
                  onChange={(e) => {
                    setCamNreFlat(Number(e.target.value) || 0);
                    setLiveMatrixTiers(null);
                  }}
                />
              </div>
              <div className="field">
                <label htmlFor="cpq-mat-pc">Material / pc incl. Kerf ($)</label>
                <input
                  id="cpq-mat-pc"
                  type="number"
                  step={0.5}
                  className="input mono num"
                  value={materialPerPc}
                  onChange={(e) => {
                    setMaterialPerPc(Number(e.target.value) || 0);
                    setLiveMatrixTiers(null);
                  }}
                />
              </div>
              <div className="field">
                <label htmlFor="cpq-cycle-min">Cycle Time (min / pc) @ $/hr</label>
                <div style={{ display: "flex", gap: 6 }}>
                  <input
                    id="cpq-cycle-min"
                    type="number"
                    className="input mono num"
                    value={cycleMinutesPerPc}
                    onChange={(e) => {
                      setCycleMinutesPerPc(Number(e.target.value) || 0);
                      setLiveMatrixTiers(null);
                    }}
                    aria-label="Cycle minutes per piece"
                  />
                  <input
                    type="number"
                    className="input mono num"
                    value={machineRatePerHr}
                    onChange={(e) => {
                      setMachineRatePerHr(Number(e.target.value) || 0);
                      setLiveMatrixTiers(null);
                    }}
                    aria-label="Machine rate per hour"
                  />
                </div>
              </div>
              <div className="field">
                <label htmlFor="cpq-outside-min">Outside Process Min Lot / Per-Pc ($)</label>
                <div style={{ display: "flex", gap: 6 }}>
                  <input
                    id="cpq-outside-min"
                    type="number"
                    className="input mono num"
                    value={outsideMinLot}
                    onChange={(e) => {
                      setOutsideMinLot(Number(e.target.value) || 0);
                      setLiveMatrixTiers(null);
                    }}
                    aria-label="Outside process minimum lot charge"
                  />
                  <input
                    type="number"
                    step={0.25}
                    className="input mono num"
                    value={outsidePerPc}
                    onChange={(e) => {
                      setOutsidePerPc(Number(e.target.value) || 0);
                      setLiveMatrixTiers(null);
                    }}
                    aria-label="Outside process per-piece rate"
                  />
                </div>
              </div>
              <div className="field">
                <label htmlFor="cpq-margin">Target Gross Margin (%) / Scrap (%)</label>
                <div style={{ display: "flex", gap: 6 }}>
                  <input
                    id="cpq-margin"
                    type="number"
                    min={5}
                    max={75}
                    className="input mono num"
                    value={marginPct}
                    onChange={(e) => {
                      setMarginPct(Math.min(75, Math.max(5, Number(e.target.value) || 30)));
                      setLiveMatrixTiers(null);
                    }}
                  />
                  <input
                    type="number"
                    min={0}
                    max={40}
                    className="input mono num"
                    value={scrapPct}
                    onChange={(e) => {
                      setScrapPct(Math.min(40, Math.max(0, Number(e.target.value) || 0)));
                      setLiveMatrixTiers(null);
                    }}
                    aria-label="Scrap allowance percent"
                  />
                </div>
              </div>
              <div className="field">
                <label htmlFor="cpq-spec">Material &amp; Finish Spec (for Quote PDF)</label>
                <div style={{ display: "flex", gap: 6 }}>
                  <input
                    id="cpq-spec"
                    className="input"
                    value={materialSpec}
                    onChange={(e) => setMaterialSpec(e.target.value)}
                    placeholder="6061-T6"
                  />
                  <input
                    className="input"
                    value={finishSpec}
                    onChange={(e) => setFinishSpec(e.target.value)}
                    placeholder="Type III Anodize"
                    aria-label="Finish specification"
                  />
                </div>
              </div>
              <div className="field">
                <label htmlFor="cpq-address">Customer Address (PDF PartyAddress)</label>
                <div style={{ display: "flex", gap: 6 }}>
                  <input
                    id="cpq-address"
                    className="input"
                    value={customerStreet}
                    onChange={(e) => setCustomerStreet(e.target.value)}
                    placeholder="Street"
                  />
                  <input
                    className="input"
                    style={{ width: 96 }}
                    value={customerCity}
                    onChange={(e) => setCustomerCity(e.target.value)}
                    placeholder="City"
                    aria-label="Customer city"
                  />
                  <input
                    className="input mono"
                    style={{ width: 54 }}
                    value={customerState}
                    onChange={(e) => setCustomerState(e.target.value)}
                    placeholder="ST"
                    aria-label="Customer state"
                  />
                  <input
                    className="input mono"
                    style={{ width: 76 }}
                    value={customerPostal}
                    onChange={(e) => setCustomerPostal(e.target.value)}
                    placeholder="ZIP"
                    aria-label="Customer postal code"
                  />
                </div>
              </div>
              <div className="field" style={{ display: "none" }}>
                <input value={partDescription} onChange={(e) => setPartDescription(e.target.value)} />
                <input value={revision} onChange={(e) => setRevision(e.target.value)} />
                <input value={leadDaysBase} onChange={(e) => setLeadDaysBase(Number(e.target.value) || 7)} />
              </div>
            </div>
          </div>

          <div className="card">
            <div className="card-header">
              <h2 className="card-title">
                <ShoppingCart size={14} />
                <span>Mutually Exclusive Quantity-Break Matrix</span>
              </h2>
              <div style={{ display: "flex", gap: 6 }}>
                {liveMatrixTiers && <span className="badge badge-green">Live Server Matrix</span>}
                <span className="badge badge-neutral">Never summed across tiers</span>
              </div>
            </div>
            <div className="table-wrap">
              <table className="data-table">
                <thead>
                  <tr>
                    <th className="align-right">Break Qty</th>
                    <th className="align-right">Setup / pc</th>
                    <th className="align-right">Material / pc</th>
                    <th className="align-right">Machining / pc</th>
                    <th className="align-right">Outside / pc</th>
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
                          id: `${quoteNumber}@QTY-${tier.qty}`,
                          kind: "CPQ Quantity Break",
                          area: "operations",
                          title: `${partId} · ${tier.qty} pcs for ${customer}`,
                          status: { label: `${tier.grossMarginPct.toFixed(1)}% GM`, tone: "teal" },
                          deepLink: `bomcad://${activeTenant}/operations/sales/${quoteNumber}?qty=${tier.qty}`,
                          sections: [
                            {
                              title: "Pricing Breakdown",
                              items: [
                                { label: "Unit Price", value: formatMoney(tier.unitPrice), mono: true },
                                { label: "Option Total", value: formatMoney(tier.extPrice), mono: true },
                                { label: "Setup + NRE Amortized", value: formatMoney(tier.setupAlloc), mono: true },
                                { label: "Outside Process / pc", value: formatMoney(tier.outsideUnit), mono: true },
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
                      <td className="align-right money">{formatMoney(tier.outsideUnit)}</td>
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

          {/* Live Persisted Quotes (`GET /sales/quotes` + `POST /sales/quotes/{id}/award`) */}
          {isLiveServerConnected && (
            <div className="grid-2">
              <div className="card">
                <div className="card-header">
                  <h2 className="card-title">
                    <FileText size={14} />
                    <span>Persisted Quotes &amp; Award-to-SO/WO</span>
                  </h2>
                  <span className="badge badge-teal mono">{persistedQuotes.length} quote(s)</span>
                </div>
                {persistedQuotes.length === 0 ? (
                  <div className="card-body" style={{ color: "var(--text-muted)", fontSize: "var(--text-sm)" }}>
                    No quotes saved in this tenant yet. Click Save Quote above to persist a quantity-break quote.
                  </div>
                ) : (
                  <div className="table-wrap">
                    <table className="data-table">
                      <thead>
                        <tr>
                          <th>Quote ID</th>
                          <th>Customer / Title</th>
                          <th>Status</th>
                          <th className="align-right">Actions</th>
                        </tr>
                      </thead>
                      <tbody>
                        {persistedQuotes.map((q, idx) => {
                          const qId = String(q.id ?? `QTE-${idx + 1}`);
                          const qTitle = String(q.title ?? qId);
                          const qStatus = String(q.status ?? "draft");
                          const rawOpts = Array.isArray(q.qty_options)
                            ? (q.qty_options as Array<Record<string, unknown>>)
                            : [];
                          const opts = rawOpts.map((o) => ({
                            qty: String(o.qty ?? "1"),
                            unitPrice: String(o.unit_price ?? "0.00"),
                            totalPrice: String(o.total_price ?? "0.00"),
                          }));
                          return (
                            <tr key={qId}>
                              <td className="mono" style={{ fontWeight: 700 }}>{qId}</td>
                              <td>
                                <div style={{ fontWeight: 600 }}>{qTitle}</div>
                                <div className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                                  {String(q.customer_id ?? "")} · {opts.length} tier(s)
                                </div>
                              </td>
                              <td>
                                <span
                                  className={`badge ${
                                    qStatus === "converted" || qStatus === "approved"
                                      ? "badge-green"
                                      : "badge-neutral"
                                  }`}
                                >
                                  {qStatus}
                                </span>
                              </td>
                              <td className="align-right">
                                <div style={{ display: "inline-flex", gap: 4 }}>
                                  <button
                                    type="button"
                                    className="btn btn-primary"
                                    disabled={qStatus === "converted"}
                                    onClick={() => {
                                      setAwardQuoteTarget({ id: qId, title: qTitle, options: opts });
                                      if (opts[0]) setAwardSelectedQty(opts[0].qty);
                                    }}
                                  >
                                    <Award size={11} />
                                    <span>Award</span>
                                  </button>
                                  <button
                                    type="button"
                                    className="btn"
                                    onClick={async () => {
                                      try {
                                        const pdf = await bomcadApi.downloadSalesQuotePdf(activeTenant, qId, {
                                          company: activeCompany,
                                        });
                                        triggerBlobDownload(pdf.blob, pdf.filename);
                                        pushToast({ tone: "ok", title: `Downloaded ${pdf.filename}` });
                                      } catch (err) {
                                        reportApiError(`Download quote ${qId} PDF`, err);
                                      }
                                    }}
                                  >
                                    <Download size={11} />
                                    <span>PDF</span>
                                  </button>
                                </div>
                              </td>
                            </tr>
                          );
                        })}
                      </tbody>
                    </table>
                  </div>
                )}
              </div>

              {/* Open Sales Orders & Ship Action (`POST /sales/orders/{id}/ship`) */}
              <div className="card">
                <div className="card-header">
                  <h2 className="card-title">
                    <Truck size={14} />
                    <span>Open Sales Orders &amp; Shipment (601)</span>
                  </h2>
                  <span className="badge badge-teal mono">{openSalesOrders.length} order(s)</span>
                </div>
                {openSalesOrders.length === 0 ? (
                  <div className="card-body" style={{ color: "var(--text-muted)", fontSize: "var(--text-sm)" }}>
                    No sales orders yet. Award a quote or create an order in Master Data.
                  </div>
                ) : (
                  <div className="table-wrap">
                    <table className="data-table">
                      <thead>
                        <tr>
                          <th>SO ID</th>
                          <th>Customer / Date</th>
                          <th>Lines</th>
                          <th>Status</th>
                          <th className="align-right">Action</th>
                        </tr>
                      </thead>
                      <tbody>
                        {openSalesOrders.map((so) => (
                          <tr key={so.id}>
                            <td className="mono" style={{ fontWeight: 700 }}>{so.id}</td>
                            <td>
                              <div className="mono">{so.customer_id}</div>
                              <div style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                                {so.order_date} {so.customer_po ? `· PO ${so.customer_po}` : ""}
                              </div>
                            </td>
                            <td className="mono num">{(so.lines ?? []).length}</td>
                            <td>
                              <span
                                className={`badge ${
                                  so.status === "shipped" || so.status === "closed"
                                    ? "badge-green"
                                    : so.status === "cancelled"
                                      ? "badge-red"
                                      : "badge-teal"
                                }`}
                              >
                                {so.status ?? "confirmed"}
                              </span>
                            </td>
                            <td className="align-right">
                              <button
                                type="button"
                                className="btn btn-primary"
                                disabled={so.status === "shipped" || so.status === "closed" || so.status === "cancelled"}
                                onClick={() => {
                                  setShipOrderTarget(so);
                                  const initQtys: Record<number, string> = {};
                                  for (const l of so.lines ?? []) {
                                    const rem = Math.max(
                                      0,
                                      parseDecimal(l.qty_ordered) - parseDecimal(l.qty_shipped ?? "0"),
                                    );
                                    initQtys[l.line_no] = String(rem);
                                  }
                                  setShipLineQtys(initQtys);
                                }}
                              >
                                <Truck size={11} />
                                <span>Ship</span>
                              </button>
                            </td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  </div>
                )}
              </div>
            </div>
          )}
        </div>
      )}

      {subtab === "hana-sd" && (
        <div data-testid="hana-sales-panel" style={{ display: "flex", flexDirection: "column", gap: "var(--gap-md)" }}>
          {hanaOrders.length === 0 || !selectedOrder ? (
            <div className="card">
              <div className="card-body" style={{ color: "var(--text-muted)", fontSize: "var(--text-sm)" }}>
                {hanaSalesQuery.isLoading
                  ? "Loading live SAP HANA SD orders, pricing waterfalls, VBPA partners & VBFA flow…"
                  : "No SAP HANA Sales Orders imported in this tenant snapshot."}
              </div>
            </div>
          ) : (
            <>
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
                        if (order.lines[0]) inspectOrderLine(order, order.lines[0].posnr);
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
                        {order.creditBlocked && !released && (
                          <span className="badge badge-red">
                            Credit {order.creditOverLimit ?? "Blocked"}
                          </span>
                        )}
                        {(order.cmgst || order.creditBlocked) && released && (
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
                        {selectedOrder.auart === "RE"
                          ? `Return Order ${selectedOrder.vbeln}`
                          : `Sales Order ${selectedOrder.vbeln}`}{" "}
                        — {selectedOrder.customerName}
                      </span>
                    </h2>
                    <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)", marginTop: 2 }}>
                      VKORG {selectedOrder.vkorg} · KNUMV {selectedOrder.knumv}
                      {selectedOrder.vgbel ? ` · Ref Doc ${selectedOrder.vgbel}` : ""}
                      {selectedOrder.zzEndUseProject
                        ? ` · ZZ_END_USE_PROJECT=${selectedOrder.zzEndUseProject}`
                        : ""}
                    </div>
                  </div>
                  <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                    {(selectedOrder.cmgst || selectedOrder.creditBlocked) &&
                      (isCreditReleased(selectedOrder) ? (
                        <span className="badge badge-green" data-testid="hana-credit-status-badge">
                          <CheckCircle2 size={12} />
                          <span>CREDIT RELEASED (SANDBOX)</span>
                        </span>
                      ) : selectedOrder.creditBlocked ? (
                        <span className="badge badge-red" data-testid="hana-credit-status-badge">
                          <ShieldAlert size={12} />
                          <span>
                            CREDIT BLOCKED
                            {selectedOrder.creditOverLimit
                              ? ` (${selectedOrder.creditOverLimit} over ${selectedOrder.creditLimit ?? ""})`
                              : ""}
                          </span>
                        </span>
                      ) : null)}
                    {selectedOrder.lifsk && (
                      <span className="badge badge-orange">DELIVERY BLOCK {selectedOrder.lifsk}</span>
                    )}
                    {selectedOrder.faksk && (
                      <span className="badge badge-amber">BILLING BLOCK {selectedOrder.faksk}</span>
                    )}
                    {(selectedOrder.cmgst || selectedOrder.creditBlocked) && (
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

              {/* Return & Credit Memo Dispute Card */}
              {selectedOrder.returnInfo && (
                <div className="card" data-testid="hana-return-dispute-card">
                  <div className="card-header">
                    <h2 className="card-title">
                      <AlertTriangle size={14} style={{ color: "var(--status-orange)" }} />
                      <span>
                        Return Disposition (BWART {selectedOrder.returnInfo.bwart}) &amp; Disputed Credit Memo ({selectedOrder.returnInfo.creditMemoId})
                      </span>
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

              {/* PRCD_ELEMENTS Pricing Waterfall + 4-Party VBPA Partner Strip */}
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
                        {selectedOrder.pricingWaterfall.map((step, idx) => (
                          <tr
                            key={`${step.step}-${step.kschl}-${idx}`}
                            className={step.isTotal ? "stmt-grand-row" : undefined}
                            onClick={() =>
                              selectedOrder.lines[0] &&
                              inspectOrderLine(selectedOrder, selectedOrder.lines[0].posnr)
                            }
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
                    {selectedOrder.partners.map((p, idx) => (
                      <div
                        key={`${p.parvw}-${p.partnerId}-${idx}`}
                        onClick={() =>
                          inspect({
                            id: `${selectedOrder.vbeln}:${p.parvw}:${p.partnerId}`,
                            kind: `VBPA Partner · ${p.role}`,
                            area: "operations",
                            title: `${p.parvw} ${p.role} — ${p.name}`,
                            status: { label: p.city, tone: "teal" },
                            deepLink: `bomcad://${activeTenant}/operations/sales/vbpa/${selectedOrder.vbeln}/${p.parvw}`,
                            hanaLineageRef: isLiveServerConnected
                              ? { entity: "sales_order", id: selectedOrder.vbeln }
                              : undefined,
                            sapLineage: {
                              sourceTable: "VBPA / BUT000 / KNA1",
                              sapKey: `${selectedOrder.vbeln} / ${p.parvw} / ${p.partnerId}`,
                              mandt: isLiveServerConnected ? hanaMeta.mandt || "—" : "100",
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

              {/* VBEP Schedule Lines + VBRK/VBRP Billing + FPLA/FPLT Milestones (live HANA data) */}
              {(selectedOrder.scheduleLines.length > 0 ||
                selectedOrder.billingDocs.length > 0 ||
                selectedOrder.milestonePlans.length > 0) && (
                <div className="grid-2">
                  {selectedOrder.scheduleLines.length > 0 && (
                    <div className="card" data-testid="hana-vbep-schedule">
                      <div className="card-header">
                        <h2 className="card-title">
                          <Calendar size={14} />
                          <span>VBEP Schedule Lines</span>
                        </h2>
                        <span className="badge badge-teal mono">{selectedOrder.scheduleLines.length} lines</span>
                      </div>
                      <div className="table-wrap">
                        <table className="data-table">
                          <thead>
                            <tr>
                              <th>Item / Sched</th>
                              <th>Delivery Date</th>
                              <th className="align-right">Order (WMENG)</th>
                              <th className="align-right">Confirmed (BMENG)</th>
                              <th className="align-right">Shipped</th>
                            </tr>
                          </thead>
                          <tbody>
                            {selectedOrder.scheduleLines.map((sl, idx) => (
                              <tr key={`${sl.posnr}-${sl.etenr}-${idx}`}>
                                <td className="mono">{sl.posnr} / {sl.etenr}</td>
                                <td className="mono">{sl.edatu}</td>
                                <td className="align-right mono num">{sl.wmeng}</td>
                                <td className="align-right mono num">{sl.bmeng}</td>
                                <td className="align-right mono num">{sl.shippedQty}</td>
                              </tr>
                            ))}
                          </tbody>
                        </table>
                      </div>
                    </div>
                  )}

                  {(selectedOrder.billingDocs.length > 0 || selectedOrder.milestonePlans.length > 0) && (
                    <div className="card" data-testid="hana-billing-milestones">
                      <div className="card-header">
                        <h2 className="card-title">
                          <FileText size={14} />
                          <span>VBRK / VBRP Billing &amp; FPLA / FPLT Milestones</span>
                        </h2>
                        <span className="badge badge-neutral mono">
                          {selectedOrder.billingDocs.length} VBRK · {selectedOrder.milestonePlans.length} FPLT
                        </span>
                      </div>
                      <div className="table-wrap">
                        <table className="data-table">
                          <thead>
                            <tr>
                              <th>Doc / Milestone</th>
                              <th>Type / Description</th>
                              <th>Date</th>
                              <th className="align-right">Amount</th>
                              <th>Status</th>
                            </tr>
                          </thead>
                          <tbody>
                            {selectedOrder.billingDocs.map((b) => (
                              <tr key={b.vbeln}>
                                <td className="mono" style={{ fontWeight: 650 }}>{b.vbeln}</td>
                                <td>VBRK {b.fkart}</td>
                                <td className="mono">{b.fkdat}</td>
                                <td className="align-right money">{b.netwr}</td>
                                <td><span className="badge badge-green">{b.status}</span></td>
                              </tr>
                            ))}
                            {selectedOrder.milestonePlans.map((m) => (
                              <tr key={`${m.fplnr}-${m.fpltr}`}>
                                <td className="mono" style={{ fontWeight: 650 }}>{m.fplnr}/{m.fpltr}</td>
                                <td>{m.description} ({m.pct})</td>
                                <td className="mono">{m.afdat}</td>
                                <td className="align-right money">{m.amount}</td>
                                <td><span className="badge badge-teal">{m.status}</span></td>
                              </tr>
                            ))}
                          </tbody>
                        </table>
                      </div>
                    </div>
                  )}
                </div>
              )}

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
                            hanaLineageRef: isLiveServerConnected
                              ? { entity: "sales_order", id: selectedOrder.vbeln }
                              : undefined,
                            sapLineage: {
                              sourceTable: "CABN / AUSP / INOB",
                              sapKey: `CUOBJ ${selectedOrder.kmatConfig!.cuobj} · ${ch.name}`,
                              mandt: isLiveServerConnected ? hanaMeta.mandt || "—" : "100",
                              zzExtensions: {
                                ZZ_TAG_NO: selectedOrder.kmatConfig!.zzTagNo,
                                ...(selectedOrder.zzEndUseProject
                                  ? { ZZ_END_USE_PROJECT: selectedOrder.zzEndUseProject }
                                  : {}),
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
                      <div key={`${hop.docNumber}-${idx}`} style={{ display: "contents" }}>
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
            </>
          )}
        </div>
      )}

      {/* Award Quote -> Sales Order + Work Order + 50% Deposit Drawer */}
      <DrawerModal
        open={Boolean(awardQuoteTarget)}
        onClose={() => setAwardQuoteTarget(null)}
        title={`Award Quote ${awardQuoteTarget?.id ?? ""}`}
        subtitle="Converts selected quantity tier into a Sales Order, optional Work Order, and deposit invoice."
        width="sm"
        testId="award-quote-drawer"
        footer={
          <div style={{ display: "flex", gap: 8, justifyContent: "flex-end" }}>
            <button type="button" className="btn" onClick={() => setAwardQuoteTarget(null)}>
              Cancel
            </button>
            <button
              type="submit"
              form="award-quote-form"
              className="btn btn-primary"
              disabled={submittingAward}
            >
              <Award size={13} />
              <span>{submittingAward ? "Awarding…" : "Award & Create SO + WO"}</span>
            </button>
          </div>
        }
      >
        <form id="award-quote-form" onSubmit={(e) => void handleAwardQuote(e)} className="form-grid">
          <div className="field" style={{ gridColumn: "1 / -1" }}>
            <label htmlFor="award-qty">Selected Break Quantity</label>
            {awardQuoteTarget && awardQuoteTarget.options.length > 0 ? (
              <select
                id="award-qty"
                className="input mono"
                value={awardSelectedQty}
                onChange={(e) => setAwardSelectedQty(e.target.value)}
              >
                {awardQuoteTarget.options.map((opt) => (
                  <option key={opt.qty} value={opt.qty}>
                    {opt.qty} EA @ {formatMoney(opt.unitPrice)} (Total {formatMoney(opt.totalPrice)})
                  </option>
                ))}
              </select>
            ) : (
              <input
                id="award-qty"
                className="input mono num"
                required
                value={awardSelectedQty}
                onChange={(e) => setAwardSelectedQty(e.target.value)}
              />
            )}
          </div>
          <div className="field" style={{ gridColumn: "1 / -1" }}>
            <label htmlFor="award-po">Customer PO Number</label>
            <input
              id="award-po"
              className="input mono"
              value={awardCustomerPo}
              onChange={(e) => setAwardCustomerPo(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="award-deposit">Deposit Invoice (%)</label>
            <input
              id="award-deposit"
              type="number"
              min={0}
              max={100}
              className="input mono num"
              value={awardDepositPct}
              onChange={(e) => setAwardDepositPct(e.target.value)}
            />
          </div>
          <div className="field" style={{ gridColumn: "1 / -1" }}>
            <label style={{ display: "inline-flex", alignItems: "center", gap: 8 }}>
              <input
                type="checkbox"
                checked={awardCreateWo}
                onChange={(e) => setAwardCreateWo(e.target.checked)}
              />
              <span>Auto-release linked Work Order on award</span>
            </label>
          </div>
        </form>
      </DrawerModal>

      {/* Ship Sales Order Drawer (`POST /sales/orders/{id}/ship`) */}
      <DrawerModal
        open={Boolean(shipOrderTarget)}
        onClose={() => setShipOrderTarget(null)}
        title={`Ship Sales Order ${shipOrderTarget?.id ?? ""}`}
        subtitle="Posts 601 goods issue, updates shipped quantities, and posts COGS GL entries atomically."
        width="md"
        testId="ship-sales-order-drawer"
        footer={
          <div style={{ display: "flex", gap: 8, justifyContent: "flex-end" }}>
            <button type="button" className="btn" onClick={() => setShipOrderTarget(null)}>
              Cancel
            </button>
            <button
              type="submit"
              form="ship-so-form"
              className="btn btn-primary"
              disabled={submittingShip}
            >
              <Truck size={13} />
              <span>{submittingShip ? "Shipping…" : "Post Shipment (601)"}</span>
            </button>
          </div>
        }
      >
        <form id="ship-so-form" onSubmit={(e) => void handleShipSalesOrder(e)} className="form-grid">
          <div className="field">
            <label htmlFor="ship-date">Posting Date</label>
            <input
              id="ship-date"
              type="date"
              className="input mono"
              value={shipDate}
              onChange={(e) => setShipDate(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="ship-sloc">Storage Location</label>
            <input
              id="ship-sloc"
              className="input mono"
              value={shipSloc}
              onChange={(e) => setShipSloc(e.target.value)}
            />
          </div>
          <div style={{ gridColumn: "1 / -1" }}>
            <table className="data-table">
              <thead>
                <tr>
                  <th>Line</th>
                  <th>Part</th>
                  <th className="align-right">Ordered</th>
                  <th className="align-right">Shipped</th>
                  <th className="align-right">Ship Now</th>
                </tr>
              </thead>
              <tbody>
                {(shipOrderTarget?.lines ?? []).map((l) => (
                  <tr key={l.line_no}>
                    <td className="mono">{l.line_no}</td>
                    <td className="mono">{l.item_id}</td>
                    <td className="align-right mono num">{l.qty_ordered}</td>
                    <td className="align-right mono num">{l.qty_shipped ?? "0"}</td>
                    <td className="align-right">
                      <input
                        type="number"
                        min={0}
                        className="input mono num"
                        style={{ width: 88 }}
                        value={shipLineQtys[l.line_no] ?? "0"}
                        onChange={(e) =>
                          setShipLineQtys((prev) => ({ ...prev, [l.line_no]: e.target.value }))
                        }
                      />
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </form>
      </DrawerModal>
    </>
  );
}
